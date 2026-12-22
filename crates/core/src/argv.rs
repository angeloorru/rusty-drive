//! Pure argv builders for every CLI command the wrapper uses.
//!
//! No I/O here. Unit tests assert exact argument vectors (golden tests).
//! `--json` is appended after positionals, matching the CLI's documented
//! usage (global options are accepted anywhere).

use std::ffi::OsString;
use std::path::PathBuf;

use crate::remote_path::RemotePath;
use crate::types::{DownloadOpts, NodeType, UploadOpts};

/// Path argument as passed to the CLI; the root sentinel becomes "/".
fn cli_path(p: &RemotePath) -> &str {
    if p.as_str().is_empty() {
        "/"
    } else {
        p.as_str()
    }
}

pub fn version() -> Vec<OsString> {
    vec!["version".into()]
}

pub fn auth_login() -> Vec<OsString> {
    vec!["auth".into(), "login".into(), "--json".into()]
}

pub fn auth_logout() -> Vec<OsString> {
    vec!["auth".into(), "logout".into()]
}

pub fn list(path: &RemotePath, type_filter: Option<NodeType>) -> Vec<OsString> {
    let mut v = vec![OsString::from("filesystem"), OsString::from("list")];
    if let Some(t) = type_filter {
        v.push("-t".into());
        v.push(t.as_str().into());
    }
    v.push(cli_path(path).into());
    v.push("--json".into());
    v
}

pub fn info(path: &RemotePath) -> Vec<OsString> {
    vec![
        "filesystem".into(),
        "info".into(),
        cli_path(path).into(),
        "--json".into(),
    ]
}

pub fn size(path: &RemotePath) -> Vec<OsString> {
    vec![
        "filesystem".into(),
        "size".into(),
        cli_path(path).into(),
        "--json".into(),
    ]
}

pub fn create_folder(parent: &RemotePath, name: &str) -> Vec<OsString> {
    vec![
        "filesystem".into(),
        "create-folder".into(),
        cli_path(parent).into(),
        "--json".into(),
        // `--` stops option parsing so a name starting with `-` (for
        // example `-archive`) is not read as a CLI flag.
        "--".into(),
        name.into(),
    ]
}

pub fn upload(local: &[PathBuf], parent: &RemotePath, opts: &UploadOpts) -> Vec<OsString> {
    debug_assert!(!local.is_empty(), "upload needs at least one local path");
    let mut v = vec![
        OsString::from("filesystem"),
        OsString::from("upload"),
        OsString::from("-f"),
        OsString::from(opts.file_conflict.as_arg()),
        OsString::from("-d"),
        OsString::from(opts.folder_conflict.as_arg()),
    ];
    if opts.skip_thumbnails {
        v.push("-t".into());
    }
    for p in local {
        v.push(p.as_os_str().to_owned());
    }
    v.push(cli_path(parent).into());
    v.push("--json".into());
    v
}

pub fn download(
    remote: &[RemotePath],
    local_dir: &std::path::Path,
    opts: &DownloadOpts,
) -> Vec<OsString> {
    debug_assert!(
        !remote.is_empty(),
        "download needs at least one remote path"
    );
    let mut v = vec![
        OsString::from("filesystem"),
        OsString::from("download"),
        OsString::from("-f"),
        OsString::from(opts.file_conflict.as_arg()),
        OsString::from("-d"),
        OsString::from(opts.folder_conflict.as_arg()),
    ];
    for p in remote {
        v.push(cli_path(p).into());
    }
    v.push(local_dir.as_os_str().to_owned());
    v.push("--json".into());
    v
}

pub fn rename(path: &RemotePath, new_name: &str) -> Vec<OsString> {
    vec![
        "filesystem".into(),
        "rename".into(),
        cli_path(path).into(),
        "--json".into(),
        // `--` stops option parsing so a name starting with `-` (for
        // example `-archive`) is not read as a CLI flag.
        "--".into(),
        new_name.into(),
    ]
}

pub fn move_nodes(paths: &[RemotePath], target_parent: &RemotePath) -> Vec<OsString> {
    debug_assert!(!paths.is_empty(), "move needs at least one source path");
    let mut v = vec![OsString::from("filesystem"), OsString::from("move")];
    for p in paths {
        v.push(cli_path(p).into());
    }
    v.push(cli_path(target_parent).into());
    v.push("--json".into());
    v
}

pub fn trash(paths: &[RemotePath]) -> Vec<OsString> {
    debug_assert!(!paths.is_empty(), "trash needs at least one path");
    let mut v = vec![OsString::from("filesystem"), OsString::from("trash")];
    for p in paths {
        v.push(cli_path(p).into());
    }
    v.push("--json".into());
    v
}

pub fn restore(paths: &[RemotePath]) -> Vec<OsString> {
    debug_assert!(!paths.is_empty(), "restore needs at least one path");
    let mut v = vec![OsString::from("filesystem"), OsString::from("restore")];
    for p in paths {
        v.push(cli_path(p).into());
    }
    v.push("--json".into());
    v
}
