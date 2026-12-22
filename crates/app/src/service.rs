//! Background service actor: owns the CLI handle, settings, the login
//! state machine, and the two-way sync engine. Runs on a dedicated thread
//! with its own tokio runtime; the UI talks to it through crossbeam
//! channels (the QObject side only drains events during `pollEvents()`,
//! so nothing crosses threads into Qt).

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender, select, unbounded};
use notify::Watcher;
use proton_drive_core::{DriveCli, RemotePath, SubprocessCli, keyring, locate, surface};
use tokio::sync::mpsc;
use tracing::{debug, error, info, warn};

use proton_drive_sync::engine::{Engine, Outcome};
use proton_drive_sync::model::ConflictPolicy;
use proton_drive_sync::state::StateDb;

use crate::settings::Settings;
use crate::uistate::{Screen, SyncState, UiState};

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
    Shutdown,
}

#[derive(Debug)]
pub enum Event {
    StateChanged(UiState),
}

/// Status update from the sync loop.
#[derive(Debug, Clone)]
pub struct SyncUpdate {
    pub status: String,
    pub detail: Option<String>,
    /// True when the state is verified settled ("up to date"): the tray
    /// may show the synchronized icon even while the tooltip still
    /// reports what was just applied.
    pub settled: bool,
}

/// Handle handed to the UI side.
#[derive(Clone)]
pub struct ServiceHandle {
    tx: Sender<Command>,
    rx: Arc<Mutex<Receiver<Event>>>,
}

impl ServiceHandle {
    pub fn send(&self, cmd: Command) {
        let _ = self.tx.send(cmd);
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

    std::thread::Builder::new()
        .name("pdw-service".into())
        .spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("service runtime");
            rt.block_on(run_loop(cmd_rx, evt_tx));
        })
        .expect("service thread");

    ServiceHandle {
        tx: cmd_tx,
        rx: Arc::new(Mutex::new(evt_rx)),
    }
}

async fn run_loop(cmd_rx: Receiver<Command>, evt_tx: Sender<Event>) {
    // Sync status updates travel on an internal channel so the service can
    // apply them to its state before the next publish reaches the UI.
    let (sync_tx, sync_rx) = unbounded::<SyncUpdate>();
    let mut service = Service::new(evt_tx.clone(), sync_tx);
    loop {
        // Wake immediately on either channel: sync status updates reach
        // the UI the moment the sync loop sends them (no polling latency).
        select! {
            recv(cmd_rx) -> cmd => {
                match cmd {
                    Ok(Command::Shutdown) => break,
                    Ok(cmd) => service.handle(cmd).await,
                    Err(_) => break,
                }
            }
            recv(sync_rx) -> update => {
                if let Ok(update) = update {
                    service.apply_sync_update(update);
                }
            }
        }
    }
    debug!("service loop ended");
}

struct Service {
    evt_tx: Sender<Event>,
    settings: Settings,
    cli: Option<Arc<SubprocessCli>>,
    /// Live login attempt (cancelable), if one is running.
    login_attempt: Arc<tokio::sync::Mutex<Option<proton_drive_core::login::LoginAttempt>>>,
    state: UiState,
    sync: SyncState,
    /// Thread handle of the running sync loop (if any).
    sync_loop: Option<std::thread::JoinHandle<()>>,
    /// Hints channel into the sync loop (watcher events / manual sync).
    sync_hints: Option<mpsc::UnboundedSender<()>>,
    /// Shutdown signal for the sync loop.
    sync_shutdown: Option<tokio::sync::watch::Sender<bool>>,
    /// Internal channel back into the run loop for sync status updates.
    sync_updates: Sender<SyncUpdate>,
}

impl Service {
    fn new(evt_tx: Sender<Event>, sync_updates: Sender<SyncUpdate>) -> Self {
        Self {
            evt_tx,
            sync_updates,
            settings: crate::settings::load(),
            cli: None,
            login_attempt: Arc::new(tokio::sync::Mutex::new(None)),
            state: UiState::default(),
            sync: SyncState::default(),
            sync_loop: None,
            sync_hints: None,
            sync_shutdown: None,
        }
    }

