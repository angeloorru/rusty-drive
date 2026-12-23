use std::path::{Path, PathBuf};

use rusty_drive_core::locate::*;

#[test]
fn explicit_garbage_is_never_used() {
    // Garbage explicit paths fall through to PATH/well-known locations
    // (which may legitimately contain a real CLI on dev machines), but
    // must never be reported as Explicit.
    for garbage in [Path::new("/dev/null"), &std::env::temp_dir()] {
        if let Some(found) = locate(Some(garbage)) {
            assert_ne!(found.source, LocationSource::Explicit);
        }
    }
}

#[test]
fn explicit_executable_wins() {
    // /usr/bin/env is an executable on every Unix system.
    let found = locate(Some(Path::new("/usr/bin/env"))).unwrap();
    assert_eq!(found.source, LocationSource::Explicit);
    assert_eq!(found.path, PathBuf::from("/usr/bin/env"));
}
