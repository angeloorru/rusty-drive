//! URL decoding edge cases.

use std::path::PathBuf;

use rusty_drive::url::{file_url_to_path, percent_decode, percent_encode_path};

#[test]
fn percent_decode_handles_case_escapes_and_invalid_hex() {
    assert_eq!(percent_decode("%2f"), "/", "lowercase hex");
    assert_eq!(percent_decode("%2F"), "/", "uppercase hex");
    assert_eq!(percent_decode("%41%42"), "AB", "digits");
    assert_eq!(percent_decode("%zz"), "%zz", "invalid hex kept verbatim");
    assert_eq!(percent_decode("100%"), "100%", "dangling percent kept");
    assert_eq!(percent_decode("a%b"), "a%b", "truncated escape kept");
}

#[test]
fn file_url_rejects_non_file_schemes() {
    assert!(file_url_to_path("https://example.com/x").is_none());
    assert!(file_url_to_path("/no/scheme").is_none());
    assert_eq!(
        file_url_to_path("file:///tmp/a%20b").unwrap(),
        PathBuf::from("/tmp/a b")
    );
}

#[test]
fn file_url_with_a_host_is_rejected() {
    assert_eq!(file_url_to_path("file://host/home/you/x"), None);
}

#[test]
fn percent_encode_path_encodes_url_breaking_bytes() {
    assert_eq!(percent_encode_path("/home/ao/Drive"), "/home/ao/Drive");
    assert_eq!(
        percent_encode_path("/home/a b/x#y?z.png"),
        "/home/a%20b/x%23y%3Fz.png"
    );
    assert_eq!(percent_encode_path("/caf\u{e9}/x.png"), "/caf%C3%A9/x.png");
}