    /// Apply a sync status update and republish.
    fn apply_sync_update(&mut self, update: SyncUpdate) {
        self.sync.status = update.status;
        self.sync.last_result = update.detail;
        self.sync.settled = update.settled;
        self.publish_current();
    }

    fn publish(&mut self, state: UiState) {
        self.state = state.clone();
        let _ = self.evt_tx.send(Event::StateChanged(state));
    }

    /// Publish the current [`UiState`] with the live sync state attached.
    fn publish_current(&mut self) {
        let mut state = self.state.clone();
        state.sync = Some(self.sync.clone());
        self.publish(state);
    }

    fn set_error(&mut self, message: impl Into<String>) {
        self.state.error = Some(message.into());
        self.publish_current();
    }

    async fn handle(&mut self, cmd: Command) {
        match cmd {
            Command::Initialize => self.initialize().await,
            Command::BeginLogin => self.begin_login().await,
            Command::CancelLogin => self.cancel_login().await,
            Command::Logout => self.logout().await,
            Command::SetCliPath(path) => {
                self.settings.cli_path = Some(path);
                if let Err(e) = crate::settings::save(&self.settings) {
                    error!(error = %e, "saving settings");
                }
                self.initialize().await;
            }
            Command::SetPair { local, remote } => self.set_pair(&local, &remote).await,
            Command::SyncNow => {
                if let Some(hints) = &self.sync_hints {
                    let _ = hints.send(());
                }
            }
            Command::SetAutostart(enabled) => self.set_autostart(enabled),
            Command::Shutdown => {}
        }
    }

    // ---- startup / login ----

