//! Profile image (avatar) handling: validate a picked PNG/JPEG file and
//! install a copy in the app config directory. The source is opened once
//! and read fully into memory (bounded by the size cap) so validation and
//! copy see the same bytes, and the copy lands in a mode-0600 temp file
//! created with `create_new` (no symlink following). Installation is
//! split into stage and commit so callers can persist settings before
//! the previous avatar is replaced.

use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

/// Largest accepted profile image (10 MiB).
#[doc(hidden)]
pub const MAX_BYTES: u64 = 10 * 1024 * 1024;

const PNG_MAGIC: &[u8] = b"\x89PNG\r\n\x1a\n";
const JPEG_MAGIC: &[u8] = &[0xFF, 0xD8, 0xFF];
const AVATAR_NAMES: [&str; 3] = ["avatar.png", "avatar.jpg", "avatar.jpeg"];

/// A validated copy staged at `avatar.tmp`, waiting to be committed.
pub struct StagedImage {
    tmp: PathBuf,
    dest: PathBuf,
    ext: &'static str,
}

impl StagedImage {
    /// Final installed path (`avatar.png` or `avatar.jpg`).
    pub fn dest(&self) -> &Path {
        &self.dest
    }

    /// Canonical extension ("png" or "jpg") of the staged image.
    pub fn extension(&self) -> &'static str {
        self.ext
    }

    /// Remove the staged copy; used when settings cannot be saved.
    pub fn cleanup(&self) {
        match std::fs::remove_file(&self.tmp) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => tracing::warn!(
                error = %e,
                path = %self.tmp.display(),
                "cannot remove the staged profile image"
            ),
        }
    }
}

fn read_error(e: std::io::Error) -> String {
    format!("Cannot read the profile image: {e}")
}

/// Canonical extension for an allowed image path ("png" or "jpg").
fn canonical_extension(path: &Path) -> Option<&'static str> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "png" => Some("png"),
        "jpg" | "jpeg" => Some("jpg"),
        _ => None,
    }
}

fn avatar_dir() -> PathBuf {
    crate::xdg::app_config_dir()
}

/// Does the byte head look like a real image of the given kind? Beyond
/// the magic bytes, PNG must start with an IHDR chunk and JPEG must
/// carry an APP0 or SOF segment marker near the start, so a file that
/// only starts with the magic bytes (undecodable) is rejected here.
fn looks_like(bytes: &[u8], ext: &str) -> bool {
    if ext == "png" {
        // Signature (8) + chunk length (4) + chunk type (4) = IHDR at 12.
        bytes.starts_with(PNG_MAGIC) && bytes.len() >= 16 && &bytes[12..16] == b"IHDR"
    } else {
        bytes.starts_with(JPEG_MAGIC)
            && bytes
                .windows(2)
                .take(64)
                .any(|w| w[0] == 0xFF && (w[1] == 0xE0 || (0xC0..=0xCF).contains(&w[1])))
    }
}

/// Validate `src` as a PNG/JPEG image (extension, magic bytes plus
/// minimal structure, <= 10 MiB) and copy it into the config directory
/// as `avatar.tmp`, ready to be committed with [`commit`].
pub fn stage(src: &Path) -> Result<StagedImage, String> {
    let ext = canonical_extension(src)
        .ok_or_else(|| "The profile image must be a PNG or JPEG file.".to_string())?;
    let file = std::fs::File::open(src).map_err(read_error)?;
    let meta = file.metadata().map_err(read_error)?;
    if !meta.is_file() {
        return Err("The profile image must be a regular file.".into());
    }
    if meta.len() > MAX_BYTES {
        return Err("The profile image must be 10 MiB or smaller.".into());
    }
    // One open, one read: validation and copy operate on the same bytes.
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(read_error)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err("The profile image must be 10 MiB or smaller.".into());
    }
    if !looks_like(&bytes, ext) {
        return Err(if ext == "png" {
            "The selected file is not a PNG image.".into()
        } else {
            "The selected file is not a JPEG image.".into()
        });
    }

    let dir = avatar_dir();
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("Cannot create the config directory: {e}"))?;
    // Absolute so QML can build a file:// URL even when XDG_CONFIG_HOME
    // is relative.
    let dir = std::path::absolute(&dir).unwrap_or(dir);
    let dest = dir.join(format!("avatar.{ext}"));
    let tmp = dir.join("avatar.tmp");
    // Drop a stale tmp from a crashed run; then create_new refuses
    // symlinks and pre-existing files (and sets 0600 so the copied
    // source permissions never leak onto the installed file).
    match std::fs::remove_file(&tmp) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("Cannot prepare the profile image: {e}")),
    }
    let mut tmp_file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)
        .map_err(|e| format!("Cannot prepare the profile image: {e}"))?;
    if let Err(e) = std::io::Write::write_all(&mut tmp_file, &bytes) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("Cannot copy the profile image: {e}"));
    }
    Ok(StagedImage { tmp, dest, ext })
}

/// Absolute path where the avatar of the given extension lives.
pub fn avatar_path(ext: &str) -> PathBuf {
    let dir = std::path::absolute(avatar_dir()).unwrap_or_else(|_| avatar_dir());
    dir.join(format!("avatar.{ext}"))
}

/// Move the staged copy into place and remove any previous avatar under
/// another extension. The new avatar is already in place even if the
/// stale cleanup fails.
pub fn commit(staged: &StagedImage) -> Result<PathBuf, String> {
    std::fs::rename(&staged.tmp, &staged.dest).map_err(|e| {
        staged.cleanup();
        format!("Cannot install the profile image: {e}")
    })?;
    for name in AVATAR_NAMES {
        let other = staged.dest.with_file_name(name);
        if other == staged.dest {
            continue;
        }
        match std::fs::remove_file(&other) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => tracing::warn!(
                error = %e,
                path = %other.display(),
                "cannot remove the previous profile image"
            ),
        }
    }
    Ok(staged.dest.clone())
}

/// Validate and install in one step (the convenience path used by
/// tests; the service stages and commits around its settings save).
pub fn install(src: &Path) -> Result<PathBuf, String> {
    let staged = stage(src)?;
    commit(&staged)
}

/// Remove the installed avatar file, if any. Best effort: the settings
/// decide what exists, and a missing file is not an error.
pub fn remove() {
    let dir = avatar_dir();
    for name in AVATAR_NAMES {
        let path = dir.join(name);
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => tracing::warn!(
                error = %e,
                path = %path.display(),
                "cannot remove the profile image"
            ),
        }
    }
}
