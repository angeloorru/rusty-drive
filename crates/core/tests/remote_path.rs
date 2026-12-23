use rusty_drive_core::RemotePath;

#[test]
fn join_escapes_slash_and_backslash() {
    let p = RemotePath::root().join("foo/bar\\baz").unwrap();
    assert_eq!(p.as_str(), "/my-files/foo\\/bar\\\\baz");
    assert_eq!(p.file_name().as_deref(), Some("foo/bar\\baz"));
    assert_eq!(p.parent().unwrap(), RemotePath::root());
}

#[test]
fn strip_prefix_is_segment_aware() {
    let base = RemotePath::parse("/my-files/docs").unwrap();
    let p = RemotePath::parse("/my-files/docs/a\\/b/c.txt").unwrap();
    assert_eq!(p.strip_prefix(&base).unwrap(), vec!["a/b", "c.txt"]);
    // A sibling with a similar name must not match.
    let other = RemotePath::parse("/my-files/docsX/a").unwrap();
    assert!(other.strip_prefix(&base).is_none());
}

#[test]
fn segments_unescape() {
    let p = RemotePath::parse("/my-files/x\\/y/z").unwrap();
    assert_eq!(p.segments(), vec!["my-files", "x/y", "z"]);
}

#[test]
fn rejects_bad_paths() {
    assert!(RemotePath::parse("relative").is_err());
    assert!(RemotePath::parse("/a//b").is_err());
    assert!(RemotePath::parse("/a/../b").is_err());
    assert!(RemotePath::root().join("..").is_err());
    assert!(RemotePath::root().join("").is_err());
}

#[test]
fn root_handling() {
    assert!(RemotePath::parse("/").unwrap().as_str().is_empty());
    assert_eq!(RemotePath::root().file_name().as_deref(), Some("my-files"));
    assert_eq!(RemotePath::parse("/").unwrap().file_name(), None);
}

#[test]
fn root_sentinel_joins_and_roundtrips_as_absolute_paths() {
    let root = RemotePath::parse("/").unwrap();
    let joined = root.join("my-files").unwrap();
    assert_eq!(joined.as_str(), "/my-files");
    assert_eq!(joined, RemotePath::root());

    let sibling = RemotePath::root().parent().unwrap().join("trash").unwrap();
    assert_eq!(sibling.as_str(), "/trash");
    assert_eq!(RemotePath::parse(sibling.as_str()).unwrap(), sibling);

    assert!(root.segments().is_empty());
    assert_eq!(root.join("a").unwrap().as_str(), "/a");
}

#[test]
fn display_roundtrips() {
    let p = RemotePath::parse("/my-files/docs").unwrap();
    assert_eq!(p.to_string(), "/my-files/docs");
}

#[test]
fn trailing_slash_and_whitespace_are_tolerated() {
    assert_eq!(
        RemotePath::parse("/my-files/ ").unwrap().as_str(),
        "/my-files"
    );
    assert_eq!(
        RemotePath::parse("  /my-files  ").unwrap().as_str(),
        "/my-files"
    );
}

#[test]
fn escaped_trailing_slash_in_name_roundtrips() {
    let joined = RemotePath::root().join("foo/").unwrap();
    assert_eq!(joined.as_str(), "/my-files/foo\\/");
    assert_eq!(joined.file_name().as_deref(), Some("foo/"));
    assert_eq!(joined.parent().unwrap(), RemotePath::root());

    let parsed = RemotePath::parse(joined.as_str()).unwrap();
    assert_eq!(parsed, joined);
    assert_eq!(parsed.as_str(), "/my-files/foo\\/");
    assert_eq!(parsed.file_name().as_deref(), Some("foo/"));
    assert_eq!(parsed.parent().unwrap(), RemotePath::root());

    // A genuinely delimited trailing slash is still stripped.
    assert_eq!(RemotePath::parse("/my-files/foo\\//").unwrap(), joined);
}

#[test]
fn empty_and_bad_inputs_are_rejected() {
    assert!(RemotePath::parse("").is_err());
    assert!(RemotePath::parse("   ").is_err());
}

#[test]
fn strip_prefix_equal_paths_yield_empty_suffix() {
    let base = RemotePath::parse("/my-files/docs").unwrap();
    let same = RemotePath::parse("/my-files/docs").unwrap();
    assert_eq!(same.strip_prefix(&base).unwrap(), Vec::<String>::new());
    let child = RemotePath::parse("/my-files/docs/a.txt").unwrap();
    assert_eq!(child.strip_prefix(&base).unwrap(), vec!["a.txt"]);
}

#[test]
fn file_name_unescapes_trailing_backslash() {
    let p = RemotePath::root().join("a\\").unwrap();
    assert_eq!(p.file_name().as_deref(), Some("a\\"));
    let round = RemotePath::parse(p.as_str()).unwrap();
    assert_eq!(round.file_name().as_deref(), Some("a\\"));
}