    async fn initialize(&mut self) {
        let explicit = self
            .settings
            .cli_path
            .as_ref()
            .map(std::path::PathBuf::from);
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
        self.cli = Some(cli.clone());

        match cli.version().await {
            Ok(version) => {
                let surf = surface::Surface::from_cli_version(&version);
                debug!(cli = %version.cli, sdk = %version.sdk, "CLI version");
                let mut state = UiState {
                    cli_version: Some(version.cli),
                    cli_untested: !surf.known,
                    ..Default::default()
                };
                if state.cli_untested {
                    warn!("untested CLI version, proceeding with probed surface assumptions");
                }

                // Keyring probe only matters when the CLI uses the OS secret
                // store (no credential-store override in the environment).
                if std::env::var_os("PROTON_DRIVE_CREDENTIALS_STORE").is_none() {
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
                        info!("authenticated; starting drive session");
                        state.screen = Screen::Drive;
                        self.sync.autostart = autostart_entry_exists();
                        if let (Some(local), Some(remote)) = (
                            self.settings.local_root.clone(),
                            self.settings.remote_root.clone(),
                        ) {
                            self.start_sync_loop(cli.clone(), &local, &remote);
                        } else {
                            self.sync.status = "unconfigured".into();
                            self.sync.local_root = None;
                            self.sync.remote_root = None;
                        }
                        state.sync = Some(self.sync.clone());
                        self.publish(state);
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

    async fn begin_login(&mut self) {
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
        let attempt_ref = self.login_attempt.clone();
        *attempt_ref.lock().await = Some(attempt);
        let evt_tx = self.evt_tx.clone();
        let liveness_cli = Arc::new(SubprocessCli::new(
            self.cli.as_ref().expect("cli").path().to_owned(),
        ));
        let state_now = self.state.clone();
        tokio::spawn(login_task(attempt_ref, liveness_cli, evt_tx, state_now));
    }

    async fn cancel_login(&mut self) {
        {
            let mut guard = self.login_attempt.lock().await;
            if let Some(attempt) = guard.as_mut() {
                attempt.cancel();
            }
            *guard = None;
        }
        let mut state = self.state.clone();
        state.busy = false;
        self.publish(state);
    }

    async fn logout(&mut self) {
        if let Some(cli) = self.cli.clone() {
            if let Err(e) = cli.logout().await {
                warn!(error = %e, "logout");
            }
        }
        self.stop_sync_loop();
        self.sync = SyncState::default();
        self.publish(UiState {
            screen: Screen::Login,
            cli_version: self.state.cli_version.clone(),
            cli_untested: self.state.cli_untested,
            ..Default::default()
        });
    }

    // ---- sync engine lifecycle ----

    async fn set_pair(&mut self, local: &str, remote: &str) {
        // The setup UI passes a plain path, but accept file:// URLs too
        // (older UI builds sent the raw folder-dialog URL).
        let local_path = match file_url_to_path(local) {
            Some(path) => path,
            None => PathBuf::from(local),
        };
        if let Err(e) = std::fs::create_dir_all(&local_path) {
            self.set_error(format!("cannot use local folder: {e}"));
            return;
        }
        let Ok(remote_path) = RemotePath::parse(remote) else {
            self.set_error(format!("invalid remote folder: {remote}"));
            return;
        };
        let Some(cli) = self.cli.clone() else {
            return;
        };
        // Syncing the whole drive root (/my-files) is allowed: the engine's
        // safety gates (no deletions on initial sync, complete-scan-gated
        // deletes, trash-only) make it safe, this is the MEGA-like mode.
        match cli.info(&remote_path).await {
            Ok(_) => {}
            // A missing folder is expected on first setup: create it.
            Err(e) if e.kind() == Some(proton_drive_core::CliErrorKind::NotFound) => {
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

        let pair_changed = self.settings.local_root.as_deref() != Some(local)
            || self.settings.remote_root.as_deref() != Some(remote);
        self.settings.local_root = Some(local.to_owned());
        self.settings.remote_root = Some(remote.to_owned());
        if let Err(e) = crate::settings::save(&self.settings) {
            error!(error = %e, "saving settings");
        }
        self.stop_sync_loop();
        if pair_changed {
            // A different pair means a different tree: drop the old
            // baseline so the first pass is an initial (no-delete) sync.
            let pdir = pair_dir(local, remote);
            let _ = std::fs::create_dir_all(&pdir);
            if let Ok(mut db) = StateDb::open(&pdir.join("state.db")) {
                let _ = db.clear();
                let _ = db.set_pair_uuid(&format!(
                    "{}-{}",
                    remote,
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_secs())
                        .unwrap_or(0)
                ));
            }
        }
        self.state.error = None;
        self.start_sync_loop(cli, local, remote);
        self.publish_current();
    }

    fn start_sync_loop(&mut self, cli: Arc<SubprocessCli>, local: &str, remote: &str) {
        info!(local = %local, remote = %remote, "starting sync loop");
        let local_path = PathBuf::from(local);
        let Ok(remote_path) = RemotePath::parse(remote) else {
            return;
        };
        let (hint_tx, hint_rx) = mpsc::unbounded_channel::<()>();
        // Debounced watcher hints share the manual-hint channel; the
        // initial startup hint below bypasses the debouncer.
        let watch_hint_tx = hint_tx.clone();
        let updates = self.sync_updates.clone();
        let mut state = self.sync.clone();
        state.status = "running".into();
        state.local_root = Some(local.to_owned());
        state.remote_root = Some(remote.to_owned());
        state.last_result = None;
        self.sync = state;
        let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        // The engine owns a SQLite connection (not Send), so it runs on a
        // dedicated thread with its own single-threaded runtime instead of
        // a tokio::spawn task.
        let thread = std::thread::Builder::new()
            .name("pdw-sync".into())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("sync runtime");
                rt.block_on(sync_loop(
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

    fn stop_sync_loop(&mut self) {
        if let Some(shutdown) = self.sync_shutdown.take() {
            let _ = shutdown.send(true);
        }
        if let Some(thread) = self.sync_loop.take() {
            let _ = thread.join();
        }
        self.sync_hints = None;
    }

    /// Write or remove the XDG autostart entry (start minimized at login).
    fn set_autostart(&mut self, enabled: bool) {
        self.sync.autostart = enabled;
        let dir = std::env::var_os("XDG_CONFIG_HOME")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| {
                std::path::PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
                    .join(".config")
            })
            .join("autostart");
        let entry = dir.join("proton-drive-gui.desktop");
        if enabled {
            let exe = std::env::current_exe()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|_| "proton-drive-gui".into());
            let _ = std::fs::create_dir_all(&dir);
            let _ = std::fs::write(
                &entry,
                format!(
                    "[Desktop Entry]\nType=Application\nName=Proton Drive\nExec={exe} --minimized\nX-GNOME-Autostart-enabled=true\n"
                ),
            );
        } else {
            let _ = std::fs::remove_file(&entry);
        }
        self.publish_current();
    }
}

/// XDG state directory for the app (~/.local/state/proton-drive-gui).
fn state_dir() -> PathBuf {
    std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/state")
        })
        .join("proton-drive-gui")
}

/// Per-pair state directory, keyed by a stable hash of the pair so that
/// changing either side of the pair never reuses another pair's baseline.
fn pair_dir(local: &str, remote: &str) -> PathBuf {
    let mut hash: u64 = 0xcbf29ce484222325; // FNV-1a
    for b in format!("{local}\0{remote}").bytes() {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    state_dir().join("pairs").join(format!("{hash:016x}"))
}

/// Does the XDG autostart entry exist?
fn autostart_entry_exists() -> bool {
    let dir = std::env::var_os("XDG_CONFIG_HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::path::PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config")
        })
        .join("autostart");
    dir.join("proton-drive-gui.desktop").exists()
}

/// Adaptive polling delays.
const ACTIVE_INTERVAL: Duration = Duration::from_secs(30);
/// Settled poll: the only way to detect remote-side changes (no push API).
/// 2 s keeps remote propagation near-realtime; the cost is one remote
/// listing (CLI spawn) every 2 s, Proton may throttle if this ever trips
/// rate limits, which the scan's throttle backoff already handles.
const IDLE_INTERVAL: Duration = Duration::from_secs(2);
/// After an applied pass: wait briefly for the debounced watcher echo of
/// writes (1 s quiet period), then run one confirm pass that
/// flips the tray back to "synchronized" as soon as the state settles.
const SETTLE_INTERVAL: Duration = Duration::from_secs(2);
/// Offline retries: frequent enough to recover promptly, gentle enough
/// not to hammer an unreachable network.
const OFFLINE_INTERVAL: Duration = Duration::from_secs(60);

/// Status update sent when a pass starts. A pass triggered by a local
/// change (watcher hint or manual "Sync now") shows the synchronizing icon
/// immediately; a timer-driven poll scan stays invisible until it actually
/// applies something.
fn pass_start_update(hint_wake: bool) -> SyncUpdate {
    SyncUpdate {
        status: "syncing".into(),
        detail: Some(if hint_wake {
            crate::uistate::SYNCING_DETAIL.into()
        } else {
            crate::uistate::SCANNING_DETAIL.into()
        }),
        settled: false,
    }
}

/// Next polling delay + status update for one finished pass. Offline-class
/// failures (engine `Outcome::Offline`, or an offline error from the apply
/// phase) report status "offline" instead of "error".
fn pass_outcome(result: proton_drive_sync::Result<Outcome>) -> (Duration, SyncUpdate) {
    match result {
        // The scan finished partially: cannot claim up to date, warn and
        // retry soon.
        Ok(Outcome::Idle {
            incomplete: true, ..
        }) => (
            ACTIVE_INTERVAL,
            SyncUpdate {
                status: "warning".into(),
                detail: Some("last remote scan incomplete, retrying".into()),
                settled: false,
            },
        ),
        // A potential remote deletion was just detected: re-scan shortly
        // so the confirmation completes quickly instead of waiting out
        // the full idle interval.
        Ok(Outcome::Idle {
            confirm_soon,
            incomplete: false,
        }) => (
            if confirm_soon {
                SETTLE_INTERVAL
            } else {
                IDLE_INTERVAL
            },
            SyncUpdate {
                status: "running".into(),
                detail: Some(crate::uistate::UP_TO_DATE_DETAIL.into()),
                settled: true,
            },
        ),
        // A batch of remote-only ops (uploads, remote trashes) that
        // verified settles the state: no confirm pass, the tray flips
        // straight back to synchronized. Batches that touched the local
        // tree emit watcher echoes, so a confirm pass still runs.
        Ok(Outcome::Applied {
            ops,
            settled: true,
            local_writes: false,
        }) => (
            IDLE_INTERVAL,
            SyncUpdate {
                status: "running".into(),
                detail: Some(format!("applied {ops} operations")),
                settled: true,
            },
        ),
        Ok(Outcome::Applied {
            ops,
            settled: _,
            local_writes: _,
        }) => (
            SETTLE_INTERVAL,
            SyncUpdate {
                status: "running".into(),
                detail: Some(format!("applied {ops} operations")),
                settled: false,
            },
        ),
        Ok(Outcome::Offline) => (
            OFFLINE_INTERVAL,
            SyncUpdate {
                status: "offline".into(),
                detail: Some("offline, will retry automatically".into()),
                settled: false,
            },
        ),
        Err(e) if e.is_offline() => (
            OFFLINE_INTERVAL,
            SyncUpdate {
                status: "offline".into(),
                detail: Some(e.to_string()),
                settled: false,
            },
        ),
        Err(e) => (
            ACTIVE_INTERVAL,
            SyncUpdate {
                status: "error".into(),
                detail: Some(e.to_string()),
                settled: false,
            },
        ),
    }
}

/// The sync loop: reconciliation passes on an adaptive timer, on watcher
/// hints (local file events), and on manual "Sync now" requests. One pass
/// at a time; failures are reported and retried on the next tick.
async fn sync_loop(
    cli: Arc<SubprocessCli>,
    local_root: PathBuf,
    remote_root: RemotePath,
    updates: Sender<SyncUpdate>,
    watch_hint_tx: mpsc::UnboundedSender<()>,
    mut hints: mpsc::UnboundedReceiver<()>,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
) {
    let policy = ConflictPolicy::KeepBoth;
    // State lives outside the synced folder (XDG state dir). Migrate any
    // legacy baseline from inside the sync root once.
    let pdir = pair_dir(&local_root.display().to_string(), remote_root.as_str());
    if let Err(e) = std::fs::create_dir_all(&pdir) {
        let _ = updates.send(SyncUpdate {
            status: "error".into(),
            detail: Some(format!("cannot create state dir: {e}")),
            settled: false,
        });
        return;
    }
    let new_db = pdir.join("state.db");
    let legacy = local_root.join(".pdw-tmp").join("state.db");
    if legacy.exists() && !new_db.exists() {
        let _ = std::fs::rename(&legacy, &new_db);
    }
    // Legacy staging leftovers are incomplete downloads from interrupted
    // passes, safe to drop (the engine simply re-downloads them).
    let legacy_dir = local_root.join(".pdw-tmp");
    for sub in ["staging", "quarantine"] {
        let _ = std::fs::remove_dir_all(legacy_dir.join(sub));
    }
    let _ = std::fs::remove_dir(&legacy_dir); // only when now empty
    info!("sync: opening state db at {}", new_db.display());
    let db = match StateDb::open(&new_db) {
        Ok(db) => db,
        Err(e) => {
            let _ = updates.send(SyncUpdate {
                status: "error".into(),
                detail: Some(format!("cannot open state db: {e}")),
                settled: false,
            });
            return;
        }
    };
    let staging = pdir.join("staging");
    let quarantine = pdir.join("quarantine");
    let mut engine = Engine::new(
        cli,
        local_root.clone(),
        remote_root,
        db,
        policy,
        staging,
        quarantine,
    );
    info!("sync: engine created");

    // Progress reports: the engine sends applied-op counts mid-pass; a
    // plain thread forwards them to the UI as status updates.
    let (prog_tx, prog_rx) = crossbeam_channel::unbounded::<usize>();
    engine.set_progress(prog_tx);
    let updates2 = updates.clone();
    let _progress_task = std::thread::spawn(move || {
        while let Ok(n) = prog_rx.recv() {
            let _ = updates2.send(SyncUpdate {
                status: "syncing".into(),
                detail: Some(format!("applying… {n} operations so far")),
                settled: false,
            });
        }
    });

    // Local watcher: any relevant filesystem event in the sync root is a
    // hint for a pass. Events are filtered (read-side access from own
    // scans must not re-trigger passes) and debounced: a burst of events
    // (e.g. copying a folder) yields one hint ~1 s after the last event.
    // Hints share the manual-hint channel, and the thread exits when the
    // sync loop drops its receiver.
    let watch_path = local_root.clone();
    let watch_hints = watch_hint_tx;
    let _watcher = std::thread::spawn(move || {
        let (ev_tx, ev_rx) = crossbeam_channel::unbounded::<()>();
        let mut watcher: notify::RecommendedWatcher =
            match notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
                if let Ok(event) = res {
                    if crate::watch::is_relevant_event(&event) {
                        let _ = ev_tx.send(());
                    }
                }
            }) {
                Ok(w) => w,
                Err(e) => {
                    warn!(error = %e, "cannot watch local folder");
                    return;
                }
            };
        if let Err(e) = watcher.watch(&watch_path, notify::RecursiveMode::Recursive) {
            warn!(error = %e, "cannot watch local folder");
        }
        let mut debouncer = crate::watch::Debouncer::new(crate::watch::QUIET_PERIOD);
        loop {
            match debouncer.wait(&ev_rx) {
                crate::watch::Wake::Idle => {
                    if watch_hints.is_closed() {
                        break;
                    }
                }
                crate::watch::Wake::Emit => {
                    if watch_hints.send(()).is_err() {
                        break;
                    }
                }
                crate::watch::Wake::Closed => break,
            }
        }
        // Dropping `watcher` removes the watches.
    });

    // Adaptive polling: passes that found work keep a short interval
    // (more work is likely); clean idle passes stretch to 5 minutes.
    // Watcher hints (debounced) and manual "Sync now" trigger instant
    // passes; offline failures retry on their own cadence.
    let mut next_delay = ACTIVE_INTERVAL;
    // Set by whichever select arm fires (the shutdown arm continues).
    let mut hint_wake;

    loop {
        tokio::select! {
            _ = tokio::time::sleep(next_delay) => {
                hint_wake = false;
            }
            _ = hints.recv() => {
                hint_wake = true;
            }
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    break;
                }
                continue;
            }
        }
        // Coalesce hints queued while the last pass ran (manual clicks, or
        // a debounced watcher hint for the engine's own writes): whatever
        // caused them is already on disk before the scan below starts.
        while hints.try_recv().is_ok() {}
        info!("sync: pass starting");
        let _ = updates.send(pass_start_update(hint_wake));
        let pass_start = std::time::Instant::now();
        let result = engine.reconcile_once().await;
        debug!(
            secs = pass_start.elapsed().as_secs_f64(),
            "sync: pass duration"
        );
        if let Err(e) = &result {
            if e.is_offline() {
                info!(error = %e, "sync: offline");
            } else {
                warn!(error = %e, "sync pass failed");
            }
        }
        let (delay, update) = pass_outcome(result);
        next_delay = delay;
        let _ = updates.send(update);
    }
    debug!("sync loop ended");
}

