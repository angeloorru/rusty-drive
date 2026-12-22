//! Timing probe: measures per-phase durations of an upload pass and a
//! delete pass against the REAL CLI and a throwaway remote folder.
//!
//! Usage: cargo run -p proton-drive-sync --example perf_probe
//! Cleanup: the remote folder is trashed at the end (removal from trash
//! needs the Proton Drive UI, CLI delete/restore cannot resolve trashed
//! nodes, see docs/cli-surface.md).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use proton_drive_core::{DriveCli, RemotePath, SubprocessCli};
use proton_drive_sync::engine::{Engine, Outcome};
use proton_drive_sync::model::ConflictPolicy;
use proton_drive_sync::state::StateDb;

#[tokio::main]
async fn main() {
    let cli_path = std::env::var("PROTON_DRIVE_CLI")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            PathBuf::from(std::env::var("HOME").unwrap()).join(".local/bin/proton-drive")
        });
    let cli = Arc::new(SubprocessCli::new(cli_path));

    let remote_folder = RemotePath::parse("/my-files/pdw-perf-trash").unwrap();
    // Fresh folder (the name is free again after a previous trashed probe).
    let parent = remote_folder.parent().unwrap();
    let segments = remote_folder.segments();
    let name = segments
        .last()
        .map(|s| s.as_str())
        .unwrap_or("pdw-perf-trash");
    cli.create_folder(&parent, name)
        .await
        .expect("create probe folder");

    let temp = tempfile::tempdir().unwrap();
    let local = temp.path().join("root");
    std::fs::create_dir_all(&local).unwrap();
    let db = StateDb::open(&temp.path().join("state.db")).unwrap();
    let mut engine = Engine::new(
        cli.clone(),
        local.clone(),
        remote_folder.clone(),
        db,
        ConflictPolicy::KeepBoth,
        temp.path().join("staging"),
        temp.path().join("quarantine"),
    );

    let t = |label: &str, out: &Outcome, start: Instant| {
        println!(
            "{label:<28} {:>7.2}s  {out:?}",
            start.elapsed().as_secs_f64()
        );
    };

    // ---- upload pass ----
    std::fs::write(local.join("a.txt"), b"x".repeat(910)).unwrap();
    let start = Instant::now();
    let out = engine.reconcile_once().await.unwrap();
    t("upload pass", &out, start);
    // Confirm (should be Idle immediately).
    let start = Instant::now();
    let out = engine.reconcile_once().await.unwrap();
    t("upload confirm", &out, start);

    // ---- delete pass ----
    std::fs::remove_file(local.join("a.txt")).unwrap();
    let start = Instant::now();
    let out = engine.reconcile_once().await.unwrap();
    t("delete pass", &out, start);
    // Is the trashed node still listed remotely? (propagation-lag check)
    let listing = cli.list(&remote_folder).await.unwrap();
    println!("  remote listing after trash: {listing:?}");
    let start = Instant::now();
    let out = engine.reconcile_once().await.unwrap();
    t("delete confirm", &out, start);

    // ---- cleanup: trash the probe folder (CLI cannot delete from trash) ----
    let start = Instant::now();
    cli.trash(std::slice::from_ref(&remote_folder))
        .await
        .expect("trash probe folder");
    println!(
        "cleanup (trash folder)          {:>7.2}s",
        start.elapsed().as_secs_f64()
    );
    drop(engine);
    std::thread::sleep(Duration::from_millis(100));
    let _ = temp.close();
}
