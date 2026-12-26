//! Background service actor: owns the CLI handle, settings, the login
//! state machine, and the two-way sync engine. Runs on a dedicated thread
//! with its own tokio runtime. Commands and internal updates use tokio
//! unbounded channels so the async login task is polled while the actor
//! waits; state events back to the UI stay on a crossbeam channel (the
//! QObject side only drains events during `pollEvents()`, so nothing
//! crosses threads into Qt).

use std::sync::{Arc, Mutex};

use crossbeam_channel::Sender;
use rusty_drive_core::{DriveCli, SubprocessCli, locate, surface};
use tokio::sync::mpsc::UnboundedSender;
use tracing::{debug, warn};

use crate::settings::{AccountCache, Settings};
use crate::uistate::{Screen, SyncState, SyncStatus, UiState};

#[doc(hidden)]
pub mod account;
#[doc(hidden)]
pub mod actor;
#[doc(hidden)]
pub mod exclusions;
#[doc(hidden)]
pub mod fm;
#[doc(hidden)]
pub mod login;
#[doc(hidden)]
pub mod pair;
#[doc(hidden)]
pub mod profile;
#[doc(hidden)]
pub mod session;
#[doc(hidden)]
pub mod sync;

use actor::WakeFn;
pub use actor::{Command, Event, Internal, ServiceHandle, spawn};
#[doc(hidden)]
pub use session::{keyring_probe_needed, login_reset_state, validate_cli_path};

use account::AccountUpdate;
use fm::FmSnapshot;
use sync::{Hint, SyncUpdate};

#[doc(hidden)]
pub struct Service {
    #[doc(hidden)]
    pub evt_tx: Sender<Event>,
    /// Internal channel back into the run loop for sync/login updates.
    #[doc(hidden)]
    pub internal_tx: UnboundedSender<Internal>,
    /// Optional UI-thread wake callback (no-op in direct tests).
    #[doc(hidden)]
    pub wake: Arc<Mutex<Option<WakeFn>>>,
    #[doc(hidden)]
    pub settings: Settings,
    #[doc(hidden)]
    pub cli: Option<Arc<SubprocessCli>>,
    /// Cancel signal for the running login task, if any.
    #[doc(hidden)]
    pub login_cancel: Option<tokio::sync::watch::Sender<bool>>,
    /// Generation of the current login attempt; events from older
    /// generations are ignored.
    #[doc(hidden)]
    pub login_gen: u64,
    #[doc(hidden)]
    pub state: UiState,
    /// Last state actually sent to the UI (for change detection).
    #[doc(hidden)]
    pub last_published: Option<UiState>,
    #[doc(hidden)]
    pub sync: SyncState,
    /// Generation of the running sync loop; updates from older loops are
    /// dropped.
    #[doc(hidden)]
    pub sync_gen: u64,
    /// Thread handle of the running sync loop (if any).
    #[doc(hidden)]
    pub sync_loop: Option<std::thread::JoinHandle<()>>,
    /// Hints channel into the sync loop (watcher events / manual sync).
    #[doc(hidden)]
    pub sync_hints: Option<tokio::sync::mpsc::UnboundedSender<Hint>>,
    /// Shutdown signal for the sync loop.
    #[doc(hidden)]
    pub sync_shutdown: Option<tokio::sync::watch::Sender<bool>>,
    /// An account dashboard fetch pass is in flight (the next update
    /// clears it).
    #[doc(hidden)]
    pub account_inflight: bool,
    /// Bumped on every profile image install so the UI can tell that
    /// the same path's contents changed and reload it.
    #[doc(hidden)]
    pub profile_image_version: u64,
    /// Channel to the file-manager DBus status task (spawned by the
    /// real actor; absent in direct tests).
    #[doc(hidden)]
    pub fm_tx: Option<UnboundedSender<FmSnapshot>>,
}

impl Service {
    #[doc(hidden)]
    pub fn new(evt_tx: Sender<Event>, internal_tx: UnboundedSender<Internal>) -> Self {
        Self {
            evt_tx,
            internal_tx,
            wake: Arc::new(Mutex::new(None)),
            settings: crate::settings::load(),
            cli: None,
            login_cancel: None,
            login_gen: 0,
            state: UiState::default(),
            last_published: None,
            sync: SyncState::default(),
            sync_gen: 0,
            sync_loop: None,
            sync_hints: None,
            sync_shutdown: None,
            account_inflight: false,
            profile_image_version: 0,
            fm_tx: None,
        }
    }

