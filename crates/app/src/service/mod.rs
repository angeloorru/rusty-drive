//! Background service actor: owns the CLI handle, settings, the login
//! state machine, and the two-way sync engine. Runs on a dedicated thread
//! with its own tokio runtime. Commands and internal updates use tokio
//! unbounded channels so the async login task is polled while the actor
//! waits; state events back to the UI stay on a crossbeam channel (the
//! QObject side only drains events during `pollEvents()`, so nothing
//! crosses threads into Qt).

use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crossbeam_channel::{Receiver, Sender, unbounded};
use rusty_drive_core::{DriveCli, NodeType, RemotePath, SubprocessCli, keyring, locate, surface};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tracing::{debug, error, info, warn};

use rusty_drive_sync::model::RelPath;
use rusty_drive_sync::state::StateDb;

use crate::settings::{AccountCache, Settings};
use crate::uistate::{Screen, SyncState, SyncStatus, UiState};

#[doc(hidden)]
pub mod account;
#[doc(hidden)]
pub mod login;
#[doc(hidden)]
pub mod sync;

use account::AccountUpdate;
use login::LoginEvent;
use sync::{Hint, SyncUpdate};

type WakeFn = Arc<dyn Fn() + Send + Sync + 'static>;

#[derive(Debug)]
pub enum Command {
    Initialize,
    BeginLogin,
    CancelLogin,
    Logout,
    SetCliPath(String),
    /// Install a picked profile image and record it in the settings.
    SetProfileImage(String),
    /// Remove the installed profile image and clear it from the settings.
    RemoveProfileImage,
    /// Configure (or reconfigure) the local <-> remote sync pair.
    SetPair {
        local: String,
        remote: String,
    },
    /// Open the selective sync picker and load the remote root listing.
    OpenExclusionPicker,
    /// Close the selective sync picker (discards nothing, saving is a
    /// separate `SetExclusions`).
    CloseExclusionPicker,
    /// Load the listing of one remote folder into the picker
    /// (`path` = "/"-joined rel path, "" = the remote root).
    ExclusionPickerList {
        path: String,
    },
    /// Replace the exclusion set (rel paths "/"-joined).
    SetExclusions {
        paths: Vec<String>,
    },
    /// Trigger a reconciliation pass immediately.
    SyncNow,
    /// Reset the sync baseline and re-download from the cloud.
    RestoreFromCloud,
    /// Confirm a local deletion (the local folder scanned empty).
    ConfirmLocalDeletion,
    /// Enable/disable starting at login (XDG autostart entry).
    SetAutostart(bool),
    /// Re-check the installed CLI version and freshness (login footer).
    CheckCli,
    /// Clear the last error shown in the UI.
    ClearError,
    /// Re-fetch the account dashboard panel (tray menu "Show window").
    RefreshAccount,
    Shutdown,
}

#[derive(Debug)]
pub enum Event {
    StateChanged(Box<UiState>),
    /// Sent right before the actor exits after `Command::Shutdown`.
    ShutdownComplete,
}

/// Internal messages routed back into the service actor from the sync
/// loop and the login task.
#[derive(Debug)]
#[doc(hidden)]
pub enum Internal {
    Sync(SyncUpdate),
    Login(LoginEvent),
    /// Result of an account dashboard fetch pass.
    Account(AccountUpdate),
    /// The sync loop thread of the given generation has exited (early
    /// init failure or shutdown); the actor drops its hints channel.
    LoopExited {
        generation: u64,
    },
}

/// Handle handed to the UI side.
#[derive(Clone)]
pub struct ServiceHandle {
    tx: UnboundedSender<Command>,
    rx: Arc<Mutex<Receiver<Event>>>,
    /// Cleared when the service actor thread exits.
    alive: Arc<AtomicBool>,
    #[doc(hidden)]
    pub wake: Arc<Mutex<Option<WakeFn>>>,
}

impl ServiceHandle {
    pub fn send(&self, cmd: Command) {
        if let Err(e) = self.tx.send(cmd) {
            warn!(command = ?e.0, "service command channel closed; command dropped");
        }
    }

