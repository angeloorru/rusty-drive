use rusty_drive::tray::portal::*;
use zbus::zvariant::OwnedValue;

/// A `SettingChanged` signal message with the given body.
fn signal_msg(namespace: &str, key: &str, value: OwnedValue) -> zbus::Message {
    zbus::Message::signal(
        "/org/freedesktop/portal/desktop",
        "org.freedesktop.portal.Settings",
        "SettingChanged",
    )
    .unwrap()
    .build(&(namespace.to_owned(), key.to_owned(), value))
    .unwrap()
}

#[test]
fn classify_value_maps_portal_u32() {
    assert_eq!(classify_value(OwnedValue::from(1u32)), Some(true));
    assert_eq!(classify_value(OwnedValue::from(2u32)), Some(false));
    assert_eq!(classify_value(OwnedValue::from(0u32)), None);
    assert_eq!(classify_value(OwnedValue::from(3u32)), None);
    assert_eq!(classify_value(OwnedValue::from(true)), None);
}

#[test]
fn parse_signal_accepts_color_scheme_only() {
    let msg = signal_msg(
        "org.freedesktop.appearance",
        "color-scheme",
        OwnedValue::from(1u32),
    );
    assert_eq!(parse_signal(&msg), Some(true));

    let msg = signal_msg(
        "org.freedesktop.appearance",
        "color-scheme",
        OwnedValue::from(2u32),
    );
    assert_eq!(parse_signal(&msg), Some(false));

    // Other keys or namespaces pass by unclassified.
    let msg = signal_msg(
        "org.freedesktop.appearance",
        "font-antialiasing",
        OwnedValue::from(1u32),
    );
    assert_eq!(parse_signal(&msg), None);
    let msg = signal_msg(
        "org.freedesktop.notifications",
        "color-scheme",
        OwnedValue::from(1u32),
    );
    assert_eq!(parse_signal(&msg), None);
}

#[test]
fn color_scheme_preference_maps_to_dark() {
    assert_eq!(classify(0), None);
    assert_eq!(classify(1), Some(true));
    assert_eq!(classify(2), Some(false));
    assert_eq!(classify(3), None);
}

#[test]
fn kdeglobals_background_luminance_classifies_dark_and_light() {
    let dark = "\
[General]\nColorScheme=BreezeDark\n\n[Colors:Window]\nBackgroundNormal=37,38,44\n";
    assert_eq!(luminance_classify(dark), Some(true));

    let light = "\
[Colors:Window]\nBackgroundNormal=239,240,241\n";
    assert_eq!(luminance_classify(light), Some(false));

    let hex = "[Colors:Window]\nBackgroundNormal=#303036\n";
    assert_eq!(luminance_classify(hex), Some(true));

    assert_eq!(
        luminance_classify("[Colors:View]\nBackgroundNormal=1,1,1\n"),
        None
    );
    assert_eq!(
        luminance_classify("[Colors:Window]\nForegroundNormal=1,1,1\n"),
        None
    );
    assert_eq!(
        luminance_classify("[Colors:Window]\nBackgroundNormal=bogus\n"),
        None
    );
    assert_eq!(
        luminance_classify("[Colors:Window]\nBackgroundNormal=9999,9999,9999\n"),
        None
    );
}

#[test]
fn kdeglobals_dark_in_classifies_temp_config() {
    let temp = tempfile::tempdir().unwrap();
    // Dark scheme.
    std::fs::write(
        temp.path().join("kdeglobals"),
        "[Colors:Window]\nBackgroundNormal=37,38,44\n",
    )
    .unwrap();
    assert!(kdeglobals_dark_in(temp.path()));
    // Light scheme.
    std::fs::write(
        temp.path().join("kdeglobals"),
        "[Colors:Window]\nBackgroundNormal=239,240,241\n",
    )
    .unwrap();
    assert!(!kdeglobals_dark_in(temp.path()));
    // Missing file: light by default.
    std::fs::remove_file(temp.path().join("kdeglobals")).unwrap();
    assert!(!kdeglobals_dark_in(temp.path()));
}
