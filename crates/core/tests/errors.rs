use rusty_drive_core::errors::*;

#[test]
fn classifies_known_texts() {
    let cases: &[(&str, CliErrorKind)] = &[
        (
            "Cannot create an item in a locked collection",
            CliErrorKind::Keyring,
        ),
        ("Cannot autolaunch D-Bus without X11", CliErrorKind::Keyring),
        (
            "Session expired, please log in again",
            CliErrorKind::NotAuthenticated,
        ),
        // Exact probed 0.9.0 messages:
        ("You need to login first", CliErrorKind::NotAuthenticated),
        (
            "Node not found: __pdw_probe_does_not_exist__",
            CliErrorKind::NotFound,
        ),
        ("getaddrinfo ENOTFOUND api.proton.me", CliErrorKind::Offline),
        ("429 Too Many Requests", CliErrorKind::Throttled),
        ("Storage quota exceeded", CliErrorKind::Quota),
        ("No such node: /my-files/x", CliErrorKind::NotFound),
        ("something entirely unexpected", CliErrorKind::Generic),
        // Bare banner = transient CLI failure (cache-lock contention).
        (
            "========================================",
            CliErrorKind::Throttled,
        ),
    ];
    for (text, want) in cases {
        assert_eq!(classify(text), *want, "text: {text}");
    }
}

#[test]
fn paths_do_not_override_not_found() {
    assert_eq!(
        classify("Node not found: /my-files/keyring"),
        CliErrorKind::NotFound
    );
    assert_eq!(
        classify("Node not found: /my-files/quota"),
        CliErrorKind::NotFound
    );
    assert_eq!(
        classify("No such node: /my-files/quota/IMG_401.jpg"),
        CliErrorKind::NotFound
    );
    assert_eq!(
        classify("Node not found: /my-files/IMG_401.jpg"),
        CliErrorKind::NotFound
    );
}

#[test]
fn phrase_needles_match_whole_words_only() {
    assert_eq!(classify("Storage quota exceeded"), CliErrorKind::Quota);
    assert_eq!(classify("error in quotafile.txt"), CliErrorKind::Generic);
    assert_eq!(classify("request was throttled"), CliErrorKind::Throttled);
    assert_eq!(classify("rate limited by server"), CliErrorKind::Throttled);
    assert_eq!(classify("got 429"), CliErrorKind::Throttled);
}

#[test]
fn status_codes_match_only_standalone_tokens() {
    assert_eq!(
        classify("Node not found: /my-files/IMG_401.jpg"),
        CliErrorKind::NotFound
    );
    assert_eq!(
        classify("No such node: /my-files/photo-429.jpg"),
        CliErrorKind::NotFound
    );
    assert_eq!(
        classify("request failed with status 401"),
        CliErrorKind::NotAuthenticated
    );
    assert_eq!(classify("got code 429"), CliErrorKind::Throttled);
    assert_eq!(classify("got code 404"), CliErrorKind::NotFound);
    assert_eq!(classify("file 401.bak"), CliErrorKind::Generic);
}

#[test]
fn auth_takes_precedence_over_offline() {
    // "token" plus network words should still read as auth.
    assert_eq!(
        classify("refresh token invalid: network error"),
        CliErrorKind::NotAuthenticated
    );
}

#[test]
fn helpers_classify_offline_and_auth() {
    let offline = Error::CliFailed {
        code: Some(1),
        kind: CliErrorKind::Offline,
        stderr: "getaddrinfo ENOTFOUND api.proton.me".into(),
    };
    assert_eq!(offline.kind(), Some(CliErrorKind::Offline));
    assert!(!offline.is_not_authenticated());
    assert!(offline.is_offline());
    assert!(Error::Timeout.is_offline());

    let auth = Error::CliFailed {
        code: Some(1),
        kind: CliErrorKind::NotAuthenticated,
        stderr: "You need to login first".into(),
    };
    assert!(auth.is_not_authenticated());
    assert!(!auth.is_offline());

    assert_eq!(Error::Timeout.kind(), None);
    assert_eq!(Error::Other("x".into()).kind(), None);
}

#[test]
fn display_messages_are_stable() {
    let e = Error::CliFailed {
        code: Some(1),
        kind: CliErrorKind::Generic,
        stderr: "boom".into(),
    };
    assert!(e.to_string().contains("boom"), "{}", e);
    assert_eq!(Error::Timeout.to_string(), "Operation timed out");
}

#[test]
fn error_kind_display_names_are_stable() {
    use rusty_drive_core::CliErrorKind as K;
    let cases = [
        (K::NotAuthenticated, "not authenticated"),
        (K::Keyring, "keyring"),
        (K::Offline, "offline"),
        (K::Throttled, "throttled"),
        (K::Quota, "quota"),
        (K::NotFound, "not found"),
        (K::Generic, "unknown"),
    ];
    for (kind, text) in cases {
        assert_eq!(kind.to_string(), text);
    }
}
