//! Subprocess-level tests: drive the real spawn/kill/parse machinery against
//! the mock CLI script (`tests/fixtures/cli/mock-cli.sh`). No network, no
//! real account.

use std::path::{Path, PathBuf};
use std::time::Duration;

use rusty_drive_core::{CliErrorKind, DriveCli, Error, RemotePath, SubprocessCli};

fn mock_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/cli/mock-cli.sh")
}

fn mock_cli(scenario: &str) -> SubprocessCli {
    let mut env = rusty_drive_core::subprocess::CliEnv::default();
    env.extra_env
        .push(("RD_MOCK_SCENARIO".into(), scenario.into()));
    SubprocessCli::new(mock_path()).with_env(env)
}

#[tokio::test]
async fn list_parses_nodes() {
    let cli = mock_cli("list");
    let nodes = cli.list(&RemotePath::root()).await.unwrap();
    assert_eq!(nodes.len(), 2);
    assert_eq!(nodes[0].name.as_deref(), Some("a.txt"));
    assert_eq!(nodes[0].node_type, rusty_drive_core::NodeType::File);
    assert_eq!(
        nodes[0].modification_time.as_deref(),
        Some("2026-01-01T00:00:00.000Z")
    );
    assert_eq!(nodes[1].name.as_deref(), Some("docs"));
    assert_eq!(nodes[1].node_type, rusty_drive_core::NodeType::Folder);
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
async fn login_drains_full_pipes_while_waiting() {
    let cli = mock_cli("login-flood").with_caps(1024 * 1024, 1024);
    let done = tokio::time::timeout(Duration::from_secs(10), async {
        let mut attempt = cli.login().await.unwrap();
        let url = attempt.wait_for_sign_in_url().await.unwrap();
        assert!(url.is_some());
        attempt.wait_exit().await.unwrap()
    })
    .await
    .expect("login deadlocked on a full pipe");
    assert!(done.success);
    assert!(done.stderr_tail.chars().count() <= 1024);
    assert!(done.stderr_tail.contains('e'));
}

#[tokio::test]
async fn failed_command_classified_from_full_stderr() {
    let cli = mock_cli("verbose-auth-error");
    let err = cli.info(&RemotePath::root()).await.unwrap_err();
    assert_eq!(err.kind(), Some(CliErrorKind::NotAuthenticated));
}

#[tokio::test]
async fn trash_item_failure_is_an_error() {
    let cli = mock_cli("trash-partial");
    let err = cli
        .trash(&[RemotePath::root().join("docs").unwrap()])
        .await
        .unwrap_err();
    assert!(err.to_string().contains("n2"), "got: {err:?}");
}

#[tokio::test]
async fn version_parses_leniently_from_any_output() {
    let cli = mock_cli("ok");
    let v = cli.version().await.unwrap();
    assert!(v.cli.is_empty(), "mock banner has no cli-drive@ token");
}

#[tokio::test]
async fn login_drain_keeps_pipes_flowing_after_url() {
    let cli = mock_cli("login-flood").with_caps(1024 * 1024, 1024);
    let done = tokio::time::timeout(Duration::from_secs(10), async {
        let mut attempt = cli.login().await.unwrap();
        let url = attempt.wait_for_sign_in_url().await.unwrap();
        assert!(url.is_some());
        // Re-arm drain repeatedly with a sleep arm, like the app does.
        let mut rounds = 0u32;
        loop {
            tokio::select! {
                _ = attempt.drain() => break,
                _ = tokio::time::sleep(Duration::from_millis(20)) => {
                    rounds += 1;
                    assert!(rounds < 250, "drain never reached EOF");
                }
            }
        }
        attempt.wait_exit().await.unwrap()
    })
    .await
    .expect("login deadlocked on a full pipe");
    assert!(done.success);
}

#[tokio::test]
async fn dropping_drain_future_keeps_login_child_alive() {
    let cli = mock_cli("login-url");
    let mut attempt = cli.login().await.unwrap();
    let url = attempt.wait_for_sign_in_url().await.unwrap();
    assert!(url.is_some());
    let _ = tokio::time::timeout(Duration::from_millis(50), attempt.drain()).await;
    assert!(
        attempt.is_running(),
        "dropping drain must not kill the child"
    );
    attempt.cancel();
    let exit = attempt.wait_exit().await.unwrap();
    assert!(!exit.success);
}

#[tokio::test]
async fn login_oversized_stdout_line_is_bounded_error() {
    let cli = mock_cli("login-huge-line").with_caps(1024, 1024);
    let mut attempt = cli.login().await.unwrap();
    let err = attempt.wait_for_sign_in_url().await.unwrap_err();
    assert!(matches!(err, Error::OutputOverflow(1024)), "got: {err:?}");
}

#[tokio::test]
async fn login_failure_classified_from_full_stderr() {
    let cli = mock_cli("login-auth-error").with_caps(1024 * 1024, 512);
    let attempt = cli.login().await.unwrap();
    let exit = attempt.wait_exit().await.unwrap();
    assert!(!exit.success);
    assert_eq!(exit.kind, CliErrorKind::NotAuthenticated);
    assert!(
        !exit.stderr_tail.contains("login first"),
        "tail should only hold the trailing bytes: {}",
        exit.stderr_tail
    );
}

#[tokio::test]
async fn output_eof_grace_after_child_exit() {
    let cli = mock_cli("orphan-pipe").with_eof_grace(Duration::from_millis(200));
    let start = std::time::Instant::now();
    let node = cli.info(&RemotePath::root()).await.unwrap();
    assert_eq!(node.uid, "n1");
    assert!(
        start.elapsed() < Duration::from_secs(3),
        "waited {:?} for EOF on inherited pipes",
        start.elapsed()
    );
}

#[tokio::test]
async fn create_folder_accepts_wrapper_and_direct_folder_node() {
    let wrapped = mock_cli("create-wrapped")
        .create_folder(&RemotePath::root(), "docs")
        .await
        .unwrap();
    assert_eq!(wrapped.uid, "n9");

    // A direct node with its own `folder` metadata field must not be
    // mistaken for a wrapper.
    let direct = mock_cli("create-direct-folder-field")
        .create_folder(&RemotePath::root(), "docs")
        .await
        .unwrap();
    assert_eq!(direct.uid, "n3");
}

// ---- argv-aware `drive` scenario: one trait method per test ----

fn drive_cli() -> SubprocessCli {
    let mut env = rusty_drive_core::subprocess::CliEnv::default();
    env.extra_env
        .push(("RD_MOCK_SCENARIO".into(), "drive".into()));
    SubprocessCli::new(mock_path()).with_env(env)
}

#[tokio::test]
async fn version_parses_the_full_banner() {
    let v = drive_cli().version().await.unwrap();
    assert_eq!(v.cli, "0.9.0+75612299");
    assert_eq!(v.sdk, "0.22.2+75612299");
}

#[tokio::test]
async fn size_parses_bytes() {
    assert_eq!(drive_cli().size(&RemotePath::root()).await.unwrap(), 42);
}

#[tokio::test]
async fn create_folder_parses_node() {
    let node = drive_cli()
        .create_folder(&RemotePath::root(), "docs")
        .await
        .unwrap();
    assert_eq!(node.name.as_deref(), Some("docs"));
}

#[tokio::test]
async fn upload_and_download_parse_summaries() {
    let tmp = tempfile::tempdir().unwrap();
    let local = tmp.path().join("a.txt");
    std::fs::write(&local, b"hello").unwrap();
    let opts = rusty_drive_core::UploadOpts {
        file_conflict: rusty_drive_core::UploadFileStrategy::CreateNewRevision,
        folder_conflict: rusty_drive_core::UploadFolderStrategy::Merge,
        skip_thumbnails: true,
    };
    let summary = drive_cli()
        .upload(std::slice::from_ref(&local), &RemotePath::root(), &opts)
        .await
        .unwrap();
    assert!(summary.ok(), "{summary:?}");

    let dopts = rusty_drive_core::DownloadOpts {
        file_conflict: rusty_drive_core::DownloadFileStrategy::Rename,
        folder_conflict: rusty_drive_core::DownloadFolderStrategy::Merge,
    };
    let summary = drive_cli()
        .download(
            &[RemotePath::root().join("a.txt").unwrap()],
            tmp.path(),
            &dopts,
        )
        .await
        .unwrap();
    assert!(summary.ok(), "{summary:?}");
}

#[tokio::test]
async fn rename_move_trash_restore_and_logout_succeed() {
    let cli = drive_cli();
    cli.rename(&RemotePath::root().join("a.txt").unwrap(), "b.txt")
        .await
        .unwrap();
    cli.move_nodes(
        &[RemotePath::root().join("b.txt").unwrap()],
        &RemotePath::root().join("docs").unwrap(),
    )
    .await
    .unwrap();
    cli.trash(&[RemotePath::root().join("docs").unwrap()])
        .await
        .unwrap();
    cli.restore(&[RemotePath::root().join("docs").unwrap()])
        .await
        .unwrap();
    cli.logout().await.unwrap();
}

// ---- Flatpak host-spawn mode ----

/// Serializes tests that mutate PATH (async: the guard is held across
/// CLI spawn awaits).
static PATH_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct PathGuard {
    old: Option<std::ffi::OsString>,
}

impl PathGuard {
    /// Prepend `dir` to PATH, restoring it on drop.
    fn prepend(dir: &Path) -> Self {
        let old = std::env::var_os("PATH");
        let mut paths = vec![dir.to_path_buf()];
        if let Some(old) = &old {
            paths.extend(std::env::split_paths(old));
        }
        // SAFETY: serialized by PATH_LOCK; single-threaded test env.
        unsafe {
            std::env::set_var("PATH", std::env::join_paths(paths).unwrap());
        }
        Self { old }
    }
}

impl Drop for PathGuard {
    fn drop(&mut self) {
        // SAFETY: serialized by PATH_LOCK.
        match &self.old {
            Some(v) => unsafe { std::env::set_var("PATH", v) },
            None => unsafe { std::env::remove_var("PATH") },
        }
    }
}

#[tokio::test]
async fn flatpak_host_spawn_forwards_env_and_runs() {
    let _lock = PATH_LOCK.lock().await;
    let tmp = tempfile::tempdir().unwrap();
    // A fake flatpak-spawn that logs its argv and prints a folder node.
    let log = tmp.path().join("spawn.log");
    let script = tmp.path().join("flatpak-spawn");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\necho '{{\"uid\":\"n1\",\"type\":\"folder\",\"name\":\"my-files\"}}'\n",
            log.display()
        ),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let _guard = PathGuard::prepend(tmp.path());

    let env = rusty_drive_core::subprocess::CliEnv {
        credentials_store: Some("pass".into()),
        cache_dir: Some(PathBuf::from("/cache/x")),
        log_level: None,
        extra_env: vec![("RD_MOCK_SCENARIO".into(), "drive".into())],
    };
    let cli = SubprocessCli::new(mock_path())
        .with_env(env)
        .with_spawn_mode(rusty_drive_core::subprocess::SpawnMode::FlatpakHost);

    let node = cli.info(&RemotePath::root()).await.unwrap();
    assert_eq!(node.uid, "n1");

    let log = std::fs::read_to_string(&log).unwrap();
    assert!(log.starts_with("--host\n"), "log: {log}");
    assert!(
        log.contains("--env=PROTON_DRIVE_CREDENTIALS_STORE=pass\n"),
        "log: {log}"
    );
    assert!(
        log.contains("--env=PROTON_DRIVE_CACHE_DIR=/cache/x\n"),
        "log: {log}"
    );
    assert!(log.contains("--env=RD_MOCK_SCENARIO=drive\n"), "log: {log}");
    assert!(
        log.contains(&mock_path().display().to_string()),
        "log: {log}"
    );
}

