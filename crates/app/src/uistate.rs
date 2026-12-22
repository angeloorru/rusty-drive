//! UI state serialized to QML as JSON (parsed with `JSON.parse` in QML).

use serde::{Deserialize, Serialize};

/// Detail sent while a pass is scanning (nothing applied yet).
pub const SCANNING_DETAIL: &str = "Scanning…";
/// Detail sent when a pass starts because of a local change (a watcher
/// hint or manual "Sync now"): unlike a pure poll scan, this one shows the
/// synchronizing icon right away.
pub const SYNCING_DETAIL: &str = "Syncing…";
/// Detail sent when a pass settled with nothing to do.
pub const UP_TO_DATE_DETAIL: &str = "Up to date";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Screen {
    #[default]
    Loading,
    /// CLI binary not found.
    CliMissing,
    /// No Secret Service provider reachable; login would fail.
    KeyringHelp,
    /// Logged out; show sign-in.
    Login,
    /// Authenticated; show the drive/status view.
    Drive,
}

/// Status of the two-way sync engine (the OS-folder integration).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SyncState {
    /// "unconfigured" | "running" | "syncing" (mid-pass) | "offline" |
    /// "warning" (incomplete scan) | "error"
    pub status: String,
    pub local_root: Option<String>,
    pub remote_root: Option<String>,
    /// Human summary of the last pass (ops applied, or the error).
    pub last_result: Option<String>,
    /// True when the state is verified settled ("up to date"): the tray
    /// may show synchronized even while `last_result` still reports what
    /// was just applied.
    pub settled: bool,
    /// XDG autostart entry present (start at login).
    pub autostart: bool,
}

/// Tray status name; `crate::tray::icons` maps it to the embedded tray
/// icon: "inactive" | "active" | "synchronized" | "synchronizing" |
/// "warning" | "offline" | "error". `None` means "leave the tray as it
/// is" (a pure scan pass that has not changed anything yet).
pub fn tray_status(state: &UiState) -> Option<&'static str> {
    let Some(s) = state.sync.as_ref() else {
        // No sync state: active while sign-in is in progress, inactive
        // otherwise (signed out or nothing configured).
        return if state.busy {
            Some("active")
        } else {
            Some("inactive")
        };
    };
    match s.status.as_str() {
        "syncing" if s.last_result.as_deref() == Some(SCANNING_DETAIL) => None,
        "offline" => Some("offline"),
        "warning" => Some("warning"),
        "error" => Some("error"),
        "running" | "syncing" => {
            if s.last_result.as_deref() == Some(UP_TO_DATE_DETAIL) || s.settled {
                Some("synchronized")
            } else {
                Some("synchronizing")
            }
        }
        _ => Some("inactive"),
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UiState {
    pub screen: Screen,
    pub busy: bool,
    /// CLI version this build was tested against (from cli-tested.txt).
    pub cli_tested: Option<String>,
    /// "current" | "outdated" | "newer"; None when unknown/unparseable.
    pub cli_freshness: Option<crate::version::CliFreshness>,
    pub error: Option<String>,
    /// Sign-in URL emitted by `auth login` (sensitive: shown, never logged).
    pub login_url: Option<String>,
    pub cli_version: Option<String>,
    /// CLI version outside the probed range (untested-surface warning).
    pub cli_untested: bool,
    pub sync: Option<SyncState>,
}

impl UiState {
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("UiState serialization cannot fail")
    }
}
