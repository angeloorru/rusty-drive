//! Pure Rust tray indicator: a StatusNotifierItem over DBus (ksni),
//! replacing the former C++ QSystemTrayIcon bridge.
//!
//! The DBus service runs on its own thread inside ksni's blocking API;
//! the Qt main thread pushes updates through [`TrayHandle`]. Menu and
//! activation callbacks push [`TrayEvent`] codes into a crossbeam
//! channel, drained on the Qt main thread by `poll_events`, exactly like
//! the old C++ callback plumbing.

pub mod icons;
pub mod notify;
pub mod portal;

use std::sync::OnceLock;
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender, unbounded};
use ksni::blocking::TrayMethods;
use ksni::menu::StandardItem;
use ksni::{Icon, MenuItem, ToolTip};
use tracing::warn;

use crate::uistate::{TrayStatus, UiState};

/// Tray events from menu clicks and activation, drained on the Qt main
/// thread by `poll_events` (same plumbing as the old C++ callbacks).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayEvent {
    Activated,
    SyncNow,
    OpenFolder,
    ShowWindow,
    /// User paused sync from the tray menu.
    Pause,
    /// User resumed a paused sync from the tray menu.
    Resume,
    Quit,
}

static TRAY_EVENTS: OnceLock<(Sender<TrayEvent>, Receiver<TrayEvent>)> = OnceLock::new();

/// Push an event from any thread (menu callbacks run on the tray's DBus
/// thread).
pub(crate) fn push_event(ev: TrayEvent) {
    let (tx, _) = TRAY_EVENTS.get_or_init(unbounded::<TrayEvent>);
    let _ = tx.send(ev);
}

/// Drain pending events (called on the Qt main thread only).
#[doc(hidden)]
pub fn drain_events() -> Vec<TrayEvent> {
    match TRAY_EVENTS.get() {
        Some((_, rx)) => rx.try_iter().collect(),
        None => Vec::new(),
    }
}

/// Mutable state behind the tray; ksni re-reads it on every update.
#[derive(Debug)]
#[doc(hidden)]
pub struct TrayState {
    icons: icons::IconSet,
    status: TrayStatus,
    #[doc(hidden)]
    pub tooltip: String,
    dark: bool,
    /// The user paused sync: the menu offers "Resume sync" and "Sync now"
    /// is disabled.
    #[doc(hidden)]
    pub paused: bool,
    /// A sync pair is configured: show the pause/resume item.
    #[doc(hidden)]
    pub sync_active: bool,
}

impl Default for TrayState {
    fn default() -> Self {
        Self {
            icons: icons::IconSet::load_embedded(),
            // Same initial state as the old C++ TrayIcon constructor.
            status: TrayStatus::Inactive,
            tooltip: "Rusty Drive".into(),
            dark: false,
            paused: false,
            sync_active: false,
        }
    }
}

impl ksni::Tray for TrayState {
    fn id(&self) -> String {
        "rusty-drive".into()
    }

    fn title(&self) -> String {
        "Rusty Drive".into()
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        self.icons.for_status(self.status, self.dark)
    }

    fn tool_tip(&self) -> ToolTip {
        // SNI tooltips split into a title and a description; keep the
        // first line as the title like the old single-string tooltip.
        let (title, description) = match self.tooltip.split_once('\n') {
            Some((t, d)) => (t.to_owned(), d.to_owned()),
            None => (self.tooltip.clone(), String::new()),
        };
        ToolTip {
            icon_name: String::new(),
            icon_pixmap: Vec::new(),
            title,
            description,
        }
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let mut items = vec![
            standard("Show window", |_| push_event(TrayEvent::ShowWindow)),
            standard("Open synced folder", |_| push_event(TrayEvent::OpenFolder)),
            StandardItem {
                label: "Sync now".into(),
                // While paused the loop ignores sync hints: gray it out.
                enabled: !self.paused,
                activate: Box::new(|_| push_event(TrayEvent::SyncNow)),
                ..Default::default()
            }
            .into(),
        ];
        if self.sync_active {
            let paused = self.paused;
            items.push(
                StandardItem {
                    label: if paused {
                        "Resume sync".into()
                    } else {
                        "Pause sync".into()
                    },
                    enabled: true,
                    activate: Box::new(move |_| {
                        push_event(if paused {
                            TrayEvent::Resume
                        } else {
                            TrayEvent::Pause
                        })
                    }),
                    ..Default::default()
                }
                .into(),
            );
        }
        items.push(MenuItem::Separator);
        items.push(standard("Quit", |_| push_event(TrayEvent::Quit)));
        items
    }

