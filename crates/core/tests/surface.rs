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

#[test]
fn known_range_matches_major_minor_exactly() {
    for cli in ["0.9.0+1", "0.9.12", "0.9"] {
        let s = Surface::from_cli_version(&CliVersion {
            cli: cli.into(),
            sdk: String::new(),
        });
        assert!(s.known, "expected {cli} known");
    }
    for cli in ["0.90.0", "0.99.1+2", "0.10.0", "1.0.0", ""] {
        let s = Surface::from_cli_version(&CliVersion {
            cli: cli.into(),
            sdk: String::new(),
        });
        assert!(!s.known, "expected {cli} untested");
    }
}
