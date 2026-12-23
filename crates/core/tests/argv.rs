use std::ffi::OsString;
use std::path::PathBuf;

use rusty_drive_core::RemotePath;
use rusty_drive_core::argv::*;
use rusty_drive_core::types::{
    DownloadFileStrategy, DownloadFolderStrategy, DownloadOpts, NodeType, UploadFileStrategy,
    UploadFolderStrategy, UploadOpts,
};

fn os(v: &[&str]) -> Vec<OsString> {
    v.iter().map(OsString::from).collect()
}

#[test]
fn golden_version_login_logout() {
    assert_eq!(version(), os(&["version"]));
    assert_eq!(auth_login(), os(&["auth", "login", "--json"]));
    assert_eq!(auth_logout(), os(&["auth", "logout"]));
}

#[test]
fn golden_list_info_size() {
    let p = RemotePath::parse("/my-files/a b/c.txt").unwrap();
    assert_eq!(
        list(&p, None),
        os(&["filesystem", "list", "/my-files/a b/c.txt", "--json"])
    );
    assert_eq!(
        list(&p, Some(NodeType::Folder)),
        os(&[
            "filesystem",
            "list",
            "-t",
            "folder",
            "/my-files/a b/c.txt",
            "--json"
        ])
    );
    assert_eq!(
        info(&p),
        os(&["filesystem", "info", "/my-files/a b/c.txt", "--json"])
    );
    assert_eq!(
        size(&p),
        os(&["filesystem", "size", "/my-files/a b/c.txt", "--json"])
    );
}

#[test]
fn golden_root_section_path_is_slash() {
    let root = RemotePath::parse("/").unwrap();
    assert_eq!(
        list(&root, None),
        os(&["filesystem", "list", "/", "--json"])
    );
    assert_eq!(info(&root), os(&["filesystem", "info", "/", "--json"]));
    assert_eq!(size(&root), os(&["filesystem", "size", "/", "--json"]));
    assert_eq!(
        trash(std::slice::from_ref(&root)),
        os(&["filesystem", "trash", "/", "--json"])
    );
}

#[test]
fn golden_upload_download_with_strategies() {
    let parent = RemotePath::root();
    let local = vec![PathBuf::from("/tmp/a.txt"), PathBuf::from("/tmp/b.txt")];
    let up_opts = UploadOpts {
        file_conflict: UploadFileStrategy::CreateNewRevision,
        folder_conflict: UploadFolderStrategy::Merge,
        skip_thumbnails: true,
    };
    assert_eq!(
        upload(&local, &parent, &up_opts),
        os(&[
            "filesystem",
            "upload",
            "-f",
            "create-new-revision",
            "-d",
            "merge",
            "-t",
            "/tmp/a.txt",
            "/tmp/b.txt",
            "/my-files",
            "--json",
        ])
    );

    let remote = vec![RemotePath::parse("/my-files/x.txt").unwrap()];
    let dl_opts = DownloadOpts {
        file_conflict: DownloadFileStrategy::Remove,
        folder_conflict: DownloadFolderStrategy::Skip,
    };
    assert_eq!(
        download(&remote, std::path::Path::new("/tmp/out"), &dl_opts),
        os(&[
            "filesystem",
            "download",
            "-f",
            "remove",
            "-d",
            "skip",
            "/my-files/x.txt",
            "/tmp/out",
            "--json",
        ])
    );
}

#[test]
fn golden_rename_move_trash_restore() {
    let a = RemotePath::parse("/my-files/a.txt").unwrap();
    assert_eq!(
        rename(&a, "b.txt"),
        os(&[
            "filesystem",
            "rename",
            "/my-files/a.txt",
            "--json",
            "--",
            "b.txt"
        ])
    );
    assert_eq!(
        move_nodes(
            std::slice::from_ref(&a),
            &RemotePath::parse("/my-files/sub").unwrap()
        ),
        os(&[
            "filesystem",
            "move",
            "/my-files/a.txt",
            "/my-files/sub",
            "--json"
        ])
    );
    assert_eq!(
        trash(std::slice::from_ref(&a)),
        os(&["filesystem", "trash", "/my-files/a.txt", "--json"])
    );
    assert_eq!(
        restore(&[a]),
        os(&["filesystem", "restore", "/my-files/a.txt", "--json"])
    );
}

#[test]
fn golden_create_folder_and_dash_names_use_terminator() {
    let parent = RemotePath::root();
    assert_eq!(
        create_folder(&parent, "docs"),
        os(&[
            "filesystem",
            "create-folder",
            "/my-files",
            "--json",
            "--",
            "docs"
        ])
    );
    assert_eq!(
        create_folder(&parent, "-archive"),
        os(&[
            "filesystem",
            "create-folder",
            "/my-files",
            "--json",
            "--",
            "-archive"
        ])
    );
    let p = RemotePath::parse("/my-files/a.txt").unwrap();
    assert_eq!(
        rename(&p, "-archive"),
        os(&[
            "filesystem",
            "rename",
            "/my-files/a.txt",
            "--json",
            "--",
            "-archive"
        ])
    );
}
