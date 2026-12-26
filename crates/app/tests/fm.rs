use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rusty_drive::service::fm::{
    FM_INTERFACE, FM_OBJECT_PATH, FM_SERVICE_NAME, FmModel, FmSnapshot, FmState, FmStatusIface,
    STATE_NOT_SYNCED, STATE_SYNCED, STATE_SYNCING, run,
};
use rusty_drive::uistate::{SyncState, SyncStatus, UiState};
use zbus::MatchRule;
use zbus::blocking::{Connection, MessageIterator};

fn snap(status: SyncStatus, settled: bool, local_root: Option<&str>) -> FmSnapshot {
    FmSnapshot {
        sync: Some(SyncState {
            status,
            settled,
            local_root: local_root.map(str::to_owned),
            ..Default::default()
        }),
    }
}

fn drive_root() -> String {
    "/home/ao/Drive".to_owned()
}

fn model_with(snap: &FmSnapshot) -> FmModel {
    let mut model = FmModel::default();
    model.apply(snap);
    model
}

#[test]
fn dbus_names_match_the_contract() {
    assert_eq!(FM_SERVICE_NAME, "io.github.angeloorru.rusty-drive");
    assert_eq!(FM_OBJECT_PATH, "/FmStatus");
    assert_eq!(FM_INTERFACE, "io.github.angeloorru.rustydrive.FmStatus");
}

#[test]
fn derive_maps_global_status_to_overlay_states() {
    let root = drive_root();
    let cases = [
        (SyncStatus::Unconfigured, false, None),
        (SyncStatus::Running, true, Some(FmState::Synced)),
        (SyncStatus::Running, false, Some(FmState::Syncing)),
        (SyncStatus::Syncing, false, Some(FmState::Syncing)),
        (SyncStatus::Offline, false, Some(FmState::Syncing)),
        (SyncStatus::Error, false, Some(FmState::NotSynced)),
        (SyncStatus::Warning, false, Some(FmState::NotSynced)),
        (SyncStatus::Paused, false, Some(FmState::Synced)),
    ];
    for (status, settled, expected) in cases {
        let snap = snap(status, settled, Some(&root));
        let mut model = FmModel::default();
        model.apply(&snap);
        assert_eq!(
            model.status_for(&root),
            expected.map(FmState::as_str),
            "status {status:?} settled={settled}"
        );
    }
}

#[test]
fn no_pair_means_no_overlays() {
    // Signed out: no sync state at all.
    let mut model = FmModel::default();
    model.apply(&FmSnapshot { sync: None });
    assert!(model.sync_roots().is_empty());
    assert_eq!(model.status_for("/home/ao/Drive/x.txt"), None);

    // Sync state without a local root (pair not configured).
    model.apply(&snap(SyncStatus::Running, true, None));
    assert!(model.sync_roots().is_empty());
    assert_eq!(model.status_for("/home/ao/Drive/x.txt"), None);
}

#[test]
fn status_for_requires_component_prefix() {
    let root = drive_root();
    let model = model_with(&snap(SyncStatus::Running, true, Some(&root)));
    // The root itself and paths inside it carry the state.
    assert_eq!(model.status_for(&root), Some(STATE_SYNCED));
    assert_eq!(model.status_for("/home/ao/Drive/a.txt"), Some(STATE_SYNCED));
    assert_eq!(
        model.status_for("/home/ao/Drive/sub/dir"),
        Some(STATE_SYNCED)
    );
    // Sibling and prefix lookalikes do not.
    assert_eq!(model.status_for("/home/ao/Drive2/a.txt"), None);
    assert_eq!(model.status_for("/home/ao/other"), None);
}

#[test]
fn apply_emits_only_actual_changes() {
    let root = drive_root();
    let synced = snap(SyncStatus::Running, true, Some(&root));
    let mut model = FmModel::default();

    // First snapshot: one emission for the root.
    assert_eq!(
        model.apply(&synced),
        vec![(root.clone(), STATE_SYNCED.into())]
    );
    // Identical snapshot: nothing.
    assert!(model.apply(&synced).is_empty());

    // State change: emission with the new state.
    let syncing = snap(SyncStatus::Syncing, false, Some(&root));
    assert_eq!(
        model.apply(&syncing),
        vec![(root.clone(), STATE_SYNCING.into())]
    );

    // Root change (pair moved): the old root loses its overlay, the
    // new one gets the current state.
    let moved = snap(SyncStatus::Syncing, false, Some("/media/drive"));
    assert_eq!(
        model.apply(&moved),
        vec![
            (root.clone(), String::new()),
            ("/media/drive".into(), STATE_SYNCING.into())
        ]
    );

    // Signed out: the remaining root loses its overlay.
    assert_eq!(
        model.apply(&FmSnapshot { sync: None }),
        vec![("/media/drive".into(), String::new())]
    );
}

