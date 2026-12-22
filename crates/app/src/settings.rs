//! Minimal persistent settings (XDG config directory). Credentials are
//! never stored locally. Sessions live in the CLI's OS keyring.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Settings {
    /// User-selected CLI binary path (overrides auto-detection).
    pub cli_path: Option<String>,
    /// Local sync root (the folder the user browses in Dolphin etc.).
    pub local_root: Option<String>,
    /// Remote sync root (a Proton Drive folder path, e.g. "/my-files").
    pub remote_root: Option<String>,
    /// "keep_both" | "local_wins" | "remote_wins".
    pub conflict_policy: Option<String>,
}

fn config_path() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config")
        });
    base.join("proton-drive-gui").join("config.json")
}

pub fn load() -> Settings {
    let path = config_path();
    std::fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn save(settings: &Settings) -> std::io::Result<()> {
    let path = config_path();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // Write to a temp file and rename for atomicity.
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(settings)?)?;
    std::fs::rename(&tmp, &path)
}
