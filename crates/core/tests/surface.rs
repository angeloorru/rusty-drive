use rusty_drive_core::surface::*;
use rusty_drive_core::types::CliVersion;

#[test]
fn known_version_is_probed() {
    let v = CliVersion {
        cli: "0.9.0+75612299".into(),
        sdk: "0.22.2".into(),
    };
    let s = Surface::from_cli_version(&v);
    assert!(s.known);
    assert_eq!(s.version, "0.9.0");
    assert!(s.has_create_folder && s.has_trash);
}

#[test]
fn unknown_version_is_untested_but_enabled() {
    let v = CliVersion {
        cli: "1.2.3".into(),
        sdk: "9.9.9".into(),
    };
    let s = Surface::from_cli_version(&v);
    assert!(!s.known);
    assert_eq!(s.version, "1.2.3");
    // Features stay enabled: unknown ≠ absent, it means "untested".
    assert!(s.has_trash);
}
