use std::time::Duration;

use rusty_drive::service::account::AccountUpdate;
use rusty_drive::service::login::LoginEvent;
use std::path::PathBuf;
use std::sync::Arc;

use crossbeam_channel::{Receiver, unbounded};
use rusty_drive::service::Internal;
use rusty_drive::service::sync::{
    ACTIVE_INTERVAL, Hint, IDLE_INTERVAL, IDLE_MAX_INTERVAL, OFFLINE_INTERVAL, SETTLE_INTERVAL,
    SyncUpdate, next_idle_interval, pass_outcome, pass_start_update, sync_loop, user_facing_error,
};
use rusty_drive::service::*;
use rusty_drive::settings::{AccountCache, Settings};
use rusty_drive::uistate::{Screen, SyncPhase, SyncStatus, UiState};
use rusty_drive::url::{file_url_to_path, percent_decode};
use rusty_drive_core::{RemotePath, SubprocessCli};
use rusty_drive_sync::engine::Outcome;
use tokio::sync::mpsc;

#[test]
fn file_url_decodes_percent_escapes() {
    assert_eq!(
        file_url_to_path("file:///home/ao/a%20b.txt").unwrap(),
        PathBuf::from("/home/ao/a b.txt")
    );
    assert_eq!(
        file_url_to_path("file:///tmp/%C3%A9.png").unwrap(),
        PathBuf::from("/tmp/é.png")
    );
    assert!(file_url_to_path("https://example.com/x").is_none());
}

#[test]
fn percent_decode_keeps_plain_text() {
    assert_eq!(percent_decode("no escapes"), "no escapes");
    assert_eq!(percent_decode("100%"), "100%");
}

#[test]
fn pass_outcome_maps_offline_and_error() {
    let offline_err = rusty_drive_sync::Error::Core(rusty_drive_core::Error::CliFailed {
        code: Some(1),
        kind: rusty_drive_core::CliErrorKind::Offline,
        stderr: "getaddrinfo ENOTFOUND api.proton.me".into(),
    });
    let (delay, update) = pass_outcome(Err(offline_err), IDLE_INTERVAL);
    assert_eq!(update.status, SyncStatus::Offline);
    assert_eq!(delay, Some(OFFLINE_INTERVAL));
    assert_eq!(
        update.detail.as_deref(),
        Some("Offline, will retry automatically")
    );

    let (delay, update) = pass_outcome(Ok(Outcome::Offline), IDLE_INTERVAL);
    assert_eq!(update.status, SyncStatus::Offline);
    assert_eq!(delay, Some(OFFLINE_INTERVAL));

    // A blackholed network hangs until the command timeout: offline too.
    let (_, update) = pass_outcome(
        Err(rusty_drive_sync::Error::Core(
            rusty_drive_core::Error::Timeout,
        )),
        IDLE_INTERVAL,
    );
    assert_eq!(update.status, SyncStatus::Offline);

    let (delay, update) = pass_outcome(
        Err(rusty_drive_sync::Error::Other("boom".into())),
        IDLE_INTERVAL,
    );
    assert_eq!(update.status, SyncStatus::Error);
    assert_eq!(delay, Some(ACTIVE_INTERVAL));
    assert_eq!(
        update.detail.as_deref(),
        Some("Sync error, retrying automatically"),
        "raw internal errors are not shown"
    );

    // A missing local folder pauses the loop (no timer retries).
    let (delay, update) = pass_outcome(
        Err(rusty_drive_sync::Error::LocalRootMissing),
        IDLE_INTERVAL,
    );
    assert_eq!(delay, None);
    assert_eq!(update.status, SyncStatus::Paused);
    assert!(!update.emptied);
    assert_eq!(
        update.detail.as_deref(),
        Some("Local folder is missing. Recreate it to resume.")
    );

    // An emptied local folder pauses with the emptied flag and a gentle retry.
    let (delay, update) = pass_outcome(Ok(Outcome::LocalEmptied), IDLE_INTERVAL);
    assert_eq!(delay, Some(ACTIVE_INTERVAL));
    assert_eq!(update.status, SyncStatus::Paused);
    assert!(update.emptied);
    assert_eq!(
        update.detail.as_deref(),
        Some("Local folder is empty: restore from cloud or confirm deletion")
    );

    // A failed CLI launch flags cli_missing and uses a friendly message.
    let (delay, update) = pass_outcome(
        Err(rusty_drive_sync::Error::Core(
            rusty_drive_core::Error::Launch(std::io::Error::other("gone")),
        )),
        IDLE_INTERVAL,
    );
    assert_eq!(delay, Some(ACTIVE_INTERVAL));
    assert_eq!(update.status, SyncStatus::Error);
    assert!(update.cli_missing);
    assert_eq!(
        update.detail.as_deref(),
        Some("The CLI client could not be started.")
    );

    let (delay, update) = pass_outcome(
        Ok(Outcome::Idle {
            confirm_soon: false,
            incomplete: false,
        }),
        IDLE_INTERVAL,
    );
    assert_eq!(update.status, SyncStatus::Running);
    assert_eq!(
        update.detail.as_deref(),
        Some(rusty_drive::uistate::UP_TO_DATE_DETAIL)
    );
    assert!(update.settled);
    assert_eq!(delay, Some(IDLE_INTERVAL));

    // A potential remote deletion asks for a quick re-scan.
    let (delay, update) = pass_outcome(
        Ok(Outcome::Idle {
            confirm_soon: true,
            incomplete: false,
        }),
        IDLE_INTERVAL,
    );
    assert_eq!(update.status, SyncStatus::Running);
    assert_eq!(
        delay,
        Some(SETTLE_INTERVAL),
        "confirmation scans run quickly"
    );

    // An incomplete scan warns instead of claiming up to date.
    let (delay, update) = pass_outcome(
        Ok(Outcome::Idle {
            confirm_soon: false,
            incomplete: true,
        }),
        IDLE_INTERVAL,
    );
    assert_eq!(update.status, SyncStatus::Warning);
    assert!(!update.settled);
    assert_eq!(delay, Some(ACTIVE_INTERVAL), "incomplete scans retry soon");

    // Remote-only settled batch: no confirm pass, tray settles now.
    let (delay, update) = pass_outcome(
        Ok(Outcome::Applied {
            ops: 2,
            settled: true,
            local_writes: false,
        }),
        IDLE_INTERVAL,
    );
    assert_eq!(update.status, SyncStatus::Running);
    assert_eq!(update.detail.as_deref(), Some("Applied 2 operations"));
    assert!(update.settled, "verified batch reports settled");
    assert_eq!(delay, Some(IDLE_INTERVAL), "no confirm pass needed");

    // Local-write batch (even settled): confirm pass still runs.
    let (delay, update) = pass_outcome(
        Ok(Outcome::Applied {
            ops: 2,
            settled: true,
            local_writes: true,
        }),
        IDLE_INTERVAL,
    );
    assert!(!update.settled);
    assert_eq!(delay, Some(SETTLE_INTERVAL));

    // Unverified batch: retry soon.
    let (delay, update) = pass_outcome(
        Ok(Outcome::Applied {
            ops: 2,
            settled: false,
            local_writes: false,
        }),
        IDLE_INTERVAL,
    );
    assert!(!update.settled);
    assert_eq!(delay, Some(SETTLE_INTERVAL));
}

#[test]
fn user_facing_error_maps_known_variants() {
    use rusty_drive_core::{CliErrorKind, Error as CoreError};
    use rusty_drive_sync::Error as SyncError;
    let cli_failed = |kind| {
        SyncError::Core(CoreError::CliFailed {
            code: Some(1),
            kind,
            stderr: "raw internal detail".into(),
        })
    };
    assert_eq!(
        user_facing_error(&SyncError::LocalRootMissing),
        "Local folder is missing. Recreate it to resume."
    );
    assert!(user_facing_error(&SyncError::Conflict("x".into())).contains("Conflicting"));
    assert!(user_facing_error(&SyncError::Io(std::io::Error::other("denied"))).contains("files"));
    assert_eq!(
        user_facing_error(&cli_failed(CliErrorKind::Offline)),
        "Offline, will retry automatically"
    );
    assert!(user_facing_error(&cli_failed(CliErrorKind::NotAuthenticated)).contains("Sign-in"));
    assert!(user_facing_error(&cli_failed(CliErrorKind::Throttled)).contains("busy"));
    assert!(user_facing_error(&cli_failed(CliErrorKind::Quota)).contains("quota"));
    assert!(user_facing_error(&cli_failed(CliErrorKind::NotFound)).contains("could not be found"));
    let generic = user_facing_error(&SyncError::Other("secret stack trace".into()));
    assert_eq!(generic, "Sync error, retrying automatically");
    for kind in [
        CliErrorKind::Offline,
        CliErrorKind::NotAuthenticated,
        CliErrorKind::Throttled,
        CliErrorKind::Quota,
        CliErrorKind::NotFound,
    ] {
        assert!(
            !user_facing_error(&cli_failed(kind)).contains("raw internal"),
            "{kind:?} must not leak the raw stderr"
        );
    }
}

#[test]
fn pass_start_update_distinguishes_hint_wakes() {
    let update = pass_start_update(true);
    assert_eq!(update.status, SyncStatus::Syncing);
    assert_eq!(update.phase, Some(SyncPhase::Apply));
    assert_eq!(
        update.detail.as_deref(),
        Some(rusty_drive::uistate::SYNCING_DETAIL),
        "a local change shows the synchronizing icon right away"
    );

    let update = pass_start_update(false);
    assert_eq!(update.status, SyncStatus::Syncing);
    assert_eq!(update.phase, Some(SyncPhase::Scan));
    assert_eq!(
        update.detail.as_deref(),
        Some(rusty_drive::uistate::SCANNING_DETAIL),
        "a poll scan stays invisible until it applies something"
    );
}

#[test]
fn idle_backoff_doubles_to_cap() {
    let mut delay = IDLE_INTERVAL;
    let mut delays = vec![delay];
    for _ in 0..8 {
        delay = next_idle_interval(delay);
        delays.push(delay);
    }
    assert_eq!(delays[0], Duration::from_secs(10));
    assert_eq!(*delays.last().unwrap(), IDLE_MAX_INTERVAL);
    assert_eq!(IDLE_MAX_INTERVAL, Duration::from_secs(300));
    assert!(delays.windows(2).all(|w| w[1] >= w[0]));
}

// ---- Env-driven service tests (mock CLI, process-global env) ----

use std::path::Path;

/// Path to the argv-aware mock CLI (see crates/core/tests/fixtures/cli).
fn mock_cli() -> String {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../core/tests/fixtures/cli/mock-cli.sh")
        .display()
        .to_string()
}

/// Serializes env-mutating tests (env is process-global, and the test
/// runtime is single-threaded: never hold a std Mutex across await).
static ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Sets env vars for the test duration, restoring them on drop.
struct TestEnv {
    saved: Vec<(&'static str, Option<std::ffi::OsString>)>,
}

impl TestEnv {
    fn new() -> Self {
        Self { saved: Vec::new() }
    }

    fn set(&mut self, key: &'static str, value: Option<&Path>) {
        // SAFETY: single-threaded test runtime, serialized by ENV_LOCK.
        let old = std::env::var_os(key);
        match value {
            Some(v) => unsafe { std::env::set_var(key, v) },
            None => unsafe { std::env::remove_var(key) },
        }
        self.saved.push((key, old));
    }
}

impl Drop for TestEnv {
    fn drop(&mut self) {
        for (key, old) in self.saved.drain(..).rev() {
            // SAFETY: single-threaded test runtime, serialized by ENV_LOCK.
            match old {
                Some(v) => unsafe { std::env::set_var(key, v) },
                None => unsafe { std::env::remove_var(key) },
            }
        }
    }
}

/// Base env pointing at the mock CLI with the keyring probe skipped
/// (the probe needs a Secret Service provider, which tests do not
/// guarantee). Pair state goes into the temp dir.
fn base_env(temp: &tempfile::TempDir) -> TestEnv {
    let mut env = TestEnv::new();
    env.set("XDG_CONFIG_HOME", Some(temp.path()));
    env.set("XDG_STATE_HOME", Some(temp.path()));
    env.set("RD_CLI_PATH", Some(Path::new(&mock_cli())));
    env.set("RD_MOCK_SCENARIO", Some(Path::new("drive")));
    env.set("PROTON_DRIVE_CREDENTIALS_STORE", Some(Path::new("pass")));
    env
}

/// Fresh service with the given env already applied, plus the event
/// receiver for asserting published states.
fn service(env: &TestEnv) -> (Service, Receiver<Event>) {
    let (service, evt_rx, _internal_rx) = service_with_internal(env);
    (service, evt_rx)
}

fn service_with_internal(
    env: &TestEnv,
) -> (Service, Receiver<Event>, mpsc::UnboundedReceiver<Internal>) {
    let _ = env;
    let (evt_tx, evt_rx) = unbounded::<Event>();
    let (internal_tx, internal_rx) = mpsc::unbounded_channel::<Internal>();
    (Service::new(evt_tx, internal_tx), evt_rx, internal_rx)
}

/// Route queued internal messages through the actor, like the run loop
/// does, for tests that drive `Service` directly.
async fn pump_internal(service: &mut Service, rx: &mut mpsc::UnboundedReceiver<Internal>) {
    while let Ok(msg) = rx.try_recv() {
        service.apply_internal(msg).await;
    }
}

fn last_state(evt_rx: &Receiver<Event>) -> UiState {
    let mut last = None;
    for ev in evt_rx.try_iter() {
        if let Event::StateChanged(s) = ev {
            last = Some(*s);
        }
    }
    last.expect("state published")
}

fn drain_states(evt_rx: &Receiver<Event>) -> Vec<UiState> {
    evt_rx
        .try_iter()
        .filter_map(|ev| match ev {
            Event::StateChanged(s) => Some(*s),
            Event::ShutdownComplete => None,
        })
        .collect()
}

/// Write an executable shell script into `dir` and return its path.
fn write_exec_script(dir: &std::path::Path, name: &str, content: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join(name);
    std::fs::write(&path, content).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

#[tokio::test]
async fn initialize_reaches_drive_with_mock_cli() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let env = base_env(&temp);
    // A configured pair: initialize() starts the sync loop on success.
    rusty_drive::settings::save(&Settings {
        paused: false,
        cli_path: None,
        local_root: Some(temp.path().join("root").display().to_string()),
        remote_root: Some("/my-files".into()),
        account_cache: None,
        profile_image_ext: None,
    })
    .unwrap();
    std::fs::create_dir_all(temp.path().join("root")).unwrap();

    let (mut service, evt_rx) = service(&env);
    service.initialize().await;
    service.stop_sync_loop().await;

    let state = last_state(&evt_rx);
    assert_eq!(state.screen, Screen::Drive);
    assert!(!state.cli_untested);
    assert_eq!(
        state.cli_freshness,
        Some(rusty_drive::version::CliFreshness::Current)
    );
    assert_eq!(
        state.cli_tested.as_deref(),
        Some(rusty_drive::version::CLI_TESTED_VERSION)
    );
    assert_eq!(
        state.sync.as_ref().map(|s| s.status),
        Some(SyncStatus::Running)
    );
}

#[tokio::test]
async fn initialize_reports_outdated_cli() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let mut env = base_env(&temp);
    env.set("RD_MOCK_VERSION", Some(Path::new("0.8.0")));