    /// Left click: same behavior as the old QSystemTrayIcon::Trigger.
    fn activate(&mut self, _x: i32, _y: i32) {
        push_event(TrayEvent::Activated);
    }
}

fn standard(label: &str, f: fn(&mut TrayState)) -> MenuItem<TrayState> {
    StandardItem {
        label: label.to_owned(),
        activate: Box::new(f),
        ..Default::default()
    }
    .into()
}

/// Update message for the background tray thread.
#[derive(Debug)]
struct TrayMsg {
    /// Status change (None = status unchanged).
    status: Option<TrayStatus>,
    tooltip: String,
    dark: bool,
    /// The user paused sync (menu label + "Sync now" disabled).
    paused: bool,
    /// A sync pair is configured (show the pause/resume item).
    sync_active: bool,
}

/// How long [`spawn`] waits to learn whether the tray service started.
/// The DBus setup itself runs on the background thread; this only bounds
/// the handshake so the Qt thread never blocks on a stuck bus.
const TRAY_STARTUP_TIMEOUT: Duration = Duration::from_millis(500);

/// Handle to the tray service. Cloned into the controller; updates are
/// queued to the background tray thread and never block the Qt thread.
#[derive(Clone)]
pub struct TrayHandle {
    tx: Option<Sender<TrayMsg>>,
    /// False when the StatusNotifierItem service could not start (no
    /// session bus or no SNI watcher); callers keep the window visible.
    pub available: bool,
}

impl TrayHandle {
    /// Apply a status change (None = status unchanged) and tooltip, plus
    /// the dark flag for the dark icon variants and the pause menu state.
    /// No-op when the DBus service could not start.
    pub fn update(
        &self,
        status: Option<TrayStatus>,
        tooltip: String,
        dark: bool,
        paused: bool,
        sync_active: bool,
    ) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(TrayMsg {
                status,
                tooltip,
                dark,
                paused,
                sync_active,
            });
        }
    }

    /// Show the sync error notification (same conditions as the old
    /// QSystemTrayIcon::showMessage call).
    pub fn notify_error(&self, detail: &str) {
        notify::notify_error(detail);
    }
}

/// Spawn the tray service on a background thread and return its handle.
/// The blocking ksni spawn/update calls never run on the Qt thread; a
/// missing session bus or SNI watcher logs a warning and yields an
/// unavailable no-op handle.
pub fn spawn() -> TrayHandle {
    let (tx, rx) = unbounded::<TrayMsg>();
    let (ready_tx, ready_rx) = crossbeam_channel::bounded::<bool>(1);
    let spawned = std::thread::Builder::new()
        .name("rd-tray".into())
        .spawn(move || {
            let state = TrayState::default();
            // Inside Flatpak the sandbox cannot own the well-known SNI
            // name (flatpak's dbus validator rejects every wildcard form
            // of org.kde.StatusNotifierItem-<pid>-<id>), so register
            // under the unique connection name instead: SNI hosts accept
            // it, and ksni documents this mode for sandboxes.
            let result = if rusty_drive_core::locate::in_flatpak() {
                state.disable_dbus_name(true).spawn()
            } else {
                state.spawn()
            };
            match result {
                Ok(handle) => {
                    let _ = ready_tx.send(true);
                    while let Ok(TrayMsg {
                        status,
                        tooltip,
                        dark,
                        paused,
                        sync_active,
                    }) = rx.recv()
                    {
                        handle.update(|t| {
                            if let Some(s) = status {
                                t.status = s;
                            }
                            t.tooltip = tooltip;
                            t.dark = dark;
                            t.paused = paused;
                            t.sync_active = sync_active;
                        });
                    }
                }
                Err(e) => {
                    warn!(error = %e, "tray: cannot start StatusNotifierItem service");
                    let _ = ready_tx.send(false);
                }
            }
        });
    if let Err(e) = spawned {
        warn!(error = %e, "tray: cannot spawn tray thread");
        return TrayHandle {
            tx: None,
            available: false,
        };
    }
    let available = ready_rx.recv_timeout(TRAY_STARTUP_TIMEOUT).unwrap_or(false);
    TrayHandle {
        tx: available.then_some(tx),
        available,
    }
}

/// Build the tray tooltip from UI state (same content as the old C++
/// bridge).
pub fn tooltip(state: &UiState) -> String {
    let mut tooltip = String::from("Rusty Drive");
    if let Some(s) = &state.sync {
        if let (Some(local), Some(remote)) = (&s.local_root, &s.remote_root) {
            tooltip = format!("Rusty Drive\n{local} ⇄ {remote}");
        }
        if let Some(detail) = &s.last_result {
            tooltip = format!("{tooltip}\n{detail}");
        }
    } else {
        tooltip.push_str("\nNot signed in");
    }
    tooltip
}