    #[doc(hidden)]
    pub async fn apply_internal(&mut self, msg: Internal) {
        match msg {
            Internal::Sync(update) => self.apply_sync_update(update).await,
            Internal::Login(event) => self.apply_login_event(event).await,
            Internal::Account(update) => self.apply_account_update(update).await,
            Internal::LoopExited { generation } => self.on_sync_loop_exited(generation),
        }
    }

    /// Apply an account fetch result. A stale fallback (or nothing) never
    /// replaces live values: the two fetches can land out of order when a
    /// refresh is requested while a fetch is in flight.
    async fn apply_account_update(&mut self, update: AccountUpdate) {
        self.account_inflight = false;
        // Updates from a fetch spawned before a logout must not reappear
        // on the login screen.
        if self.state.screen != Screen::Drive {
            return;
        }
        let have_fresh = self.state.account.as_ref().is_some_and(|a| !a.stale);
        match update {
            AccountUpdate::Fresh(info) => {
                let mut new_settings = self.settings.clone();
                new_settings.account_cache = Some(AccountCache { info: info.clone() });
                if let Err(e) = crate::settings::save(&new_settings) {
                    warn!(error = %e, "cannot persist account cache");
                } else {
                    self.settings = new_settings;
                }
                self.state.account = Some(info);
            }
            AccountUpdate::Stale(info) => {
                if !have_fresh {
                    self.state.account = Some(info);
                }
            }
            AccountUpdate::None => {
                if !have_fresh {
                    self.state.account = None;
                }
            }
        }
        self.publish_current();
    }

    /// Apply a sync status update and republish. Updates from a previous
    /// loop generation are dropped.
    #[doc(hidden)]
    pub async fn apply_sync_update(&mut self, update: SyncUpdate) {
        if update.generation != self.sync_gen {
            debug!(
                generation = update.generation,
                current = self.sync_gen,
                "ignoring stale sync update"
            );
            return;
        }
        let detail = update.detail.clone();
        let cli_missing = update.cli_missing;
        // The user just paused (or the loop started paused): every update
        // the loop still sends predates its own Pause hint (a pass in
        // flight, its outcome, or apply progress). Drop them so the
        // paused icon does not flicker back to synchronizing; the loop's
        // Paused report (and everything after a Resume) still passes.
        if self.sync.user_paused && update.status != SyncStatus::Paused {
            debug!(
                status = ?update.status,
                "dropping sync update while user-paused"
            );
            return;
        }
        self.sync.status = update.status;
        self.sync.phase = update.phase;
        self.sync.last_result = update.detail;
        self.sync.settled = update.settled;
        self.sync.emptied = update.emptied;
        self.publish_current();
        if cli_missing {
            self.handle_cli_missing(detail).await;
        }
    }

    fn publish(&mut self, mut state: UiState) {
        // The avatar is a local preference owned by the settings; stamp it
        // here so every publish path (including fresh
        // `UiState { ..Default::default() }` builders such as the logout
        // reset) carries the current value and change detection sees it.
        state.profile_image_url = self.profile_image_url();
        if self.last_published.as_ref() == Some(&state) {
            self.state = state;
            return;
        }
        self.state = state.clone();
        self.last_published = Some(state.clone());
        let _ = self
            .evt_tx
            .send(Event::StateChanged(Box::new(state.clone())));
        // Mirror the publish into the file-manager status service; the
        // FM task diffs and emits DBus signals for actual changes.
        if let Some(fm) = &self.fm_tx {
            let _ = fm.send(FmSnapshot::from_ui(&state));
        }
        let wake = self.wake.lock().ok().and_then(|w| w.clone());
        if let Some(wake) = wake {
            wake();
        }
    }

    /// Publish the current [`UiState`] with the live sync state attached.
    #[doc(hidden)]
    pub fn publish_current(&mut self) {
        let mut state = self.state.clone();
        state.sync = Some(self.sync.clone());
        self.publish(state);
    }

    #[doc(hidden)]
    pub fn set_error(&mut self, message: impl Into<String>) {
        self.state.error = Some(message.into());
        self.publish_current();
    }

    /// Forward a recovery/refresh hint to the running sync loop. Clears
    /// the empty-folder confirmation flag once the hint is delivered.
    pub(crate) fn forward_hint(&mut self, hint: Hint) {
        let Some(hints) = &self.sync_hints else {
            debug!(?hint, "sync loop not running; ignoring hint");
            return;
        };
        if hints.send(hint).is_ok() && self.sync.emptied {
            self.sync.emptied = false;
            self.publish_current();
        }
    }

