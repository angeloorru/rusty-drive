//! Minimal persistent settings (XDG config directory). Credentials are
//! never stored locally. Sessions live in the CLI's OS keyring.

use std::os::unix::fs::OpenOptionsExt;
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
    /// The user paused sync from the tray menu: the next sync loop starts
    /// paused until they resume.
    #[serde(default)]
    pub paused: bool,
    #[serde(default)]
    pub account_cache: Option<AccountCache>,
    /// Installed avatar extension ("png" or "jpg"); the path itself is
    /// derived from the config dir at publish time. Older configs stored
    /// a full path under `profile_image`; the alias reads it and `load`
    /// normalizes it to the extension.
    #[serde(default, alias = "profile_image")]
    pub profile_image_ext: Option<String>,
}

fn config_path() -> PathBuf {
    crate::xdg::app_config_dir().join("config.json")
}

/// Reduce a stored avatar value to its extension: accepts "png"/"jpg"
/// directly, and full paths like ".../avatar.png" from older configs.
fn normalize_avatar_ext(value: Option<String>) -> Option<String> {
    let value = value?;
    if matches!(value.as_str(), "png" | "jpg") {
        return Some(value);
    }
    match value.rsplit('.').next() {
        Some("png") => Some("png".into()),
        Some("jpg" | "jpeg") => Some("jpg".into()),
        _ => None,
    }
}

pub fn load() -> Settings {
    let path = config_path();
    match std::fs::read_to_string(&path) {
        Ok(text) => match serde_json::from_str::<Settings>(&text) {
            Ok(mut settings) => {
                settings.profile_image_ext = normalize_avatar_ext(settings.profile_image_ext);
                settings
            }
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
    // Write to a temp file and rename for atomicity. The file is 0600:
    // it holds the account email and the folder paths, which other
    // local users have no business reading.
    let tmp = path.with_extension("json.tmp");
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)?;
    use std::io::Write;
    file.write_all(serde_json::to_string_pretty(settings)?.as_bytes())?;
    std::fs::rename(&tmp, &path)
}
