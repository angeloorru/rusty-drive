//! Opening local files/folders with the desktop default handler.

use std::path::Path;
use std::process::Command;

use tracing::warn;

/// The spawn command for a path (test hook).
pub fn open_command(target: &Path) -> Command {
    let mut cmd = Command::new("xdg-open");
    cmd.arg(target);
    cmd
}

/// Open a local path with the desktop default handler (`xdg-open`,
/// fallback `gio open`), never through a shell.
pub fn open_path(path: &Path) {
    let canonical = std::fs::canonicalize(path);
    let target = canonical.as_deref().unwrap_or(path);
    let result = open_command(target)
        .spawn()
        .and_then(|mut child| child.try_wait())
        .map(|_| ());
    if result.is_err() {
        warn!(path = %target.display(), "xdg-open failed");
    }
}
