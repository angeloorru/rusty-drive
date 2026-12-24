//! Profile image installer: validation (extension, magic bytes, size) and
//! the copy-into-config-dir behavior with replacement of stale avatars.

use std::path::Path;
use std::sync::Mutex;

use rusty_drive::profile;

static ENV_LOCK: Mutex<()> = Mutex::new(());

struct EnvGuard {
    saved: Option<std::ffi::OsString>,
}

impl EnvGuard {
    fn new(temp: &Path) -> Self {
        // SAFETY: serialized by ENV_LOCK in this test binary.
        let saved = std::env::var_os("XDG_CONFIG_HOME");
        unsafe { std::env::set_var("XDG_CONFIG_HOME", temp) };
        Self { saved }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        // SAFETY: serialized by ENV_LOCK in this test binary.
        match self.saved.take() {
            Some(v) => unsafe { std::env::set_var("XDG_CONFIG_HOME", v) },
            None => unsafe { std::env::remove_var("XDG_CONFIG_HOME") },
        }
    }
}

fn avatar_dir(temp: &Path) -> std::path::PathBuf {
    temp.join("rusty-drive")
}

/// Structurally valid PNG head: signature + IHDR chunk header.
const PNG_BYTES: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDRrest";
/// Structurally valid JPEG head: SOI + APP0 segment marker.
const JPEG_BYTES: &[u8] = b"\xff\xd8\xff\xe0\x00\x10JFIFrest";

/// A valid PNG under `dir`, returning its path.
fn png_at(dir: &Path, name: &str) -> std::path::PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, PNG_BYTES).unwrap();
    path
}

#[test]
fn installs_png_and_returns_an_absolute_path() {
    let _lock = ENV_LOCK.lock().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let _env = EnvGuard::new(temp.path());
    let src = png_at(temp.path(), "pic.png");

    let installed = profile::install(&src).unwrap();
    assert!(installed.is_absolute());
    assert_eq!(
        installed,
        std::path::absolute(avatar_dir(temp.path()).join("avatar.png")).unwrap()
    );
    assert_eq!(std::fs::read(&installed).unwrap(), PNG_BYTES);
}

#[test]
fn installs_jpg_and_jpeg_as_jpg() {
    let _lock = ENV_LOCK.lock().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let _env = EnvGuard::new(temp.path());

    let src = temp.path().join("pic.jpg");
    std::fs::write(&src, JPEG_BYTES).unwrap();
    let installed = profile::install(&src).unwrap();
    assert_eq!(installed.file_name().unwrap(), "avatar.jpg");

    // Uppercase .JPEG normalizes to jpg and replaces the previous file.
    let src = temp.path().join("pic.JPEG");
    std::fs::write(&src, JPEG_BYTES).unwrap();
    let installed = profile::install(&src).unwrap();
    assert_eq!(installed.file_name().unwrap(), "avatar.jpg");
    assert!(!avatar_dir(temp.path()).join("avatar.jpeg").exists());
}

#[test]
fn replaces_a_previous_avatar_with_another_extension() {
    let _lock = ENV_LOCK.lock().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let _env = EnvGuard::new(temp.path());

    let png = png_at(temp.path(), "pic.png");
    profile::install(&png).unwrap();
    // A legacy avatar.jpeg from an older install must go too.
    std::fs::write(avatar_dir(temp.path()).join("avatar.jpeg"), JPEG_BYTES).unwrap();

    let jpg = temp.path().join("pic.jpg");
    std::fs::write(&jpg, JPEG_BYTES).unwrap();
    profile::install(&jpg).unwrap();
    assert!(!avatar_dir(temp.path()).join("avatar.png").exists());
    assert!(!avatar_dir(temp.path()).join("avatar.jpeg").exists());
    assert!(avatar_dir(temp.path()).join("avatar.jpg").exists());
}

#[test]
fn reinstalling_the_installed_avatar_succeeds() {
    let _lock = ENV_LOCK.lock().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let _env = EnvGuard::new(temp.path());

    let src = png_at(temp.path(), "pic.png");
    let installed = profile::install(&src).unwrap();
    // Picking the installed file itself must not truncate it (the copy
    // goes through a temp file first).
    let again = profile::install(&installed).unwrap();
    assert_eq!(again, installed);
    assert_eq!(std::fs::read(&installed).unwrap(), PNG_BYTES);
}

#[test]
fn creates_the_config_dir_when_missing() {
    let _lock = ENV_LOCK.lock().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let _env = EnvGuard::new(temp.path());
    let src = png_at(temp.path(), "pic.png");

    profile::install(&src).unwrap();
    assert!(avatar_dir(temp.path()).join("avatar.png").exists());
}

#[test]
fn rejects_unsupported_extensions() {
    let _lock = ENV_LOCK.lock().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let _env = EnvGuard::new(temp.path());

    let gif = temp.path().join("pic.gif");
    std::fs::write(&gif, b"GIF89a").unwrap();
    let err = profile::install(&gif).unwrap_err();
    assert!(err.contains("PNG or JPEG"), "err: {err}");

    let no_ext = temp.path().join("pic");
    std::fs::write(&no_ext, PNG_BYTES).unwrap();
    let err = profile::install(&no_ext).unwrap_err();
    assert!(err.contains("PNG or JPEG"), "err: {err}");
    assert!(!avatar_dir(temp.path()).join("avatar.png").exists());
}