    let (mut service, evt_rx) = service(&env);
    service.initialize().await;

    let state = last_state(&evt_rx);
    assert_eq!(state.screen, Screen::Drive);
    assert!(state.cli_untested, "0.8.x was never probed");
    assert_eq!(
        state.cli_freshness,
        Some(rusty_drive::version::CliFreshness::Outdated)
    );
}

#[tokio::test]
async fn initialize_reports_newer_untested_cli() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let mut env = base_env(&temp);
    env.set("RD_MOCK_VERSION", Some(Path::new("0.10.0")));

    let (mut service, evt_rx) = service(&env);
    service.initialize().await;

    let state = last_state(&evt_rx);
    assert_eq!(state.screen, Screen::Drive);
    assert!(state.cli_untested, "0.10.x is outside the probed range");
    assert_eq!(
        state.cli_freshness,
        Some(rusty_drive::version::CliFreshness::Newer)
    );
}

#[tokio::test]
async fn check_cli_refreshes_version_and_freshness() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let mut env = base_env(&temp);
    env.set("RD_MOCK_AUTH", Some(Path::new("error")));

    let (mut service, evt_rx) = service(&env);
    service.initialize().await;
    assert_eq!(last_state(&evt_rx).screen, Screen::Login);

    // The user replaced the binary with an older one; the re-check must
    // publish the in-flight spinner state, then the new freshness.
    env.set("RD_MOCK_VERSION", Some(Path::new("0.8.0")));
    service.check_cli().await;

    let states = drain_states(&evt_rx);
    assert!(
        states.iter().any(|s| s.cli_checking),
        "re-check publishes the in-flight spinner state"
    );
    let final_state = states.last().expect("re-check publishes the final state");
    assert!(!final_state.cli_checking);
    assert_eq!(final_state.screen, Screen::Login);
    assert_eq!(
        final_state.cli_freshness,
        Some(rusty_drive::version::CliFreshness::Outdated)
    );
    assert!(final_state.cli_untested, "0.8.x was never probed");
    assert!(
        final_state
            .cli_version
            .as_deref()
            .unwrap()
            .contains("0.8.0"),
        "version: {:?}",
        final_state.cli_version
    );
}

#[tokio::test]
async fn check_cli_without_located_cli_relocates() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let env = base_env(&temp);

    let (mut service, evt_rx) = service(&env);
    // No initialize(): the service has not located the CLI yet, so the
    // re-check must locate it before probing.
    assert!(service.cli.is_none());
    service.check_cli().await;
    assert!(service.cli.is_some(), "re-check locates the CLI");

    let states = drain_states(&evt_rx);
    assert!(states.iter().any(|s| s.cli_checking));
    let final_state = states.last().expect("re-check publishes the final state");
    assert!(!final_state.cli_checking);
    assert_eq!(
        final_state.cli_freshness,
        Some(rusty_drive::version::CliFreshness::Current)
    );
}

#[tokio::test]
async fn check_cli_without_any_cli_shows_missing_screen() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let mut env = base_env(&temp);
    // No CLI anywhere: no explicit path, no RD_CLI_PATH, empty PATH,
    // empty HOME (no well-known ~/.local/bin).
    env.set("RD_CLI_PATH", None);
    env.set("HOME", Some(temp.path()));
    env.set("PATH", Some(temp.path()));

    let (mut service, evt_rx) = service(&env);
    service.check_cli().await;

    assert_eq!(last_state(&evt_rx).screen, Screen::CliMissing);
}

#[tokio::test]
async fn initialize_reaches_login_when_unauthenticated() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let mut env = base_env(&temp);
    env.set("RD_MOCK_AUTH", Some(Path::new("error")));

    let (mut service, evt_rx) = service(&env);
    service.initialize().await;

    let state = last_state(&evt_rx);
    assert_eq!(state.screen, Screen::Login);
}

#[tokio::test]
async fn initialize_reports_cli_missing() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let mut env = base_env(&temp);
    // No CLI anywhere: no explicit path, no RD_CLI_PATH, empty PATH,
    // empty HOME (no well-known ~/.local/bin).
    env.set("RD_CLI_PATH", None);
    env.set("HOME", Some(temp.path()));
    env.set("PATH", Some(temp.path()));

    let (mut service, evt_rx) = service(&env);
    service.initialize().await;

    let state = last_state(&evt_rx);
    assert_eq!(state.screen, Screen::CliMissing);
}

#[tokio::test]
async fn begin_login_and_login_task_reach_drive() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let env = base_env(&temp);
    // A configured pair and an existing autostart entry: completing login
    // must run the authenticated setup (autostart probe + sync loop).
    let local = temp.path().join("root");
    std::fs::create_dir_all(&local).unwrap();
    rusty_drive::settings::save(&Settings {
        paused: false,
        cli_path: None,
        local_root: Some(local.display().to_string()),
        remote_root: Some("/my-files".into()),
        account_cache: None,
        profile_image_ext: None,
    })
    .unwrap();
    std::fs::create_dir_all(temp.path().join("autostart")).unwrap();
    std::fs::write(temp.path().join("autostart/rusty-drive.desktop"), b"x").unwrap();

    let (mut service, evt_rx, mut internal_rx) = service_with_internal(&env);
    service.cli = Some(Arc::new(SubprocessCli::new(mock_cli().into())));
    service.begin_login().await;
    assert!(service.state.busy);
    assert!(service.login_cancel.is_some());

    // The spawned login_task streams the URL, polls liveness (mock is
    // authenticated), and reports Succeeded; the actor routes it through
    // the authenticated setup and publishes Drive. Accumulate events across
    // iterations: quiet intervals publish nothing. The deadline is
    // generous: the lib test binary runs many tests concurrently.
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    let mut last: Option<UiState> = None;
    loop {
        pump_internal(&mut service, &mut internal_rx).await;
        for ev in evt_rx.try_iter() {
            if let Event::StateChanged(s) = ev {
                last = Some(*s);
            }
        }
        if last.as_ref().is_some_and(|s| s.screen == Screen::Drive) {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "login never completed: {last:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    assert_eq!(service.state.screen, Screen::Drive);
    assert!(!service.state.busy);
    assert!(service.login_cancel.is_none());
    assert!(service.sync.autostart, "autostart entry probed after login");
    assert_eq!(service.sync.status, SyncStatus::Running);
    let state = last.unwrap();
    assert_eq!(
        state.sync.as_ref().map(|s| s.status),
        Some(SyncStatus::Running)
    );
    service.stop_sync_loop().await;

    // A later publish_current must keep the authenticated screen instead of
    // republishing the stale Login/busy snapshot from begin_login.
    service.sync.last_result = Some("Updated".into());
    service.publish_current();
    let state = last_state(&evt_rx);
    assert_eq!(
        state.screen,
        Screen::Drive,
        "later publish reverted the screen: {state:?}"
    );
    assert!(!state.busy);
}

#[tokio::test]
async fn cancel_login_clears_busy_without_phantom_success() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let mut env = base_env(&temp);
    // Liveness keeps failing, so the login task would wake up on its 2 s
    // poll and exit the child; cancel alone must end the login flow.
    env.set("RD_MOCK_AUTH", Some(Path::new("error")));

    let (mut service, evt_rx, mut internal_rx) = service_with_internal(&env);
    service.cli = Some(Arc::new(SubprocessCli::new(mock_cli().into())));
    service.state.screen = Screen::Login;
    service.begin_login().await;
    assert!(service.state.busy);
    assert!(service.login_cancel.is_some());
    service.cancel_login();
    assert!(!service.state.busy);
    assert!(service.login_cancel.is_none());
    let mut state = last_state(&evt_rx);
    assert_eq!(state.screen, Screen::Login);
    assert!(!state.busy, "cancel publishes the reset state: {state:?}");

    // Wait past the login task's 2 s poll: a cancelled attempt must never
    // publish a later Drive state.
    let deadline = std::time::Instant::now() + Duration::from_millis(2300);
    while std::time::Instant::now() < deadline {
        pump_internal(&mut service, &mut internal_rx).await;
        for ev in evt_rx.try_iter() {
            if let Event::StateChanged(s) = ev {
                state = *s;
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    pump_internal(&mut service, &mut internal_rx).await;
    for ev in evt_rx.try_iter() {
        if let Event::StateChanged(s) = ev {
            state = *s;
        }
    }
    assert_eq!(state.screen, Screen::Login, "cancel must not reach Drive");
    assert!(!state.busy);
}

#[tokio::test]
async fn stale_login_events_are_ignored() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let env = base_env(&temp);
    let (mut service, evt_rx, _internal_rx) = service_with_internal(&env);
    service.cli = Some(Arc::new(SubprocessCli::new(mock_cli().into())));
    service.state.screen = Screen::Login;
    service.begin_login().await;
    let old_id = service.login_gen;
    service.cancel_login();
    service.begin_login().await;
    assert_eq!(service.login_gen, old_id + 2);

    service
        .apply_login_event(LoginEvent::Succeeded { id: old_id })
        .await;
    assert_eq!(service.state.screen, Screen::Login);
    service
        .apply_login_event(LoginEvent::Failed {
            id: old_id,
            message: "old failure".into(),
        })
        .await;
    assert!(service.state.busy, "new attempt still running");
    assert!(service.state.error.is_none());
    service.cancel_login();
    let _ = last_state(&evt_rx);
}

#[tokio::test]
async fn logout_resets_session_and_preserves_cli_fields() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let mut env = base_env(&temp);
    env.set("RD_MOCK_VERSION", Some(Path::new("0.8.0")));

    let (mut service, evt_rx) = service(&env);
    service.initialize().await;
    assert_eq!(last_state(&evt_rx).screen, Screen::Drive);

    service.logout().await;
    let state = last_state(&evt_rx);
    assert_eq!(state.screen, Screen::Login);
    assert_eq!(
        state.cli_freshness,
        Some(rusty_drive::version::CliFreshness::Outdated),
        "CLI probe fields survive logout"
    );
    assert_eq!(
        state.cli_tested.as_deref(),
        Some(rusty_drive::version::CLI_TESTED_VERSION)
    );
    assert!(state.sync.is_none(), "logout publishes without sync state");
}

#[tokio::test]
async fn set_pair_starts_sync_and_rejects_bad_remote() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let env = base_env(&temp);

    let (mut svc, evt_rx) = service(&env);
    svc.cli = Some(Arc::new(SubprocessCli::new(mock_cli().into())));

    // A plain path and a deep remote root (mock `filesystem info`
    // returns a folder node for anything).
    let local = temp.path().join("root");
    svc.set_pair(&local.display().to_string(), "/my-files/Synced")
        .await;
    assert_eq!(svc.sync.remote_root.as_deref(), Some("/my-files/Synced"));
    svc.stop_sync_loop().await;

    // file:// URLs and unnormalized remote input are normalized once and
    // the normalized (canonicalized) values are used for state, settings,
    // and the pair hash.
    let local_key = std::fs::canonicalize(&local).unwrap().display().to_string();
    let url = format!("file://{}", local_key);
    svc.set_pair(&url, "  /my-files/  ").await;
    assert_eq!(svc.sync.local_root.as_deref(), Some(local_key.as_str()));
    assert_eq!(svc.sync.remote_root.as_deref(), Some("/my-files"));
    assert_eq!(svc.settings.local_root.as_deref(), Some(local_key.as_str()));
    assert_eq!(svc.settings.remote_root.as_deref(), Some("/my-files"));
    let saved = rusty_drive::settings::load();
    assert_eq!(saved.local_root.as_deref(), Some(local_key.as_str()));
    assert_eq!(saved.remote_root.as_deref(), Some("/my-files"));
    let state = last_state(&evt_rx);
    assert_eq!(
        state.sync.as_ref().and_then(|s| s.local_root.as_deref()),
        Some(local_key.as_str())
    );
    assert_eq!(
        state.sync.as_ref().and_then(|s| s.remote_root.as_deref()),
        Some("/my-files")
    );
    svc.stop_sync_loop().await;

    // Invalid remote paths publish an error.
    svc.set_pair(&local_key, ":::bad").await;
    let state = last_state(&evt_rx);
    assert!(
        state.error.is_some(),
        "invalid remote must error: {state:?}"
    );

    // An unusable local path publishes an error (parent is a file).
    let blocker = temp.path().join("blocker");
    std::fs::write(&blocker, b"x").unwrap();
    svc.set_pair(&blocker.join("sub").display().to_string(), "/my-files")
        .await;
    let state = last_state(&evt_rx);
    assert!(state.error.is_some());

    // Without a CLI handle, set_pair reports an error instead of silently
    // returning.
    let (mut no_cli, no_cli_rx) = service(&env);
    no_cli.set_pair(&local_key, "/my-files").await;
    let state = last_state(&no_cli_rx);
    assert_eq!(state.error.as_deref(), Some("CLI not ready"));
}

