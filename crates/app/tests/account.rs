//! Tests for the account dashboard fetch orchestration
//! (`service::account`): every path is driven with a scripted session
//! source, a local HTTP server, and the mock CLI, so no keyring or
//! network is needed.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use rusty_drive::service::account::{AccountUpdate, SessionSource, fetch_update};
use rusty_drive::settings::AccountCache;
use rusty_drive::uistate::AccountUi;
use rusty_drive_core::SubprocessCli;
use rusty_drive_core::secret::SessionData;

/// Serializes env-mutating tests (env is process-global; never hold a
/// std Mutex across await).
static ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Sets env vars for the test duration, restoring them on drop.
struct TestEnv {
    saved: Vec<(&'static str, Option<std::ffi::OsString>)>,
}

impl TestEnv {
    fn new() -> Self {
        Self { saved: Vec::new() }
    }

    fn set(&mut self, key: &'static str, value: &str) {
        // SAFETY: serialized by ENV_LOCK, single-threaded test runtime.
        let old = std::env::var_os(key);
        unsafe { std::env::set_var(key, value) };
        self.saved.push((key, old));
    }
}

impl Drop for TestEnv {
    fn drop(&mut self) {
        for (key, old) in self.saved.drain(..).rev() {
            // SAFETY: serialized by ENV_LOCK, single-threaded test runtime.
            match old {
                Some(v) => unsafe { std::env::set_var(key, v) },
                None => unsafe { std::env::remove_var(key) },
            }
        }
    }
}

/// Env pointing at the mock CLI in the drive scenario (the liveness
/// probe succeeds).
fn mock_env() -> TestEnv {
    let mut env = TestEnv::new();
    env.set("RD_MOCK_SCENARIO", "drive");
    env
}

fn probe_cli() -> Arc<SubprocessCli> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../core/tests/fixtures/cli/mock-cli.sh");
    Arc::new(SubprocessCli::new(path))
}

/// Session source that hands out the queued values one by one.
struct ScriptedSource {
    queue: Mutex<VecDeque<Option<SessionData>>>,
}

impl ScriptedSource {
    fn new(queue: Vec<Option<SessionData>>) -> Self {
        Self {
            queue: Mutex::new(queue.into()),
        }
    }
}

impl SessionSource for ScriptedSource {
    fn load(&self) -> impl std::future::Future<Output = Option<SessionData>> {
        let next = self
            .queue
            .lock()
            .expect("queue")
            .pop_front()
            .unwrap_or(None);
        async move { next }
    }
}

fn session() -> SessionData {
    SessionData {
        uid: "uid-1".into(),
        access_token: "at-1".into(),
    }
}

fn cache() -> AccountCache {
    AccountCache {
        info: AccountUi {
            email: "cached@proton.me".into(),
            display_name: None,
            used_space: 1,
            max_space: 2,
            plan: "Proton Free".into(),
            stale: false,
            updated_at: Some(1_700_000_000),
        },
    }
}

/// Minimal server serving the given responses in order; each request is
/// answered with `status` and `body`.
async fn scripted_server(responses: Vec<(&'static str, String)>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        for (status, body) in responses {
            let (mut stream, _) = listener.accept().await.expect("accept");
            let mut buf = vec![0u8; 4096];
            let _ = stream.read(&mut buf).await.expect("read");
            let response = format!(
                "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(response.as_bytes()).await.expect("write");
        }
    });
    format!("http://{addr}")
}

const VALID_BODY: &str = r#"{"Code":1000,"User":{
    "Email":"me@proton.me","DisplayName":"Me","UsedSpace":100,"MaxSpace":200,
    "Subscribed":31}}"#;

fn fresh_fields(update: &AccountUpdate) -> Option<&AccountUi> {
    match update {
        AccountUpdate::Fresh(info) => Some(info),
        _ => None,
    }
}

#[tokio::test]
async fn fresh_fetch_produces_live_values() {
    let _lock = ENV_LOCK.lock().await;
    let _env = mock_env();
    let base = scripted_server(vec![("200 OK", VALID_BODY.into())]).await;
    let update = fetch_update(
        &probe_cli(),
        &base,
        &ScriptedSource::new(vec![Some(session())]),
        None,
    )
    .await;
    let info = fresh_fields(&update).expect("fresh");
    assert_eq!(info.email, "me@proton.me");
    assert_eq!(info.plan, "Proton Unlimited");
    assert!(!info.stale);
    assert!(info.updated_at.is_some());
}