#[tokio::test]
async fn flatpak_host_spawn_missing_launcher_errors() {
    let _lock = PATH_LOCK.lock().await;
    let tmp = tempfile::tempdir().unwrap();
    let _guard = PathGuard::prepend(tmp.path());
    let cli = SubprocessCli::new(mock_path())
        .with_spawn_mode(rusty_drive_core::subprocess::SpawnMode::FlatpakHost);
    let err = cli.info(&RemotePath::root()).await.unwrap_err();
    assert!(matches!(err, Error::Launch(_)), "got: {err:?}");
}

#[tokio::test]
async fn login_long_newline_terminated_line_is_bounded_error() {
    let cli = mock_cli("login-long-line").with_caps(1024, 1024);
    let mut attempt = cli.login().await.unwrap();
    let err = attempt.wait_for_sign_in_url().await.unwrap_err();
    assert!(matches!(err, Error::OutputOverflow(1024)), "got: {err:?}");
}

#[tokio::test]
async fn login_strips_crlf_before_url_extraction() {
    let cli = mock_cli("login-crlf");
    let mut attempt = cli.login().await.unwrap();
    let url = attempt.wait_for_sign_in_url().await.unwrap();
    assert_eq!(
        url.as_deref(),
        Some("https://account.proton.me/login?crlf=1")
    );
}

