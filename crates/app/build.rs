//! Cargo-only CXX-Qt build: embeds the QML files as a qrc resource and
//! registers `#[qml_element]` types into the module URI. The tray icon
//! assets are embedded from Rust (`tray/icons.rs`), so no qrc resources
//! or hand-written C++ are needed here.

use cxx_qt_build::{CxxQtBuilder, QmlModule};

fn main() {
    // Embed the tested official-CLI version (repo-root cli-tested.txt) so
    // the app can tell users when their installed CLI differs from the
    // version this build was verified against. The rerun-if-changed is
    // required: cxx-qt-build emits its own rerun directives, which stops
    // Cargo from re-running this script for other files.
    let manifest_dir = std::path::PathBuf::from(
        std::env::var_os("CARGO_MANIFEST_DIR").expect("Cargo sets CARGO_MANIFEST_DIR"),
    );
    let tested_path = manifest_dir.join("../../cli-tested.txt");
    println!("cargo:rerun-if-changed={}", tested_path.display());
    let tested = std::fs::read_to_string(&tested_path)
        .unwrap_or_else(|e| panic!("read {}: {e}", tested_path.display()))
        .trim()
        .to_owned();
    assert!(
        !tested.is_empty()
            && tested
                .split('.')
                .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit())),
        "cli-tested.txt must be a dotted numeric version like 0.9.0, got {tested:?}"
    );
    println!("cargo:rustc-env=PDW_CLI_TESTED_VERSION={tested}");

    // cxx-qt-build tracks the QML module inputs, but emit these too so a
    // QML-only edit always re-embeds the qrc.
    for name in [
        "Main.qml",
        "CliMissingView.qml",
        "KeyringHelpView.qml",
        "LoginView.qml",
        "DriveView.qml",
        "SelectableText.qml",
        "Notice.qml",
        "StepRow.qml",
        "ThemeButton.qml",
        "ThemeCheckBox.qml",
        "ProfilePopup.qml",
        "SelectiveSyncPopup.qml",
    ] {
        let qml = manifest_dir.join("qml").join(name);
        println!("cargo:rerun-if-changed={}", qml.display());
    }

    let builder =
        CxxQtBuilder::new_qml_module(QmlModule::new("org.rustydrive.drivegui").qml_files([
            "qml/Main.qml",
            "qml/CliMissingView.qml",
            "qml/KeyringHelpView.qml",
            "qml/LoginView.qml",
            "qml/DriveView.qml",
            "qml/SelectableText.qml",
            "qml/Notice.qml",
            "qml/StepRow.qml",
            "qml/ThemeButton.qml",
            "qml/ThemeCheckBox.qml",
            "qml/ProfilePopup.qml",
            "qml/SelectiveSyncPopup.qml",
        ]));

    builder.files(["src/cxxqt_object.rs"]).build();
}
