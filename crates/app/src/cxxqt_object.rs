//! The single QObject bridge between QML and the background service.
//!
//! The controller exposes one property (`stateJson`, the serialized
//! [`UiState`]) and QML-invokable methods that forward commands to the
//! service. A QML `Timer` calls `pollEvents()` regularly; the controller
//! drains crossbeam events and updates the property through its generated
//! setter (which emits the change signal), nothing crosses into Qt from
//! foreign threads.

use std::pin::Pin;

use cxx_qt::CxxQtType;

use crate::service::{self, Command, ServiceHandle};
use crate::tray::{self, TrayEvent, TrayHandle};
use crate::uistate::UiState;

#[cxx_qt::bridge]
pub mod qobject {

    unsafe extern "C++" {
        include!("cxx-qt-lib/qstring.h");
        type QString = cxx_qt_lib::QString;
    }

    unsafe extern "RustQt" {
        #[qobject]
        #[qml_element]
        #[qproperty(QString, state_json, cxx_name = "stateJson")]
        #[qproperty(bool, start_minimized, cxx_name = "startMinimized")]
        type AppController = super::AppControllerRust;
    }

    unsafe extern "RustQt" {
        // cxx-qt keeps Rust snake_case names in C++/QML unless renamed;
        // QML-facing API is camelCase.
        #[qinvokable]
        fn initialize(self: Pin<&mut AppController>);

        #[qinvokable]
        #[cxx_name = "beginLogin"]
        fn begin_login(self: Pin<&mut AppController>);

        #[qinvokable]
        #[cxx_name = "cancelLogin"]
        fn cancel_login(self: Pin<&mut AppController>);

        #[qinvokable]
        fn logout(self: Pin<&mut AppController>);

        #[qinvokable]
        #[cxx_name = "setCliPath"]
        fn set_cli_path(self: Pin<&mut AppController>, path: QString);

        #[qinvokable]
        #[cxx_name = "openLoginUrl"]
        fn open_login_url(self: Pin<&mut AppController>);

        #[qinvokable]
        #[cxx_name = "openDownloadPage"]
        fn open_download_page(self: Pin<&mut AppController>);

        #[qinvokable]
        #[cxx_name = "pollEvents"]
        fn poll_events(self: Pin<&mut AppController>);

        // ---- M4: OS-folder sync ----

        #[qinvokable]
        #[cxx_name = "setPair"]
        fn set_pair(self: Pin<&mut AppController>, local: QString, remote: QString);

        #[qinvokable]
        #[cxx_name = "syncNow"]
        fn sync_now(self: Pin<&mut AppController>);

        #[qinvokable]
        #[cxx_name = "openLocalFolder"]
        fn open_local_folder(self: Pin<&mut AppController>);

        // ---- Tray-driven window events ----

        #[qsignal]
        #[cxx_name = "showWindowRequested"]
        fn show_window_requested(self: Pin<&mut AppController>);

        #[qsignal]
        #[cxx_name = "quitRequested"]
        fn quit_requested(self: Pin<&mut AppController>);

        #[qinvokable]
        #[cxx_name = "requestQuit"]
        fn request_quit(self: Pin<&mut AppController>);

        #[qinvokable]
        #[cxx_name = "setAutostart"]
        fn set_autostart(self: Pin<&mut AppController>, enabled: bool);
    }
}

pub struct AppControllerRust {
    service: ServiceHandle,
    /// Backing field of the `stateJson` Q_PROPERTY (cxx-qt field-backed
    /// qproperty). Always update via the generated setter so QML bindings
    /// see the change signal.
    state_json: cxx_qt_lib::QString,
    /// Parsed copy of the latest state (for `open_login_url`).
    state: UiState,
    tray: Option<TrayHandle>,
    /// Last tray status ("inactive"/"synchronized"/"synchronizing"/
    /// "offline"/"error") to detect transitions; names mirror the upstream
    /// Windows app's AppIconStatus enum so the official notification icons
    /// line up.
    tray_status: String,
    /// Start with the window hidden (autostart launches with --minimized).
    start_minimized: bool,
}

impl Default for AppControllerRust {
    fn default() -> Self {
        Self {
            service: service::spawn(),
            state_json: cxx_qt_lib::QString::from(&UiState::default().to_json()),
            state: UiState::default(),
            tray: None,
            tray_status: String::new(),
            start_minimized: std::env::var_os("PDW_START_MINIMIZED").is_some(),
        }
    }
}

impl qobject::AppController {
    pub fn initialize(mut self: Pin<&mut Self>) {
        self.ensure_tray();
        self.as_mut().rust_mut().service.send(Command::Initialize);
    }

    /// Create the tray indicator once (Qt main thread).
    fn ensure_tray(self: &mut Pin<&mut Self>) {
        if self.as_ref().rust().tray.is_some() {
            return;
        }
        self.as_mut().rust_mut().tray = Some(tray::spawn());
    }

