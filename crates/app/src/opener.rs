//! Opening local files/folders with the desktop default handler.

use std::path::Path;

use tracing::warn;

/// Open a local path with the desktop default handler (`xdg-open`,
/// fallback `gio open`), never through a shell.
pub fn open_path(path: &Path) {
    let canonical = std::fs::canonicalize(path);
    let target = canonical.as_deref().unwrap_or(path);
    let result = std::process::Command::new("xdg-open")
        .arg(target)
        .spawn()
        .and_then(|mut child| child.try_wait())
        .map(|_| ());
    if result.is_err() {
        warn!(path = %target.display(), "xdg-open failed");
    }
}
