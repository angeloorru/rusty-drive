//! Entry point: creates the QML application and loads `Main.qml` from the
//! embedded qrc resource. `--smoke-test` loads the QML tree once, verifies
//! that the root object was created, and exits (for offscreen CI checks)
//! instead of entering the event loop.

use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use cxx_qt_lib::{QGuiApplication, QQmlApplicationEngine, QString, QUrl};

use rusty_drive::cxxqt_object::qobject::QObject;
use rusty_drive::instance::{InstanceLock, take_instance_lock};

fn main() -> std::process::ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "rusty_drive=info".into()),
        )
        .init();

    let smoke_test = std::env::args().any(|a| a == "--smoke-test");
    // The QML window starts hidden when launched from autostart with
    // --minimized; the controller reads this env var at construction.
    if std::env::args().any(|a| a == "--minimized") {
        // SAFETY: set before any Qt object exists; single-threaded startup.
        unsafe {
            std::env::set_var("RD_START_MINIMIZED", "1");
        }
    }

    // Native controls where the desktop provides them. On Plasma, pin the
    // maintained org.kde.desktop style (ships with every Plasma install;
    // renders buttons through Breeze) so the legacy broken QQC2 Breeze
    // style is never picked. GNOME resolves its Adwaita style through the
    // platform theme automatically. Everything else gets Fusion, which is
    // theme-neutral and follows the system light/dark palette. An explicit
    // QT_QUICK_CONTROLS_STYLE override always wins.
    if std::env::var_os("QT_QUICK_CONTROLS_STYLE").is_none() {
        let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
        let style: Option<&str> = if desktop.contains("KDE") {
            Some("org.kde.desktop")
        } else if ["GNOME", "Unity", "Pantheon", "Cinnamon"]
            .iter()
            .any(|d| desktop.contains(d))
        {
            None // the platform theme picks the native style
        } else {
            Some("Fusion")
        };
        if let Some(style) = style {
            // SAFETY: set before any Qt object exists; single-threaded startup.
            unsafe {
                std::env::set_var("QT_QUICK_CONTROLS_STYLE", style);
            }
        }
    }

    // Single instance: the CLI can be driven by exactly one wrapper at a
    // time (cache locks, one login process). Second instance exits quietly.
    // The offscreen smoke test bypasses the lock.
    let _lock = if smoke_test {
        None
    } else {
        match take_instance_lock() {
            InstanceLock::Locked(file) => Some(file),
            InstanceLock::Held => {
                eprintln!("another instance of Rusty Drive is already running");
                return std::process::ExitCode::SUCCESS;
            }
            InstanceLock::IoError(_) => {
                // Never block startup on the single-instance guard.
                None
            }
        }
    };

    let mut app = QGuiApplication::new();
    // Explicit names so Qt's state/config machinery uses sane paths
    // (otherwise artifacts like "<app>staterc" appear with default names).
    app.pin_mut()
        .set_organization_name(&QString::from("rustydrive"));
    app.pin_mut()
        .set_application_name(&QString::from("rusty-drive"));
    // Match the installed desktop file so the window manager resolves this
    // window's app id and icon (KWin decorations use the icon when laying
    // out the title bar). Qt exposes it as a static method. Only claim the
    // entry when it can actually resolve this binary: GLib rejects desktop
    // entries whose Exec program is not on PATH, and claiming one anyway
    // makes Qt fail its portal registration with a confusing warning (dev
    // builds run straight from target/).
    if rusty_drive::xdg::desktop_entry_usable("io.github.angeloorru.rusty-drive", "rusty-drive") {
        cxx_qt_lib::QGuiApplication::set_desktop_file_name(&QString::from(
            "io.github.angeloorru.rusty-drive",
        ));
    }
    // Close-to-tray: Main.qml vetoes window closes and hides instead, so
    // the default quit-on-last-window-closed never fires.
    let mut engine = QQmlApplicationEngine::new();

    if smoke_test {
        use cxx_qt::casting::Upcast;
        // A tiny 1x1 PNG so the smoke avatar exercises the real
        // Image/Canvas path instead of only the silhouette fallback
        // (Main.qml's smoke state points at this path).
        const TINY_PNG: &[u8] = &[
            137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1,
            8, 6, 0, 0, 0, 31, 21, 196, 137, 0, 0, 0, 13, 73, 68, 65, 84, 120, 218, 99, 100, 96,
            248, 95, 15, 0, 2, 135, 1, 128, 235, 71, 186, 146, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66,
            96, 130,
        ];
        let _ = std::fs::write("/tmp/rd-smoke-avatar.png", TINY_PNG);
        // The controller reads this when Main.qml creates it: the QML
        // side then instantiates every view and quits with the verdict.
        unsafe {
            std::env::set_var("RD_SMOKE_TEST", "1");
        }
        let created = Arc::new(AtomicBool::new(false));
        let failed = Arc::new(AtomicBool::new(false));
        let mut engine = engine.as_mut().expect("engine");
        {
            // QML errors must reach stderr; some setups disable this.
            let engine_pin: Pin<&mut cxx_qt_lib::QQmlEngine> = engine.as_mut().upcast_pin();
            engine_pin.set_output_warnings_to_standard_error(true);
        }
        let created_f = created.clone();
        engine
            .as_mut()
            .on_object_created(
                move |_self: Pin<&mut QQmlApplicationEngine>,
                      qobject: *mut QObject,
                      _url: &QUrl| {
                    if !qobject.is_null() {
                        created_f.store(true, Ordering::SeqCst);
                    }
                },
            )
            .release();
        let failed_f = failed.clone();
        engine
            .as_mut()
            .on_object_creation_failed(move |_self: Pin<&mut QQmlApplicationEngine>, url: &QUrl| {
                eprintln!("QML object creation failed: {url}");
                failed_f.store(true, Ordering::SeqCst);
            })
            .release();
        engine.as_mut().load(&QUrl::from(
            "qrc:/qt/qml/org/rustydrive/drivegui/qml/Main.qml",
        ));

        // The root (and Main.qml's zero-timer views check) run inside
        // exec(), where QML's Qt.exit works: it returns the verdict code
        // here. A watchdog thread fails the run if nothing quits (the
        // QML tree is not live on that path, so exit is safe).
        std::thread::Builder::new()
            .name("rd-smoke-watchdog".into())
            .spawn(|| {
                std::thread::sleep(Duration::from_secs(20));
                eprintln!("smoke FAILED: views check did not quit");
                std::process::exit(2);
            })
            .expect("watchdog thread");
        let code = app.pin_mut().exec();
        if code != 0 || failed.load(Ordering::SeqCst) || !created.load(Ordering::SeqCst) {
            eprintln!(
                "smoke FAILED: code {code}, created {}, failed {}",
                created.load(Ordering::SeqCst),
                failed.load(Ordering::SeqCst)
            );
            // Return, don't process::exit: the QML tree may be live here,
            // and exit() skips every destructor, which crashed on Qt 6.10
            // runners (SIGSEGV after the smoke OK line). Returning runs
            // the normal teardown and ExitCode still fails the job.
            return std::process::ExitCode::from(1);
        }
        println!("smoke OK: QML tree + views loaded");
        // Shut down in order instead of std::process::exit: returning
        // drops the owned engine and app, which unloads the QML tree
        // (destroying the controller and winding its threads down) and
        // releases Qt state, so the C++ static destructors that run at
        // process exit find nothing live.
        return std::process::ExitCode::SUCCESS;
    }

    if let Some(mut engine) = engine.as_mut() {
        // QML warnings/errors must reach stderr (defaults can differ).
        {
            use cxx_qt::casting::Upcast;
            let engine_pin: Pin<&mut cxx_qt_lib::QQmlEngine> = engine.as_mut().upcast_pin();
            engine_pin.set_output_warnings_to_standard_error(true);
        }
        engine.as_mut().load(&QUrl::from(
            "qrc:/qt/qml/org/rustydrive/drivegui/qml/Main.qml",
        ));
    }
    app.pin_mut().exec();
    std::process::ExitCode::SUCCESS
}