#[tokio::test]
async fn set_exclusions_validates_persists_and_publishes() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let env = base_env(&temp);

    let (mut svc, evt_rx) = service(&env);
    svc.cli = Some(Arc::new(SubprocessCli::new(mock_cli().into())));

    // Without a configured pair the save fails with a picker error.
    assert!(
        svc.handle(Command::SetExclusions {
            paths: vec!["docs".into()]
        })
        .await
    );
    let state = last_state(&evt_rx);
    assert!(
        state
            .exclusion_picker
            .error
            .as_deref()
            .unwrap_or("")
            .contains("Start syncing first"),
        "no pair must refuse the save: {state:?}"
    );

    let local = temp.path().join("root");
    svc.set_pair(&local.display().to_string(), "/my-files")
        .await;
    svc.stop_sync_loop().await;
    let _ = last_state(&evt_rx);

    assert!(
        svc.handle(Command::SetExclusions {
            paths: vec!["docs/private".into(), "video.mp4".into()]
        })
        .await
    );
    let state = last_state(&evt_rx);
    let sync = state.sync.expect("sync state published");
    assert_eq!(
        sync.excluded,
        vec!["docs/private".to_string(), "video.mp4".to_string()],
        "saved exclusions are published sorted"
    );

    // Persisted into the pair state db.
    let local_key = std::fs::canonicalize(&local).unwrap().display().to_string();
    let db = rusty_drive_sync::state::StateDb::open(
        &rusty_drive::xdg::pair_dir(&local_key, "/my-files").join("state.db"),
    )
    .unwrap();
    let saved = db.exclusions().unwrap();
    assert_eq!(saved.len(), 2);
    assert!(saved.contains(&vec!["docs".to_string(), "private".to_string()]));
    assert!(saved.contains(&vec!["video.mp4".to_string()]));

    // Redundant descendants are dropped: the folder's entry already
    // covers everything under it.
    assert!(
        svc.handle(Command::SetExclusions {
            paths: vec![
                "docs".into(),
                "docs/private".into(),
                "docs/private/deep".into(),
                "video.mp4".into()
            ]
        })
        .await
    );
    let state = last_state(&evt_rx);
    let sync = state.sync.expect("sync state published");
    assert_eq!(
        sync.excluded,
        vec!["docs".to_string(), "video.mp4".to_string()],
        "top-most entries only: {sync:?}"
    );

    // Invalid paths refuse with a picker error.
    assert!(
        svc.handle(Command::SetExclusions {
            paths: vec!["a//b".into()]
        })
        .await
    );
    let state = last_state(&evt_rx);
    assert!(
        state
            .exclusion_picker
            .error
            .as_deref()
            .unwrap_or("")
            .contains("Invalid folder path"),
        "bad path must refuse the save: {state:?}"
    );
    assert_eq!(
        db.exclusions().unwrap().len(),
        2,
        "a refused save must not change the stored set"
    );
}

#[tokio::test]
async fn exclusion_picker_lists_and_filters_remote() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let mut env = base_env(&temp);
    env.set(
        "RD_MOCK_LIST",
        Some(Path::new(
            "[{\"uid\":\"f1\",\"parentUid\":\"n1\",\"type\":\"folder\",\"name\":\"docs\"},\
             {\"uid\":\"f2\",\"parentUid\":\"n1\",\"type\":\"file\",\"name\":\"a.txt\"},\
             {\"uid\":\"f3\",\"parentUid\":\"n1\",\"type\":\"album\",\"name\":\"alb\"},\
             {\"uid\":\"f4\",\"parentUid\":\"n1\",\"type\":\"file\",\"name\":\"testDoc\",\"mediaType\":\"application/vnd.proton.doc\"}]",
        )),
    );

    let (mut svc, evt_rx) = service(&env);
    svc.cli = Some(Arc::new(SubprocessCli::new(mock_cli().into())));
    let local = temp.path().join("root");
    svc.set_pair(&local.display().to_string(), "/my-files")
        .await;
    svc.stop_sync_loop().await;
    let _ = last_state(&evt_rx);

    assert!(svc.handle(Command::OpenExclusionPicker).await);
    let state = last_state(&evt_rx);
    let picker = &state.exclusion_picker;
    assert!(picker.open);
    assert!(!picker.busy);
    assert!(picker.error.is_none(), "listing must not error: {picker:?}");
    assert_eq!(picker.path, "");
    assert_eq!(picker.items.len(), 2, "albums must be filtered: {picker:?}");
    assert!(picker.items[0].is_dir, "folders sort first");
    assert_eq!(picker.items[0].rel, "docs");
    assert_eq!(picker.items[1].rel, "a.txt");
    assert!(!picker.items[1].is_dir);

    // Drilling into a folder lists its contents.
    assert!(
        svc.handle(Command::ExclusionPickerList {
            path: "docs".into()
        })
        .await
    );
    let state = last_state(&evt_rx);
    assert_eq!(state.exclusion_picker.path, "docs");
    assert_eq!(state.exclusion_picker.items.len(), 2);

    // A malformed path publishes a picker error.
    assert!(
        svc.handle(Command::ExclusionPickerList {
            path: "a//b".into()
        })
        .await
    );
    let state = last_state(&evt_rx);
    assert!(
        state
            .exclusion_picker
            .error
            .as_deref()
            .unwrap_or("")
            .contains("Invalid folder path"),
        "malformed path must error: {state:?}"
    );

    // Closing resets the picker state.
    assert!(svc.handle(Command::CloseExclusionPicker).await);
    let state = last_state(&evt_rx);
    assert!(!state.exclusion_picker.open);
    assert!(state.exclusion_picker.items.is_empty());
}

#[tokio::test]
async fn set_autostart_writes_and_removes_entry() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let env = base_env(&temp);
    let entry = temp.path().join("autostart/rusty-drive.desktop");

    let (mut service, evt_rx) = service(&env);
    service.set_autostart(true);
    assert!(service.sync.autostart);
    let text = std::fs::read_to_string(&entry).expect("entry written");
    assert!(text.contains("Exec=\""), "entry content: {text}");
    assert!(text.contains("--minimized"), "entry content: {text}");

    service.set_autostart(false);
    assert!(!service.sync.autostart);
    assert!(!entry.exists(), "entry removed");

    // A failed write surfaces an error and leaves the flag unchanged.
    std::fs::remove_dir_all(temp.path().join("autostart")).unwrap();
    std::fs::write(temp.path().join("autostart"), b"not a dir").unwrap();
    service.set_autostart(true);
    assert!(
        !service.sync.autostart,
        "failed write must not flip the flag"
    );
    let state = last_state(&evt_rx);
    assert!(
        state
            .error
            .as_deref()
            .is_some_and(|e| e.contains("autostart")),
        "failed write must surface an error: {state:?}"
    );
}

#[tokio::test]
async fn sync_loop_runs_passes_and_shuts_down() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let _env = base_env(&temp);
    std::fs::create_dir_all(temp.path().join("root")).unwrap();

    let cli = Arc::new(SubprocessCli::new(mock_cli().into()));
    let (upd_tx, mut upd_rx) = mpsc::unbounded_channel::<Internal>();
    let (hint_tx, hint_rx) = mpsc::unbounded_channel::<Hint>();
    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let hint_for_loop = hint_tx.clone();
    let thread = std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(sync_loop(
            cli,
            temp.path().join("root"),
            RemotePath::parse("/my-files").unwrap(),
            upd_tx,
            1,
            hint_for_loop,
            hint_rx,
            shutdown_rx,
        ));
    });

    let _ = hint_tx.send(Hint::Sync);
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let mut settled = false;
        while let Ok(msg) = upd_rx.try_recv() {
            if let Internal::Sync(u) = msg {
                assert_eq!(u.generation, 1, "updates are stamped with the loop gen");
                if u.status == SyncStatus::Running {
                    settled = true;
                }
            }
        }
        if settled {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "sync loop never settled"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = shutdown_tx.send(true);
    thread.join().unwrap();
}

#[test]
fn login_reset_state_preserves_cli_fields() {
    let current = UiState {
        screen: Screen::Drive,
        cli_version: Some("cli-drive@0.8.0+1".into()),
        cli_untested: false,
        cli_tested: Some("0.9.0".into()),
        cli_freshness: Some(rusty_drive::version::CliFreshness::Outdated),
        busy: true,
        ..Default::default()
    };
    let reset = login_reset_state(&current);
    assert_eq!(reset.screen, Screen::Login);
    assert!(!reset.busy);
    assert_eq!(reset.cli_version, current.cli_version);
    assert_eq!(reset.cli_untested, current.cli_untested);
    assert_eq!(reset.cli_tested, current.cli_tested);
    assert_eq!(reset.cli_freshness, current.cli_freshness);
}

#[test]
fn keyring_probe_decision_matrix() {
    assert!(keyring_probe_needed(false, false));
    assert!(!keyring_probe_needed(false, true), "cred store set");
    assert!(!keyring_probe_needed(true, false), "inside flatpak");
    assert!(!keyring_probe_needed(true, true));
}

#[tokio::test]
async fn state_helpers_publish_expected_events() {
    let _lock = ENV_LOCK.lock().await;
    let (evt_tx, evt_rx) = unbounded::<Event>();
    let (int_tx, _int_rx) = mpsc::unbounded_channel::<Internal>();
    let mut service = Service::new(evt_tx, int_tx);

    service
        .apply_sync_update(SyncUpdate::new(SyncStatus::Running, "up to date", true))
        .await;
    assert_eq!(service.sync.status, SyncStatus::Running);
    assert!(service.sync.settled);

    service.set_error("boom");
    assert_eq!(service.state.error.as_deref(), Some("boom"));

    assert!(service.handle(Command::SyncNow).await); // no hints yet: no-op
    assert!(!service.handle(Command::Shutdown).await);

    let state = last_state(&evt_rx);
    assert_eq!(state.error.as_deref(), Some("boom"));
    assert_eq!(state.sync.as_ref().map(|s| s.settled), Some(true));
    let events: Vec<Event> = evt_rx.try_iter().collect();
    assert!(
        events.is_empty(),
        "drained events are consumed, only ShutdownComplete followed the state"
    );
}

