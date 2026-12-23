//! Locating the official `proton-drive` binary.

use std::env;
use std::path::{Path, PathBuf};

pub const DOWNLOAD_PAGE: &str = "https://proton.me/download/drive/cli/index.html";
pub const BINARY_NAME: &str = "proton-drive";

/// True when running inside a Flatpak sandbox. The CLI then runs on the
/// host through `flatpak-spawn --host`, and the keyring probe is skipped.
pub fn in_flatpak() -> bool {
    env::var_os("FLATPAK_ID").is_some()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocationSource {
    /// Path configured by the user (app settings).
    Explicit,
    /// `RD_CLI_PATH` environment variable.
    Env,
    /// Found on `PATH`.
    Path,
    /// Found in a well-known install location.
    WellKnown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocatedCli {
    pub path: PathBuf,
    pub source: LocationSource,
}

fn is_executable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    p.metadata()
        .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

/// Resolution order: explicit path, `RD_CLI_PATH`, `PATH`, well-known
/// locations. Returns `None` when no usable binary is found.
pub fn locate(explicit: Option<&Path>) -> Option<LocatedCli> {
    if let Some(p) = explicit {
        if is_executable(p) {
            return Some(LocatedCli {
                path: p.to_owned(),
                source: LocationSource::Explicit,
            });
        }
    }

    if let Some(raw) = env::var_os("RD_CLI_PATH") {
        let p = PathBuf::from(raw);
        if is_executable(&p) {
            return Some(LocatedCli {
                path: p,
                source: LocationSource::Env,
            });
        }
    }

    if let Some(paths) = env::var_os("PATH") {
        for dir in env::split_paths(&paths) {
            let p = dir.join(BINARY_NAME);
            if is_executable(&p) {
                return Some(LocatedCli {
                    path: p,
                    source: LocationSource::Path,
                });
            }
        }
    }

    for dir in well_known_dirs() {
        let p = dir.join(BINARY_NAME);
        if is_executable(&p) {
            return Some(LocatedCli {
                path: p,
                source: LocationSource::WellKnown,
            });
        }
    }

    None
}

fn well_known_dirs() -> Vec<PathBuf> {
    let mut dirs = vec![PathBuf::from("/usr/local/bin"), PathBuf::from("/usr/bin")];
    if let Some(home) = env::var_os("HOME") {
        dirs.push(PathBuf::from(home).join(".local/bin"));
    }
    dirs
}
