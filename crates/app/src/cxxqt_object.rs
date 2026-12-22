//! The single QObject bridge between QML and the background service.
//!
//! The controller exposes one property (`stateJson`, the serialized
//! [`UiState`]) and QML-invokable methods that forward commands to the
//! service. A QML `Timer` calls `pollEvents()` regularly; the controller
//! drains crossbeam events and updates the property through its generated
//! setter (which emits the change signal), nothing crosses into Qt from
//! foreign threads.

use std::pin::Pin;
use std::sync::OnceLock;

use crossbeam_channel::{Receiver, Sender, unbounded};
use cxx_qt::CxxQtType;

use crate::service::{self, Command, ServiceHandle};
use crate::uistate::UiState;

/// Opaque C++ tray handle. The tray is only ever touched on the Qt main
/// thread (the controller's thread).
struct TrayHandle(*mut qobject::TrayIcon);
// SAFETY: all accesses happen on the Qt main thread via the controller.
unsafe impl Send for TrayHandle {}

// Tray event codes: the C++ callbacks are plain function pointers; they
// push a code into this channel, drained by poll_events on the Qt thread.
const EV_ACTIVATED: u8 = 1;
const EV_SYNC_NOW: u8 = 2;
const EV_OPEN_FOLDER: u8 = 3;
const EV_SHOW_WINDOW: u8 = 4;
const EV_QUIT: u8 = 5;

static TRAY_EVENTS: OnceLock<(Sender<u8>, Receiver<u8>)> = OnceLock::new();

fn push_tray_event(code: u8) {
    if let Some((tx, _)) = TRAY_EVENTS.get() {
        let _ = tx.send(code);
    }
}

extern "C" fn tray_activated_cb() {
    push_tray_event(EV_ACTIVATED);
}
extern "C" fn tray_sync_now_cb() {
    push_tray_event(EV_SYNC_NOW);
}
extern "C" fn tray_open_folder_cb() {
    push_tray_event(EV_OPEN_FOLDER);
}
extern "C" fn tray_show_window_cb() {
    push_tray_event(EV_SHOW_WINDOW);
}
extern "C" fn tray_quit_cb() {
    push_tray_event(EV_QUIT);
}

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

    // QtWidgets bridge (tray indicator). cxx-qt-lib 0.10 has no widget
    // support, so QApplication/QSystemTrayIcon are wrapped in cpp/qt_wrap.*
    // SAFETY: every pointer here is created, owned, and destroyed by the
    // C++ side; Rust only passes them through on the Qt main thread.
    #[allow(clippy::missing_safety_doc)]
    unsafe extern "C++" {
        include!("qt_wrap.h");
        type QApplication;
        type TrayIcon;

        fn qapp_new() -> *mut QApplication;
        unsafe fn qapp_exec(app: *mut QApplication) -> i32;
        unsafe fn qapp_process_events(app: *mut QApplication);
        fn qapp_set_quit_on_last_window_closed(quit: bool);
        fn qapp_quit();

        fn tray_create() -> *mut TrayIcon;
        unsafe fn tray_destroy(tray: *mut TrayIcon);
        unsafe fn tray_show(tray: *mut TrayIcon);
        unsafe fn tray_hide(tray: *mut TrayIcon);
        unsafe fn tray_set_tooltip(tray: *mut TrayIcon, text: &QString);
        unsafe fn tray_set_status(tray: *mut TrayIcon, status: &QString);
        unsafe fn tray_show_message(tray: *mut TrayIcon, title: &QString, body: &QString);
        #[rust_name = "tray_set_callbacks"]
        unsafe fn traySetCallbacks(
            tray: *mut TrayIcon,
            // Raw C function pointers, passed as usize (cxx maps Rust `fn()`
            // to its own wrapper type; the C++ side casts back).
            activated: usize,
            sync_now: usize,
            open_folder: usize,
            show_window: usize,
            quit: usize,
        );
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
        let _ = TRAY_EVENTS.get_or_init(unbounded::<u8>);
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
        let tray = qobject::tray_create();
        unsafe {
            qobject::tray_set_callbacks(
                tray,
                tray_activated_cb as *const () as usize,
                tray_sync_now_cb as *const () as usize,
                tray_open_folder_cb as *const () as usize,
                tray_show_window_cb as *const () as usize,
                tray_quit_cb as *const () as usize,
            );
            qobject::tray_set_tooltip(tray, &cxx_qt_lib::QString::from("Proton Drive"));
            qobject::tray_show(tray);
        }
        self.as_mut().rust_mut().tray = Some(TrayHandle(tray));
    }

    /// Mirror the sync state onto the tray icon + tooltip; notify on
    /// transitions.
    fn update_tray(self: &mut Pin<&mut Self>, state: &UiState) {
        // Compute what the tray should show (immutable pass).
        let (tray_ptr, new_status, tooltip, error_detail) = {
            let this = self.as_ref();
            let rust = this.rust();
            let Some(tray) = rust.tray.as_ref() else {
                return;
            };
            let sync = state.sync.as_ref();
            // Pure scan passes return None: they have not changed anything
            // yet, so the tray stays as it is instead of flashing
            // "synchronizing" every idle poll cycle.
            let Some(status) = crate::uistate::tray_status(state) else {
                return;
            };

            let mut tooltip = String::from("Proton Drive");
            if let Some(s) = sync {
                if let (Some(local), Some(remote)) = (&s.local_root, &s.remote_root) {
                    tooltip = format!("Proton Drive\n{local} ⇄ {remote}");
                }
                if let Some(detail) = &s.last_result {
                    tooltip = format!("{tooltip}\n{detail}");
                }
            } else {
                tooltip.push_str("\nnot signed in");
            }
            (
                tray.0,
                status.to_owned(),
                tooltip,
                sync.and_then(|s| s.last_result.clone()),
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
        unsafe {
            if changed {
                qobject::tray_set_status(tray_ptr, &cxx_qt_lib::QString::from(&new_status));
                if new_status == "error" {
                    if let Some(detail) = error_detail {
                        qobject::tray_show_message(
                            tray_ptr,
                            &cxx_qt_lib::QString::from("Proton Drive sync error"),
                            &cxx_qt_lib::QString::from(&detail),
                        );
                    }
                }
            }
            qobject::tray_set_tooltip(tray_ptr, &cxx_qt_lib::QString::from(&tooltip));
        }
    }

    fn drain_tray_events(self: &mut Pin<&mut Self>) {
        let Some((_, rx)) = TRAY_EVENTS.get() else {
            return;
        };
        for code in rx.try_iter() {
            match code {
                EV_ACTIVATED | EV_SHOW_WINDOW => {
                    self.as_mut().show_window_requested();
                }
                EV_SYNC_NOW => {
                    self.as_mut().rust_mut().service.send(Command::SyncNow);
                }
                EV_OPEN_FOLDER => {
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
                EV_QUIT => {
                    self.as_mut().quit_requested();
                }
                _ => {}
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
