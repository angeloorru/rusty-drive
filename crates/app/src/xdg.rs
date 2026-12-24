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

/// App config directory (~/.config/rusty-drive).
pub fn app_config_dir() -> PathBuf {
    config_dir().join("rusty-drive")
}

/// XDG autostart desktop entry path.
pub fn autostart_entry() -> PathBuf {
    config_dir().join("autostart").join("rusty-drive.desktop")
}

/// Does the XDG autostart entry exist?
pub fn autostart_entry_exists() -> bool {
    autostart_entry().exists()
}

/// Application data dirs: `$XDG_DATA_HOME` (default `~/.local/share`)
/// followed by `$XDG_DATA_DIRS` (default `/usr/local/share:/usr/share`).
fn data_dirs() -> impl Iterator<Item = PathBuf> {
    let user = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/share")
        });
    let system = std::env::var_os("XDG_DATA_DIRS")
        .map(|dirs| std::env::split_paths(&dirs).collect::<Vec<_>>())
        .unwrap_or_else(|| {
            vec![
                PathBuf::from("/usr/local/share"),
                PathBuf::from("/usr/share"),
            ]
        });
    std::iter::once(user).chain(system)
}

/// Whether a desktop entry named `<desktop_id>.desktop` exists in one of
/// the application data dirs.
pub fn desktop_entry_installed(desktop_id: &str) -> bool {
    let file = format!("{desktop_id}.desktop");
    data_dirs().any(|dir| dir.join("applications").join(&file).is_file())
}

/// Whether an executable named `program` resolves on `$PATH`, mirroring
/// how GLib loads desktop entries: an entry whose `Exec` program does not
/// resolve is rejected, which surfaces as a portal registration warning
/// from Qt when the app claims such an entry.
pub fn program_on_path(program: &str) -> bool {
    let Some(paths) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&paths).any(|dir| dir.join(program).is_file())
}

/// Whether the desktop entry `desktop_id` can identify this app: it is
/// installed and its `Exec` program resolves on `PATH`. `main` only
/// claims the desktop file name when this holds, so dev builds running
/// straight from `target/` do not trigger Qt's failed portal
/// registration warning.
pub fn desktop_entry_usable(desktop_id: &str, exec_program: &str) -> bool {
    desktop_entry_installed(desktop_id) && program_on_path(exec_program)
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