#[test]
fn apply_keeps_roots_and_state_in_sync() {
    let root = drive_root();
    let model = model_with(&snap(SyncStatus::Error, false, Some(&root)));
    assert_eq!(model.sync_roots(), vec![root.clone()]);
    assert_eq!(model.status_for("/home/ao/Drive/f"), Some(STATE_NOT_SYNCED));
}

#[test]
fn iface_methods_serve_the_model() {
    let root = drive_root();
    let model = Arc::new(Mutex::new(model_with(&snap(
        SyncStatus::Running,
        true,
        Some(&root),
    ))));
    let iface = FmStatusIface { model };
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    rt.block_on(async {
        assert_eq!(iface.sync_roots().await, vec![root.clone()]);
        let states = iface
            .status_for_paths(vec![format!("{root}/a.txt"), "/home/ao/elsewhere".into()])
            .await;
        assert_eq!(states.len(), 1);
        assert_eq!(states[&format!("{root}/a.txt")], STATE_SYNCED);
    });
}

#[test]
fn snapshot_from_ui_carries_only_the_sync_part() {
    let ui = UiState {
        sync: Some(SyncState {
            status: SyncStatus::Running,
            settled: true,
            local_root: Some(drive_root()),
            ..Default::default()
        }),
        ..Default::default()
    };
    let snap = FmSnapshot::from_ui(&ui);
    assert_eq!(snap.sync.as_ref().unwrap().local_root, Some(drive_root()));
    assert_eq!(snap.sync.as_ref().unwrap().status, SyncStatus::Running);
}

/// End-to-end check against a real session bus: the task takes the
/// well-known name, answers StatusForPaths, and emits StatusChanged.
/// Gated behind RD_SESSION_BUS=1 (CI machines have no session bus):
/// RD_SESSION_BUS=1 cargo test --test fm -- --ignored
#[test]
#[ignore = "needs a session bus; run with RD_SESSION_BUS=1"]
fn serves_and_emits_on_a_session_bus() {
    if std::env::var("RD_SESSION_BUS").as_deref() != Ok("1") {
        return;
    }
    let root = "/tmp/rd-fm-e2e".to_owned();
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let model = Arc::new(Mutex::new(FmModel::default()));
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    rt.spawn(run(model, rx));
    tx.send(snap(SyncStatus::Running, true, Some(&root)))
        .unwrap();

    let conn = Connection::session().expect("session bus");
    // Wait for the service to take the well-known name (the FM task
    // connects asynchronously).
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let has = conn
            .call_method(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                Some("org.freedesktop.DBus"),
                "NameHasOwner",
                &(FM_SERVICE_NAME,),
            )
            .ok()
            .and_then(|r| r.body().deserialize::<bool>().ok())
            .unwrap_or(false);
        if has {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "fm service did not register within 10 s"
        );
        std::thread::sleep(Duration::from_millis(50));
    }

    // Method round trip: paths under the root carry the state, paths
    // outside are omitted.
    let reply = conn
        .call_method(
            Some(FM_SERVICE_NAME),
            FM_OBJECT_PATH,
            Some(FM_INTERFACE),
            "StatusForPaths",
            &(vec![format!("{root}/a.txt"), "/elsewhere".to_owned()],),
        )
        .expect("StatusForPaths call");
    let states: HashMap<String, String> = reply.body().deserialize().unwrap();
    assert_eq!(states.len(), 1);
    assert_eq!(
        states.get(&format!("{root}/a.txt")).map(String::as_str),
        Some(STATE_SYNCED)
    );

    // Subscribe first (the match rule is registered synchronously by
    // the blocking API), then flip the state: one StatusChanged for
    // the root.
    let rule = MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .interface(FM_INTERFACE)
        .unwrap()
        .member("StatusChanged")
        .unwrap()
        .build();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let (sig_tx, sig_rx) = std::sync::mpsc::channel();
    let conn2 = conn.clone();
    std::thread::spawn(move || {
        let mut iter = MessageIterator::for_match_rule(rule, &conn2, Some(1)).unwrap();
        ready_tx.send(()).unwrap();
        let msg = iter.next().unwrap().unwrap();
        let (path, state): (String, String) = msg.body().deserialize().unwrap();
        sig_tx.send((path, state)).unwrap();
    });
    ready_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("match rule not registered");
    tx.send(snap(SyncStatus::Error, false, Some(&root)))
        .unwrap();
    let (path, state) = sig_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("no StatusChanged within 10 s");
    assert_eq!(path, root);
    assert_eq!(state, STATE_NOT_SYNCED);
}
