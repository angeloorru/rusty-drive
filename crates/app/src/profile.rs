//! Profile image (avatar) handling: validate a picked PNG/JPEG file and
//! install a copy in the app config directory.

use std::io::Read;
use std::path::{Path, PathBuf};

/// Largest accepted profile image (10 MiB).
pub const MAX_BYTES: u64 = 10 * 1024 * 1024;

const PNG_MAGIC: &[u8] = b"\x89PNG\r\n\x1a\n";
const JPEG_MAGIC: &[u8] = &[0xFF, 0xD8, 0xFF];
const AVATAR_NAMES: [&str; 3] = ["avatar.png", "avatar.jpg", "avatar.jpeg"];

/// Canonical extension for an allowed image path ("png" or "jpg").
fn canonical_extension(path: &Path) -> Option<&'static str> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "png" => Some("png"),
        "jpg" | "jpeg" => Some("jpg"),
        _ => None,
    }
}

/// Does `src` start with `magic`?
fn has_magic(src: &Path, magic: &[u8]) -> Result<bool, String> {
    let mut file =
        std::fs::File::open(src).map_err(|e| format!("Cannot read the profile image: {e}"))?;
    let mut buf = [0u8; 8];
    let mut filled = 0;
    while filled < magic.len() {
        let n = file
            .read(&mut buf[filled..])
            .map_err(|e| format!("Cannot read the profile image: {e}"))?;
        if n == 0 {
            return Ok(false);
        }
        filled += n;
    }
    Ok(&buf[..magic.len()] == magic)
}

fn avatar_dir() -> PathBuf {
    crate::xdg::config_dir().join("rusty-drive")
}

/// Validate `src` as a PNG/JPEG image (extension, magic bytes, <= 10 MiB)
/// and copy it into the config directory as `avatar.png` / `avatar.jpg`,
/// replacing any previous avatar. Returns the absolute installed path.
pub fn install(src: &Path) -> Result<PathBuf, String> {
    let ext = canonical_extension(src)
        .ok_or_else(|| "The profile image must be a PNG or JPEG file.".to_string())?;
    let meta = std::fs::metadata(src).map_err(|e| format!("Cannot read the profile image: {e}"))?;
    if !meta.is_file() {
        return Err("The profile image must be a regular file.".into());
    }
    if meta.len() > MAX_BYTES {
        return Err("The profile image must be 10 MiB or smaller.".into());
    }
    let magic = if ext == "png" { PNG_MAGIC } else { JPEG_MAGIC };
    if !has_magic(src, magic)? {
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
    // Copy through a temp file and rename: atomic replacement, and safe
    // when the user re-picks the already installed avatar (copying onto
    // itself would truncate it).
    std::fs::copy(src, &tmp).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("Cannot copy the profile image: {e}")
    })?;
    std::fs::rename(&tmp, &dest).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("Cannot install the profile image: {e}")
    })?;
    // Drop stale avatars under other extensions; best effort since the
    // new one is already in place.
    for name in AVATAR_NAMES {
        let other = dir.join(name);
        if other == dest {
            continue;
        }
        match std::fs::remove_file(&other) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => tracing::warn!(
                error = %e,
                path = %other.display(),
                "cannot remove previous profile image"
            ),
        }
    }
    Ok(dest)
}

/// Remove the installed avatar file, if any. Best effort: the settings
/// decide what exists, and a missing file is not an error.
pub fn remove() {
    for name in AVATAR_NAMES {
        match std::fs::remove_file(avatar_dir().join(name)) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => tracing::warn!(
                error = %e,
                path = %name,
                "cannot remove the profile image"
            ),
        }
    }
}
