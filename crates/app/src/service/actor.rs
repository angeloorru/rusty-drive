//! The service actor plumbing: the command/event enums, the UI-facing
//! [`ServiceHandle`], and the run loop that drives [`Service`] on a
//! dedicated thread. The behavior lives in `Service` (this module and
//! its siblings); this module only moves messages around.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crossbeam_channel::{Receiver, Sender, unbounded};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tracing::{debug, warn};

use crate::uistate::UiState;

use super::Service;
use super::account::AccountUpdate;
use super::fm;
use super::login::LoginEvent;
use super::sync::SyncUpdate;

pub type WakeFn = Arc<dyn Fn() + Send + Sync + 'static>;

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
    /// Pause sync (tray menu): the loop stops running passes and the
    /// choice is persisted in the settings.
    Pause,
    /// Resume a user-paused sync: the loop runs a pass right away.
    Resume,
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
    // File-manager overlay status service (DBus): observes published
    // snapshots on its own channel and serves the FmStatus interface.
    // Fails soft when no session bus is available.
    let (fm_tx, fm_rx) = tokio::sync::mpsc::unbounded_channel::<fm::FmSnapshot>();
    let fm_model = Arc::new(Mutex::new(fm::FmModel::default()));
    tokio::spawn(fm::run(fm_model, fm_rx));
    service.fm_tx = Some(fm_tx);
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