    /// Mirror the sync state onto the tray icon + tooltip; notify on
    /// transitions.
    fn update_tray(self: &mut Pin<&mut Self>, state: &UiState) {
        // Compute what the tray should show (immutable pass).
        let (tray, new_status, tooltip, error_detail) = {
            let this = self.as_ref();
            let rust = this.rust();
            let Some(tray) = rust.tray.clone() else {
                return;
            };
            // Pure scan passes return None: they have not changed anything
            // yet, so the tray stays as it is instead of flashing
            // "synchronizing" every idle poll cycle.
            let Some(status) = crate::uistate::tray_status(state) else {
                return;
            };
            (
                tray,
                status.to_owned(),
                tray::tooltip(state),
                state.sync.as_ref().and_then(|s| s.last_result.clone()),
            )
        };

        // Apply (mutable pass).
        let changed = {
            let mut pin = self.as_mut();
            let mut this = pin.as_mut().rust_mut();
            if this.tray_status != new_status {
                this.tray_status = new_status.clone();
                true
            } else {
                false
            }
        };
        let dark =
            matches!(new_status.as_str(), "offline" | "paused").then(tray::portal::read_dark);
        // The DBus update is synchronous on the Qt thread; keep an eye on
        // its cost (it gates the pollEvents drain).
        let t0 = std::time::Instant::now();
        tray.update(
            changed.then_some(new_status.as_str()),
            tooltip,
            dark.unwrap_or(false),
        );
        let elapsed = t0.elapsed();
        if elapsed > std::time::Duration::from_millis(10) {
            tracing::warn!(ms = elapsed.as_millis() as u64, "tray: slow DBus update");
        } else {
            tracing::debug!(ms = elapsed.as_millis() as u64, "tray: update");
        }
        if changed && new_status == "error" {
            if let Some(detail) = error_detail {
                tray.notify_error(&detail);
            }
        }
    }

    fn drain_tray_events(self: &mut Pin<&mut Self>) {
        for ev in tray::drain_events() {
            match ev {
                TrayEvent::Activated | TrayEvent::ShowWindow => {
                    self.as_mut().show_window_requested();
                }
                TrayEvent::SyncNow => {
                    self.as_mut().rust_mut().service.send(Command::SyncNow);
                }
                TrayEvent::OpenFolder => {
                    if let Some(root) = self
                        .as_ref()
                        .rust()
                        .state
                        .sync
                        .as_ref()
                        .and_then(|s| s.local_root.clone())
                    {
                        crate::opener::open_path(std::path::Path::new(&root));
                    }
                }
                TrayEvent::Quit => {
                    self.as_mut().quit_requested();
                }
            }
        }
    }

    pub fn begin_login(mut self: Pin<&mut Self>) {
        self.as_mut().rust_mut().service.send(Command::BeginLogin);
    }

    pub fn cancel_login(mut self: Pin<&mut Self>) {
        self.as_mut().rust_mut().service.send(Command::CancelLogin);
    }

    pub fn logout(mut self: Pin<&mut Self>) {
        self.as_mut().rust_mut().service.send(Command::Logout);
    }

    pub fn set_cli_path(mut self: Pin<&mut Self>, path: cxx_qt_lib::QString) {
        let path = path.to_string();
        self.as_mut()
            .rust_mut()
            .service
            .send(Command::SetCliPath(path));
    }

    pub fn open_login_url(self: Pin<&mut Self>) {
        if let Some(url) = &self.as_ref().rust().state.login_url {
            open_externally(url);
        }
    }

    pub fn open_download_page(self: Pin<&mut Self>) {
        open_externally(proton_drive_core::locate::DOWNLOAD_PAGE);
    }

    pub fn poll_events(mut self: Pin<&mut Self>) {
        let events = self.as_ref().rust().service.drain();
        let mut state = None;
        for event in events {
            let service::Event::StateChanged(s) = event;
            state = Some(s);
        }
        if let Some(state) = state {
            let json = state.to_json();
            // Only touch the property on real changes: a spurious notify
            // would re-evaluate every QML binding.
            if self.as_ref().state_json().to_string() != json {
                self.as_mut()
                    .set_state_json(cxx_qt_lib::QString::from(&json));
            }
            self.as_mut().rust_mut().state = state.clone();
            self.update_tray(&state);
        }
        self.drain_tray_events();
    }

    pub fn set_pair(
        mut self: Pin<&mut Self>,
        local: cxx_qt_lib::QString,
        remote: cxx_qt_lib::QString,
    ) {
        self.as_mut().rust_mut().service.send(Command::SetPair {
            local: local.to_string(),
            remote: remote.to_string(),
        });
    }

    pub fn sync_now(mut self: Pin<&mut Self>) {
        self.as_mut().rust_mut().service.send(Command::SyncNow);
    }

    pub fn request_quit(mut self: Pin<&mut Self>) {
        self.as_mut().quit_requested();
    }

    pub fn set_autostart(mut self: Pin<&mut Self>, enabled: bool) {
        self.as_mut()
            .rust_mut()
            .service
            .send(Command::SetAutostart(enabled));
    }

    pub fn open_local_folder(self: Pin<&mut Self>) {
        if let Some(root) = &self
            .as_ref()
            .rust()
            .state
            .sync
            .as_ref()
            .and_then(|s| s.local_root.clone())
        {
            crate::opener::open_path(std::path::Path::new(root));
        }
    }
}

/// Open a URL with the desktop default handler, never through a shell.
fn open_externally(url: &str) {
    let result = std::process::Command::new("xdg-open")
        .arg(url)
        .spawn()
        .and_then(|mut child| child.try_wait())
        .map(|_| ());
    if result.is_err() {
        tracing::warn!("xdg-open failed for {}", url);
    }
}