    /// User pause / resume from the tray menu. Persists the choice (the
    /// next loop starts paused) and forwards the hint to the running
    /// loop. The state is published optimistically so the tray flips to
    /// the paused icon immediately; `apply_sync_update` drops the loop's
    /// stale pre-pause updates until its own Paused report arrives.
    #[doc(hidden)]
    pub fn set_paused(&mut self, paused: bool) {
        if self.sync.user_paused == paused {
            return;
        }
        // Pausing only makes sense with a live loop: without one it would
        // mask the loop's real state (a setup form, or an init error).
        if self.sync.status == SyncStatus::Unconfigured || self.sync_hints.is_none() {
            debug!("no running sync loop; ignoring pause toggle");
            return;
        }
        let mut new_settings = self.settings.clone();
        new_settings.paused = paused;
        if let Err(e) = crate::settings::save(&new_settings) {
            self.set_error(format!("Cannot save settings: {e}"));
            return;
        }
        self.settings = new_settings;
        self.sync.apply_user_pause(paused);
        self.publish_current();
        if let Some(hints) = &self.sync_hints {
            let _ = hints.send(if paused { Hint::Pause } else { Hint::Resume });
        }
    }

    /// Handle one command; returns false when the actor should stop.
    #[doc(hidden)]
    pub async fn handle(&mut self, cmd: Command) -> bool {
        match cmd {
            Command::Initialize => self.initialize().await,
            Command::BeginLogin => self.begin_login().await,
            Command::CancelLogin => self.cancel_login(),
            Command::Logout => self.logout().await,
            Command::SetCliPath(path) => {
                let path_buf = crate::url::to_path_or_raw(&path);
                if let Err(message) = validate_cli_path(&path_buf) {
                    self.set_error(message);
                    return true;
                }
                let path = path_buf.display().to_string();
                let mut new_settings = self.settings.clone();
                new_settings.cli_path = Some(path);
                if let Err(e) = crate::settings::save(&new_settings) {
                    self.set_error(format!("Cannot save settings: {e}"));
                    return true;
                }
                self.settings = new_settings;
                self.initialize().await;
            }
            Command::SetProfileImage(path) => self.set_profile_image(&path),
            Command::RemoveProfileImage => self.remove_profile_image(),
            Command::SetPair { local, remote } => self.set_pair(&local, &remote).await,
            Command::OpenExclusionPicker => self.open_exclusion_picker().await,
            Command::CloseExclusionPicker => self.close_exclusion_picker(),
            Command::ExclusionPickerList { path } => self.exclusion_picker_list(&path).await,
            Command::SetExclusions { paths } => self.set_exclusions(&paths),
            Command::SyncNow => {
                if let Some(hints) = &self.sync_hints {
                    let _ = hints.send(Hint::Sync);
                } else {
                    debug!("sync loop not running; ignoring Sync now");
                }
            }
            Command::RestoreFromCloud => self.forward_hint(Hint::RestoreFromCloud),
            Command::ConfirmLocalDeletion => self.forward_hint(Hint::ConfirmLocalDeletion),
            Command::Pause => self.set_paused(true),
            Command::Resume => self.set_paused(false),
            Command::SetAutostart(enabled) => self.set_autostart(enabled),
            Command::CheckCli => self.check_cli().await,
            Command::ClearError => {
                let had_error = self.state.error.take().is_some();
                let had_profile_error = self.state.profile_error.take().is_some();
                if had_error || had_profile_error {
                    self.publish(self.state.clone());
                }
            }
            Command::RefreshAccount => self.refresh_account(),
            Command::Shutdown => {
                self.abort_login();
                self.stop_sync_loop().await;
                let _ = self.evt_tx.send(Event::ShutdownComplete);
                let wake = self.wake.lock().ok().and_then(|w| w.clone());
                if let Some(wake) = wake {
                    wake();
                }
                return false;
            }
        }
        true
    }

    /// Spawn an account dashboard fetch pass; the result arrives as
    /// [`Internal::Account`]. The task is read-only on the session: it
    /// never refreshes tokens, so it cannot interfere with the CLI. At
    /// most one pass runs at a time; rapid "Show window" clicks while a
    /// fetch is in flight are ignored.
    #[doc(hidden)]
    pub fn refresh_account(&mut self) {
        if self.account_inflight {
            return;
        }
        let Some(cli) = self.cli.clone() else {
            debug!("CLI not ready; skipping account fetch");
            return;
        };
        self.account_inflight = true;
        let cache = self.settings.account_cache.clone();
        let internal = self.internal_tx.clone();
        tokio::spawn(account::account_task(cli, cache, internal));
    }