#[tokio::test]
async fn service_actor_spawns_runs_and_shuts_down() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let mut env = base_env(&temp);
    env.set("RD_MOCK_AUTH", Some(Path::new("error")));

    let handle = rusty_drive::service::spawn();
    handle.send(Command::Initialize);
    // The actor applies the command and publishes states.
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let states: Vec<UiState> = handle
            .drain()
            .into_iter()
            .filter_map(|ev| match ev {
                Event::StateChanged(s) => Some(*s),
                Event::ShutdownComplete => None,
            })
            .collect();
        if states.iter().any(|s| s.screen == Screen::Login) {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "service never reached Login: {states:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    handle.send(Command::Shutdown);
    // Wait for the graceful shutdown handshake and actor exit before the
    // next env-mutating test starts.
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    loop {
        let events = handle.drain();
        if events
            .iter()
            .any(|ev| matches!(ev, Event::ShutdownComplete))
            || handle.disconnected()
        {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "actor never shut down"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while !handle.disconnected() {
        assert!(
            std::time::Instant::now() < deadline,
            "actor thread never exited"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn begin_login_reports_spawn_failure() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let env = base_env(&temp);
    let (mut service, evt_rx) = service(&env);
    service.cli = Some(Arc::new(SubprocessCli::new(
        temp.path().join("does-not-exist"),
    )));
    service.begin_login().await;
    assert!(!service.state.busy);
    let state = last_state(&evt_rx);
    assert!(state.error.is_some(), "spawn failure published: {state:?}");
}

#[tokio::test]
async fn set_cli_path_saves_and_reinitializes() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let mut env = base_env(&temp);
    env.set("RD_MOCK_AUTH", Some(Path::new("error")));

    let (mut service, evt_rx) = service(&env);
    // The QML file dialog hands over a file:// URL; the service stores the
    // decoded plain path.
    let url = format!("file://{}", mock_cli());
    service.handle(Command::SetCliPath(url)).await;
    // The handler saved the path and re-ran initialize(): Login with
    // the probed CLI fields.
    let state = last_state(&evt_rx);
    assert_eq!(state.screen, Screen::Login);
    assert_eq!(
        service.settings.cli_path.as_deref(),
        Some(mock_cli().as_str())
    );
    assert_eq!(
        service.state.cli_freshness,
        Some(rusty_drive::version::CliFreshness::Current)
    );
}

// ---- Finding fixes: actor login, shutdown, generations, pause/recovery ----

#[tokio::test]
async fn spawn_actor_login_progresses_through_url_and_success() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let env = base_env(&temp);

    let handle = rusty_drive::service::spawn();
    handle.send(Command::Initialize);
    let mut saw_initial_drive = false;
    let mut login_sent = false;
    let mut saw_busy = false;
    let mut saw_url = false;
    let mut saw_final_drive = false;
    let deadline_init = std::time::Instant::now() + Duration::from_secs(10);
    let deadline_login = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        for ev in handle.drain() {
            if let Event::StateChanged(s) = ev {
                if !login_sent {
                    if s.screen == Screen::Drive && !s.busy {
                        saw_initial_drive = true;
                    }
                } else {
                    if s.busy {
                        saw_busy = true;
                    }
                    if s.login_url.is_some() {
                        saw_url = true;
                    }
                    if saw_url && s.screen == Screen::Drive && !s.busy && s.login_url.is_none() {
                        saw_final_drive = true;
                    }
                }
            }
        }
        if !login_sent && saw_initial_drive {
            login_sent = true;
            handle.send(Command::BeginLogin);
            continue;
        }
        if login_sent && saw_final_drive {
            break;
        }
        let deadline = if login_sent {
            deadline_login
        } else {
            deadline_init
        };
        assert!(
            std::time::Instant::now() < deadline,
            "actor login stalled: initial={saw_initial_drive} busy={saw_busy} url={saw_url} final={saw_final_drive}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(saw_busy, "BeginLogin publishes busy");
    assert!(saw_url, "the sign-in URL reached the UI");

    // Graceful shutdown: ShutdownComplete, then the actor thread exits.
    handle.send(Command::Shutdown);
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    let mut complete = false;
    while !handle.disconnected() {
        if handle
            .drain()
            .iter()
            .any(|ev| matches!(ev, Event::ShutdownComplete))
        {
            complete = true;
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "no ShutdownComplete event"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    if !complete {
        complete = handle
            .drain()
            .iter()
            .any(|ev| matches!(ev, Event::ShutdownComplete));
    }
    assert!(complete, "ShutdownComplete event delivered");
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while !handle.disconnected() {
        assert!(
            std::time::Instant::now() < deadline,
            "actor thread never exited"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    drop(env);
}

#[tokio::test]
async fn shutdown_cancels_inflight_login_and_sends_complete() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let mut env = base_env(&temp);
    env.set("RD_MOCK_AUTH", Some(Path::new("error")));
    let (mut service, evt_rx, _internal_rx) = service_with_internal(&env);
    service.cli = Some(Arc::new(SubprocessCli::new(mock_cli().into())));
    service.state.screen = Screen::Login;
    service.begin_login().await;
    assert!(service.login_cancel.is_some());
    let generation = service.login_gen;
    assert!(!service.handle(Command::Shutdown).await);
    assert!(service.login_cancel.is_none(), "in-flight login cancelled");
    assert_eq!(service.login_gen, generation + 1);
    let events: Vec<Event> = evt_rx.try_iter().collect();
    assert!(
        matches!(events.last(), Some(Event::ShutdownComplete)),
        "ShutdownComplete event is last: {events:?}"
    );
}

#[tokio::test]
async fn stale_sync_updates_are_dropped_by_generation() {
    let _lock = ENV_LOCK.lock().await;
    let (evt_tx, evt_rx) = unbounded::<Event>();
    let (int_tx, _int_rx) = mpsc::unbounded_channel::<Internal>();
    let mut service = Service::new(evt_tx, int_tx);
    service.sync_gen = 5;
    service.sync.status = SyncStatus::Running;
    service.sync.last_result = Some("fresh".into());

    let mut stale = SyncUpdate::new(SyncStatus::Error, "stale error", false);
    stale.generation = 4;
    service.apply_sync_update(stale).await;
    assert_eq!(service.sync.status, SyncStatus::Running);
    assert_eq!(service.sync.last_result.as_deref(), Some("fresh"));
    assert!(
        evt_rx.try_iter().next().is_none(),
        "stale update must not be published"
    );

    let mut fresh = SyncUpdate::new(SyncStatus::Running, "current", true);
    fresh.generation = 5;
    service.apply_sync_update(fresh).await;
    assert_eq!(service.sync.last_result.as_deref(), Some("current"));
    assert!(service.sync.settled);
    let state = last_state(&evt_rx);
    assert_eq!(
        state.sync.as_ref().and_then(|s| s.last_result.as_deref()),
        Some("current")
    );
}

#[tokio::test]
async fn stop_sync_loop_resets_state_and_keeps_autostart() {
    let _lock = ENV_LOCK.lock().await;
    let (evt_tx, _evt_rx) = unbounded::<Event>();
    let (int_tx, _int_rx) = mpsc::unbounded_channel::<Internal>();
    let mut service = Service::new(evt_tx, int_tx);
    service.sync = rusty_drive::uistate::SyncState {
        status: SyncStatus::Running,
        local_root: Some("/tmp/root".into()),
        remote_root: Some("/my-files".into()),
        last_result: Some("old".into()),
        settled: true,
        autostart: true,
        ..Default::default()
    };
    service.stop_sync_loop().await;
    assert_eq!(service.sync.status, SyncStatus::Unconfigured);
    assert_eq!(service.sync.local_root, None);
    assert_eq!(service.sync.last_result, None);
    assert!(!service.sync.settled);
    assert!(
        service.sync.autostart,
        "autostart probe result carried over"
    );
}

#[tokio::test]
async fn set_pair_failure_after_stop_resets_sync_state() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let env = base_env(&temp);
    // Make the XDG state directory unusable so reset_pair_state fails
    // after the old loop was stopped.
    std::fs::write(temp.path().join("rusty-drive"), b"not a dir").unwrap();

    let (mut svc, evt_rx) = service(&env);
    svc.cli = Some(Arc::new(SubprocessCli::new(mock_cli().into())));
    svc.sync = rusty_drive::uistate::SyncState {
        status: SyncStatus::Running,
        autostart: true,
        ..Default::default()
    };
    let local = temp.path().join("root");
    svc.set_pair(&local.display().to_string(), "/my-files")
        .await;
    assert!(!svc.state.pair_busy);
    assert_eq!(svc.sync.status, SyncStatus::Unconfigured);
    assert!(svc.sync.autostart);
    let state = last_state(&evt_rx);
    assert!(
        state
            .error
            .as_deref()
            .is_some_and(|e| e.contains("state directory")),
        "failure published: {state:?}"
    );
    assert!(!state.pair_busy);
    assert_eq!(
        state.sync.as_ref().map(|s| s.status),
        Some(SyncStatus::Unconfigured),
        "stale Running must not survive a failed set_pair"
    );
    assert_eq!(state.sync.as_ref().map(|s| s.autostart), Some(true));
}

#[tokio::test]
async fn loop_init_failure_clears_hints_and_sync_now_noops() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let env = base_env(&temp);
    // Block the state dir so the loop exits during init.
    std::fs::write(temp.path().join("rusty-drive"), b"not a dir").unwrap();

    let (mut svc, evt_rx, mut internal_rx) = service_with_internal(&env);
    let cli = Arc::new(SubprocessCli::new(mock_cli().into()));
    let local = temp.path().join("root");
    std::fs::create_dir_all(&local).unwrap();
    svc.start_sync_loop(cli, &local.display().to_string(), "/my-files")
        .await;
    assert!(svc.sync_hints.is_some());
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        pump_internal(&mut svc, &mut internal_rx).await;
        if svc.sync_hints.is_none() && svc.sync.status == SyncStatus::Error {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "loop exit not observed: hints={} status={:?}",
            svc.sync_hints.is_some(),
            svc.sync.status
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(svc.sync_loop.is_none());
    assert!(
        svc.sync
            .last_result
            .as_deref()
            .is_some_and(|d| d.contains("state directory")),
        "init failure surfaced: {:?}",
        svc.sync.last_result
    );
    // Sync now is a logged no-op instead of pretending to sync.
    assert!(svc.handle(Command::SyncNow).await);
    let states = drain_states(&evt_rx);
    assert!(states.iter().any(|s| {
        s.sync
            .as_ref()
            .is_some_and(|s| s.status == SyncStatus::Error)
    }));
}

#[tokio::test]
async fn recovery_commands_forward_hints_and_clear_emptied() {
    let _lock = ENV_LOCK.lock().await;
    let (evt_tx, evt_rx) = unbounded::<Event>();
    let (int_tx, _int_rx) = mpsc::unbounded_channel::<Internal>();
    let mut service = Service::new(evt_tx, int_tx);
    service.sync.status = SyncStatus::Paused;
    service.sync.emptied = true;

    // No loop running: recovery actions are no-ops.
    assert!(service.handle(Command::RestoreFromCloud).await);
    assert!(service.sync.emptied, "no loop: flag untouched");
    assert!(service.handle(Command::ConfirmLocalDeletion).await);

    let (hint_tx, mut hint_rx) = mpsc::unbounded_channel::<Hint>();
    service.sync_hints = Some(hint_tx);
    service.state.sync = Some(service.sync.clone());
    service.handle(Command::RestoreFromCloud).await;
    assert_eq!(hint_rx.try_recv().unwrap(), Hint::RestoreFromCloud);
    assert!(!service.sync.emptied, "restore clears emptied");
    let state = last_state(&evt_rx);
    assert_eq!(state.sync.as_ref().map(|s| s.emptied), Some(false));

    service.sync.emptied = true;
    service.handle(Command::ConfirmLocalDeletion).await;
    assert_eq!(hint_rx.try_recv().unwrap(), Hint::ConfirmLocalDeletion);
    assert!(!service.sync.emptied, "confirm clears emptied");

    service.handle(Command::SyncNow).await;
    assert_eq!(hint_rx.try_recv().unwrap(), Hint::Sync);
}

#[tokio::test]
async fn pause_and_resume_commands_persist_and_forward_hints() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let env = base_env(&temp);
    let (mut service, evt_rx, _internal_rx) = service_with_internal(&env);
    service.sync.status = SyncStatus::Running;
    service.sync.local_root = Some(temp.path().display().to_string());
    service.sync.remote_root = Some("/my-files".into());

    let (hint_tx, mut hint_rx) = mpsc::unbounded_channel::<Hint>();
    service.sync_hints = Some(hint_tx);
    service.state.sync = Some(service.sync.clone());

    // Pause: state published optimistically, hint forwarded, persisted.
    assert!(service.handle(Command::Pause).await);
    assert_eq!(hint_rx.try_recv().unwrap(), Hint::Pause);
    assert!(service.sync.user_paused);
    assert_eq!(service.sync.status, SyncStatus::Paused);
    assert_eq!(service.sync.last_result.as_deref(), Some("Paused"));
    assert!(service.settings.paused, "pause is saved in the settings");
    let state = last_state(&evt_rx);
    assert!(state.sync.as_ref().unwrap().user_paused);
    assert_eq!(state.sync.as_ref().unwrap().status, SyncStatus::Paused);

    // Resume: hint forwarded, persisted, flag cleared.
    assert!(service.handle(Command::Resume).await);
    assert_eq!(hint_rx.try_recv().unwrap(), Hint::Resume);
    assert!(!service.sync.user_paused);
    assert!(!service.settings.paused, "resume clears the saved pause");
}

#[tokio::test]
async fn pause_is_ignored_without_a_configured_pair() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let env = base_env(&temp);
    let (mut service, _evt_rx, _internal_rx) = service_with_internal(&env);
    // Default service: no pair, status Unconfigured.
    assert!(service.handle(Command::Pause).await);
    assert!(!service.sync.user_paused);
    assert_eq!(service.sync.status, SyncStatus::Unconfigured);
    assert!(!service.settings.paused);
}

#[tokio::test]
async fn stale_updates_are_dropped_while_user_paused() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let env = base_env(&temp);
    let (mut service, _evt_rx, _internal_rx) = service_with_internal(&env);
    service.sync.status = SyncStatus::Paused;
    service.sync.user_paused = true;

    // A pass outcome (or progress report) that predates the Pause hint
    // must not overwrite the paused state...
    service
        .apply_sync_update(SyncUpdate::new(
            SyncStatus::Running,
            "Applied 3 operations",
            true,
        ))
        .await;
    assert_eq!(service.sync.status, SyncStatus::Paused);
    assert_eq!(service.sync.last_result, None);

    // ...while the loop's own paused report passes through.
    service
        .apply_sync_update(SyncUpdate::new(SyncStatus::Paused, "Paused", false))
        .await;
    assert_eq!(service.sync.status, SyncStatus::Paused);
    assert_eq!(service.sync.last_result.as_deref(), Some("Paused"));
}

#[tokio::test]
async fn missing_local_root_pauses_and_recreating_it_resumes() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let env = base_env(&temp);
    let root = temp.path().join("SyncRoot");
    assert!(!root.exists());

    let cli = Arc::new(SubprocessCli::new(mock_cli().into()));
    let (upd_tx, mut upd_rx) = mpsc::unbounded_channel::<Internal>();
    let (hint_tx, hint_rx) = mpsc::unbounded_channel::<Hint>();
    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let hint_for_loop = hint_tx.clone();
    let root_for_thread = root.clone();
    let thread = std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(sync_loop(
            cli,
            root_for_thread,
            RemotePath::parse("/my-files").unwrap(),
            upd_tx,
            3,
            hint_for_loop,
            hint_rx,
            shutdown_rx,
        ));
    });

    let _ = hint_tx.send(Hint::Sync);
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let mut paused = false;
    loop {
        while let Ok(msg) = upd_rx.try_recv() {
            if let Internal::Sync(u) = msg {
                assert_eq!(u.generation, 3);
                if u.status == SyncStatus::Paused {
                    assert!(!u.emptied);
                    assert_eq!(
                        u.detail.as_deref(),
                        Some("Local folder is missing. Recreate it to resume.")
                    );
                    paused = true;
                }
            }
        }
        if paused {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "loop did not pause on a missing folder"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // Recreate the folder: the parent watch re-arms onto the root and
    // sends a hint, waking the paused loop (which is not polling).
    std::fs::create_dir_all(&root).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let mut resumed = false;
    loop {
        while let Ok(msg) = upd_rx.try_recv() {
            if let Internal::Sync(u) = msg {
                if u.status == SyncStatus::Running {
                    resumed = true;
                }
            }
        }
        if resumed {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "recreated folder did not wake the paused loop"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let _ = shutdown_tx.send(true);
    thread.join().unwrap();
    drop(env);
}

#[tokio::test]
async fn cli_missing_update_switches_to_new_path_or_screen() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let mut env = base_env(&temp);
    // No CLI anywhere: a launch failure shows the missing-CLI screen.
    env.set("RD_CLI_PATH", None);
    env.set("HOME", Some(temp.path()));
    env.set("PATH", Some(temp.path()));
    let (mut missing_service, evt_rx) = service(&env);
    let mut update = SyncUpdate::new(
        SyncStatus::Error,
        "The CLI client could not be started.",
        false,
    );
    update.cli_missing = true;
    missing_service.apply_sync_update(update).await;
    let state = last_state(&evt_rx);
    assert_eq!(state.screen, Screen::CliMissing);
    assert_eq!(
        state.error.as_deref(),
        Some("The CLI client could not be started.")
    );
    assert!(missing_service.sync_hints.is_none());
    assert!(missing_service.cli.is_none());

    // A CLI found at a new path is adopted instead of showing the screen.
    let old_cli = write_exec_script(temp.path(), "old-cli.sh", "#!/bin/sh\nexit 0\n");
    let new_cli = write_exec_script(temp.path(), "new-cli.sh", "#!/bin/sh\nexit 0\n");
    env.set("RD_CLI_PATH", Some(&new_cli));
    let (mut service, _evt_rx) = service(&env);
    service.cli = Some(Arc::new(SubprocessCli::new(old_cli.clone())));
    let mut update = SyncUpdate::new(
        SyncStatus::Error,
        "The CLI client could not be started.",
        false,
    );
    update.cli_missing = true;
    service.apply_sync_update(update).await;
    assert_eq!(
        service.cli.as_ref().map(|c| c.path().to_path_buf()),
        Some(new_cli),
        "the newly located CLI path is adopted"
    );
}

#[tokio::test]
async fn set_cli_path_rejects_non_executable() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let env = base_env(&temp);
    let (mut service, evt_rx) = service(&env);
    let plain = temp.path().join("not-executable");
    std::fs::write(&plain, b"#!/bin/sh\n").unwrap();
    service
        .handle(Command::SetCliPath(plain.display().to_string()))
        .await;
    let state = last_state(&evt_rx);
    assert!(
        state
            .error
            .as_deref()
            .is_some_and(|e| e.starts_with("Not an executable file:")),
        "non-executable rejected: {state:?}"
    );
    assert!(
        service.settings.cli_path.is_none(),
        "invalid path not saved"
    );

    let dir = temp.path().join("a-dir");
    std::fs::create_dir_all(&dir).unwrap();
    service
        .handle(Command::SetCliPath(format!("file://{}", dir.display())))
        .await;
    let state = last_state(&evt_rx);
    assert!(
        state
            .error
            .as_deref()
            .is_some_and(|e| e.starts_with("Not an executable file:")),
        "directory rejected: {state:?}"
    );
    assert!(service.settings.cli_path.is_none());
}

#[tokio::test]
async fn login_url_cleared_on_failure_timeout_and_cancel() {
    let _lock = ENV_LOCK.lock().await;
    let (evt_tx, _evt_rx) = unbounded::<Event>();
    let (int_tx, _int_rx) = mpsc::unbounded_channel::<Internal>();
    let mut service = Service::new(evt_tx, int_tx);
    service.state.screen = Screen::Login;
    service.login_gen = 7;

    service.state.busy = true;
    service.state.login_url = Some("https://account.proton.me/login".into());
    service
        .apply_login_event(LoginEvent::Failed {
            id: 7,
            message: "nope".into(),
        })
        .await;
    assert!(service.state.login_url.is_none(), "Failed clears login_url");
    assert!(!service.state.busy);

    service.state.busy = true;
    service.state.login_url = Some("https://account.proton.me/login".into());
    service
        .apply_login_event(LoginEvent::TimedOut { id: 7 })
        .await;
    assert!(
        service.state.login_url.is_none(),
        "TimedOut clears login_url"
    );
    assert!(!service.state.busy);

    service.state.busy = true;
    service.state.login_url = Some("https://account.proton.me/login".into());
    service.cancel_login();
    assert!(
        service.state.login_url.is_none(),
        "cancel_login clears login_url"
    );
    assert!(!service.state.busy);
}

#[tokio::test]
async fn initialize_cancels_inflight_login() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let env = base_env(&temp);
    let (mut service, evt_rx, mut internal_rx) = service_with_internal(&env);
    service.cli = Some(Arc::new(SubprocessCli::new(mock_cli().into())));
    service.state.screen = Screen::Login;
    service.begin_login().await;
    assert!(service.login_cancel.is_some());
    let generation = service.login_gen;
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        pump_internal(&mut service, &mut internal_rx).await;
        if service.state.login_url.is_some() {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "login URL never arrived"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // The mock liveness probe is authenticated, so initialize() cancels
    // the in-flight login (before its grace period elapses) and reaches
    // the Drive screen with the login URL cleared.
    service.initialize().await;
    assert!(service.login_cancel.is_none(), "in-flight login cancelled");
    assert!(service.login_gen > generation, "stale events invalidated");
    let state = last_state(&evt_rx);
    assert_eq!(state.screen, Screen::Drive);
    assert!(state.login_url.is_none());
    assert!(!state.busy);
}

#[tokio::test]
async fn initialize_offline_startup_shows_friendly_error() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let mut env = base_env(&temp);
    let script = write_exec_script(
        temp.path(),
        "offline-cli.sh",
        "#!/bin/sh\ncase \"$1\" in\n  version) echo 'Proton Drive CLI cli-drive@0.9.0+75612299'; echo 'Proton Drive SDK js@0.22.2+75612299'; exit 0;;\n  filesystem) echo 'getaddrinfo ENOTFOUND api.proton.me' >&2; exit 1;;\n  *) exit 0;;\nesac\n",
    );
    env.set("RD_CLI_PATH", Some(&script));
    let (mut service, evt_rx) = service(&env);
    service.initialize().await;
    let state = last_state(&evt_rx);
    assert_eq!(state.screen, Screen::Login);
    assert_eq!(
        state.error.as_deref(),
        Some("Cannot reach the network; retry when online")
    );
}

