//! Subprocess-level tests: drive the real spawn/kill/parse machinery against
//! the mock CLI script (`tests/fixtures/cli/mock-cli.sh`). No network, no
//! Proton account.

use std::path::{Path, PathBuf};
use std::time::Duration;

use proton_drive_core::{CliErrorKind, DriveCli, Error, RemotePath, SubprocessCli};

fn mock_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/cli/mock-cli.sh")
}

fn mock_cli(scenario: &str) -> SubprocessCli {
    let mut env = proton_drive_core::subprocess::CliEnv::default();
    env.extra_env
        .push(("PDW_MOCK_SCENARIO".into(), scenario.into()));
    SubprocessCli::new(mock_path()).with_env(env)
}

#[tokio::test]
async fn list_parses_nodes() {
    let cli = mock_cli("list");
    let nodes = cli.list(&RemotePath::root()).await.unwrap();
    assert_eq!(nodes.len(), 2);
    assert_eq!(nodes[0].name.as_deref(), Some("a.txt"));
    assert_eq!(nodes[0].node_type, proton_drive_core::NodeType::File);
    assert_eq!(
        nodes[0].modification_time.as_deref(),
        Some("2026-01-01T00:00:00.000Z")
    );
    assert_eq!(nodes[1].name.as_deref(), Some("docs"));
    assert_eq!(nodes[1].node_type, proton_drive_core::NodeType::Folder);
}

#[tokio::test]
async fn failure_classified_not_authenticated() {
    let cli = mock_cli("auth-error");
    let err = cli.info(&RemotePath::root()).await.unwrap_err();
    assert_eq!(err.kind(), Some(CliErrorKind::NotAuthenticated));
    // The trait default liveness probe turns it into `false`, not an error.
    assert!(!cli.is_authenticated().await.unwrap());
}

#[tokio::test]
async fn failure_classified_offline() {
    let cli = mock_cli("offline");
    let err = cli.list(&RemotePath::root()).await.unwrap_err();
    assert_eq!(err.kind(), Some(CliErrorKind::Offline));
    // Offline during the liveness probe is an error, not "logged out".
    assert!(cli.is_authenticated().await.is_err());
}

#[tokio::test]
async fn non_json_output_is_schema_error() {
    let cli = mock_cli("no-json");
    let err = cli.list(&RemotePath::root()).await.unwrap_err();
    assert!(matches!(err, Error::Schema(_)), "got: {err:?}");
}

#[tokio::test]
async fn oversized_output_is_capped() {
    let cli = mock_cli("flood").with_caps(1024, 1024);
    let err = cli.list(&RemotePath::root()).await.unwrap_err();
    assert!(matches!(err, Error::OutputOverflow(1024)), "got: {err:?}");
}

#[tokio::test]
async fn slow_command_times_out() {
    let cli = mock_cli("slow").with_command_timeout(Duration::from_millis(500));
    let start = std::time::Instant::now();
    let err = cli.list(&RemotePath::root()).await.unwrap_err();
    assert!(matches!(err, Error::Timeout), "got: {err:?}");
    // The 30-second mock must have been killed, not awaited.
    assert!(start.elapsed() < Duration::from_secs(5));
}

#[tokio::test]
async fn login_streams_url_then_cancel_kills_group() {
    let cli = mock_cli("login-url");
    let mut attempt = cli.login().await.unwrap();
    let url = attempt.wait_for_sign_in_url().await.unwrap();
    let url = url.expect("sign-in URL in mock output");
    assert!(url.starts_with("https://") && url.contains("mock=1"));
    assert!(attempt.is_running());
    attempt.cancel();
    let exit = attempt.wait_exit().await.unwrap();
    assert!(!exit.success, "cancelled login must not report success");
}

#[tokio::test]
async fn login_that_exits_after_url_is_success() {
    let cli = mock_cli("login-linger");
    let mut attempt = cli.login().await.unwrap();
    assert!(attempt.wait_for_sign_in_url().await.unwrap().is_some());
    let exit = attempt.wait_exit().await.unwrap();
    assert!(exit.success);
}

#[tokio::test]
async fn version_parses_leniently_from_any_output() {
    let cli = mock_cli("ok");
    let v = cli.version().await.unwrap();
    assert!(v.cli.is_empty(), "mock banner has no cli-drive@ token");
}
