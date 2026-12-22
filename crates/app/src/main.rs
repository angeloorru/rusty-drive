//! Entry point: creates the QML application and loads `Main.qml` from the
//! embedded qrc resource. `--smoke-test` loads the QML tree once, verifies
//! that the root object was created, and exits (for offscreen CI checks)
//! instead of entering the event loop.

use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use cxx_qt_lib::{QGuiApplication, QQmlApplicationEngine, QString, QUrl};

use proton_drive_gui::cxxqt_object::qobject::QObject;

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "proton_drive_gui=info".into()),
        )
        .init();

    let smoke_test = std::env::args().any(|a| a == "--smoke-test");
    // The QML window starts hidden when launched from autostart with
    // --minimized; the controller reads this env var at construction.
    if std::env::args().any(|a| a == "--minimized") {
        // SAFETY: set before any Qt object exists; single-threaded startup.
        unsafe {
            std::env::set_var("PDW_START_MINIMIZED", "1");
        }
    }

    // The Breeze Quick Controls style ships broken QML (TypeError spam in
    // ButtonBackground); Fusion is stable and theme-neutral.
    // SAFETY: set before any Qt object exists; single-threaded startup.
    unsafe {
        std::env::set_var("QT_QUICK_CONTROLS_STYLE", "Fusion");
    }

    // Single instance: the CLI can be driven by exactly one wrapper at a
    // time (cache locks, one login process). Second instance exits quietly.
    // The offscreen smoke test bypasses the lock.
    let _lock = if smoke_test {
        None
    } else {
        match take_instance_lock() {
            Some(lock) => Some(lock),
            None => {
                eprintln!("another instance of Proton Drive is already running");
                std::process::exit(0);
            }
        }
    };

    let mut app = QGuiApplication::new();
    // Explicit names so Qt's state/config machinery uses sane paths
    // (otherwise artifacts like "<app>staterc" appear with default names).
    app.pin_mut()
        .set_organization_name(&QString::from("rustproton"));
    app.pin_mut()
        .set_application_name(&QString::from("proton-drive-gui"));
    // Close-to-tray: Main.qml vetoes window closes and hides instead, so
    // the default quit-on-last-window-closed never fires.
    let mut engine = QQmlApplicationEngine::new();

    if smoke_test {
        use cxx_qt::casting::Upcast;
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
            "qrc:/qt/qml/org/rustproton/drivegui/qml/Main.qml",
        ));

        // Root object creation happens during load(); pump briefly to let
        // async module loading finish.
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && !failed.load(Ordering::SeqCst) {
            app.process_events();
            if created.load(Ordering::SeqCst) {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }

        if failed.load(Ordering::SeqCst) || !created.load(Ordering::SeqCst) {
            eprintln!("smoke FAILED: QML tree did not load");
            std::process::exit(1);
        }
        println!("smoke OK: QML tree loaded");
        std::process::exit(0);
    }

    if let Some(mut engine) = engine.as_mut() {
        // QML warnings/errors must reach stderr (defaults can differ).
        {
            use cxx_qt::casting::Upcast;
            let engine_pin: Pin<&mut cxx_qt_lib::QQmlEngine> = engine.as_mut().upcast_pin();
            engine_pin.set_output_warnings_to_standard_error(true);
        }
        engine.as_mut().load(&QUrl::from(
            "qrc:/qt/qml/org/rustproton/drivegui/qml/Main.qml",
        ));
    }
    app.pin_mut().exec();
}

/// Take an exclusive advisory lock in the runtime directory; `None` if
/// another instance already holds it. The lock file handle must stay alive
/// for the whole process.
fn take_instance_lock() -> Option<std::fs::File> {
    use fs4::fs_std::FileExt;

    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let path = dir.join("proton-drive-gui.lock");
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&path)
        .ok()?;
    match file.try_lock_exclusive() {
        Ok(true) => Some(file),
        Ok(false) => {
            tracing::debug!(path = %path.display(), "instance lock held elsewhere");
            None
        }
        Err(e) => {
            tracing::debug!(error = %e, path = %path.display(), "instance lock failed");
            None
        }
    }
}