#[tokio::test]
async fn set_pair_sets_pair_busy_during_cli_calls() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let env = base_env(&temp);
    let wrapper = write_exec_script(
        temp.path(),
        "slow-cli.sh",
        &format!(
            "#!/bin/sh\nif [ \"$1\" = \"filesystem\" ] && [ \"$2\" = \"info\" ]; then sleep 0.4; fi\nexec '{}' \"$@\"\n",
            mock_cli()
        ),
    );
    let (mut svc, evt_rx) = service(&env);
    svc.cli = Some(Arc::new(SubprocessCli::new(wrapper)));
    let local = temp.path().join("root");
    let local_arg = local.display().to_string();
    let task = tokio::spawn(async move {
        svc.set_pair(&local_arg, "/my-files").await;
        svc
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let mut saw_busy = false;
    while !saw_busy {
        for ev in evt_rx.try_iter() {
            if let Event::StateChanged(s) = ev {
                if s.pair_busy {
                    saw_busy = true;
                }
            }
        }
        assert!(
            std::time::Instant::now() < deadline,
            "pair_busy was never published"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let mut svc = task.await.unwrap();
    assert!(!svc.state.pair_busy);
    let last = last_state(&evt_rx);
    assert!(!last.pair_busy, "final publish clears pair_busy");
    assert!(last.error.is_none(), "set_pair succeeded: {last:?}");
    svc.stop_sync_loop().await;
}

#[tokio::test]
async fn logout_cancels_login_and_stops_sync_before_signing_out() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let env = base_env(&temp);
    let (mut service, evt_rx, _internal_rx) = service_with_internal(&env);
    service.cli = Some(Arc::new(SubprocessCli::new(mock_cli().into())));
    service.state.screen = Screen::Login;
    service.begin_login().await;
    assert!(service.login_cancel.is_some());
    let generation = service.login_gen;
    let (hint_tx, _hint_rx) = mpsc::unbounded_channel::<Hint>();
    service.sync_hints = Some(hint_tx);
    service.sync.status = SyncStatus::Running;

    service.logout().await;
    assert!(service.login_cancel.is_none(), "login cancelled");
    assert!(
        service.login_gen > generation,
        "stale login events invalidated"
    );
    assert!(service.sync_hints.is_none(), "sync loop hints dropped");
    assert_eq!(service.sync.status, SyncStatus::Unconfigured);
    let state = last_state(&evt_rx);
    assert_eq!(state.screen, Screen::Login);
    assert!(state.sync.is_none());
}

// ---------- coverage additions: handlers, probes, login exits, loop edges ----------

#[test]
fn user_facing_error_covers_every_cli_kind() {
    use rusty_drive_core::CliErrorKind as K;
    use rusty_drive_core::Error as CoreError;
    fn cli(kind: K) -> rusty_drive_sync::Error {
        rusty_drive_sync::Error::Core(CoreError::CliFailed {
            code: Some(1),
            kind,
            stderr: "s".into(),
        })
    }
    assert_eq!(
        user_facing_error(&cli(K::Offline)),
        "Offline, will retry automatically"
    );
    assert_eq!(
        user_facing_error(&cli(K::NotAuthenticated)),
        "Sign-in expired; sign in again."
    );
    assert_eq!(
        user_facing_error(&cli(K::Throttled)),
        "The service is busy; retrying automatically."
    );
    assert_eq!(user_facing_error(&cli(K::Quota)), "Storage quota exceeded.");
    assert_eq!(
        user_facing_error(&cli(K::NotFound)),
        "An item could not be found; retrying automatically."
    );
    assert_eq!(
        user_facing_error(&cli(K::Keyring)),
        "System keyring unavailable."
    );
    assert_eq!(
        user_facing_error(&cli(K::Generic)),
        "Sync error, retrying automatically"
    );
    assert_eq!(
        user_facing_error(&rusty_drive_sync::Error::Core(CoreError::Timeout)),
        "Offline, will retry automatically"
    );
    assert_eq!(
        user_facing_error(&rusty_drive_sync::Error::Core(CoreError::Launch(
            std::io::Error::other("x")
        ))),
        "The CLI client could not be started."
    );
    assert_eq!(
        user_facing_error(&rusty_drive_sync::Error::Conflict("c".into())),
        "Conflicting changes detected; resolve them and retry."
    );
    assert_eq!(
        user_facing_error(&rusty_drive_sync::Error::LocalRootMissing),
        "Local folder is missing. Recreate it to resume."
    );
    assert_eq!(
        user_facing_error(&rusty_drive_sync::Error::Io(std::io::Error::other("x"))),
        "Cannot access files on this computer."
    );
    assert_eq!(
        user_facing_error(&rusty_drive_sync::Error::Other("x".into())),
        "Sync error, retrying automatically"
    );
}

#[tokio::test]
async fn handle_dispatches_login_autostart_and_clear_commands() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let env = base_env(&temp);
    let (mut service, evt_rx, _internal_rx) = service_with_internal(&env);
    service.cli = Some(Arc::new(SubprocessCli::new(mock_cli().into())));

    assert!(service.handle(Command::CancelLogin).await);
    assert!(service.handle(Command::Logout).await);

    // Autostart write, remove, and remove-when-missing (NotFound tolerant).
    assert!(service.handle(Command::SetAutostart(true)).await);
    let entry = temp.path().join("autostart/rusty-drive.desktop");
    assert!(entry.exists(), "autostart entry written");
    assert!(service.handle(Command::SetAutostart(false)).await);
    assert!(!entry.exists(), "autostart entry removed");
    assert!(service.handle(Command::SetAutostart(false)).await);

    // ClearError publishes only when an error was actually cleared.
    service.state.error = Some("stale".into());
    assert!(service.handle(Command::ClearError).await);
    assert_eq!(service.state.error, None);
    let _ = evt_rx;
}

#[tokio::test]
async fn set_cli_path_save_failure_surfaces_error() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let env = base_env(&temp);
    let (mut service, evt_rx, _internal_rx) = service_with_internal(&env);
    // A directory squatting on the config path makes the atomic rename
    // fail: the error must surface instead of being swallowed.
    std::fs::create_dir_all(temp.path().join("rusty-drive/config.json")).unwrap();
    assert!(service.handle(Command::SetCliPath(mock_cli())).await);
    let state = last_state(&evt_rx);
    assert!(
        state
            .error
            .as_deref()
            .is_some_and(|e| e.contains("Cannot save settings")),
        "{state:?}"
    );
}

