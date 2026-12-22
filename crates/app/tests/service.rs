use std::time::Duration;

use rusty_drive::service::login::LoginEvent;
use std::path::PathBuf;
use std::sync::Arc;

use crossbeam_channel::{Receiver, unbounded};
use rusty_drive::service::Internal;
use rusty_drive::service::sync::{
    ACTIVE_INTERVAL, IDLE_INTERVAL, IDLE_MAX_INTERVAL, OFFLINE_INTERVAL, SETTLE_INTERVAL,
    SyncUpdate, next_idle_interval, pass_outcome, pass_start_update, sync_loop,
};
use rusty_drive::service::*;
use rusty_drive::settings::Settings;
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
    assert_eq!(delay, OFFLINE_INTERVAL);

    let (delay, update) = pass_outcome(Ok(Outcome::Offline), IDLE_INTERVAL);
    assert_eq!(update.status, SyncStatus::Offline);
    assert_eq!(delay, OFFLINE_INTERVAL);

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
    assert_eq!(delay, ACTIVE_INTERVAL);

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
    assert_eq!(delay, IDLE_INTERVAL);

    // A potential remote deletion asks for a quick re-scan.
    let (delay, update) = pass_outcome(
        Ok(Outcome::Idle {
            confirm_soon: true,
            incomplete: false,
        }),
        IDLE_INTERVAL,
    );
    assert_eq!(update.status, SyncStatus::Running);
    assert_eq!(delay, SETTLE_INTERVAL, "confirmation scans run quickly");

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
    assert_eq!(delay, ACTIVE_INTERVAL, "incomplete scans retry soon");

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
    assert_eq!(delay, IDLE_INTERVAL, "no confirm pass needed");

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
    assert_eq!(delay, SETTLE_INTERVAL);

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
    assert_eq!(delay, SETTLE_INTERVAL);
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

fn service_with_internal(env: &TestEnv) -> (Service, Receiver<Event>, Receiver<Internal>) {
    let _ = env;
    let (evt_tx, evt_rx) = unbounded::<Event>();
    let (internal_tx, internal_rx) = unbounded::<Internal>();
    (Service::new(evt_tx, internal_tx), evt_rx, internal_rx)
}

/// Route queued internal messages through the actor, like the run loop
/// does, for tests that drive `Service` directly.
async fn pump_internal(service: &mut Service, rx: &Receiver<Internal>) {
    while let Ok(msg) = rx.try_recv() {
        service.apply_internal(msg).await;
    }
}

fn last_state(evt_rx: &Receiver<Event>) -> UiState {
    let mut last = None;
    for ev in evt_rx.try_iter() {
        let Event::StateChanged(s) = ev;
        last = Some(s);
    }
    last.expect("state published")
}

#[tokio::test]
async fn initialize_reaches_drive_with_mock_cli() {
    let _lock = ENV_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let env = base_env(&temp);
    // A configured pair: initialize() starts the sync loop on success.
    rusty_drive::settings::save(&Settings {
        cli_path: None,
        local_root: Some(temp.path().join("root").display().to_string()),
        remote_root: Some("/my-files".into()),
        conflict_policy: None,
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
        cli_path: None,
        local_root: Some(local.display().to_string()),
        remote_root: Some("/my-files".into()),
        conflict_policy: None,
    })
    .unwrap();
    std::fs::create_dir_all(temp.path().join("autostart")).unwrap();
    std::fs::write(temp.path().join("autostart/rusty-drive.desktop"), b"x").unwrap();

    let (mut service, evt_rx, internal_rx) = service_with_internal(&env);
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
        pump_internal(&mut service, &internal_rx).await;
        for ev in evt_rx.try_iter() {
            let Event::StateChanged(s) = ev;
            last = Some(s);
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

    let (mut service, evt_rx, internal_rx) = service_with_internal(&env);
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
        pump_internal(&mut service, &internal_rx).await;
        for ev in evt_rx.try_iter() {
            let Event::StateChanged(s) = ev;
            state = s;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    pump_internal(&mut service, &internal_rx).await;
    for ev in evt_rx.try_iter() {
        let Event::StateChanged(s) = ev;
        state = s;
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
    // the normalized values are used for state, settings, and the pair
    // hash.
    let local_key = local.display().to_string();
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
    let (upd_tx, upd_rx) = unbounded::<Internal>();
    let (hint_tx, hint_rx) = mpsc::unbounded_channel::<()>();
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
            hint_for_loop,
            hint_rx,
            shutdown_rx,
        ));
    });

    let _ = hint_tx.send(());
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let mut settled = false;
        for msg in upd_rx.try_iter() {
            if let Internal::Sync(u) = msg {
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
    let (int_tx, _int_rx) = unbounded::<Internal>();
    let mut service = Service::new(evt_tx, int_tx);

    service.apply_sync_update(SyncUpdate::new(SyncStatus::Running, "up to date", true));
    assert_eq!(service.sync.status, SyncStatus::Running);
    assert!(service.sync.settled);

    service.set_error("boom");
    assert_eq!(service.state.error.as_deref(), Some("boom"));

    assert!(service.handle(Command::SyncNow).await); // no hints yet: no-op
    assert!(!service.handle(Command::Shutdown).await);

    let state = last_state(&evt_rx);
    assert_eq!(state.error.as_deref(), Some("boom"));
    assert_eq!(state.sync.as_ref().map(|s| s.settled), Some(true));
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
            .map(|ev| match ev {
                Event::StateChanged(s) => s,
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
    // Let the actor thread finish its CLI children before the next
    // env-mutating test starts.
    tokio::time::sleep(Duration::from_millis(200)).await;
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