    /// True when the service actor thread has exited (the event channel
    /// is closed), so callers can fail safe instead of waiting forever.
    #[doc(hidden)]
    pub fn disconnected(&self) -> bool {
        !self.alive.load(Ordering::SeqCst)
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
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel::<Command>();
    let (evt_tx, evt_rx) = unbounded::<Event>();
    let wake: Arc<Mutex<Option<WakeFn>>> = Arc::new(Mutex::new(None));
    let wake_thread = wake.clone();
    let alive = Arc::new(AtomicBool::new(true));
    let alive_thread = alive.clone();

    std::thread::Builder::new()
        .name("rd-service".into())
        .spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("service runtime");
            rt.block_on(run_loop(cmd_rx, evt_tx, wake_thread));
            alive_thread.store(false, Ordering::SeqCst);
        })
        .expect("service thread");

    ServiceHandle {
        tx: cmd_tx,
        rx: Arc::new(Mutex::new(evt_rx)),
        alive,
        wake,
    }
}

async fn run_loop(
    mut cmd_rx: UnboundedReceiver<Command>,
    evt_tx: Sender<Event>,
    wake: Arc<Mutex<Option<WakeFn>>>,
) {
    // Sync status and login progress travel on an internal channel so the
    // service applies them to its state before the next publish reaches
    // the UI.
    let (internal_tx, mut internal_rx) = tokio::sync::mpsc::unbounded_channel::<Internal>();
    let mut service = Service::new(evt_tx, internal_tx);
    service.wake = wake;
    loop {
        // Wake immediately on either channel; the async select also lets
        // the tokio-spawned login task run while the actor waits.
        tokio::select! {
            cmd = cmd_rx.recv() => {
                match cmd {
                    Some(cmd) => {
                        if !service.handle(cmd).await {
                            break;
                        }
                    }
                    None => break,
                }
            }
            msg = internal_rx.recv() => {
                match msg {
                    Some(msg) => service.apply_internal(msg).await,
                    None => break,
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

    /// The CLI binary vanished mid-session: switch to a newly located
    /// binary when one exists, otherwise show the missing-CLI screen and
    /// stop the loop.
    async fn handle_cli_missing(&mut self, detail: Option<String>) {
        let explicit = self
            .settings
            .cli_path
            .as_ref()
            .map(|p| crate::url::to_path_or_raw(p));
        match locate::locate(explicit.as_deref()) {
            None => {
                warn!("CLI unavailable; showing the missing-CLI screen");
                self.stop_sync_loop().await;
                self.cli = None;
                self.publish(UiState {
                    screen: Screen::CliMissing,
                    error: detail,
                    ..Default::default()
                });
            }
            Some(located) => {
                let current = self.cli.as_ref().map(|c| c.path().to_path_buf());
                if current.as_deref() != Some(located.path.as_path()) {
                    info!(path = %located.path.display(), "CLI moved; switching to the new path");
                    let new_cli = Arc::new(SubprocessCli::new(located.path));
                    self.cli = Some(new_cli.clone());
                    if let (Some(local), Some(remote)) = (
                        self.settings.local_root.clone(),
                        self.settings.remote_root.clone(),
                    ) {
                        self.start_sync_loop(new_cli, &local, &remote).await;
                    }
                }
            }
        }
    }

    fn on_sync_loop_exited(&mut self, generation: u64) {
        if generation != self.sync_gen {
            debug!(
                generation,
                current = self.sync_gen,
                "ignoring stale sync loop exit"
            );
            return;
        }
        debug!("sync loop exited; clearing hints channel");
        self.sync_hints = None;
        self.sync_shutdown = None;
        if let Some(thread) = self.sync_loop.take() {
            // The loop thread is on its way out; reap it off the actor
            // thread instead of blocking the actor on join.
            let _ = std::thread::Builder::new()
                .name("rd-sync-join".into())
                .spawn(move || {
                    let _ = thread.join();
                });
        }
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
                self.state.login_url = None;
                self.state.error = Some(message);
                self.publish(self.state.clone());
            }
            LoginEvent::TimedOut { .. } => {
                self.login_cancel = None;
                self.state.busy = false;
                self.state.login_url = None;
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
        let _ = self.evt_tx.send(Event::StateChanged(Box::new(state)));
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

    /// Cancel an in-flight login (if any) and invalidate its events.
    fn abort_login(&mut self) {
        if let Some(tx) = self.login_cancel.take() {
            let _ = tx.send(true);
        }
        self.login_gen = self.login_gen.wrapping_add(1);
    }

    /// Forward a recovery/refresh hint to the running sync loop. Clears
    /// the empty-folder confirmation flag once the hint is delivered.
    fn forward_hint(&mut self, hint: Hint) {
        let Some(hints) = &self.sync_hints else {
            debug!(?hint, "sync loop not running; ignoring hint");
            return;
        };
        if hints.send(hint).is_ok() && self.sync.emptied {
            self.sync.emptied = false;
            self.publish_current();
        }
    }

    // ---- selective sync (exclusions) ----

    /// The picker's remote base: the configured remote root, or the whole
    /// My Files tree while no pair is configured yet (setup screen).
    fn exclusion_picker_root(&self) -> String {
        self.settings
            .remote_root
            .clone()
            .unwrap_or_else(|| "/my-files".to_owned())
    }

    /// Open the picker and load the remote root listing.
    async fn open_exclusion_picker(&mut self) {
        let Some(cli) = self.cli.clone() else {
            self.state.exclusion_picker.error = Some("CLI client not ready".into());
            self.publish_current();
            return;
        };
        let root = self.exclusion_picker_root();
        let mut picker = crate::uistate::ExclusionPickerUi {
            open: true,
            ..Default::default()
        };
        picker.generation = picker.generation.wrapping_add(1);
        picker.busy = true;
        self.state.exclusion_picker = picker;
        self.publish_current();
        self.fill_exclusion_picker(&cli, &root, "").await;
    }

    /// Load the listing of one remote folder into the picker.
    async fn exclusion_picker_list(&mut self, path: &str) {
        let Some(cli) = self.cli.clone() else {
            self.state.exclusion_picker.error = Some("CLI client not ready".into());
            self.publish_current();
            return;
        };
        let root = self.exclusion_picker_root();
        self.fill_exclusion_picker(&cli, &root, path).await;
    }

    fn close_exclusion_picker(&mut self) {
        if self.state.exclusion_picker != Default::default() {
            self.state.exclusion_picker = Default::default();
            self.publish_current();
        }
    }

    /// List one folder (`path` = "/"-joined rel path, "" = the root) and
    /// put its file/folder rows into the picker state. Rows carry rel
    /// paths so the UI can toggle exclusions without round trips.
    async fn fill_exclusion_picker(
        &mut self,
        cli: &Arc<SubprocessCli>,
        root: &str,
        path: &str,
    ) {
        self.state.exclusion_picker.generation = self.state.exclusion_picker.generation.wrapping_add(1);
        self.state.exclusion_picker.busy = true;
        self.state.exclusion_picker.error = None;
        self.state.exclusion_picker.path = path.to_owned();
        self.state.exclusion_picker.items.clear();
        self.publish_current();

        let nodes = match listing_path(root, path) {
            Ok(rp) => match cli.list(&rp).await {
                Ok(nodes) => nodes,
                Err(e) => {
                    self.state.exclusion_picker.error = Some(user_facing_core_error(&e));
                    self.state.exclusion_picker.busy = false;
                    self.publish_current();
                    return;
                }
            },
            Err(message) => {
                self.state.exclusion_picker.error = Some(message);
                self.state.exclusion_picker.busy = false;
                self.publish_current();
                return;
            }
        };
        let mut items: Vec<crate::uistate::ExclusionItemUi> = Vec::new();
        for node in nodes {
            if !matches!(node.node_type, NodeType::File | NodeType::Folder) {
                continue;
            }
            if node.is_proton_doc() {
                continue; // cloud-native docs never sync at all
            }
            let Some(name) = node.name else {
                continue; // undecryptable: not selectable
            };
            // Same unsyncable-name rules as scan_remote: a name that
            // cannot map to one rel path component is not selectable.
            if name.is_empty()
                || name == "."
                || name == ".."
                || name.contains('/')
                || name.contains('\\')
            {
                continue;
            }
            if path.is_empty() && name == rusty_drive_sync::scan::INTERNAL_DIR {
                continue; // never offer the internal state dir
            }
            let rel = if path.is_empty() {
                name.clone()
            } else {
                format!("{path}/{name}")
            };
            items.push(crate::uistate::ExclusionItemUi {
                is_dir: node.node_type == NodeType::Folder,
                name,
                rel,
            });
        }
        items.sort_by(|a, b| (b.is_dir, &a.name).cmp(&(a.is_dir, &b.name)));
        self.state.exclusion_picker.items = items;
        self.state.exclusion_picker.busy = false;
        self.publish_current();
    }

    /// Replace the exclusion set. Validates every path, writes the pair
    /// state db, and hints the sync loop so the next pass applies it.
    fn set_exclusions(&mut self, paths: &[String]) {
        let mut set: HashSet<RelPath> = HashSet::new();
        for path in paths {
            let segments: Vec<String> = path.split('/').map(|s| s.to_owned()).collect();
            if segments.is_empty()
                || segments
                    .iter()
                    .any(|s| s.is_empty() || s == "." || s == "..")
            {
                self.state.exclusion_picker.error =
                    Some(format!("Invalid folder path: {path}"));
                self.publish_current();
                return;
            }
            set.insert(segments);
        }
        // Top-most entries only: a path under an excluded folder is
        // already covered by the folder's entry (the picker shows such
        // descendants as checked and disabled, so saving them would be
        // redundant).
        let full = set.clone();
        set.retain(|rel| !(1..rel.len()).any(|i| full.contains(&rel[..i].to_vec())));
        let (Some(local), Some(remote)) = (
            self.settings.local_root.clone(),
            self.settings.remote_root.clone(),
        ) else {
            self.state.exclusion_picker.error =
                Some("Start syncing first: exclusions apply to a configured pair".into());
            self.publish_current();
            return;
        };
        let pdir = crate::xdg::pair_dir(&local, &remote);
        let mut db = match StateDb::open(&pdir.join("state.db")) {
            Ok(db) => db,
            Err(e) => {
                self.state.exclusion_picker.error =
                    Some(format!("Cannot open sync state: {e}"));
                self.publish_current();
                return;
            }
        };
        if let Err(e) = db.set_exclusions(&set) {
            self.state.exclusion_picker.error =
                Some(format!("Cannot save exclusions: {e}"));
            self.publish_current();
            return;
        }
        self.sync.excluded = {
            let mut v: Vec<String> = set.iter().map(|r| r.join("/")).collect();
            v.sort();
            v
        };
        // Acknowledge the save: the popup closes on this even when the
        // canonical set did not change.
        self.state.exclusion_picker.save_gen =
            self.state.exclusion_picker.save_gen.wrapping_add(1);
        self.forward_hint(Hint::Sync);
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
            Command::ExclusionPickerList { path } => {
                self.exclusion_picker_list(&path).await
            }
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

    // ---- startup / login ----

    #[doc(hidden)]
    pub async fn initialize(&mut self) {
        self.abort_login();
        self.stop_sync_loop().await;
        self.sync_gen = self.sync_gen.wrapping_add(1);
        self.cli = None;
        self.sync = SyncState::default();

        let explicit = self
            .settings
            .cli_path
            .as_ref()
            .map(|p| crate::url::to_path_or_raw(p));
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
                // store (no credential-store override), and never inside
                // Flatpak (the host CLI owns the keyring).
                let cred_store = cli.env().credentials_store.clone();
                let cred_store_set = cred_store.is_some()
                    || std::env::var_os("PROTON_DRIVE_CREDENTIALS_STORE").is_some();
                if keyring_probe_needed(rusty_drive_core::locate::in_flatpak(), cred_store_set) {
                    match keyring::probe_secret_service(cred_store.as_deref()).await {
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
                        // Offline at startup: stay on login, surface a
                        // friendly error (Retry re-runs initialize).
                        warn!(error = %e, "liveness probe failed");
                        state.screen = Screen::Login;
                        state.error = Some(user_facing_core_error(&e));
                        self.publish(state);
                    }
                }
            }
            Err(e) => {
                error!(error = %e, "cannot run CLI version probe");
                self.publish(UiState {
                    screen: Screen::CliMissing,
                    error: Some(user_facing_core_error(&e)),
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
        self.state.account = None;
        self.refresh_account();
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
        self.abort_login();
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
                (None, Some(user_facing_core_error(&e)))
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

    #[doc(hidden)]
    pub fn cancel_login(&mut self) {
        self.abort_login();
        let mut state = self.state.clone();
        state.busy = false;
        state.login_url = None;
        self.publish(state);
    }

    #[doc(hidden)]
    pub async fn logout(&mut self) {
        // Stop the sync loop and any in-flight login before signing out.
        self.abort_login();
        self.stop_sync_loop().await;
        self.sync_gen = self.sync_gen.wrapping_add(1);
        self.sync = SyncState::default();
        if let Some(cli) = self.cli.clone() {
            if let Err(e) = cli.logout().await {
                warn!(error = %e, "logout");
            }
        }
        // Drop the cached account data: it belongs to the signed-out
        // account and must not leak into a different account's session.
        self.account_inflight = false;
        if self.settings.account_cache.is_some() {
            let mut new_settings = self.settings.clone();
            new_settings.account_cache = None;
            if let Err(e) = crate::settings::save(&new_settings) {
                warn!(error = %e, "cannot clear account cache on logout");
            } else {
                self.settings = new_settings;
            }
        }
        self.publish(login_reset_state(&self.state));
        // The login footer re-checks the CLI when the page is shown again:
        // the user may have replaced the binary while signed in.
        self.check_cli().await;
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

    // ---- sync engine lifecycle ----

    #[doc(hidden)]
    pub async fn set_pair(&mut self, local: &str, remote: &str) {
        self.state.pair_busy = true;
        self.state.error = None;
        self.publish_current();
        let result = self.apply_pair(local, remote).await;
        if let Err(message) = result {
            self.state.error = Some(message);
        }
        self.state.pair_busy = false;
        self.publish_current();
    }

    /// Inner of [`Self::set_pair`]: all fallible checks and mutations,
    /// returning a user-facing error message instead of publishing.
    async fn apply_pair(&mut self, local: &str, remote: &str) -> Result<(), String> {
        // The setup UI passes a plain path, but accept file:// URLs too
        // (older UI builds sent the raw folder-dialog URL). Create the
        // folder, canonicalize it once, and use the normalized values for
        // settings, pair hashing, and the sync loop.
        let local_path = crate::url::to_path_or_raw(local);
        if let Err(e) = std::fs::create_dir_all(&local_path) {
            return Err(format!("Cannot use local folder: {e}"));
        }
        let local_path = std::fs::canonicalize(&local_path)
            .or_else(|_| std::path::absolute(&local_path))
            .unwrap_or(local_path);
        let local_key = local_path.display().to_string();
        let remote_path =
            RemotePath::parse(remote).map_err(|_| format!("Invalid remote folder: {remote}"))?;
        let remote_key = remote_path.as_str().to_owned();
        let Some(cli) = self.cli.clone() else {
            return Err("CLI not ready".into());
        };
        // Syncing the whole drive root (/my-files) is allowed: the engine's
        // safety gates (no deletions on initial sync, complete-scan-gated
        // deletes, trash-only) make it safe, this is the MEGA-like mode.
        match cli.info(&remote_path).await {
            Ok(_) => {}
            // A missing folder is expected on first setup: create it.
            Err(e) if e.kind() == Some(rusty_drive_core::CliErrorKind::NotFound) => {
                let Some(parent) = remote_path.parent() else {
                    return Err("invalid remote folder".into());
                };
                let name = remote_path.file_name().unwrap_or_else(|| "Synced".into());
                if let Err(create_err) = cli.create_folder(&parent, &name).await {
                    warn!(error = %create_err, "cannot create remote folder");
                    return Err(format!(
                        "cannot create remote folder: {}",
                        user_facing_core_error(&create_err)
                    ));
                }
                debug!(path = %remote_path, "created remote sync folder");
            }
            Err(e) => {
                warn!(error = %e, "remote folder probe failed");
                return Err(format!(
                    "remote folder not reachable: {}",
                    user_facing_core_error(&e)
                ));
            }
        }

        let pair_changed = self.settings.local_root.as_deref() != Some(local_key.as_str())
            || self.settings.remote_root.as_deref() != Some(remote_key.as_str());
        self.stop_sync_loop().await;
        if pair_changed {
            // A different pair means a different tree: drop the old
            // baseline so the first pass is an initial (no-delete) sync.
            reset_pair_state(&local_key, &remote_key)?;
        }
        let mut new_settings = self.settings.clone();
        new_settings.local_root = Some(local_key.clone());
        new_settings.remote_root = Some(remote_key.clone());
        crate::settings::save(&new_settings).map_err(|e| format!("Cannot save settings: {e}"))?;
        self.settings = new_settings;
        self.state.error = None;
        self.start_sync_loop(cli, &local_key, &remote_key).await;
        Ok(())
    }

    #[doc(hidden)]
    pub async fn start_sync_loop(&mut self, cli: Arc<SubprocessCli>, local: &str, remote: &str) {
        self.stop_sync_loop().await;
        info!(local = %local, remote = %remote, "starting sync loop");
        let local_path = crate::url::to_path_or_raw(local);
        let local_key = local_path.display().to_string();
        let Ok(remote_path) = RemotePath::parse(remote) else {
            self.set_error(format!("Invalid remote folder: {remote}"));
            return;
        };
        let remote_key = remote_path.as_str().to_owned();
        self.sync_gen = self.sync_gen.wrapping_add(1);
        let generation = self.sync_gen;
        let (hint_tx, hint_rx) = tokio::sync::mpsc::unbounded_channel::<Hint>();
        // Debounced watcher hints share the manual-hint channel; the
        // initial startup hint below bypasses the debouncer.
        let watch_hint_tx = hint_tx.clone();
        let updates = self.internal_tx.clone();
        let updates_for_exit = self.internal_tx.clone();
        let excluded = pair_excluded_from_db(&local_key, &remote_key);
        let mut state = self.sync.clone();
        state.status = SyncStatus::Running;
        state.phase = None;
        state.local_root = Some(local_key);
        state.remote_root = Some(remote_key);
        state.last_result = None;
        state.settled = false;
        state.emptied = false;
        state.excluded = excluded;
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
                    generation,
                    watch_hint_tx,
                    hint_rx,
                    shutdown_rx,
                ));
                // Tell the actor the loop is gone (early init failure or
                // shutdown) so it never keeps a dead hints channel.
                let _ = updates_for_exit.send(Internal::LoopExited { generation });
            })
            .expect("sync thread");
        self.sync_loop = Some(thread);
        self.sync_hints = Some(hint_tx.clone());
        self.sync_shutdown = Some(shutdown_tx);
        // First pass runs immediately (the loop otherwise waits for the
        // timer or a watcher event).
        let _ = hint_tx.send(Hint::Sync);
        self.publish_current();
    }

    #[doc(hidden)]
    pub async fn stop_sync_loop(&mut self) {
        if let Some(shutdown) = self.sync_shutdown.take() {
            let _ = shutdown.send(true);
        }
        self.sync_hints = None;
        let thread = self.sync_loop.take();
        // Reset the displayed sync state to unconfigured while keeping the
        // autostart probe result: a stopped loop must never leave a stale
        // Running status behind.
        let autostart = self.sync.autostart;
        self.sync = SyncState {
            autostart,
            ..SyncState::default()
        };
        let Some(thread) = thread else {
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

    /// Install a picked profile image and persist its path in the settings.
    /// The image is staged first, settings are saved, and only then the
    /// previous avatar is replaced, so a save failure never leaves the
    /// settings pointing at a deleted file.
    #[doc(hidden)]
    pub fn set_profile_image(&mut self, path: &str) {
        let src = crate::url::to_path_or_raw(path);
        let staged = match crate::profile::stage(&src) {
            Ok(staged) => staged,
            Err(message) => {
                self.set_profile_error(message);
                return;
            }
        };
        let mut new_settings = self.settings.clone();
        new_settings.profile_image_ext = Some(staged.extension().to_string());
        if let Err(e) = crate::settings::save(&new_settings) {
            staged.cleanup();
            self.set_profile_error(format!("Cannot save settings: {e}"));
            return;
        }
        self.settings = new_settings;
        if let Err(message) = crate::profile::commit(&staged) {
            self.set_profile_error(message);
            return;
        }
        // The path is usually the same on every pick, so bump the
        // version to make the published state change and the UI reload
        // the image.
        self.state.profile_error = None;
        self.profile_image_version = self.profile_image_version.wrapping_add(1);
        self.publish_current();
    }

    /// Remove the installed profile image and clear it from the settings.
    /// Settings are saved before the files go, so a save failure leaves
    /// the avatar and the settings consistent.
    #[doc(hidden)]
    pub fn remove_profile_image(&mut self) {
        let mut new_settings = self.settings.clone();
        new_settings.profile_image_ext = None;
        if let Err(e) = crate::settings::save(&new_settings) {
            self.set_profile_error(format!("Cannot save settings: {e}"));
            return;
        }
        self.settings = new_settings;
        crate::profile::remove();
        // Bump so the published state changes and the UI drops the image.
        self.state.profile_error = None;
        self.profile_image_version = self.profile_image_version.wrapping_add(1);
        self.publish_current();
    }

    /// Record a profile image operation failure and republish.
    #[doc(hidden)]
    pub fn set_profile_error(&mut self, message: impl Into<String>) {
        self.state.profile_error = Some(message.into());
        self.publish_current();
    }

    /// The avatar as a ready `file://` URL with the install generation
    /// in the query, so the UI reloads the same path on every pick.
    /// Percent-encoding happens here, in one place, instead of QML
    /// string building.
    fn profile_image_url(&self) -> Option<String> {
        let ext = self.settings.profile_image_ext.as_deref()?;
        let path = crate::profile::avatar_path(ext);
        let encoded = crate::url::percent_encode_path(&path.display().to_string());
        Some(format!("file://{encoded}?v={}", self.profile_image_version))
    }
}

/// Check that `path` is a regular executable file (SetCliPath validation).
#[doc(hidden)]
pub fn validate_cli_path(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let invalid = || format!("Not an executable file: {}", path.display());
    let meta = std::fs::metadata(path).map_err(|_| invalid())?;
    if !meta.is_file() || meta.permissions().mode() & 0o111 == 0 {
        return Err(invalid());
    }
    Ok(())
}

/// Friendly sentence for a core CLI error in login/probe paths. Full
/// sentences for the login/setup screens, deliberately separate from the
/// compact status-line wording of `user_facing_error` in the sync module
/// (drive screen and tray tooltip).
fn user_facing_core_error(e: &rusty_drive_core::Error) -> String {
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

/// Clear the per-pair baseline state for a freshly switched pair.
fn reset_pair_state(local: &str, remote: &str) -> Result<(), String> {
    let pdir = crate::xdg::pair_dir(local, remote);
    std::fs::create_dir_all(&pdir).map_err(|e| format!("Cannot create state directory: {e}"))?;
    let mut db = StateDb::open(&pdir.join("state.db"))
        .map_err(|e| format!("Cannot open state database: {e}"))?;
    db.clear()
        .map_err(|e| format!("Cannot reset sync state: {e}"))?;
    // A different pair means a different tree: the old exclusion paths
    // are void. Restore-from-cloud goes through `clear()` alone, which
    // deliberately keeps exclusions.
    db.set_exclusions(&HashSet::new())
        .map_err(|e| format!("Cannot reset exclusions: {e}"))?;
    db.delete_meta(rusty_drive_sync::state::APPLIED_EXCLUSIONS_KEY)
        .map_err(|e| format!("Cannot reset exclusions: {e}"))?;
    Ok(())
}

/// The exclusion set of one pair, "/"-joined and sorted, for the UI.
/// Missing or unreadable state reads as empty here (display only; the
/// engine fails closed on its own read).
#[doc(hidden)]
pub fn pair_excluded_from_db(local: &str, remote: &str) -> Vec<String> {
    let Ok(db) = StateDb::open(&crate::xdg::pair_dir(local, remote).join("state.db")) else {
        return Vec::new();
    };
    let Ok(exclusions) = db.exclusions() else {
        return Vec::new();
    };
    let mut v: Vec<String> = exclusions.iter().map(|r| r.join("/")).collect();
    v.sort();
    v
}

/// The RemotePath the picker lists: the pair's remote root plus the
/// "/"-joined rel path.
fn listing_path(root: &str, path: &str) -> Result<RemotePath, String> {
    let mut rp = RemotePath::parse(root).map_err(|e| format!("Invalid remote folder: {e}"))?;
    if path.is_empty() {
        return Ok(rp);
    }
    for segment in path.split('/') {
        if segment.is_empty() {
            return Err(format!("Invalid folder path: {path}"));
        }
        rp = rp
            .join(segment)
            .map_err(|e| format!("Invalid folder path: {e}"))?;
    }
    Ok(rp)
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