    /// Re-run the CLI version probe while the login screen is showing
    /// (after logout or the footer's manual re-check). Sets
    /// [`UiState::cli_checking`] while the probe is in flight and updates
    /// the version/freshness fields in place. On a failed re-probe the
    /// previous values are kept: the CLI was working before, and a probe
    /// can transiently fail while the binary is being replaced.
    #[doc(hidden)]
    pub async fn check_cli(&mut self) {
        let cli = match self.cli.clone() {
            Some(cli) => cli,
            None => {
                let explicit = self
                    .settings
                    .cli_path
                    .as_ref()
                    .map(|p| crate::url::to_path_or_raw(p));
                let Some(located) = locate::locate(explicit.as_deref()) else {
                    self.publish(UiState {
                        screen: Screen::CliMissing,
                        ..Default::default()
                    });
                    return;
                };
                let cli = Arc::new(SubprocessCli::new(located.path));
                self.cli = Some(cli.clone());
                cli
            }
        };
        self.state.cli_checking = true;
        self.publish(self.state.clone());
        match cli.version().await {
            Ok(version) => {
                let surf = surface::Surface::from_cli_version(&version);
                debug!(cli = %version.cli, sdk = %version.sdk, "CLI re-check");
                self.state.cli_version = Some(version.cli);
                self.state.cli_untested = !surf.known;
                self.state.cli_tested = Some(crate::version::CLI_TESTED_VERSION.to_owned());
                self.state.cli_freshness =
                    crate::version::freshness(&surf.version, crate::version::CLI_TESTED_VERSION);
            }
            Err(e) => warn!(error = %e, "CLI re-check failed, keeping previous version info"),
        }
        self.state.cli_checking = false;
        self.publish(self.state.clone());
    }

    /// Write or remove the XDG autostart entry (start minimized at login).
    #[doc(hidden)]
    pub fn set_autostart(&mut self, enabled: bool) {
        let entry = crate::xdg::autostart_entry();
        let result = if enabled {
            let exe = std::env::current_exe()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|_| "rusty-drive".into());
            let write = || -> std::io::Result<()> {
                if let Some(dir) = entry.parent() {
                    std::fs::create_dir_all(dir)?;
                }
                std::fs::write(
                    &entry,
                    format!(
                        "[Desktop Entry]\nType=Application\nName=Proton Drive\nExec={} --minimized\nX-GNOME-Autostart-enabled=true\n",
                        quote_exec(&exe)
                    ),
                )
            };
            write()
        } else {
            match std::fs::remove_file(&entry) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(e) => Err(e),
            }
        };
        if let Err(e) = result {
            self.set_error(format!("Cannot update autostart: {e}"));
            return;
        }
        self.sync.autostart = enabled;
        self.publish_current();
    }
}

/// Friendly sentence for a core CLI error in login/probe paths. Full
/// sentences for the login/setup screens, deliberately separate from the
/// compact status-line wording of `user_facing_error` in the sync module
/// (drive screen and tray tooltip).
pub(crate) fn user_facing_core_error(e: &rusty_drive_core::Error) -> String {
    use rusty_drive_core::{CliErrorKind, Error as CoreError};
    match e {
        CoreError::Launch(_) => "The CLI client could not be started.".into(),
        CoreError::CliFailed { kind, .. } => match kind {
            CliErrorKind::Offline => "Cannot reach the network; retry when online".into(),
            CliErrorKind::NotAuthenticated => "You are not signed in.".into(),
            CliErrorKind::Keyring => "System keyring unavailable.".into(),
            CliErrorKind::Throttled => "The service is busy; retry shortly.".into(),
            CliErrorKind::Quota => "Storage quota exceeded.".into(),
            CliErrorKind::NotFound => "An item could not be found.".into(),
            CliErrorKind::Generic => "The CLI client reported an error.".into(),
        },
        CoreError::Timeout => "Cannot reach the network; retry when online".into(),
        _ => "The CLI client reported an error.".into(),
    }
}

/// Quote an executable path for a desktop entry `Exec=` line.
fn quote_exec(path: &str) -> String {
    let escaped = path
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('`', "\\`")
        .replace('$', "\\$");
    format!("\"{escaped}\"")
}