#[tokio::test]
async fn handle_set_pair_starts_the_sync_loop() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let env = base_env(&temp);
    let local = temp.path().join("root");
    std::fs::create_dir_all(&local).unwrap();
    let (mut service, _evt_rx, _internal_rx) = service_with_internal(&env);
    service.cli = Some(Arc::new(SubprocessCli::new(mock_cli().into())));

    assert!(
        service
            .handle(Command::SetPair {
                local: local.display().to_string(),
                remote: "/my-files".into(),
            })
            .await
    );
    assert!(service.sync_loop.is_some(), "sync loop started");
    service.stop_sync_loop().await;
}

#[tokio::test]
async fn set_pair_clears_a_persisted_pause() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let env = base_env(&temp);
    let local = temp.path().join("root");
    std::fs::create_dir_all(&local).unwrap();
    let (mut service, _evt_rx, _internal_rx) = service_with_internal(&env);
    service.cli = Some(Arc::new(SubprocessCli::new(mock_cli().into())));
    service.settings.paused = true;

    // (Re)configuring the pair consumes the pause: the new loop starts
    // syncing and the saved settings no longer carry it.
    assert!(
        service
            .handle(Command::SetPair {
                local: local.display().to_string(),
                remote: "/my-files".into(),
            })
            .await
    );
    assert!(service.sync_loop.is_some(), "sync loop started");
    assert!(!service.sync.user_paused, "new pair starts unpaused");
    assert_eq!(service.sync.status, SyncStatus::Running);
    assert!(!service.settings.paused, "pause consumed by the re-pair");
    assert!(!rusty_drive::settings::load().paused);
    service.stop_sync_loop().await;
}

#[tokio::test]
async fn start_sync_loop_begins_paused_when_persisted() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let env = base_env(&temp);
    let local = temp.path().join("root");
    std::fs::create_dir_all(&local).unwrap();
    let (mut service, _evt_rx, mut internal_rx) = service_with_internal(&env);
    service.cli = Some(Arc::new(SubprocessCli::new(mock_cli().into())));
    service.settings.paused = true;

    // The restart path: initialize calls start_sync_loop directly with
    // the persisted pause still set.
    service
        .start_sync_loop(
            service.cli.clone().unwrap(),
            &local.display().to_string(),
            "/my-files",
        )
        .await;
    assert!(service.sync.user_paused);
    assert_eq!(service.sync.status, SyncStatus::Paused);
    assert_eq!(service.sync.last_result.as_deref(), Some("Paused"));

    // The loop itself reports paused and never starts a pass: no
    // Syncing/Running update may arrive through the raw internal channel
    // (bypassing the service-side stale-update filter).
    let deadline = std::time::Instant::now() + Duration::from_millis(800);
    let mut saw_paused_report = false;
    while std::time::Instant::now() < deadline {
        while let Ok(msg) = internal_rx.try_recv() {
            if let Internal::Sync(u) = msg {
                assert_ne!(
                    u.status,
                    SyncStatus::Syncing,
                    "a pass started while starting paused"
                );
                assert_ne!(
                    u.status,
                    SyncStatus::Running,
                    "a pass ran while starting paused"
                );
                if u.status == SyncStatus::Paused {
                    saw_paused_report = true;
                }
            }
        }
        if saw_paused_report {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(saw_paused_report, "loop never reported the paused state");
    service.stop_sync_loop().await;
}

#[tokio::test]
async fn set_pair_reports_unreachable_remote() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let mut env = base_env(&temp);
    env.set("RD_MOCK_INFO_ERROR", Some(Path::new("rate limit exceeded")));
    let local = temp.path().join("root");
    std::fs::create_dir_all(&local).unwrap();
    let (mut service, evt_rx, _internal_rx) = service_with_internal(&env);
    service.cli = Some(Arc::new(SubprocessCli::new(mock_cli().into())));

    service
        .set_pair(&local.display().to_string(), "/my-files")
        .await;
    let state = last_state(&evt_rx);
    assert!(
        state
            .error
            .as_deref()
            .is_some_and(|e| e.contains("not reachable")),
        "{state:?}"
    );
}

#[tokio::test]
async fn set_pair_creates_missing_folder_and_reports_create_failure() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let mut env = base_env(&temp);
    env.set("RD_MOCK_INFO_NOT_FOUND", Some(Path::new("1")));
    let local = temp.path().join("root");
    std::fs::create_dir_all(&local).unwrap();
    let (mut service, _evt_rx, _internal_rx) = service_with_internal(&env);
    service.cli = Some(Arc::new(SubprocessCli::new(mock_cli().into())));

    // Missing folder: created, no error.
    service
        .set_pair(&local.display().to_string(), "/my-files/docs")
        .await;
    assert_eq!(service.state.error, None);

    // Creation fails: surfaced as a friendly error.
    env.set("RD_MOCK_CREATE_FAIL", Some(Path::new("1")));
    service
        .set_pair(&local.display().to_string(), "/my-files/other")
        .await;
    assert!(
        service
            .state
            .error
            .as_deref()
            .is_some_and(|e| e.contains("cannot create remote folder")),
        "{:?}",
        service.state.error
    );
    service.stop_sync_loop().await;
}

#[tokio::test]
async fn start_sync_loop_rejects_invalid_remote() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let env = base_env(&temp);
    let local = temp.path().join("root");
    std::fs::create_dir_all(&local).unwrap();
    let (mut service, evt_rx, _internal_rx) = service_with_internal(&env);
    let cli = Arc::new(SubprocessCli::new(mock_cli().into()));
    service
        .start_sync_loop(cli, &local.display().to_string(), "not a remote path")
        .await;
    let state = last_state(&evt_rx);
    assert!(
        state
            .error
            .as_deref()
            .is_some_and(|e| e.contains("Invalid remote folder")),
        "{state:?}"
    );
    assert!(service.sync_loop.is_none());
}

#[tokio::test]
async fn version_probe_failure_shows_cli_missing_screen() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let mut env = base_env(&temp);
    env.set("RD_MOCK_SCENARIO", Some(Path::new("auth-error")));
    let (mut service, evt_rx, _internal_rx) = service_with_internal(&env);
    service.initialize().await;
    let state = last_state(&evt_rx);
    assert_eq!(state.screen, Screen::CliMissing);
    assert!(state.error.is_some(), "probe error shown: {state:?}");
}

#[tokio::test]
async fn succeeded_login_without_cli_sets_error() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let env = base_env(&temp);
    let local = temp.path().join("root");
    rusty_drive::settings::save(&Settings {
        paused: false,
        cli_path: None,
        local_root: Some(local.display().to_string()),
        remote_root: Some("/my-files".into()),
        account_cache: None,
        profile_image_ext: None,
    })
    .unwrap();
    let (mut service, evt_rx, _internal_rx) = service_with_internal(&env);
    let id = service.login_gen;
    service
        .apply_login_event(LoginEvent::Succeeded { id })
        .await;
    let state = last_state(&evt_rx);
    assert_eq!(state.screen, Screen::Drive);
    assert_eq!(state.error.as_deref(), Some("CLI not ready"), "{state:?}");
}

#[tokio::test]
async fn begin_login_without_cli_initializes_first() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let env = base_env(&temp);
    let (mut service, _evt_rx, _internal_rx) = service_with_internal(&env);
    service.begin_login().await;
    assert!(
        service.cli.is_some(),
        "begin_login initializes when the CLI is not ready"
    );
}

/// Pump internals and events until `pred` holds, with a generous deadline
/// (the lib test binary runs many tests concurrently).
async fn pump_until(
    service: &mut Service,
    internal_rx: &mut mpsc::UnboundedReceiver<Internal>,
    evt_rx: &Receiver<Event>,
    pred: impl Fn(&UiState) -> bool,
) -> UiState {
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    let mut last: Option<UiState> = None;
    loop {
        pump_internal(service, internal_rx).await;
        for ev in evt_rx.try_iter() {
            if let Event::StateChanged(s) = ev {
                last = Some(*s);
            }
        }
        if last.as_ref().is_some_and(&pred) {
            return last.unwrap();
        }
        assert!(
            std::time::Instant::now() < deadline,
            "condition never met: {last:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn login_child_exit_success_completes_login() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let mut env = base_env(&temp);
    env.set("RD_MOCK_AUTH", Some(Path::new("linger")));
    let (mut service, evt_rx, mut internal_rx) = service_with_internal(&env);
    service.cli = Some(Arc::new(SubprocessCli::new(mock_cli().into())));
    service.begin_login().await;

    let state = pump_until(&mut service, &mut internal_rx, &evt_rx, |s| {
        s.screen == Screen::Drive
    })
    .await;
    assert!(!state.busy);
    assert_eq!(state.screen, Screen::Drive);
}

#[tokio::test]
async fn login_child_failure_reports_message() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let mut env = base_env(&temp);
    env.set("RD_MOCK_AUTH", Some(Path::new("error")));
    let (mut service, evt_rx, mut internal_rx) = service_with_internal(&env);
    service.cli = Some(Arc::new(SubprocessCli::new(mock_cli().into())));
    service.begin_login().await;

    let state = pump_until(&mut service, &mut internal_rx, &evt_rx, |s| {
        !s.busy && s.error.is_some()
    })
    .await;
    assert!(
        state
            .error
            .as_deref()
            .is_some_and(|e| e.contains("not authenticated")),
        "{state:?}"
    );
}

#[tokio::test]
async fn login_keyring_failure_gets_dedicated_message() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let mut env = base_env(&temp);
    env.set("RD_MOCK_AUTH", Some(Path::new("keyring")));
    let (mut service, evt_rx, mut internal_rx) = service_with_internal(&env);
    service.cli = Some(Arc::new(SubprocessCli::new(mock_cli().into())));
    service.begin_login().await;

    let state = pump_until(&mut service, &mut internal_rx, &evt_rx, |s| {
        !s.busy && s.error.is_some()
    })
    .await;
    assert!(
        state
            .error
            .as_deref()
            .is_some_and(|e| e.contains("no usable keyring")),
        "{state:?}"
    );
}

#[tokio::test]
async fn login_url_read_error_falls_through_to_liveness() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let mut env = base_env(&temp);
    env.set("RD_MOCK_AUTH", Some(Path::new("huge")));
    let (mut service, evt_rx, mut internal_rx) = service_with_internal(&env);
    // Small caps make the oversized sign-in line overflow the reader:
    // wait_for_sign_in_url errors, the task falls through to liveness,
    // the exited child counts as success.
    service.cli = Some(Arc::new(SubprocessCli::new(mock_cli().into())));
    service.begin_login().await;

    let state = pump_until(&mut service, &mut internal_rx, &evt_rx, |s| {
        s.screen == Screen::Drive
    })
    .await;
    assert_eq!(state.screen, Screen::Drive);
}

#[tokio::test]
async fn liveness_probe_error_keeps_login_alive_until_cancel() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let mut env = base_env(&temp);
    env.set("RD_MOCK_LIVENESS", Some(Path::new("garbage")));
    let (mut service, evt_rx, mut internal_rx) = service_with_internal(&env);
    service.cli = Some(Arc::new(SubprocessCli::new(mock_cli().into())));
    service.begin_login().await;

    // Let at least one liveness poll run (2 s interval): the probe fails
    // with a parse error, which must only be logged.
    tokio::time::sleep(Duration::from_millis(2600)).await;
    pump_internal(&mut service, &mut internal_rx).await;
    assert!(service.state.busy, "login still pending after failed probe");
    service.cancel_login();
    assert!(!service.state.busy);
    let _ = evt_rx;
}

#[tokio::test]
async fn cli_missing_update_relocates_to_new_binary() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let mut env = base_env(&temp);
    let local = temp.path().join("root");
    std::fs::create_dir_all(&local).unwrap();
    rusty_drive::settings::save(&Settings {
        paused: false,
        cli_path: None,
        local_root: Some(local.display().to_string()),
        remote_root: Some("/my-files".into()),
        account_cache: None,
        profile_image_ext: None,
    })
    .unwrap();
    // The service currently runs script A; RD_CLI_PATH now points at B.
    let script_b = write_exec_script(
        temp.path(),
        "mock-b",
        &std::fs::read_to_string(mock_cli()).unwrap(),
    );
    env.set("RD_CLI_PATH", Some(&script_b));
    let (mut service, _evt_rx, _internal_rx) = service_with_internal(&env);
    service.cli = Some(Arc::new(SubprocessCli::new(mock_cli().into())));
    let generation = service.sync_gen;

    let mut update = SyncUpdate::new(SyncStatus::Error, "CLI vanished", false);
    update.cli_missing = true;
    service.apply_sync_update(update.with_gen(generation)).await;

    assert_eq!(
        service.cli.as_ref().unwrap().path(),
        script_b.as_path(),
        "CLI relocated to the newly located binary"
    );
    assert!(service.sync_loop.is_some(), "sync loop restarted with B");
    service.stop_sync_loop().await;
}

