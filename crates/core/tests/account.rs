//! Tests for the account dashboard fetch and the session blob parsing.
//! The HTTP layer runs against a local server so no network is needed.

use std::sync::mpsc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use rusty_drive_core::AccountInfo;
use rusty_drive_core::account::{fetch_account_info, plan_label};
use rusty_drive_core::errors::Error;
use rusty_drive_core::secret::{SessionData, parse_session};

fn session() -> SessionData {
    SessionData {
        uid: "uid-1".into(),
        access_token: "at-1".into(),
    }
}

// ---- plan label ----

#[test]
fn plan_labels_for_known_tiers() {
    assert_eq!(plan_label(0), "Proton Free");
    assert_eq!(plan_label(2), "Proton Drive Plus");
    assert_eq!(plan_label(7), "Proton Unlimited");
    assert_eq!(plan_label(15), "Proton Unlimited");
    assert_eq!(plan_label(31), "Proton Unlimited");
    assert_eq!(plan_label(1), "Proton paid plan");
    assert_eq!(plan_label(5), "Proton paid plan");
    assert_eq!(plan_label(63), "Proton paid plan");
}

// ---- session blob parsing ----

#[test]
fn parses_cli_session_blob() {
    let raw = br#"{"cachePassword":"x","userKeyPassword":"y",
        "session":{"uid":"u","accessToken":"a","refreshToken":"r"}}"#;
    assert_eq!(
        parse_session(raw).unwrap(),
        Some(SessionData {
            uid: "u".into(),
            access_token: "a".into(),
        })
    );
}

#[test]
fn rejects_malformed_or_incomplete_blobs() {
    for raw in [
        &b"not json"[..],
        br#"{"session":{"accessToken":"a"}}"#,
        br#"{"session":{"uid":"u"}}"#,
        br#"{"session":{"uid":"","accessToken":"a"}}"#,
        br#"{}"#,
    ] {
        assert_eq!(parse_session(raw).unwrap(), None, "raw: {raw:?}");
    }
}

// ---- fetch against a local server ----

/// Minimal single-request server: replies with `status`, `body`, and
/// records the request line and headers for assertions.
async fn serve_once(status: &'static str, body: String) -> (String, mpsc::Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let (tx, rx) = mpsc::channel();
    tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("accept");
        let mut buf = vec![0u8; 4096];
        let n = stream.read(&mut buf).await.expect("read");
        tx.send(String::from_utf8_lossy(&buf[..n]).into_owned())
            .expect("send");
        let response = format!(
            "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(response.as_bytes()).await.expect("write");
    });
    (format!("http://{addr}"), rx)
}

const VALID_BODY: &str = r#"{"Code":1000,"User":{
    "Email":"me@proton.me","DisplayName":"Me","UsedSpace":100,"MaxSpace":200,
    "Subscribed":31}}"#;

#[tokio::test]
async fn fetches_account_info() {
    let (base, rx) = serve_once("200 OK", VALID_BODY.into()).await;
    let info = fetch_account_info(&base, &session())
        .await
        .expect("fetch")
        .expect("info");
    assert_eq!(
        info,
        AccountInfo {
            email: "me@proton.me".into(),
            display_name: Some("Me".into()),
            used_space: 100,
            max_space: 200,
            plan: "Proton Unlimited".into(),
        }
    );
    // The request carries the session identity; the body must not leak
    // anything beyond the headers the API expects.
    let request = rx.recv_timeout(Duration::from_secs(2)).expect("request");
    assert!(
        request.starts_with("GET /core/v4/users "),
        "line: {request}"
    );
    assert!(request.contains("x-pm-uid: uid-1"), "line: {request}");
    assert!(
        request.contains("authorization: Bearer at-1"),
        "line: {request}"
    );
    assert!(
        request.to_lowercase().contains("x-pm-appversion:"),
        "line: {request}"
    );
}

#[tokio::test]
async fn stale_session_is_reported() {
    let (base, _rx) = serve_once(
        "401 Unauthorized",
        r#"{"Code":401,"Error":"unauthorized"}"#.into(),
    )
    .await;
    match fetch_account_info(&base, &session()).await {
        Err(Error::SessionStale) => {}
        other => panic!("expected SessionStale, got {other:?}"),
    }
}

#[tokio::test]
async fn server_errors_are_reported() {
    let (base, _rx) = serve_once("500 Internal Server Error", "".into()).await;
    match fetch_account_info(&base, &session()).await {
        Err(Error::Api(msg)) => assert!(msg.contains("500"), "msg: {msg}"),
        other => panic!("expected Api error, got {other:?}"),
    }
}

#[tokio::test]
async fn unexpected_code_is_a_schema_error() {
    let (base, _rx) = serve_once("200 OK", r#"{"Code":2500,"User":{}}"#.into()).await;
    match fetch_account_info(&base, &session()).await {
        Err(Error::Schema(msg)) => assert!(msg.contains("Code"), "msg: {msg}"),
        other => panic!("expected Schema error, got {other:?}"),
    }
}

#[tokio::test]
async fn missing_user_fields_are_schema_errors() {
    for body in [
        r#"{"Code":1000,"User":{"DisplayName":"x","UsedSpace":1,"MaxSpace":2}}"#,
        r#"{"Code":1000,"User":{"Email":"a@b.c","DisplayName":"x","MaxSpace":2}}"#,
        r#"{"Code":1000,"User":{"Email":"a@b.c","DisplayName":"x","UsedSpace":1}}"#,
        r#"{"Code":1000}"#,
    ] {
        let (base, _rx) = serve_once("200 OK", body.into()).await;
        match fetch_account_info(&base, &session()).await {
            Err(Error::Schema(_)) => {}
            other => panic!("body {body}: expected Schema error, got {other:?}"),
        }
    }
}

#[tokio::test]
async fn optional_display_name_and_subscribed_are_optional() {
    let body = r#"{"Code":1000,"User":{"Email":"a@b.c","UsedSpace":1,"MaxSpace":2}}"#;
    let (base, _rx) = serve_once("200 OK", body.into()).await;
    let info = fetch_account_info(&base, &session())
        .await
        .expect("fetch")
        .expect("info");
    assert_eq!(info.display_name, None);
    assert_eq!(info.plan, "Proton Free");
}
