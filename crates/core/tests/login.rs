use rusty_drive_core::login::*;

#[test]
fn extracts_url_from_json_and_raw_lines() {
    assert_eq!(
        extract_sign_in_url(r#"{"signInUrl":"https://account.proton.me/login?x=1"}"#),
        Some("https://account.proton.me/login?x=1".into())
    );
    assert_eq!(
        extract_sign_in_url("Visit https://account.proton.me/a?b=1 to continue"),
        Some("https://account.proton.me/a?b=1".into())
    );
    assert_eq!(extract_sign_in_url("no url here"), None);
    // Non-https URLs are rejected.
    assert_eq!(
        extract_sign_in_url(r#"{"url":"http://insecure.example.com"}"#),
        None
    );
    // Null or wrong-typed aliases fall through to later ones.
    assert_eq!(
        extract_sign_in_url(r#"{"signInUrl":null,"url":"https://account.proton.me/login?x=2"}"#),
        Some("https://account.proton.me/login?x=2".into())
    );
}

#[test]
fn stderr_buffer_is_bounded_and_keeps_tail() {
    let mut buf = StderrBuf::new(512);
    buf.push(&vec![b'a'; 100_000]);
    assert_eq!(buf.buf.len(), 512 * 4);
    assert_eq!(buf.tail().chars().count(), 512);
    let mut small = StderrBuf::new(0);
    small.push(b"hello");
    assert_eq!(small.tail(), "hello");
}

#[test]
fn stderr_buffer_exposes_full_text_and_tail() {
    let mut buf = StderrBuf::new(512);
    buf.push(b"error: keyring unavailable\n");
    buf.push(&vec![b'x'; 1500]);
    let full = buf.full();
    assert!(full.starts_with("error: keyring unavailable"), "{full}");
    assert!(full.contains("keyring"));
    let tail = buf.tail();
    assert_eq!(tail.chars().count(), 512);
    assert!(!tail.contains("keyring"), "{tail}");
}

#[tokio::test]
async fn fake_attempt_behaves_completed() {
    let mut attempt = LoginAttempt::fake();
    assert!(!attempt.is_running());
    assert_eq!(attempt.wait_for_sign_in_url().await.unwrap(), None);
    attempt.cancel(); // no-op, must not panic
    let exit = attempt.wait_exit().await.unwrap();
    assert!(exit.success);
}
