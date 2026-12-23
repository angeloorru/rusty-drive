use rusty_drive::version::*;

#[test]
fn current_when_equal() {
    assert_eq!(freshness("0.9.0", "0.9.0"), Some(CliFreshness::Current));
}

#[test]
fn outdated_when_installed_older() {
    assert_eq!(freshness("0.8.9", "0.9.0"), Some(CliFreshness::Outdated));
}

#[test]
fn newer_when_installed_newer() {
    assert_eq!(freshness("0.9.1", "0.9.0"), Some(CliFreshness::Newer));
    assert_eq!(freshness("0.10.0", "0.9.0"), Some(CliFreshness::Newer));
}

#[test]
fn zero_padded_components_compare_equal() {
    assert_eq!(freshness("0.9", "0.9.0"), Some(CliFreshness::Current));
}

#[test]
fn unparseable_versions_are_none() {
    for (a, b) in [
        ("", "0.9.0"),
        ("0.9.0-rc1", "0.9.0"),
        ("abc", "0.9.0"),
        ("0.9.0", ""),
        ("0.9.0", "x.y.z"),
    ] {
        assert_eq!(freshness(a, b), None, "{a:?} vs {b:?}");
    }
}

#[test]
fn tested_constant_matches_the_pin() {
    assert_eq!(
        freshness("0.9.0", CLI_TESTED_VERSION),
        Some(CliFreshness::Current)
    );
}
