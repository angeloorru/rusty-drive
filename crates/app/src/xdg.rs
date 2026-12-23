//! XDG base-directory helpers shared by settings, the service, the tray
//! theme probe, and autostart handling.

use std::path::PathBuf;

/// `$XDG_CONFIG_HOME`, falling back to `~/.config`.
pub fn config_dir() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config")
        })
}

/// XDG state directory for the app (~/.local/state/rusty-drive).
pub fn state_dir() -> PathBuf {
    std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/state")
        })
        .join("rusty-drive")
}

/// XDG autostart desktop entry path.
pub fn autostart_entry() -> PathBuf {
    config_dir().join("autostart").join("rusty-drive.desktop")
}

/// Does the XDG autostart entry exist?
pub fn autostart_entry_exists() -> bool {
    autostart_entry().exists()
}

/// Per-pair state directory, keyed by a stable hash of the pair so that
/// changing either side of the pair never reuses another pair's baseline.
pub fn pair_dir(local: &str, remote: &str) -> PathBuf {
    let mut hash: u64 = 0xcbf29ce484222325; // FNV-1a
    for b in format!("{local}\0{remote}").bytes() {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    state_dir().join("pairs").join(format!("{hash:016x}"))
}
