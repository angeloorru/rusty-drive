//! Cargo-only CXX-Qt build: embeds the QML files as a qrc resource,
//! registers `#[qml_element]` types into the module URI, and compiles the
//! small QtWidgets bridge (tray indicator) from `cpp/`.

use cxx_qt_build::{CxxQtBuilder, QmlModule};
use qt_build_utils::{QResource, QResourceFile, QResources};

/// Tray notification icons, mirroring the upstream Windows app set.
const NOTIFICATION_ICONS: [&str; 10] = [
    "Active.ico",
    "Error.ico",
    "Inactive.ico",
    "Offline.ico",
    "Offline.Dark.ico",
    "Paused.ico",
    "Paused.Dark.ico",
    "Synchronized.ico",
    "Synchronizing.ico",
    "Warning.ico",
];

/// Absolute path into the workspace `resources/icons` directory.
fn icon(name: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../resources/icons")
        .join(name)
}

fn main() {
    let builder =
        CxxQtBuilder::new_qml_module(QmlModule::new("org.rustproton.drivegui").qml_files([
            "qml/Main.qml",
            "qml/CliMissingView.qml",
            "qml/KeyringHelpView.qml",
            "qml/LoginView.qml",
            "qml/DriveView.qml",
        ]))
        .qt_module("Widgets")
        .cpp_file("cpp/qt_wrap.cpp")
        // Official Proton Drive icons (see resources/icons/ATTRIBUTION.md):
        // the app logo plus the tray notification set, embedded as Qt
        // resources under :/icons/.
        .qrc_resources(
            QResources::new()
                .resource(
                    QResource::new()
                        .prefix("/icons")
                        .file(QResourceFile::new(icon("Logo.png")).alias("Logo.png")),
                )
                .resource(QResource::new().prefix("/icons/notification").files(
                    NOTIFICATION_ICONS.map(|name| {
                        QResourceFile::new(icon(&format!("notification/{name}"))).alias(name)
                    }),
                )),
        );

    // SAFETY: standard cc build configuration (include path) for the tray
    // C++ bridge; cxx-qt-build marks C++ tooling configuration unsafe.
    // The include path must be absolute: cc compiles from the workspace
    // root, not the crate directory.
    let cpp_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("cpp");
    let builder = unsafe {
        builder.cc_builder(|cc| {
            cc.include(&cpp_dir);
        })
    };

    builder.files(["src/cxxqt_object.rs"]).build();
}