/// Watches a running `auth login`: streams the sign-in URL, then polls the
/// liveness probe until authenticated (or the child exits unsuccessfully).
async fn login_task(
    attempt: Arc<tokio::sync::Mutex<Option<proton_drive_core::login::LoginAttempt>>>,
    liveness_cli: Arc<SubprocessCli>,
    evt_tx: Sender<Event>,
    base_state: UiState,
) {
    let url = {
        let mut guard = attempt.lock().await;
        match guard.as_mut() {
            Some(a) => match a.wait_for_sign_in_url().await {
                Ok(url) => url,
                Err(e) => {
                    error!(error = %e, "reading login output");
                    None
                }
            },
            None => None,
        }
    };

    if let Some(url) = &url {
        debug!("sign-in URL available");
        let mut state = base_state.clone();
        state.login_url = Some(url.clone());
        let _ = evt_tx.send(Event::StateChanged(state));
    }

    // Poll liveness every 2 s. Also watch the child exit.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(300);
    loop {
        tokio::time::sleep(Duration::from_secs(2)).await;

        let child_alive = {
            let mut guard = attempt.lock().await;
            match guard.as_mut() {
                Some(a) => a.is_running(),
                None => false,
            }
        };
        if !child_alive {
            let exit = {
                let mut guard = attempt.lock().await;
                match guard.take() {
                    Some(a) => Some(a.wait_exit().await),
                    None => None,
                }
            };
            match exit {
                Some(Ok(exit)) => {
                    if exit.success {
                        login_succeeded(&evt_tx, base_state).await;
                    } else {
                        let mut state = base_state.clone();
                        state.busy = false;
                        state.error = Some(match exit.kind {
                            proton_drive_core::CliErrorKind::Keyring => {
                                "Login failed: no usable keyring. See help.".into()
                            }
                            other => format!("Login failed ({other}): {}", exit.stderr_tail),
                        });
                        let _ = evt_tx.send(Event::StateChanged(state));
                    }
                }
                Some(Err(e)) => {
                    let mut state = base_state.clone();
                    state.busy = false;
                    state.error = Some(e.to_string());
                    let _ = evt_tx.send(Event::StateChanged(state));
                }
                None => login_succeeded(&evt_tx, base_state).await,
            }
            return;
        }

        match liveness_cli.is_authenticated().await {
            Ok(true) => {
                tokio::time::sleep(Duration::from_secs(3)).await;
                let mut guard = attempt.lock().await;
                if let Some(a) = guard.as_mut() {
                    if a.is_running() {
                        a.cancel();
                    }
                }
                *guard = None;
                login_succeeded(&evt_tx, base_state).await;
                return;
            }
            Ok(false) => {}
            Err(e) => {
                debug!(error = %e, "liveness probe during login");
            }
        }

        if tokio::time::Instant::now() > deadline {
            let mut guard = attempt.lock().await;
            if let Some(a) = guard.as_mut() {
                a.cancel();
            }
            *guard = None;
            let mut state = base_state.clone();
            state.busy = false;
            state.error = Some("Login timed out.".into());
            let _ = evt_tx.send(Event::StateChanged(state));
            return;
        }
    }
}

