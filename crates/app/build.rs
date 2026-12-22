//! Cargo-only CXX-Qt build: embeds the QML files as a qrc resource and
//! registers `#[qml_element]` types into the module URI. The tray icon
//! assets are embedded from Rust (`tray/icons.rs`), so no qrc resources
//! or hand-written C++ are needed here.

use cxx_qt_build::{CxxQtBuilder, QmlModule};

fn main() {
    let builder =
        CxxQtBuilder::new_qml_module(QmlModule::new("org.rustproton.drivegui").qml_files([
            "qml/Main.qml",
            "qml/CliMissingView.qml",
            "qml/KeyringHelpView.qml",
            "qml/LoginView.qml",
            "qml/DriveView.qml",
        ]));

    builder.files(["src/cxxqt_object.rs"]).build();
}