#[tokio::test]
async fn no_session_and_no_cache_hides_the_panel() {
    let _lock = ENV_LOCK.lock().await;
    let _env = mock_env();
    let base = scripted_server(vec![]).await;
    let update = fetch_update(&probe_cli(), &base, &ScriptedSource::new(vec![None]), None).await;
    assert!(matches!(update, AccountUpdate::None));
}

#[tokio::test]
async fn no_session_falls_back_to_cached_values() {
    let _lock = ENV_LOCK.lock().await;
    let _env = mock_env();
    let base = scripted_server(vec![]).await;
    let update = fetch_update(
        &probe_cli(),
        &base,
        &ScriptedSource::new(vec![None]),
        Some(cache()),
    )
    .await;
    match update {
        AccountUpdate::Stale(info) => {
            assert!(info.stale);
            assert_eq!(info.email, "cached@proton.me");
            assert_eq!(info.updated_at, Some(1_700_000_000));
        }
        other => panic!("expected stale fallback, got {other:?}"),
    }
}

#[tokio::test]
async fn stale_session_probes_the_cli_and_retries() {
    let _lock = ENV_LOCK.lock().await;
    let _env = mock_env();
    // First request: 401 (stale token). After the CLI probe refreshes
    // the stored session, the retry succeeds.
    let base = scripted_server(vec![
        (
            "401 Unauthorized",
            r#"{"Code":401,"Error":"unauthorized"}"#.into(),
        ),
        ("200 OK", VALID_BODY.into()),
    ])
    .await;
    let update = fetch_update(
        &probe_cli(),
        &base,
        &ScriptedSource::new(vec![Some(session()), Some(session())]),
        None,
    )
    .await;
    let info = fresh_fields(&update).expect("fresh after retry");
    assert_eq!(info.email, "me@proton.me");
}

#[tokio::test]
async fn stale_session_with_failed_retry_falls_back_to_cache() {
    let _lock = ENV_LOCK.lock().await;
    let _env = mock_env();
    let base = scripted_server(vec![
        (
            "401 Unauthorized",
            r#"{"Code":401,"Error":"unauthorized"}"#.into(),
        ),
        ("500 Internal Server Error", "".into()),
    ])
    .await;
    let update = fetch_update(
        &probe_cli(),
        &base,
        &ScriptedSource::new(vec![Some(session()), Some(session())]),
        Some(cache()),
    )
    .await;
    match update {
        AccountUpdate::Stale(info) => assert!(info.stale),
        other => panic!("expected stale fallback, got {other:?}"),
    }
}

#[tokio::test]
async fn stale_session_with_no_session_after_probe_falls_back() {
    let _lock = ENV_LOCK.lock().await;
    let _env = mock_env();
    // The probe ran but the session disappeared (e.g. the CLI signed
    // out): fall back without a retry.
    let base = scripted_server(vec![(
        "401 Unauthorized",
        r#"{"Code":401,"Error":"unauthorized"}"#.into(),
    )])
    .await;
    let update = fetch_update(
        &probe_cli(),
        &base,
        &ScriptedSource::new(vec![Some(session()), None]),
        Some(cache()),
    )
    .await;
    match update {
        AccountUpdate::Stale(info) => assert!(info.stale),
        other => panic!("expected stale fallback, got {other:?}"),
    }
}

#[tokio::test]
async fn server_error_falls_back_to_cache() {
    let _lock = ENV_LOCK.lock().await;
    let _env = mock_env();
    let base = scripted_server(vec![("503 Service Unavailable", "".into())]).await;
    let update = fetch_update(
        &probe_cli(),
        &base,
        &ScriptedSource::new(vec![Some(session())]),
        Some(cache()),
    )
    .await;
    match update {
        AccountUpdate::Stale(info) => assert!(info.stale),
        other => panic!("expected stale fallback, got {other:?}"),
    }
}