#[test]
fn rejects_mismatched_or_garbage_content() {
    let _lock = ENV_LOCK.lock().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let _env = EnvGuard::new(temp.path());

    // Right extension, wrong magic.
    let png = temp.path().join("fake.png");
    std::fs::write(&png, JPEG_BYTES).unwrap();
    let err = profile::install(&png).unwrap_err();
    assert!(err.contains("not a PNG"), "err: {err}");

    let jpg = temp.path().join("fake.jpg");
    std::fs::write(&jpg, PNG_BYTES).unwrap();
    let err = profile::install(&jpg).unwrap_err();
    assert!(err.contains("not a JPEG"), "err: {err}");

    // Garbage text.
    let txt = temp.path().join("fake.png");
    std::fs::write(&txt, b"hello world").unwrap();
    let err = profile::install(&txt).unwrap_err();
    assert!(err.contains("not a PNG"), "err: {err}");

    // Truncated file (shorter than the magic).
    let tiny = temp.path().join("tiny.png");
    std::fs::write(&tiny, b"\x89PN").unwrap();
    let err = profile::install(&tiny).unwrap_err();
    assert!(err.contains("not a PNG"), "err: {err}");
    assert!(!avatar_dir(temp.path()).join("avatar.png").exists());
}

#[test]
fn rejects_files_over_10_mib() {
    let _lock = ENV_LOCK.lock().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let _env = EnvGuard::new(temp.path());

    let big = png_at(temp.path(), "big.png");
    let file = std::fs::OpenOptions::new().write(true).open(&big).unwrap();
    file.set_len(profile::MAX_BYTES + 1).unwrap();
    let err = profile::install(&big).unwrap_err();
    assert!(err.contains("10 MiB"), "err: {err}");
}

#[test]
fn rejects_a_directory() {
    let _lock = ENV_LOCK.lock().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let _env = EnvGuard::new(temp.path());

    let dir = temp.path().join("pic.png");
    std::fs::create_dir_all(&dir).unwrap();
    let err = profile::install(&dir).unwrap_err();
    assert!(err.contains("regular file"), "err: {err}");
}

#[test]
fn rejects_a_missing_file() {
    let _lock = ENV_LOCK.lock().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let _env = EnvGuard::new(temp.path());

    let err = profile::install(&temp.path().join("gone.png")).unwrap_err();
    assert!(err.contains("Cannot read"), "err: {err}");
}

#[test]
fn reports_a_config_dir_error() {
    let _lock = ENV_LOCK.lock().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let _env = EnvGuard::new(temp.path());
    let src = png_at(temp.path(), "pic.png");
    // A regular file squatting on the config dir name: create_dir_all fails.
    std::fs::write(temp.path().join("rusty-drive"), b"not a dir").unwrap();

    let err = profile::install(&src).unwrap_err();
    assert!(err.contains("Cannot create"), "err: {err}");
}

#[test]
fn remove_deletes_installed_avatars_and_tolerates_missing() {
    let _lock = ENV_LOCK.lock().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let _env = EnvGuard::new(temp.path());
    let src = png_at(temp.path(), "pic.png");
    profile::install(&src).unwrap();
    profile::remove();
    assert!(!avatar_dir(temp.path()).join("avatar.png").exists());
    // Removing again with nothing installed is not an error.
    profile::remove();
}

#[test]
fn remove_clears_leftover_variants() {
    let _lock = ENV_LOCK.lock().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let _env = EnvGuard::new(temp.path());
    std::fs::create_dir_all(avatar_dir(temp.path())).unwrap();
    std::fs::write(avatar_dir(temp.path()).join("avatar.jpeg"), b"x").unwrap();
    profile::remove();
    assert!(!avatar_dir(temp.path()).join("avatar.jpeg").exists());
}

#[test]
fn reports_prepare_failure_when_the_dir_is_not_writable() {
    use std::os::unix::fs::PermissionsExt;
    let _lock = ENV_LOCK.lock().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let _env = EnvGuard::new(temp.path());
    let src = png_at(temp.path(), "pic.png");
    std::fs::create_dir_all(avatar_dir(temp.path())).unwrap();
    std::fs::set_permissions(
        avatar_dir(temp.path()),
        std::fs::Permissions::from_mode(0o500),
    )
    .unwrap();

    let err = profile::install(&src).unwrap_err();
    assert!(err.contains("Cannot prepare"), "err: {err}");

    // Restore so the tempdir can clean itself up.
    std::fs::set_permissions(
        avatar_dir(temp.path()),
        std::fs::Permissions::from_mode(0o700),
    )
    .unwrap();
}

#[test]
fn commit_fails_when_the_dest_is_a_directory() {
    let _lock = ENV_LOCK.lock().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let _env = EnvGuard::new(temp.path());
    let src = png_at(temp.path(), "pic.png");
    // A directory squatting on the installed name: the rename fails and
    // the staged copy must be cleaned up.
    std::fs::create_dir_all(avatar_dir(temp.path()).join("avatar.png")).unwrap();

    let err = profile::install(&src).unwrap_err();
    assert!(err.contains("Cannot install"), "err: {err}");
    assert!(!avatar_dir(temp.path()).join("avatar.tmp").exists());
}
