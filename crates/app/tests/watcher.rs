//! Watcher policy tests: event filtering and trailing-edge debounce.

use std::time::{Duration, Instant};

use crossbeam_channel::unbounded;
use notify::event::{
    AccessKind, AccessMode, CreateKind, DataChange, Flag, MetadataKind, ModifyKind, RemoveKind,
    RenameMode,
};
use notify::{Event, EventKind};
use rusty_drive::watch::{Debouncer, Wake, event_fully_excluded, is_relevant_event,
                            is_root_recreation_event};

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
        // Opening a document with write access and closing it without a
        // change (LibreOffice) must not wake a pass.
        EventKind::Access(AccessKind::Close(AccessMode::Write)),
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
fn parent_watch_accepts_only_the_root_reappearing() {
    use std::path::{Path, PathBuf};

    let root = Path::new("/home/ao/Drive");

    // The root itself appearing is the real wake-up.
    let created = Event::new(EventKind::Create(CreateKind::Folder)).add_path(PathBuf::from(root));
    assert!(is_root_recreation_event(&created, root), "root created");

    let renamed = Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::Both)))
        .add_path(PathBuf::from("/home/ao/Drive.tmp"))
        .add_path(PathBuf::from(root));
    assert!(
        is_root_recreation_event(&renamed, root),
        "root renamed into place"
    );

    // Sibling writes in the parent (a theme switch rewrites
    // ~/.gtkrc-2.0) must not wake the paused loop.
    let sibling = Event::new(EventKind::Modify(ModifyKind::Data(DataChange::Any)))
        .add_path(PathBuf::from("/home/ao/.gtkrc-2.0"));
    assert!(
        !is_root_recreation_event(&sibling, root),
        "sibling file write ignored"
    );

    let sibling_created = Event::new(EventKind::Create(CreateKind::File))
        .add_path(PathBuf::from("/home/ao/other-folder"));
    assert!(
        !is_root_recreation_event(&sibling_created, root),
        "sibling creation ignored"
    );

    // A lost-events rescan may have missed the root appearing.
    let rescan = Event::new(EventKind::Other).set_flag(Flag::Rescan);
    assert!(is_root_recreation_event(&rescan, root), "rescan accepted");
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

#[test]
fn editor_temp_events_rejected_but_real_saves_accepted() {
    use std::path::PathBuf;
    // A pure swap-file event (every keystroke while editing) must not
    // wake a pass.
    for name in [".a.txt.kate-swp", ".a.txt.swp", ".#a.txt",
                 "#a.txt#", ".goutputstream-XXXXXX", ".~lock.a.odt#",
                 "video.mp4.part", "big.zip.crdownload", ".fuse_hidden001"] {
        let mut ev = Event::new(EventKind::Create(CreateKind::File));
        ev.paths.push(PathBuf::from("/root/docs").join(name));
        assert!(
            !is_relevant_event(&ev),
            "editor temp must not wake a pass: {name}"
        );
    }
    // Deliberate `~` backups are real files: they sync like anything else.
    let mut ev = Event::new(EventKind::Create(CreateKind::File));
    ev.paths.push(PathBuf::from("/root/docs/a.txt~"));
    assert!(is_relevant_event(&ev), "tilde backups must sync");

    // The real file's save (a data write) is relevant.
    let mut ev = Event::new(EventKind::Modify(ModifyKind::Data(DataChange::Any)));
    ev.paths.push(PathBuf::from("/root/docs/a.txt"));
    assert!(is_relevant_event(&ev), "the actual save must wake a pass");

    // An atomic save that renames the temp over the real file touches
    // both paths: the real path makes the event relevant.
    let mut ev = Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::Both)));
    ev.paths.push(PathBuf::from("/root/docs/.a.txt.kate-swp"));
    ev.paths.push(PathBuf::from("/root/docs/a.txt"));
    assert!(is_relevant_event(&ev), "a rename over the real file must wake a pass");

    // A rescan flag stays relevant even for a temp-only path list.
    let mut ev = Event::new(EventKind::Other).set_flag(Flag::Rescan);
    ev.paths.push(PathBuf::from("/root/docs/.a.txt.kate-swp"));
    assert!(is_relevant_event(&ev));
}

#[test]
fn events_under_excluded_paths_are_fully_excluded() {
    use std::collections::HashSet;
    let root = std::path::Path::new("/root/docs");
    let exclusions: HashSet<Vec<String>> = [vec!["frozen".to_string()]]
        .into_iter()
        .collect();
    let ev = |paths: &[&str]| {
        let mut e = Event::new(EventKind::Remove(RemoveKind::File));
        e.paths = paths.iter().map(|p| root.join(p)).collect();
        e
    };
    // Deleting or editing anything under the excluded folder is noise.
    assert!(event_fully_excluded(
        &ev(&["frozen/a.txt"]),
        root,
        &exclusions
    ));
    assert!(event_fully_excluded(
        &ev(&["frozen/sub", "frozen/sub/b.txt"]),
        root,
        &exclusions
    ));
    // The excluded path itself is noise too (the engine prunes it); its
    // siblings and paths outside the root still wake the loop.
    assert!(event_fully_excluded(
        &ev(&["frozen"]),
        root,
        &exclusions
    ));
    assert!(!event_fully_excluded(
        &ev(&["real.txt"]),
        root,
        &exclusions
    ));
    assert!(!event_fully_excluded(
        &ev(&["frozen/a.txt", "real.txt"]),
        root,
        &exclusions
    ));
    let outside = Event {
        kind: EventKind::Remove(RemoveKind::File),
        paths: vec![std::path::PathBuf::from("/elsewhere/a.txt")],
        attrs: Default::default(),
    };
    assert!(!event_fully_excluded(
        &outside,
        root,
        &exclusions
    ));
    // An empty exclusion set never filters.
    assert!(!event_fully_excluded(
        &ev(&["frozen/a.txt"]),
        root,
        &HashSet::new()
    ));
}
