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
}

impl Default for TrayState {
    fn default() -> Self {
        Self {
            icons: icons::IconSet::load_embedded(),
            // Same initial state as the old C++ TrayIcon constructor.
            status: TrayStatus::Inactive,
            tooltip: "Rusty Drive".into(),
            dark: false,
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
        vec![
            standard("Show window", |_| push_event(TrayEvent::ShowWindow)),
            standard("Open synced folder", |_| push_event(TrayEvent::OpenFolder)),
            standard("Sync now", |_| push_event(TrayEvent::SyncNow)),
            MenuItem::Separator,
            standard("Quit", |_| push_event(TrayEvent::Quit)),
        ]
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

/// Handle to the tray service. Cloned into the controller; updates are
/// synchronous and safe to call from the Qt main thread.
#[derive(Clone)]
pub struct TrayHandle {
    inner: Option<ksni::blocking::Handle<TrayState>>,
}

impl TrayHandle {
    /// Apply a status change (None = status unchanged) and tooltip, plus
    /// the dark flag for the dark icon variants. No-op when the DBus
    /// service could not start.
    pub fn update(&self, status: Option<TrayStatus>, tooltip: String, dark: bool) {
        if let Some(handle) = &self.inner {
            handle.update(|t| {
                if let Some(s) = status {
                    t.status = s;
                }
                t.tooltip = tooltip;
                t.dark = dark;
            });
        }
    }

    /// Show the sync error notification (same conditions as the old
    /// QSystemTrayIcon::showMessage call).
    pub fn notify_error(&self, detail: &str) {
        notify::notify_error(detail);
    }
}

/// Spawn the tray service and return its handle. The service runs on its
/// own thread; a missing session bus or SNI watcher logs a warning and
/// the returned handle no-ops.
pub fn spawn() -> TrayHandle {
    let state = TrayState::default();
    let inner = match state.spawn() {
        Ok(handle) => Some(handle),
        Err(e) => {
            warn!(error = %e, "tray: cannot start StatusNotifierItem service");
            None
        }
    };
    TrayHandle { inner }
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