async fn login_succeeded(evt_tx: &Sender<Event>, base_state: UiState) {
    debug!("login succeeded");
    let mut state = base_state;
    state.screen = Screen::Drive;
    state.busy = false;
    state.error = None;
    state.login_url = None;
    let _ = evt_tx.send(Event::StateChanged(state));
}

/// Convert a `file://` URL to a local path.
fn file_url_to_path(url: &str) -> Option<PathBuf> {
    let rest = url.strip_prefix("file://")?;
    Some(PathBuf::from(percent_decode(rest)))
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push(hi * 16 + lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_url_decodes_percent_escapes() {
        assert_eq!(
            file_url_to_path("file:///home/ao/a%20b.txt").unwrap(),
            PathBuf::from("/home/ao/a b.txt")
        );
        assert_eq!(
            file_url_to_path("file:///tmp/%C3%A9.png").unwrap(),
            PathBuf::from("/tmp/é.png")
        );
        assert!(file_url_to_path("https://example.com/x").is_none());
    }

    #[test]
    fn percent_decode_keeps_plain_text() {
        assert_eq!(percent_decode("no escapes"), "no escapes");
        assert_eq!(percent_decode("100%"), "100%");
    }

    #[test]
    fn pass_outcome_maps_offline_and_error() {
        let offline_err = proton_drive_sync::Error::Core(proton_drive_core::Error::CliFailed {
            code: Some(1),
            kind: proton_drive_core::CliErrorKind::Offline,
            stderr: "getaddrinfo ENOTFOUND api.proton.me".into(),
        });
        let (delay, update) = pass_outcome(Err(offline_err));
        assert_eq!(update.status, "offline");
        assert_eq!(delay, OFFLINE_INTERVAL);

        let (delay, update) = pass_outcome(Ok(Outcome::Offline));
        assert_eq!(update.status, "offline");
        assert_eq!(delay, OFFLINE_INTERVAL);

        // A blackholed network hangs until the command timeout: offline too.
        let (_, update) = pass_outcome(Err(proton_drive_sync::Error::Core(
            proton_drive_core::Error::Timeout,
        )));
        assert_eq!(update.status, "offline");

        let (delay, update) = pass_outcome(Err(proton_drive_sync::Error::Other("boom".into())));
        assert_eq!(update.status, "error");
        assert_eq!(delay, ACTIVE_INTERVAL);

        let (delay, update) = pass_outcome(Ok(Outcome::Idle {
            confirm_soon: false,
            incomplete: false,
        }));
        assert_eq!(update.status, "running");
        assert_eq!(
            update.detail.as_deref(),
            Some(crate::uistate::UP_TO_DATE_DETAIL)
        );
        assert!(update.settled);
        assert_eq!(delay, IDLE_INTERVAL);

        // A potential remote deletion asks for a quick re-scan.
        let (delay, update) = pass_outcome(Ok(Outcome::Idle {
            confirm_soon: true,
            incomplete: false,
        }));
        assert_eq!(update.status, "running");
        assert_eq!(delay, SETTLE_INTERVAL, "confirmation scans run quickly");

        // An incomplete scan warns instead of claiming up to date.
        let (delay, update) = pass_outcome(Ok(Outcome::Idle {
            confirm_soon: false,
            incomplete: true,
        }));
        assert_eq!(update.status, "warning");
        assert!(!update.settled);
        assert_eq!(delay, ACTIVE_INTERVAL, "incomplete scans retry soon");

        // Remote-only settled batch: no confirm pass, tray settles now.
        let (delay, update) = pass_outcome(Ok(Outcome::Applied {
            ops: 2,
            settled: true,
            local_writes: false,
        }));
        assert_eq!(update.status, "running");
        assert_eq!(update.detail.as_deref(), Some("applied 2 operations"));
        assert!(update.settled, "verified batch reports settled");
        assert_eq!(delay, IDLE_INTERVAL, "no confirm pass needed");

        // Local-write batch (even settled): confirm pass still runs.
        let (delay, update) = pass_outcome(Ok(Outcome::Applied {
            ops: 2,
            settled: true,
            local_writes: true,
        }));
        assert!(!update.settled);
        assert_eq!(delay, SETTLE_INTERVAL);

        // Unverified batch: retry soon.
        let (delay, update) = pass_outcome(Ok(Outcome::Applied {
            ops: 2,
            settled: false,
            local_writes: false,
        }));
        assert!(!update.settled);
        assert_eq!(delay, SETTLE_INTERVAL);
    }

    #[test]
    fn pass_start_update_distinguishes_hint_wakes() {
        let update = pass_start_update(true);
        assert_eq!(update.status, "syncing");
        assert_eq!(
            update.detail.as_deref(),
            Some(crate::uistate::SYNCING_DETAIL),
            "a local change shows the synchronizing icon right away"
        );

        let update = pass_start_update(false);
        assert_eq!(update.status, "syncing");
        assert_eq!(
            update.detail.as_deref(),
            Some(crate::uistate::SCANNING_DETAIL),
            "a poll scan stays invisible until it applies something"
        );
    }
}
