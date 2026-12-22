//! Background service actor: owns the CLI handle, settings, the login
//! state machine, and the two-way sync engine. Runs on a dedicated thread
//! with its own tokio runtime; the UI talks to it through crossbeam
//! channels (the QObject side only drains events during `pollEvents()`,
//! so nothing crosses threads into Qt).

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use crossbeam_channel::{Receiver, Sender, select, unbounded};
use rusty_drive_core::{DriveCli, RemotePath, SubprocessCli, keyring, locate, surface};
use tracing::{debug, error, info, warn};

use rusty_drive_sync::state::StateDb;

use crate::settings::Settings;
use crate::uistate::{Screen, SyncState, SyncStatus, UiState};

#[doc(hidden)]
pub mod login;
#[doc(hidden)]
pub mod sync;

use login::LoginEvent;
use sync::SyncUpdate;

type WakeFn = Arc<dyn Fn() + Send + Sync + 'static>;

#[derive(Debug)]
pub enum Command {
    Initialize,
    BeginLogin,
    CancelLogin,
    Logout,
    SetCliPath(String),
    /// Configure (or reconfigure) the local <-> remote sync pair.
    SetPair {
        local: String,
        remote: String,
    },
    /// Trigger a reconciliation pass immediately.
    SyncNow,
    /// Enable/disable starting at login (XDG autostart entry).
    SetAutostart(bool),
    /// Clear the last error shown in the UI.
    ClearError,
    Shutdown,
}

#[derive(Debug)]
pub enum Event {
    StateChanged(UiState),
}

/// Internal messages routed back into the service actor from the sync
/// loop and the login task.
#[derive(Debug)]
#[doc(hidden)]
pub enum Internal {
    Sync(SyncUpdate),
    Login(LoginEvent),
}

/// Handle handed to the UI side.
#[derive(Clone)]
pub struct ServiceHandle {
    tx: Sender<Command>,
    rx: Arc<Mutex<Receiver<Event>>>,
    #[doc(hidden)]
    pub wake: Arc<Mutex<Option<WakeFn>>>,
}

impl ServiceHandle {
    pub fn send(&self, cmd: Command) {
        let _ = self.tx.send(cmd);
    }

    /// Register a callback invoked after a state event is queued, used by
    /// the Qt controller to wake the UI thread instead of polling.
    pub fn set_wake(&self, wake: impl Fn() + Send + Sync + 'static) {
        *self.wake.lock().expect("wake lock poisoned") = Some(Arc::new(wake));
    }

    /// Drain all pending events (called from the UI thread).
    pub fn drain(&self) -> Vec<Event> {
        let rx = self.rx.lock().expect("event receiver poisoned");
        rx.try_iter().collect()
    }
}

pub fn spawn() -> ServiceHandle {
    let (cmd_tx, cmd_rx) = unbounded::<Command>();
    let (evt_tx, evt_rx) = unbounded::<Event>();
    let wake: Arc<Mutex<Option<WakeFn>>> = Arc::new(Mutex::new(None));
    let wake_thread = wake.clone();

    std::thread::Builder::new()
        .name("rd-service".into())
        .spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("service runtime");
            rt.block_on(run_loop(cmd_rx, evt_tx, wake_thread));
        })
        .expect("service thread");

    ServiceHandle {
        tx: cmd_tx,
        rx: Arc::new(Mutex::new(evt_rx)),
        wake,
    }
}

