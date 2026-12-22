//! End-to-end engine test against the REAL CLI and a real Proton account.
//!
//! Ignored by default; requires an authenticated session:
//!
//! ```sh
//! PDW_REAL_CLI=1 cargo test -p proton-drive-sync --test real_engine -- --ignored --nocapture
//! ```
//!
//! Safety rules: uniquely named remote folder, trash-only cleanup. Local
//! work happens in a temp directory.

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use proton_drive_core::{DriveCli, RemotePath, SubprocessCli, UploadOpts, locate};
use proton_drive_sync::engine::{Engine, Outcome};
use proton_drive_sync::model::ConflictPolicy;
use proton_drive_sync::state::StateDb;

#[tokio::test]
#[ignore = "requires real CLI and authenticated session"]
async fn full_two_way_cycle_with_real_cli() {
    let Some(located) = locate::locate(None) else {
        println!("SKIP: proton-drive binary not found");
        return;
    };
    let cli = std::sync::Arc::new(SubprocessCli::new(located.path));
    if !cli.is_authenticated().await.expect("liveness probe") {
        println!("SKIP: not authenticated; run `proton-drive auth login` first");
        return;
    }

    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let name = format!("__pdw-e2e-{}-{ts}", std::process::id());
    let remote_root = RemotePath::root().join(&name).expect("remote path");

    let temp = tempfile::tempdir().unwrap();
    let local_root = temp.path().join("root");
    std::fs::create_dir_all(local_root.join(".pdw-tmp")).unwrap();
    let db = StateDb::open(&local_root.join(".pdw-tmp").join("state.db")).unwrap();
    let mut engine = Engine::new(
        cli.clone(),
        local_root.clone(),
        remote_root.clone(),
        db,
        ConflictPolicy::KeepBoth,
        temp.path().join("staging"),
        temp.path().join("quarantine"),
    );

    let result = async {
        // Local -> remote: a new file uploads.
        std::fs::write(local_root.join("hello.txt"), b"hello from engine").unwrap();
        let out = engine.reconcile_once().await?;
        assert!(
            matches!(out, Outcome::Applied { ops, .. } if ops > 0),
            "first pass: {out:?}"
        );
        let remote_children = cli.list(&remote_root).await?;
        assert!(
            remote_children
                .iter()
                .any(|n| n.name.as_deref() == Some("hello.txt")),
            "upload missing remotely: {remote_children:?}"
        );

        // Settled: no echo.
        assert!(matches!(
            engine.reconcile_once().await?,
            Outcome::Idle { .. }
        ));

        // Remote -> local: a file created remotely (as another device
        // would) downloads.
        let src = temp.path().join("from-other-device.txt");
        std::fs::write(&src, b"written elsewhere").unwrap();
        cli.upload(&[PathBuf::from(&src)], &remote_root, &UploadOpts::default())
            .await?;
        let out = engine.reconcile_once().await?;
        assert!(
            matches!(out, Outcome::Applied { ops, .. } if ops > 0),
            "download pass: {out:?}"
        );
        assert_eq!(
            std::fs::read(local_root.join("from-other-device.txt"))?,
            b"written elsewhere"
        );
        assert!(matches!(
            engine.reconcile_once().await?,
            Outcome::Idle { .. }
        ));

        // Local delete -> remote trash.
        std::fs::remove_file(local_root.join("hello.txt"))?;
        let out = engine.reconcile_once().await?;
        assert!(
            matches!(out, Outcome::Applied { ops, .. } if ops > 0),
            "delete pass: {out:?}"
        );
        let remote_children = cli.list(&remote_root).await?;
        assert!(
            !remote_children
                .iter()
                .any(|n| n.name.as_deref() == Some("hello.txt")),
            "remote file should be trashed: {remote_children:?}"
        );

        // Remote delete -> local file goes away (two-scan gate + delete).
        cli.trash(&[remote_root.join("from-other-device.txt")?])
            .await?;
        assert!(matches!(
            engine.reconcile_once().await?,
            Outcome::Idle { .. }
        ));
        assert!(matches!(
            engine.reconcile_once().await?,
            Outcome::Idle { .. }
        ));
        let out = engine.reconcile_once().await?;
        assert!(
            matches!(out, Outcome::Applied { ops, .. } if ops > 0),
            "remote-delete pass: {out:?}"
        );
        assert!(
            !local_root.join("from-other-device.txt").exists(),
            "local copy must be trashed/quarantined"
        );

        proton_drive_sync::Result::Ok(())
    }
    .await;

    // Trash-only cleanup, always.
    let cleanup = cli.trash(std::slice::from_ref(&remote_root)).await;
    println!("cleanup: {cleanup:?}");
    result.expect("real-engine E2E failed");
}
