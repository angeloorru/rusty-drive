//! Error classification: kind and offline delegation to core.

use rusty_drive_core::CliErrorKind;
use rusty_drive_sync::Error;

#[test]
fn kind_delegates_to_core_errors() {
    let plain = Error::Other("not a cli error".into());
    assert_eq!(plain.kind(), None);
    assert!(!plain.is_offline());

    let cli = Error::Core(rusty_drive_core::Error::CliFailed {
        code: Some(1),
        kind: CliErrorKind::Throttled,
        stderr: "mock".into(),
    });
    assert_eq!(cli.kind(), Some(CliErrorKind::Throttled));
    assert!(!cli.is_offline());

    let offline = Error::Core(rusty_drive_core::Error::CliFailed {
        code: Some(1),
        kind: CliErrorKind::Offline,
        stderr: "mock".into(),
    });
    assert_eq!(offline.kind(), Some(CliErrorKind::Offline));
    assert!(offline.is_offline());
}