// ---------- sync loop edge paths ----------

/// Spawn the sync loop on its own thread with the mock CLI, returning the
/// hint sender, shutdown watch, update receiver, and join handle.
fn spawn_loop(
    local: PathBuf,
    remote: &'static str,
) -> (
    tokio::sync::mpsc::UnboundedSender<Hint>,
    tokio::sync::watch::Sender<bool>,
    mpsc::UnboundedReceiver<Internal>,
    std::thread::JoinHandle<()>,
) {
    let cli = Arc::new(SubprocessCli::new(mock_cli().into()));
    let (upd_tx, upd_rx) = mpsc::unbounded_channel::<Internal>();
    let (hint_tx, hint_rx) = mpsc::unbounded_channel::<Hint>();
    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let hint_for_loop = hint_tx.clone();
    let thread = std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(sync_loop(
            cli,
            local,
            RemotePath::parse(remote).unwrap(),
            upd_tx,
            1,
            hint_for_loop,
            hint_rx,
            shutdown_rx,
        ));
    });
    (hint_tx, shutdown_tx, upd_rx, thread)
}

/// Collect updates until `pred` holds or the deadline passes.
fn collect_until(
    upd_rx: &mut mpsc::UnboundedReceiver<Internal>,
    pred: impl Fn(&rusty_drive::service::sync::SyncUpdate) -> bool,
) -> Option<rusty_drive::service::sync::SyncUpdate> {
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        while let Ok(msg) = upd_rx.try_recv() {
            if let Internal::Sync(u) = msg {
                if pred(&u) {
                    return Some(u);
                }
            }
        }
        if std::time::Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[tokio::test]
async fn sync_loop_migrates_legacy_state_db() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let _env = base_env(&temp);
    let local = temp.path().join("root");
    std::fs::create_dir_all(local.join(".pdw-tmp")).unwrap();
    rusty_drive_sync::state::StateDb::open(&local.join(".pdw-tmp").join("state.db")).unwrap();

    let (_hint_tx, shutdown_tx, mut upd_rx, thread) = spawn_loop(local.clone(), "/my-files");
    let _ = _hint_tx.send(Hint::Sync);
    let settled = collect_until(&mut upd_rx, |u| u.status == SyncStatus::Running)
        .expect("loop never settled");
    assert_eq!(settled.generation, 1);

    let pdir = rusty_drive::xdg::pair_dir(&local.display().to_string(), "/my-files");
    assert!(
        pdir.join("state.db").exists(),
        "state db migrated to pair dir"
    );
    assert!(
        !local.join(".pdw-tmp").join("state.db").exists(),
        "legacy db moved away"
    );
    let _ = shutdown_tx.send(true);
    thread.join().unwrap();
}

#[tokio::test]
async fn sync_loop_reports_state_db_open_failure() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let _env = base_env(&temp);
    let local = temp.path().join("root");
    std::fs::create_dir_all(&local).unwrap();
    let pdir = rusty_drive::xdg::pair_dir(&local.display().to_string(), "/my-files");
    // A directory squatting on the db path makes open fail: the loop must
    // report it and exit instead of retrying forever.
    std::fs::create_dir_all(pdir.join("state.db")).unwrap();

    let (_hint_tx, _shutdown_tx, mut upd_rx, thread) = spawn_loop(local.clone(), "/my-files");
    let update = collect_until(&mut upd_rx, |u| u.status == SyncStatus::Error)
        .expect("db failure never reported");
    assert!(
        update
            .detail
            .as_deref()
            .is_some_and(|d| d.contains("Cannot open state database")),
        "{update:?}"
    );
    thread.join().expect("loop exits after the db failure");
}

#[tokio::test]
async fn sync_loop_reports_progress_during_apply() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let _env = base_env(&temp);
    let local = temp.path().join("root");
    std::fs::create_dir_all(&local).unwrap();
    std::fs::write(local.join("a.txt"), b"hello").unwrap();

    let (hint_tx, shutdown_tx, mut upd_rx, thread) = spawn_loop(local.clone(), "/my-files");
    let _ = hint_tx.send(Hint::Sync);
    let progress = collect_until(&mut upd_rx, |u| {
        u.phase == Some(SyncPhase::Apply)
            && u.detail.as_deref().is_some_and(|d| d.contains("Applying"))
    })
    .expect("apply progress never published");
    assert!(
        progress
            .detail
            .as_deref()
            .is_some_and(|d| d.contains("Applying")),
        "{progress:?}"
    );
    let _ = shutdown_tx.send(true);
    thread.join().unwrap();
}

#[tokio::test]
async fn sync_loop_continues_on_false_shutdown_signal() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let _env = base_env(&temp);
    let local = temp.path().join("root");
    std::fs::create_dir_all(&local).unwrap();

    let (hint_tx, shutdown_tx, mut upd_rx, thread) = spawn_loop(local.clone(), "/my-files");
    let _ = hint_tx.send(Hint::Sync); // skip the 30 s initial delay
    let settled =
        collect_until(&mut upd_rx, |u| u.status == SyncStatus::Running).expect("loop never ran");
    assert_eq!(settled.generation, 1);

    // The watch only notifies on value changes: flip true then false so a
    // change carrying false arrives. A false shutdown signal must keep the
    // loop running (both the sleep arm and the in-pass arm continue).
    for _ in 0..3 {
        let _ = shutdown_tx.send(true);
        let _ = shutdown_tx.send(false);
        std::thread::sleep(Duration::from_millis(300));
    }
    assert!(!thread.is_finished(), "false signal must not stop the loop");
    let _ = shutdown_tx.send(true);
    thread.join().unwrap();
}

#[tokio::test]
async fn sync_loop_sleeps_and_repasses_after_a_hint_pass() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let _env = base_env(&temp);
    let local = temp.path().join("root");
    std::fs::create_dir_all(&local).unwrap();

    // The first pass is hint-driven; afterwards the timer sleep arm must
    // fire (IDLE_INTERVAL) and produce a second pass without any hint.
    let (hint_tx, shutdown_tx, mut upd_rx, thread) = spawn_loop(local.clone(), "/my-files");
    let _ = hint_tx.send(Hint::Sync);
    let deadline = std::time::Instant::now() + Duration::from_secs(25);
    let mut running_updates = 0usize;
    while running_updates < 2 {
        while let Ok(msg) = upd_rx.try_recv() {
            if let Internal::Sync(u) = msg {
                if u.status == SyncStatus::Running && u.generation == 1 {
                    running_updates += 1;
                }
            }
        }
        assert!(
            std::time::Instant::now() < deadline,
            "second (timer-driven) pass never ran: {running_updates}/2"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = shutdown_tx.send(true);
    thread.join().unwrap();
}

#[tokio::test]
async fn sync_loop_pauses_on_missing_local_root() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let _env = base_env(&temp);
    let local = temp.path().join("root"); // never created

    let (hint_tx, shutdown_tx, mut upd_rx, thread) = spawn_loop(local.clone(), "/my-files");
    let _ = hint_tx.send(Hint::Sync); // skip the 30 s initial delay
    let update = collect_until(&mut upd_rx, |u| {
        u.detail
            .as_deref()
            .is_some_and(|d| d.contains("Local folder is missing"))
    })
    .expect("missing root never reported");
    assert_eq!(update.status, SyncStatus::Paused);
    // The loop is paused (no timer retries): shutdown ends it.
    let _ = shutdown_tx.send(true);
    thread.join().unwrap();
}

#[tokio::test]
async fn sync_loop_coalesces_queued_hints() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let _env = base_env(&temp);
    let local = temp.path().join("root");
    std::fs::create_dir_all(&local).unwrap();

    let (hint_tx, shutdown_tx, mut upd_rx, thread) = spawn_loop(local.clone(), "/my-files");
    // Two hints queued while the loop sleeps: the drain path applies both.
    let _ = hint_tx.send(Hint::Sync);
    let _ = hint_tx.send(Hint::Sync);
    let settled = collect_until(&mut upd_rx, |u| u.status == SyncStatus::Running)
        .expect("loop never settled");
    assert_eq!(settled.generation, 1);
    let _ = shutdown_tx.send(true);
    thread.join().unwrap();
}

#[tokio::test]
async fn sync_loop_user_pause_stops_passes_and_resume_runs_again() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let _env = base_env(&temp);
    let local = temp.path().join("root");
    std::fs::create_dir_all(&local).unwrap();

    let (hint_tx, shutdown_tx, mut upd_rx, thread) = spawn_loop(local.clone(), "/my-files");
    let _ = hint_tx.send(Hint::Sync);
    let settled = collect_until(&mut upd_rx, |u| u.status == SyncStatus::Running)
        .expect("loop never settled");
    assert_eq!(settled.generation, 1);

    // Pause: the loop reports the paused state and stops passing.
    let _ = hint_tx.send(Hint::Pause);
    let paused = collect_until(&mut upd_rx, |u| u.status == SyncStatus::Paused)
        .expect("paused state never reported");
    assert_eq!(paused.detail.as_deref(), Some("Paused"));
    assert!(!paused.settled);

    // Sync hints while paused must not run passes or publish updates
    // (and the poll timer is suspended too).
    while upd_rx.try_recv().is_ok() {}
    let _ = hint_tx.send(Hint::Sync);
    let _ = hint_tx.send(Hint::Sync);
    std::thread::sleep(Duration::from_millis(500));
    assert!(
        upd_rx.try_recv().is_err(),
        "a pass ran (or an update slipped through) while user-paused"
    );

    // Resume: a pass starts right away and settles again.
    let _ = hint_tx.send(Hint::Resume);
    let syncing = collect_until(&mut upd_rx, |u| u.status == SyncStatus::Syncing)
        .expect("resume never started a pass");
    assert_eq!(syncing.generation, 1);
    let settled = collect_until(&mut upd_rx, |u| u.status == SyncStatus::Running)
        .expect("loop never settled after resume");
    assert!(settled.settled);
    let _ = shutdown_tx.send(true);
    thread.join().unwrap();
}

#[tokio::test]
async fn sync_loop_pause_mid_pass_wins_over_the_pass_outcome() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let _env = base_env(&temp);
    let local = temp.path().join("root");
    std::fs::create_dir_all(&local).unwrap();
    // Enough local content for a pass with real work, so the outcome is
    // an Applied update (not a trivial Idle).
    for i in 0..20 {
        std::fs::write(local.join(format!("f{i}.txt")), format!("content {i}")).unwrap();
    }

    let (hint_tx, shutdown_tx, mut upd_rx, thread) = spawn_loop(local.clone(), "/my-files");
    let _ = hint_tx.send(Hint::Sync);
    let started = collect_until(&mut upd_rx, |u| u.status == SyncStatus::Syncing)
        .expect("pass never started");
    assert_eq!(started.generation, 1);
    // Pause while the pass is (likely) still applying: whatever the pass
    // reports afterwards, the final update the loop publishes must be
    // the paused state, never the pass outcome on top of the pause.
    let _ = hint_tx.send(Hint::Pause);
    let mut last = None;
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while std::time::Instant::now() < deadline {
        while let Ok(Internal::Sync(u)) = upd_rx.try_recv() {
            last = Some(u);
        }
        if matches!(last.as_ref().map(|u| u.status), Some(SyncStatus::Paused)) {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(
        last.map(|u| u.status),
        Some(SyncStatus::Paused),
        "pause must supersede the pass outcome"
    );
    let _ = shutdown_tx.send(true);
    thread.join().unwrap();
}

// ---- account dashboard updates ----

fn account_info() -> rusty_drive::uistate::AccountUi {
    rusty_drive::uistate::AccountUi {
        email: "me@proton.me".into(),
        display_name: None,
        used_space: 100,
        max_space: 200,
        plan: "Proton Unlimited".into(),
        stale: false,
        updated_at: Some(1_700_000_000),
    }
}

fn stale_account() -> rusty_drive::uistate::AccountUi {
    let mut account = account_info();
    account.stale = true;
    account
}

fn fresh_service(env: &TestEnv) -> (Service, Receiver<Event>) {
    let (mut service, evt_rx, _internal_rx) = service_with_internal(env);
    service.state.screen = Screen::Drive;
    (service, evt_rx)
}

#[tokio::test]
async fn account_fresh_update_is_published_and_cached() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let env = base_env(&temp);
    let (mut service, evt_rx) = fresh_service(&env);
    service
        .apply_internal(Internal::Account(AccountUpdate::Fresh(account_info())))
        .await;
    let state = last_state(&evt_rx);
    assert_eq!(
        state.account.as_ref().map(|a| a.email.as_str()),
        Some("me@proton.me")
    );
    let settings = rusty_drive::settings::load();
    assert_eq!(
        settings.account_cache.as_ref().unwrap().info.email,
        "me@proton.me"
    );
}

