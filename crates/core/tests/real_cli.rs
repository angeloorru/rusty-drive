//! Integration tests against the REAL installed CLI.
//!
//! Ignored by default. They require an authenticated session and touch the
//! real Drive. Run with:
//!
//! ```sh
//! PDW_REAL_CLI=1 cargo test -p proton-drive-core --test real_cli -- --ignored --nocapture
//! ```
//!
//! Safety rules: uniquely named folder under `/my-files`, trash-only
//! cleanup, no assertions that could leave data behind (trash runs even
//! when the body fails).

use std::time::{SystemTime, UNIX_EPOCH};

use proton_drive_core::{DownloadOpts, DriveCli, RemotePath, UploadOpts, locate};

fn cli() -> Option<proton_drive_core::SubprocessCli> {
    match locate::locate(None) {
        Some(located) => {
            println!("using CLI at {}", located.path.display());
            Some(proton_drive_core::SubprocessCli::new(located.path))
        }
        None => {
            println!("SKIP: proton-drive binary not found");
            None
        }
    }
}

async fn roundtrip() -> proton_drive_core::Result<()> {
    let Some(cli) = cli() else { return Ok(()) };

    cli.version().await?;
    if !cli.is_authenticated().await? {
        println!("SKIP: not authenticated; run `proton-drive auth login` first");
        return Ok(());
    }

    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let name = format!("__pdw-test-{}-{ts}", std::process::id());
    let folder = RemotePath::root().join(&name)?;
    let temp = tempfile::tempdir()?;

    // The body runs inside this closure so that cleanup (trash) happens
    // even when an intermediate step fails.
    let body = async {
        let src = temp.path().join("hello.txt");
        std::fs::write(&src, "hello real cli\n")?;

        cli.create_folder(&RemotePath::root(), &name).await?;

        let up = cli
            .upload(std::slice::from_ref(&src), &folder, &UploadOpts::default())
            .await?;
        assert!(up.ok(), "upload failed: {up:?}");

        let children = cli.list(&folder).await?;
        assert!(
            children
                .iter()
                .any(|n| n.name.as_deref() == Some("hello.txt")),
            "uploaded file missing from listing: {children:?}"
        );

        let info = cli.info(&folder.join("hello.txt")?).await?;
        assert_eq!(info.claimed_size, Some(15), "unexpected plaintext size");
        assert!(
            info.size.unwrap() >= 14,
            "encrypted size must cover plaintext"
        );

        let out_dir = temp.path().join("out");
        std::fs::create_dir(&out_dir)?;
        let down = cli
            .download(
                &[folder.join("hello.txt")?],
                &out_dir,
                &DownloadOpts::default(),
            )
            .await?;
        assert!(down.ok(), "download failed: {down:?}");
        let got = std::fs::read(out_dir.join("hello.txt"))?;
        assert_eq!(got, b"hello real cli\n");

        cli.rename(&folder.join("hello.txt")?, "renamed.txt")
            .await?;
        let children = cli.list(&folder).await?;
        assert!(
            children
                .iter()
                .any(|n| n.name.as_deref() == Some("renamed.txt")),
            "rename not visible in listing: {children:?}"
        );

        let sub = folder.join("sub")?;
        cli.create_folder(&folder, "sub").await?;
        cli.move_nodes(&[folder.join("renamed.txt")?], &sub).await?;
        let children = cli.list(&sub).await?;
        assert!(
            children
                .iter()
                .any(|n| n.name.as_deref() == Some("renamed.txt")),
            "move not visible in target folder: {children:?}"
        );

        proton_drive_core::Result::Ok(())
    };

    let result = body.await;
    // Trash-only cleanup: never permanent delete.
    let cleanup = cli.trash(std::slice::from_ref(&folder)).await;
    println!("cleanup: {cleanup:?}");
    result
}

#[tokio::test]
#[ignore = "requires real CLI and authenticated session"]
async fn roundtrip_create_upload_download_rename_move_trash() {
    roundtrip().await.expect("real CLI roundtrip failed");
}

#[tokio::test]
#[ignore = "requires real CLI"]
async fn version_banner_parses() {
    let Some(cli) = cli() else { return };
    let v = cli.version().await.expect("version");
    println!("cli={} sdk={}", v.cli, v.sdk);
    assert!(!v.cli.is_empty());
}
