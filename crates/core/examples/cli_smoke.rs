//! Smoke test against the real installed CLI (not a test target: run with
//! `cargo run -p proton-drive-core --example cli_smoke`).
//!
//! Requires an authenticated session (`proton-drive auth login`) and uses a
//! uniquely named folder under `/my-files` with trash-only cleanup.

use std::time::{SystemTime, UNIX_EPOCH};

use proton_drive_core::{
    DownloadOpts, DriveCli, RemotePath, SubprocessCli, UploadOpts, locate, surface,
};

#[tokio::main]
async fn main() -> proton_drive_core::Result<()> {
    let Some(located) = locate::locate(None) else {
        eprintln!(
            "proton-drive not found. Please install it from {}",
            locate::DOWNLOAD_PAGE
        );
        std::process::exit(1);
    };
    println!("CLI: {}", located.path.display());
    let cli = SubprocessCli::new(located.path);

    let version = cli.version().await?;
    println!("version: cli={} sdk={}", version.cli, version.sdk);
    let surface = surface::Surface::from_cli_version(&version);
    println!("surface: {:?}", surface);

    if !cli.is_authenticated().await? {
        eprintln!("Not authenticated. Please run `proton-drive auth login` first");
        std::process::exit(1);
    }
    println!("authenticated: yes");

    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let name = format!("__pdw-smoke-{}-{ts}", std::process::id());
    let folder = RemotePath::root().join(&name)?;

    println!("creating {folder}");
    cli.create_folder(&RemotePath::root(), &name).await?;

    let temp = tempfile::tempdir()?;
    let src = temp.path().join("smoke.txt");
    std::fs::write(&src, b"smoke content\n")?;

    let result = async {
        let up = cli
            .upload(std::slice::from_ref(&src), &folder, &UploadOpts::default())
            .await?;
        println!("upload: {up:?}");

        let children = cli.list(&folder).await?;
        println!("list: {children:#?}");

        let info = cli.info(&folder.join("smoke.txt")?).await?;
        println!("info: {info:#?}");

        let out = temp.path().join("out");
        std::fs::create_dir(&out)?;
        let down = cli
            .download(&[folder.join("smoke.txt")?], &out, &DownloadOpts::default())
            .await?;
        println!("download: {down:?}");

        cli.rename(&folder.join("smoke.txt")?, "renamed.txt")
            .await?;
        println!("renamed -> renamed.txt");

        let sub = folder.join("sub")?;
        cli.create_folder(&folder, "sub").await?;
        cli.move_nodes(&[folder.join("renamed.txt")?], &sub).await?;
        println!("moved -> {sub}");

        proton_drive_core::Result::Ok(())
    }
    .await;

    let cleanup = cli.trash(std::slice::from_ref(&folder)).await;
    println!("trash cleanup: {cleanup:?}");
    result?;
    println!("smoke OK");
    Ok(())
}