#[tokio::test]
async fn login_finds_url_in_unterminated_trailing_line() {
    let cli = mock_cli("login-cr-no-newline");
    let mut attempt = cli.login().await.unwrap();
    let url = attempt.wait_for_sign_in_url().await.unwrap();
    assert_eq!(url.as_deref(), Some("https://account.proton.me/login?cr=1"));
}

#[tokio::test]
async fn login_without_url_exhausts_output_and_returns_none() {
    let cli = mock_cli("login-empty");
    let mut attempt = cli.login().await.unwrap();
    assert_eq!(attempt.wait_for_sign_in_url().await.unwrap(), None);
}

#[tokio::test]
async fn login_survives_stderr_closing_before_stdout() {
    let cli = mock_cli("login-stderr-closed");
    let mut attempt = cli.login().await.unwrap();
    let url = attempt.wait_for_sign_in_url().await.unwrap();
    assert_eq!(
        url.as_deref(),
        Some("https://account.proton.me/login?closed=1")
    );
}

#[tokio::test]
async fn drain_stashes_url_for_later_wait() {
    let cli = mock_cli("login-linger");
    let mut attempt = cli.login().await.unwrap();
    attempt.drain().await;
    let url = attempt.wait_for_sign_in_url().await.unwrap();
    assert_eq!(
        url.as_deref(),
        Some("https://account.proton.me/login?mock=1")
    );
}

#[tokio::test]
async fn drain_overlong_stdout_line_stops_consuming_stdout() {
    let cli = mock_cli("login-huge-line").with_caps(1024, 1024);
    let mut attempt = cli.login().await.unwrap();
    attempt.drain().await;
    // Stdout was dropped at the first overlong line; no URL was stashed.
    assert_eq!(attempt.wait_for_sign_in_url().await.unwrap(), None);
}

#[tokio::test]
async fn wait_exit_gives_up_on_pipes_held_open_after_exit() {
    let cli = mock_cli("login-orphan-pipe");
    let done = tokio::time::timeout(Duration::from_secs(15), async {
        let attempt = cli.login().await.unwrap();
        attempt.wait_exit().await.unwrap()
    })
    .await
    .expect("wait_exit never gave up on the open pipes");
    assert!(done.success, "exit 0 with open pipes is still a success");
}
