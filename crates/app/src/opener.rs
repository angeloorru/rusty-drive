//! Opening local files/folders and URLs with the desktop default handler.

use std::ffi::OsStr;
use std::path::Path;
use std::process::Command;

use tracing::warn;

/// The spawn command for a target (test hook).
pub fn open_command(target: &OsStr) -> Command {
    let mut cmd = Command::new("xdg-open");
    cmd.arg(target);
    cmd
}

/// Open a URL or local path with the desktop default handler
/// (`xdg-open`), never through a shell. The child is reaped on a detached
/// thread so finished handlers do not linger as zombies.
pub fn open_target(target: &OsStr) {
    match open_command(target).spawn() {
        Ok(mut child) => {
            let label = target.to_os_string();
            std::thread::spawn(move || match child.wait() {
                Ok(status) if !status.success() => {
                    warn!(?status, target = %Path::new(&label).display(), "xdg-open failed");
                }
                Err(e) => warn!(error = %e, "xdg-open wait failed"),
                _ => {}
            });
        }
        Err(e) => warn!(error = %e, target = %Path::new(target).display(), "xdg-open spawn failed"),
    }
}

/// Open a local path with the desktop default handler, never through a
/// shell.
pub fn open_path(path: &Path) {
    let canonical = std::fs::canonicalize(path);
    let target = canonical.as_deref().unwrap_or(path);
    open_target(target.as_os_str());
}