async fn run_loop(
    cmd_rx: Receiver<Command>,
    evt_tx: Sender<Event>,
    wake: Arc<Mutex<Option<WakeFn>>>,
) {
    // Sync status and login progress travel on an internal channel so the
    // service applies them to its state before the next publish reaches
    // the UI.
    let (internal_tx, internal_rx) = unbounded::<Internal>();
    let mut service = Service::new(evt_tx, internal_tx);
    service.wake = wake;
    loop {
        // Wake immediately on either channel: updates reach the UI the
        // moment the workers send them (no polling latency).
        select! {
            recv(cmd_rx) -> cmd => {
                match cmd {
                    Ok(cmd) => {
                        if !service.handle(cmd).await {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            recv(internal_rx) -> msg => {
                if let Ok(msg) = msg {
                    service.apply_internal(msg).await;
                }
            }
        }
    }
    debug!("service loop ended");
}

#[doc(hidden)]
pub struct Service {
    #[doc(hidden)]
    pub evt_tx: Sender<Event>,
    /// Internal channel back into the run loop for sync/login updates.
    #[doc(hidden)]
    pub internal_tx: Sender<Internal>,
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
    /// Thread handle of the running sync loop (if any).
    #[doc(hidden)]
    pub sync_loop: Option<std::thread::JoinHandle<()>>,
    /// Hints channel into the sync loop (watcher events / manual sync).
    #[doc(hidden)]
    pub sync_hints: Option<tokio::sync::mpsc::UnboundedSender<()>>,
    /// Shutdown signal for the sync loop.
    #[doc(hidden)]
    pub sync_shutdown: Option<tokio::sync::watch::Sender<bool>>,
}

impl Service {
    #[doc(hidden)]
    pub fn new(evt_tx: Sender<Event>, internal_tx: Sender<Internal>) -> Self {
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
            sync_loop: None,
            sync_hints: None,
            sync_shutdown: None,
        }
    }

    #[doc(hidden)]
    pub async fn apply_internal(&mut self, msg: Internal) {
        match msg {
            Internal::Sync(update) => self.apply_sync_update(update),
            Internal::Login(event) => self.apply_login_event(event).await,
        }
    }

    /// Apply a sync status update and republish.
    #[doc(hidden)]
    pub fn apply_sync_update(&mut self, update: SyncUpdate) {
        self.sync.status = update.status;
        self.sync.phase = update.phase;
        self.sync.last_result = update.detail;
        self.sync.settled = update.settled;
        self.publish_current();
    }

    #[doc(hidden)]
    pub async fn apply_login_event(&mut self, event: LoginEvent) {
        if event.id() != self.login_gen {
            debug!(
                id = event.id(),
                current = self.login_gen,
                "ignoring stale login event"
            );
            return;
        }
        match event {
            LoginEvent::Url { url, .. } => {
                debug!("sign-in URL available");
                self.state.login_url = Some(url);
                self.publish(self.state.clone());
            }
            LoginEvent::Failed { message, .. } => {
                self.login_cancel = None;
                self.state.busy = false;
                self.state.error = Some(message);
                self.publish(self.state.clone());
            }
            LoginEvent::TimedOut { .. } => {
                self.login_cancel = None;
                self.state.busy = false;
                self.state.error = Some("Login timed out.".into());
                self.publish(self.state.clone());
            }
            LoginEvent::Succeeded { .. } => {
                self.login_cancel = None;
                debug!("login succeeded");
                self.on_authenticated().await;
            }
        }
    }

    fn publish(&mut self, state: UiState) {
        if self.last_published.as_ref() == Some(&state) {
            self.state = state;
            return;
        }
        self.state = state.clone();
        self.last_published = Some(state.clone());
        let _ = self.evt_tx.send(Event::StateChanged(state));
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

    /// Handle one command; returns false when the actor should stop.
    #[doc(hidden)]
    pub async fn handle(&mut self, cmd: Command) -> bool {
        match cmd {
            Command::Initialize => self.initialize().await,
            Command::BeginLogin => self.begin_login().await,
            Command::CancelLogin => self.cancel_login(),
            Command::Logout => self.logout().await,
            Command::SetCliPath(path) => {
                let path = crate::url::file_url_to_path(&path)
                    .map(|p| p.display().to_string())
                    .unwrap_or(path);
                let mut new_settings = self.settings.clone();
                new_settings.cli_path = Some(path);
                if let Err(e) = crate::settings::save(&new_settings) {
                    self.set_error(format!("Cannot save settings: {e}"));
                    return true;
                }
                self.settings = new_settings;
                self.initialize().await;
            }
            Command::SetPair { local, remote } => self.set_pair(&local, &remote).await,
            Command::SyncNow => {
                if let Some(hints) = &self.sync_hints {
                    let _ = hints.send(());
                }
            }
            Command::SetAutostart(enabled) => self.set_autostart(enabled),
            Command::ClearError => {
                if self.state.error.take().is_some() {
                    self.publish(self.state.clone());
                }
            }
            Command::Shutdown => return false,
        }
        true
    }

    // ---- startup / login ----

    #[doc(hidden)]
    pub async fn initialize(&mut self) {
        self.stop_sync_loop().await;
        self.cli = None;
        self.sync = SyncState::default();

        let explicit = self
            .settings
            .cli_path
            .as_ref()
            .map(|p| crate::url::file_url_to_path(p).unwrap_or_else(|| PathBuf::from(p)));
        let Some(located) = locate::locate(explicit.as_deref()) else {
            warn!("CLI binary not found");
            self.publish(UiState {
                screen: Screen::CliMissing,
                ..Default::default()
            });
            return;
        };
        debug!(path = %located.path.display(), source = ?located.source, "CLI located");
        let cli = Arc::new(SubprocessCli::new(located.path));

        match cli.version().await {
            Ok(version) => {
                self.cli = Some(cli.clone());
                let surf = surface::Surface::from_cli_version(&version);
                debug!(cli = %version.cli, sdk = %version.sdk, "CLI version");
                let fresh =
                    crate::version::freshness(&surf.version, crate::version::CLI_TESTED_VERSION);
                let mut state = UiState {
                    cli_version: Some(version.cli),
                    cli_untested: !surf.known,
                    cli_tested: Some(crate::version::CLI_TESTED_VERSION.to_owned()),
                    cli_freshness: fresh,
                    ..Default::default()
                };
                if state.cli_untested {
                    warn!("untested CLI version, proceeding with probed surface assumptions");
                }
                match fresh {
                    Some(crate::version::CliFreshness::Outdated) => warn!(
                        installed = %surf.version,
                        tested = crate::version::CLI_TESTED_VERSION,
                        "installed CLI is older than the tested version"
                    ),
                    Some(crate::version::CliFreshness::Newer) => info!(
                        installed = %surf.version,
                        tested = crate::version::CLI_TESTED_VERSION,
                        "installed CLI is newer than the tested version"
                    ),
                    _ => {}
                }

                // Keyring probe only matters when the CLI uses the OS secret
                // store (no credential-store override in the environment),
                // and never inside Flatpak (the host CLI owns the keyring).
                if keyring_probe_needed(
                    rusty_drive_core::locate::in_flatpak(),
                    std::env::var_os("PROTON_DRIVE_CREDENTIALS_STORE").is_some(),
                ) {
                    match keyring::probe_secret_service().await {
                        keyring::KeyringStatus::Available => {}
                        keyring::KeyringStatus::Unavailable => {
                            warn!("no Secret Service provider on the session bus");
                            state.screen = Screen::KeyringHelp;
                            self.publish(state);
                            return;
                        }
                        keyring::KeyringStatus::Unknown(e) => {
                            warn!("keyring probe inconclusive: {e}");
                        }
                    }
                }

                info!("keyring probe done");
                match cli.is_authenticated().await {
                    Ok(true) => {
                        self.state = state;
                        self.on_authenticated().await;
                    }
                    Ok(false) => {
                        info!("not authenticated; showing login");
                        state.screen = Screen::Login;
                        self.publish(state);
                    }
                    Err(e) => {
                        // Offline at startup: stay on login, surface the error.
                        warn!(error = %e, "liveness probe failed");
                        state.screen = Screen::Login;
                        state.error = Some(e.to_string());
                        self.publish(state);
                    }
                }
            }
            Err(e) => {
                error!(error = %e, "cannot run CLI version probe");
                self.publish(UiState {
                    screen: Screen::CliMissing,
                    error: Some(e.to_string()),
                    ..Default::default()
                });
            }
        }
    }

    /// Post-authentication setup shared by startup and a completed login:
    /// show the drive screen, probe autostart, and start the configured
    /// sync pair if there is one.
    async fn on_authenticated(&mut self) {
        info!("authenticated; starting drive session");
        self.state.screen = Screen::Drive;
        self.state.busy = false;
        self.state.error = None;
        self.state.login_url = None;
        self.sync = SyncState::default();
        self.sync.autostart = crate::xdg::autostart_entry_exists();
        match (
            self.settings.local_root.clone(),
            self.settings.remote_root.clone(),
            self.cli.clone(),
        ) {
            (Some(local), Some(remote), Some(cli)) => {
                self.start_sync_loop(cli, &local, &remote).await;
            }
            (Some(_), Some(_), None) => {
                self.set_error("CLI not ready");
            }
            _ => {}
        }
        self.publish_current();
    }

    #[doc(hidden)]
    pub async fn begin_login(&mut self) {
        // Cancel and invalidate any previous attempt before starting a new
        // one.
        if let Some(tx) = self.login_cancel.take() {
            let _ = tx.send(true);
        }
        self.login_gen = self.login_gen.wrapping_add(1);
        let id = self.login_gen;

        if self.cli.is_none() {
            self.initialize().await;
            return;
        }

        let mut state = self.state.clone();
        state.busy = true;
        state.error = None;
        state.login_url = None;
        self.publish(state);

        let (attempt, start_err) = match self.cli.as_ref().expect("checked").login().await {
            Ok(attempt) => (Some(attempt), None),
            Err(e) => {
                error!(error = %e, "cannot start login");
                (None, Some(e.to_string()))
            }
        };

        if let Some(err) = start_err {
            let mut state = self.state.clone();
            state.busy = false;
            state.error = Some(err);
            self.publish(state);
            return;
        }

        let attempt = attempt.expect("no error implies an attempt");
        let liveness_cli = Arc::new(SubprocessCli::new(
            self.cli.as_ref().expect("cli").path().to_owned(),
        ));
        let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
        self.login_cancel = Some(cancel_tx);
        tokio::spawn(login::login_task(
            id,
            attempt,
            liveness_cli,
            self.internal_tx.clone(),
            cancel_rx,
        ));
    }

    #[doc(hidden)]
    pub fn cancel_login(&mut self) {
        if let Some(tx) = self.login_cancel.take() {
            let _ = tx.send(true);
            self.login_gen = self.login_gen.wrapping_add(1);
        }
        let mut state = self.state.clone();
        state.busy = false;
        self.publish(state);
    }

    #[doc(hidden)]
    pub async fn logout(&mut self) {
        if let Some(cli) = self.cli.clone() {
            if let Err(e) = cli.logout().await {
                warn!(error = %e, "logout");
            }
        }
        self.stop_sync_loop().await;
        self.sync = SyncState::default();
        self.publish(login_reset_state(&self.state));
    }

    // ---- sync engine lifecycle ----

    #[doc(hidden)]
    pub async fn set_pair(&mut self, local: &str, remote: &str) {
        // The setup UI passes a plain path, but accept file:// URLs too
        // (older UI builds sent the raw folder-dialog URL). Normalize once
        // and use the normalized values for settings, pair hashing, and
        // the sync loop.
        let local_path =
            crate::url::file_url_to_path(local).unwrap_or_else(|| PathBuf::from(local));
        let local_key = local_path.display().to_string();
        if let Err(e) = std::fs::create_dir_all(&local_path) {
            self.set_error(format!("Cannot use local folder: {e}"));
            return;
        }
        let Ok(remote_path) = RemotePath::parse(remote) else {
            self.set_error(format!("Invalid remote folder: {remote}"));
            return;
        };
        let remote_key = remote_path.as_str().to_owned();
        let Some(cli) = self.cli.clone() else {
            self.set_error("CLI not ready");
            return;
        };
        // Syncing the whole drive root (/my-files) is allowed: the engine's
        // safety gates (no deletions on initial sync, complete-scan-gated
        // deletes, trash-only) make it safe, this is the MEGA-like mode.
        match cli.info(&remote_path).await {
            Ok(_) => {}
            // A missing folder is expected on first setup: create it.
            Err(e) if e.kind() == Some(rusty_drive_core::CliErrorKind::NotFound) => {
                let Some(parent) = remote_path.parent() else {
                    self.set_error("invalid remote folder");
                    return;
                };
                let name = remote_path.file_name().unwrap_or_else(|| "Synced".into());
                if let Err(create_err) = cli.create_folder(&parent, &name).await {
                    self.set_error(format!("cannot create remote folder: {create_err}"));
                    return;
                }
                debug!(path = %remote_path, "created remote sync folder");
            }
            Err(e) => {
                self.set_error(format!("remote folder not reachable: {e}"));
                return;
            }
        }

        let pair_changed = self.settings.local_root.as_deref() != Some(local_key.as_str())
            || self.settings.remote_root.as_deref() != Some(remote_key.as_str());
        self.stop_sync_loop().await;
        if pair_changed {
            // A different pair means a different tree: drop the old
            // baseline so the first pass is an initial (no-delete) sync.
            if let Err(message) = reset_pair_state(&local_key, &remote_key) {
                self.set_error(message);
                return;
            }
        }
        let mut new_settings = self.settings.clone();
        new_settings.local_root = Some(local_key.clone());
        new_settings.remote_root = Some(remote_key.clone());
        if let Err(e) = crate::settings::save(&new_settings) {
            self.set_error(format!("Cannot save settings: {e}"));
            return;
        }
        self.settings = new_settings;
        self.state.error = None;
        self.start_sync_loop(cli, &local_key, &remote_key).await;
        self.publish_current();
    }

    async fn start_sync_loop(&mut self, cli: Arc<SubprocessCli>, local: &str, remote: &str) {
        self.stop_sync_loop().await;
        info!(local = %local, remote = %remote, "starting sync loop");
        let local_path =
            crate::url::file_url_to_path(local).unwrap_or_else(|| PathBuf::from(local));
        let local_key = local_path.display().to_string();
        let Ok(remote_path) = RemotePath::parse(remote) else {
            self.set_error(format!("Invalid remote folder: {remote}"));
            return;
        };
        let remote_key = remote_path.as_str().to_owned();
        let (hint_tx, hint_rx) = tokio::sync::mpsc::unbounded_channel::<()>();
        // Debounced watcher hints share the manual-hint channel; the
        // initial startup hint below bypasses the debouncer.
        let watch_hint_tx = hint_tx.clone();
        let updates = self.internal_tx.clone();
        let mut state = self.sync.clone();
        state.status = SyncStatus::Running;
        state.phase = None;
        state.local_root = Some(local_key);
        state.remote_root = Some(remote_key);
        state.last_result = None;
        self.sync = state;
        let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        // The engine owns a SQLite connection (not Send), so it runs on a
        // dedicated thread with its own single-threaded runtime instead of
        // a tokio::spawn task.
        let thread = std::thread::Builder::new()
            .name("rd-sync".into())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("sync runtime");
                rt.block_on(sync::sync_loop(
                    cli,
                    local_path,
                    remote_path,
                    updates,
                    watch_hint_tx,
                    hint_rx,
                    shutdown_rx,
                ));
            })
            .expect("sync thread");
        self.sync_loop = Some(thread);
        self.sync_hints = Some(hint_tx.clone());
        self.sync_shutdown = Some(shutdown_tx);
        // First pass runs immediately (the loop otherwise waits for the
        // timer or a watcher event).
        let _ = hint_tx.send(());
        self.publish_current();
    }

    #[doc(hidden)]
    pub async fn stop_sync_loop(&mut self) {
        if let Some(shutdown) = self.sync_shutdown.take() {
            let _ = shutdown.send(true);
        }
        self.sync_hints = None;
        let Some(thread) = self.sync_loop.take() else {
            return;
        };
        // Join on a helper thread so the actor runtime is not blocked while
        // the in-flight pass is cancelled and the sync thread exits.
        let (done_tx, done_rx) = tokio::sync::oneshot::channel();
        std::thread::spawn(move || {
            let _ = thread.join();
            let _ = done_tx.send(());
        });
        let _ = done_rx.await;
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

/// Quote an executable path for a desktop entry `Exec=` line.
fn quote_exec(path: &str) -> String {
    let escaped = path
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('`', "\\`")
        .replace('$', "\\$");
    format!("\"{escaped}\"")
}

/// Clear the per-pair baseline state for a freshly switched pair.
fn reset_pair_state(local: &str, remote: &str) -> Result<(), String> {
    let pdir = crate::xdg::pair_dir(local, remote);
    std::fs::create_dir_all(&pdir).map_err(|e| format!("Cannot create state directory: {e}"))?;
    let mut db = StateDb::open(&pdir.join("state.db"))
        .map_err(|e| format!("Cannot open state database: {e}"))?;
    db.clear()
        .map_err(|e| format!("Cannot reset sync state: {e}"))?;
    db.set_pair_uuid(&format!(
        "{remote}-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    ))
    .map_err(|e| format!("Cannot reset sync state: {e}"))?;
    Ok(())
}

/// The state published after logout: back to the login screen, keeping
/// the CLI probe fields (version, untested flag, freshness), which are
/// about the binary, not the session.
#[doc(hidden)]
pub fn login_reset_state(current: &UiState) -> UiState {
    UiState {
        screen: Screen::Login,
        cli_version: current.cli_version.clone(),
        cli_untested: current.cli_untested,
        cli_tested: current.cli_tested.clone(),
        cli_freshness: current.cli_freshness,
        ..Default::default()
    }
}

/// Whether the Secret Service keyring probe should run. Inside Flatpak
/// the host CLI owns the keyring, so probing the sandbox bus would
/// wrongly report it missing.
#[doc(hidden)]
pub fn keyring_probe_needed(in_flatpak: bool, cred_store_set: bool) -> bool {
    !in_flatpak && !cred_store_set
}