#[tokio::test]
async fn stale_update_does_not_replace_fresh_values() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let env = base_env(&temp);
    let (mut service, evt_rx) = fresh_service(&env);
    service
        .apply_internal(Internal::Account(AccountUpdate::Fresh(account_info())))
        .await;
    service
        .apply_internal(Internal::Account(AccountUpdate::Stale(stale_account())))
        .await;
    let state = last_state(&evt_rx);
    assert!(!state.account.as_ref().expect("account").stale);
}

#[tokio::test]
async fn stale_update_fills_the_panel_when_nothing_is_fresh() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let env = base_env(&temp);
    let (mut service, evt_rx) = fresh_service(&env);
    service
        .apply_internal(Internal::Account(AccountUpdate::Stale(stale_account())))
        .await;
    let state = last_state(&evt_rx);
    let account = state.account.expect("stale account shown");
    assert!(account.stale);
    assert_eq!(account.email, "me@proton.me");
}

#[tokio::test]
async fn none_update_hides_the_panel_when_nothing_is_fresh() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let env = base_env(&temp);
    let (mut service, evt_rx) = fresh_service(&env);
    service
        .apply_internal(Internal::Account(AccountUpdate::None))
        .await;
    let state = last_state(&evt_rx);
    assert_eq!(state.account, None);
}

#[tokio::test]
async fn account_update_outside_the_drive_screen_is_dropped() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let env = base_env(&temp);
    let (mut service, evt_rx) = fresh_service(&env);
    service.state.screen = Screen::Login;
    service
        .apply_internal(Internal::Account(AccountUpdate::Fresh(account_info())))
        .await;
    assert!(evt_rx.try_iter().next().is_none(), "no state published");
    assert_eq!(service.state.account, None);
}

#[tokio::test]
async fn logout_clears_the_account_cache() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let env = base_env(&temp);
    // A persisted cache from a previous session.
    rusty_drive::settings::save(&Settings {
        paused: false,
        cli_path: None,
        local_root: None,
        remote_root: None,
        account_cache: Some(AccountCache {
            info: rusty_drive::uistate::AccountUi {
                email: "me@proton.me".into(),
                display_name: None,
                used_space: 1,
                max_space: 2,
                plan: "Proton Free".into(),
                stale: false,
                updated_at: None,
            },
        }),
        profile_image_ext: None,
    })
    .unwrap();
    let (mut service, _evt_rx, _internal_rx) = service_with_internal(&env);
    service.logout().await;
    let settings = rusty_drive::settings::load();
    assert!(settings.account_cache.is_none(), "cache cleared on logout");
}

#[tokio::test]
async fn account_refresh_ignored_while_a_fetch_is_in_flight() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let env = base_env(&temp);
    let (mut service, _evt_rx, _internal_rx) = service_with_internal(&env);
    service.account_inflight = true;
    // Would spawn a task; the guard must skip it.
    service.refresh_account();
    assert!(service.account_inflight, "still marked in flight");
}

#[tokio::test]
async fn account_update_clears_the_in_flight_guard() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let env = base_env(&temp);
    let (mut service, _evt_rx, _internal_rx) = service_with_internal(&env);
    service.state.screen = Screen::Drive;
    service.account_inflight = true;
    service
        .apply_internal(Internal::Account(AccountUpdate::None))
        .await;
    assert!(!service.account_inflight, "update clears the guard");
}

/// Valid PNG bytes for the profile-image tests.
/// Structurally valid PNG head: signature + IHDR chunk header.
const PROFILE_PNG: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDRrest";

fn profile_png_at(dir: &std::path::Path, name: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, PROFILE_PNG).unwrap();
    path
}

#[tokio::test]
async fn set_profile_image_installs_persists_and_publishes() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let env = base_env(&temp);
    let src = profile_png_at(temp.path(), "pic.png");

    let (mut service, evt_rx) = service(&env);
    service
        .handle(Command::SetProfileImage(src.display().to_string()))
        .await;

    let installed = temp.path().join("rusty-drive/avatar.png");
    assert_eq!(std::fs::read(&installed).unwrap(), PROFILE_PNG);
    let state = last_state(&evt_rx);
    assert!(
        state
            .profile_image_url
            .as_deref()
            .unwrap()
            .starts_with("file://")
    );
    assert!(
        state
            .profile_image_url
            .as_deref()
            .unwrap()
            .contains("avatar.png")
    );
    let settings = rusty_drive::settings::load();
    assert_eq!(settings.profile_image_ext.as_deref(), Some("png"));
}

#[tokio::test]
async fn set_profile_image_accepts_file_urls() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let env = base_env(&temp);
    let src = profile_png_at(temp.path(), "pic.png");

    let (mut service, evt_rx) = service(&env);
    service
        .handle(Command::SetProfileImage(format!(
            "file://{}",
            src.display()
        )))
        .await;

    let state = last_state(&evt_rx);
    assert!(
        state
            .profile_image_url
            .as_deref()
            .unwrap()
            .ends_with("avatar.png?v=1")
    );
    assert!(state.error.is_none());
}

#[tokio::test]
async fn set_profile_image_replaces_a_previous_avatar() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let env = base_env(&temp);
    let png = profile_png_at(temp.path(), "pic.png");
    let jpg = temp.path().join("pic.jpg");
    std::fs::write(&jpg, b"\xff\xd8\xff\xe0\x00\x10JFIFrest").unwrap();

    let (mut service, evt_rx) = service(&env);
    service
        .handle(Command::SetProfileImage(png.display().to_string()))
        .await;
    service
        .handle(Command::SetProfileImage(jpg.display().to_string()))
        .await;

    let state = last_state(&evt_rx);
    assert!(
        state
            .profile_image_url
            .as_deref()
            .unwrap()
            .ends_with("avatar.jpg?v=2")
    );
    assert!(!temp.path().join("rusty-drive/avatar.png").exists());
}

#[tokio::test]
async fn set_profile_image_rejects_invalid_picks_without_clobbering() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let env = base_env(&temp);
    let src = profile_png_at(temp.path(), "pic.png");

    let (mut service, evt_rx) = service(&env);
    service
        .handle(Command::SetProfileImage(src.display().to_string()))
        .await;
    let installed = temp.path().join("rusty-drive/avatar.png");

    // Wrong extension, then right extension with wrong magic: both must
    // fail and keep the installed avatar.
    let gif = temp.path().join("pic.gif");
    std::fs::write(&gif, b"GIF89a").unwrap();
    service
        .handle(Command::SetProfileImage(gif.display().to_string()))
        .await;
    let state = last_state(&evt_rx);
    assert!(
        state
            .profile_error
            .as_deref()
            .unwrap()
            .contains("PNG or JPEG")
    );
    assert!(state.error.is_none());
    assert!(
        state
            .profile_image_url
            .as_deref()
            .unwrap()
            .contains("avatar.png")
    );

    let fake = temp.path().join("fake.png");
    std::fs::write(&fake, b"hello world").unwrap();
    service
        .handle(Command::SetProfileImage(fake.display().to_string()))
        .await;
    let state = last_state(&evt_rx);
    assert!(
        state
            .profile_error
            .as_deref()
            .unwrap()
            .contains("not a PNG")
    );
    assert!(installed.exists());
    let settings = rusty_drive::settings::load();
    assert_eq!(settings.profile_image_ext.as_deref(), Some("png"));
}

#[tokio::test]
async fn set_profile_image_save_failure_surfaces_error() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let env = base_env(&temp);
    let src = profile_png_at(temp.path(), "pic.png");
    // A directory squatting on the config path: the atomic rename fails.
    std::fs::create_dir_all(temp.path().join("rusty-drive/config.json")).unwrap();

    let (mut service, evt_rx) = service(&env);
    service
        .handle(Command::SetProfileImage(src.display().to_string()))
        .await;

    let state = last_state(&evt_rx);
    assert!(
        state
            .profile_error
            .as_deref()
            .unwrap()
            .contains("Cannot save settings")
    );
    assert!(state.profile_image_url.is_none());
    assert!(service.settings.profile_image_ext.is_none());
    // The staged copy is cleaned up: no avatar files exist on disk.
    for name in ["avatar.png", "avatar.jpg", "avatar.jpeg", "avatar.tmp"] {
        assert!(
            !temp.path().join("rusty-drive").join(name).exists(),
            "{name}"
        );
    }
}

#[tokio::test]
async fn profile_image_is_stamped_on_every_publish_and_survives_logout() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let env = base_env(&temp);
    rusty_drive::settings::save(&Settings {
        paused: false,
        cli_path: None,
        local_root: None,
        remote_root: None,
        account_cache: None,
        profile_image_ext: Some("png".into()),
    })
    .unwrap();

    let (mut service, evt_rx) = service(&env);
    // Even a plain publish of the default (Loading) state carries the
    // avatar stamped from the settings.
    service.publish_current();
    let state = last_state(&evt_rx);
    assert!(
        state
            .profile_image_url
            .as_deref()
            .unwrap()
            .starts_with("file://")
    );
    assert!(
        state
            .profile_image_url
            .as_deref()
            .unwrap()
            .contains("avatar.png")
    );

    // Logout rebuilds the state from scratch; the local avatar must stay.
    service.state.screen = Screen::Drive;
    service.logout().await;
    let state = last_state(&evt_rx);
    assert_eq!(state.screen, Screen::Login);
    assert!(
        state
            .profile_image_url
            .as_deref()
            .unwrap()
            .contains("avatar.png")
    );
    assert_eq!(
        rusty_drive::settings::load().profile_image_ext.as_deref(),
        Some("png")
    );
}

#[tokio::test]
async fn account_update_keeps_profile_image() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let env = base_env(&temp);
    rusty_drive::settings::save(&Settings {
        paused: false,
        cli_path: None,
        local_root: None,
        remote_root: None,
        account_cache: None,
        profile_image_ext: Some("png".into()),
    })
    .unwrap();

    let (mut service, evt_rx) = fresh_service(&env);
    service
        .apply_internal(Internal::Account(AccountUpdate::Fresh(account_info())))
        .await;
    let state = last_state(&evt_rx);
    assert!(state.account.is_some());
    assert!(
        state
            .profile_image_url
            .as_deref()
            .unwrap()
            .contains("avatar.png")
    );
    let settings = rusty_drive::settings::load();
    assert!(settings.account_cache.is_some());
    assert_eq!(settings.profile_image_ext.as_deref(), Some("png"));
}

#[tokio::test]
async fn set_profile_image_bumps_the_version_each_pick() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let env = base_env(&temp);
    let first = profile_png_at(temp.path(), "first.png");
    let second = profile_png_at(temp.path(), "second.png");

    let (mut service, evt_rx) = service(&env);
    service
        .handle(Command::SetProfileImage(first.display().to_string()))
        .await;
    let first = drain_states(&evt_rx);
    assert_eq!(first.len(), 1);
    assert!(
        first[0]
            .profile_image_url
            .as_deref()
            .unwrap()
            .ends_with("?v=1")
    );

    // The path is identical on the second pick; the bumped version is
    // what makes the published state change so the UI reloads it.
    service
        .handle(Command::SetProfileImage(second.display().to_string()))
        .await;
    let second = drain_states(&evt_rx);
    assert_eq!(second.len(), 1);
    assert!(
        second[0]
            .profile_image_url
            .as_deref()
            .unwrap()
            .ends_with("?v=2")
    );
}

#[tokio::test]
async fn remove_profile_image_clears_settings_and_publishes() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let env = base_env(&temp);
    let src = profile_png_at(temp.path(), "pic.png");

    let (mut service, evt_rx) = service(&env);
    service
        .handle(Command::SetProfileImage(src.display().to_string()))
        .await;
    let first = drain_states(&evt_rx);
    assert!(first[0].profile_image_url.is_some());
    let installed = temp.path().join("rusty-drive/avatar.png");
    assert!(installed.exists());

    service.handle(Command::RemoveProfileImage).await;
    let second = drain_states(&evt_rx);
    assert_eq!(second.len(), 1);
    assert!(second[0].profile_image_url.is_none());
    assert!(!installed.exists());
    let settings = rusty_drive::settings::load();
    assert!(settings.profile_image_ext.is_none());
}

#[tokio::test]
async fn remove_profile_image_save_failure_keeps_file_and_settings() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let env = base_env(&temp);
    let src = profile_png_at(temp.path(), "pic.png");

    let (mut service, evt_rx) = service(&env);
    service
        .handle(Command::SetProfileImage(src.display().to_string()))
        .await;
    let installed = temp.path().join("rusty-drive/avatar.png");
    assert!(installed.exists());

    // Squat on the config path so the removal's settings save fails.
    std::fs::remove_file(temp.path().join("rusty-drive/config.json")).unwrap();
    std::fs::create_dir_all(temp.path().join("rusty-drive/config.json")).unwrap();
    service.handle(Command::RemoveProfileImage).await;

    let state = last_state(&evt_rx);
    assert!(
        state
            .profile_error
            .as_deref()
            .unwrap()
            .contains("Cannot save settings")
    );
    assert!(state.profile_image_url.is_some());
    // Settings are saved before the files go: the avatar file and the
    // in-memory settings stay consistent on a save failure.
    assert!(installed.exists());
    assert!(service.settings.profile_image_ext.is_some());
}
