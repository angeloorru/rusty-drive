//! Qt GUI application for Rusty Drive sync.
//!
//! The CXX-Qt bridge (`cxxqt_object`), the background service, and the UI
//! state live in this library target so the generated QML plugin, qrc
//! resources, and static initializers are linked into the binary
//! (`src/main.rs` imports this crate).

pub mod cxxqt_object;
pub mod instance;
pub mod opener;
pub mod picker;
pub mod profile;
pub mod service;
pub mod settings;
pub mod tray;
pub mod uistate;
pub mod url;
pub mod version;
pub mod watch;
pub mod xdg;
