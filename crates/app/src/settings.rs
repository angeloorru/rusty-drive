//! Minimal persistent settings (XDG config directory). Credentials are
//! never stored locally. Sessions live in the CLI's OS keyring.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::uistate::AccountUi;

/// Last successfully fetched account data, kept for the stale fallback
/// when the live fetch fails (e.g. the access token expired and the CLI
/// has not refreshed it yet). The timestamp lives in
/// [`AccountUi::updated_at`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountCache {
    pub info: AccountUi,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Settings {
    /// User-selected CLI binary path (overrides auto-detection).
    pub cli_path: Option<String>,
    /// Local sync root (the folder the user browses in Dolphin etc.).
    pub local_root: Option<String>,
    /// Remote sync root (a Rusty Drive folder path, e.g. "/my-files").
    pub remote_root: Option<String>,
    #[serde(default)]
    pub account_cache: Option<AccountCache>,
    /// Absolute path of the installed profile image (avatar), if any.
    #[serde(default)]
    pub profile_image: Option<String>,
}

fn config_path() -> PathBuf {
    crate::xdg::config_dir()
        .join("rusty-drive")
        .join("config.json")
}

pub fn load() -> Settings {
    let path = config_path();
    match std::fs::read_to_string(&path) {
        Ok(text) => match serde_json::from_str(&text) {
            Ok(settings) => settings,
            Err(e) => {
                tracing::warn!(
                    error = %e,
                    path = %path.display(),
                    "cannot parse settings; using defaults"
                );
                // Preserve the unreadable file for inspection instead of
                // overwriting it on the next save.
                let backup = path.with_extension("json.bak");
                if let Err(e) = std::fs::rename(&path, &backup) {
                    tracing::warn!(
                        error = %e,
                        path = %backup.display(),
                        "cannot back up unreadable settings"
                    );
                }
                Settings::default()
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Settings::default(),
        Err(e) => {
            tracing::warn!(
                error = %e,
                path = %path.display(),
                "cannot read settings; using defaults"
            );
            Settings::default()
        }
    }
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
