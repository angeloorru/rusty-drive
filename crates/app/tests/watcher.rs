//! Watcher policy tests: event filtering and trailing-edge debounce.

use std::time::{Duration, Instant};

use crossbeam_channel::unbounded;
use notify::event::{
    AccessKind, AccessMode, CreateKind, DataChange, Flag, MetadataKind, ModifyKind, RemoveKind,
    RenameMode,
};
use notify::{Event, EventKind};
use proton_drive_gui::watch::{Debouncer, Wake, is_relevant_event};

#[test]
fn relevant_events_accepted() {
    let accepted = [
        EventKind::Create(CreateKind::File),
        EventKind::Create(CreateKind::Folder),
        EventKind::Remove(RemoveKind::File),
        EventKind::Remove(RemoveKind::Folder),
        EventKind::Modify(ModifyKind::Data(DataChange::Any)),
        EventKind::Modify(ModifyKind::Name(RenameMode::From)),
        EventKind::Modify(ModifyKind::Name(RenameMode::To)),
        EventKind::Modify(ModifyKind::Name(RenameMode::Both)),
        EventKind::Modify(ModifyKind::Metadata(MetadataKind::Any)),
        EventKind::Access(AccessKind::Close(AccessMode::Write)),
    ];
    for kind in accepted {
        assert!(is_relevant_event(&Event::new(kind)), "must accept {kind:?}");
    }
}

#[test]
fn read_access_events_rejected() {
    // Own scans open every directory (inotify: Access(Open)), those
    // must never re-trigger a pass.
    let rejected = [
        EventKind::Access(AccessKind::Open(AccessMode::Any)),
        EventKind::Access(AccessKind::Open(AccessMode::Read)),
        EventKind::Access(AccessKind::Open(AccessMode::Execute)),
        EventKind::Access(AccessKind::Read),
        EventKind::Access(AccessKind::Close(AccessMode::Read)),
        EventKind::Access(AccessKind::Any),
        EventKind::Any,
        EventKind::Other,
    ];
    for kind in rejected {
        assert!(
            !is_relevant_event(&Event::new(kind)),
            "must reject {kind:?}"
        );
    }
}

#[test]
fn rescan_flag_is_relevant() {
    let e = Event::new(EventKind::Other).set_flag(Flag::Rescan);
    assert!(is_relevant_event(&e), "rescan must always be relevant");
}

#[test]
fn burst_collapses_to_one_emit() {
    let (tx, rx) = unbounded::<()>();
    for _ in 0..5 {
        tx.send(()).unwrap();
    }
    let mut debouncer = Debouncer::new(Duration::from_millis(20));
    for _ in 0..5 {
        assert_eq!(debouncer.wait(&rx), Wake::Idle, "burst stays pending");
    }
    assert_eq!(debouncer.wait(&rx), Wake::Emit, "one hint after the burst");
    assert_eq!(debouncer.wait(&rx), Wake::Idle, "no second hint");
    drop(tx);
    assert_eq!(debouncer.wait(&rx), Wake::Closed);
}

#[test]
fn emit_happens_after_quiet_period() {
    let (tx, rx) = unbounded::<()>();
    tx.send(()).unwrap();
    let mut debouncer = Debouncer::new(Duration::from_millis(80));
    let start = Instant::now();
    assert_eq!(debouncer.wait(&rx), Wake::Idle, "event consumed");
    assert_eq!(debouncer.wait(&rx), Wake::Emit);
    assert!(
        start.elapsed() >= Duration::from_millis(70),
        "must wait out the quiet period"
    );
    drop(tx);
    assert_eq!(debouncer.wait(&rx), Wake::Closed);
}

#[test]
fn disconnected_channel_reports_closed() {
    let (tx, rx) = unbounded::<()>();
    let mut debouncer = Debouncer::new(Duration::from_secs(1));
    tx.send(()).unwrap();
    assert_eq!(debouncer.wait(&rx), Wake::Idle);
    drop(tx);
    assert_eq!(
        debouncer.wait(&rx),
        Wake::Closed,
        "closed wins even with a pending event"
    );
}
