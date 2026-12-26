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
/// Detail shown while the user has paused sync from the tray menu.
pub const PAUSED_DETAIL: &str = "Paused";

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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncStatus {
    #[default]
    Unconfigured,
    Running,
    /// A pass is in flight (see [`SyncPhase`]).
    Syncing,
    Offline,
    /// The last remote scan was incomplete.
    Warning,
    Error,
    /// Sync is paused: either the user paused it from the tray menu
    /// (`user_paused` in [`SyncState`]), or the engine stopped because
    /// the local folder is missing or scanned empty while the baseline
    /// is non-empty.
    Paused,
}

/// Phase of the pass currently in flight.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncPhase {
    /// Timer-driven poll scan: invisible in the tray until it applies work.
    Scan,
    /// Local-change sync or applying operations.
    Apply,
    /// Waiting for a confirm pass to verify the applied batch.
    Settle,
}

/// Typed tray status; `crate::tray::icons` maps it to the embedded tray
/// icon. `None` from [`tray_status`] means "leave the tray as it is" (a
/// pure scan pass that has not changed anything yet).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayStatus {
    Inactive,
    Active,
    Synchronized,
    Synchronizing,
    Warning,
    Offline,
    Error,
    Paused,
}

impl TrayStatus {
    /// True for statuses with a separate dark icon variant
    /// (`Offline.Dark` / `Paused.Dark` in the bundled icon set); the
    /// controller refreshes the system color scheme while one of these
    /// is showing.
    pub fn has_dark_variant(self) -> bool {
        matches!(self, TrayStatus::Offline | TrayStatus::Paused)
    }
}

/// Current sync state shown on the drive screen and mirrored onto the
/// tray icon.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncState {
    pub status: SyncStatus,
    /// Current pass phase, when a pass is in flight.
    #[serde(default)]
    pub phase: Option<SyncPhase>,
    pub local_root: Option<String>,
    pub remote_root: Option<String>,
    /// Human summary of the last pass (ops applied, or the error).
    pub last_result: Option<String>,
    /// True when the state is verified settled ("up to date"): the tray
    /// may show synchronized even while `last_result` still reports what
    /// was just applied.
    pub settled: bool,
    /// The local folder scanned empty while the baseline was non-empty:
    /// the user must confirm the deletion or restore from the cloud.
    #[serde(default)]
    pub emptied: bool,
    /// True while the user has paused sync (tray menu). Distinct from the
    /// engine-paused problem states above: user pause is a request, not a
    /// fault, so the UI shows a resume action instead of a warning.
    #[serde(default)]
    pub user_paused: bool,
    /// Excluded rel paths ("/"-joined, sorted): never synced either way.
    #[serde(default)]
    pub excluded: Vec<String>,
    /// XDG autostart entry present (start at login).
    pub autostart: bool,
}

/// One row of the selective sync picker listing.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ExclusionItemUi {
    pub name: String,
    /// Rel path ("/"-joined) used to toggle the exclusion.
    pub rel: String,
    pub is_dir: bool,
}

/// Selective sync picker state (the radio button's popup). The popup owns
/// opening/closing visually; this carries the listing data and errors.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ExclusionPickerUi {
    pub open: bool,
    /// Bumped per listing request; the UI drops stale results.
    #[serde(rename = "gen")]
    pub generation: u64,
    /// A listing is in flight.
    pub busy: bool,
    /// Folder currently shown ("/"-joined rel path, "" = the root).
    pub path: String,
    pub items: Vec<ExclusionItemUi>,
    pub error: Option<String>,
    /// Bumped on every successful save. The popup closes on this change
    /// even when the exclusion set itself is unchanged (saving the same
    /// canonical set is still a successful save).
    #[serde(rename = "saveGen", default)]
    pub save_gen: u64,
}

impl SyncState {
    /// Mark the state as user-paused (or clear the flag). Pausing always
    /// reads as a clean "Paused" state: the phase, settled flag, and
    /// last-result detail are reset together so the status line, tooltip,
    /// and tray icon agree. Clearing the flag leaves the rest alone; the
    /// loop's next update reports what sync is actually doing.
    pub fn apply_user_pause(&mut self, paused: bool) {
        self.user_paused = paused;
        if paused {
            self.status = SyncStatus::Paused;
            self.phase = None;
            self.settled = false;
            self.last_result = Some(PAUSED_DETAIL.into());
        }
    }
}

/// Tray status for the current UI state. `None` means "leave the tray as
/// it is" (a pure scan pass that has not changed anything yet).
pub fn tray_status(state: &UiState) -> Option<TrayStatus> {
    let Some(s) = state.sync.as_ref() else {
        // No sync state: active while sign-in is in progress, inactive
        // otherwise (signed out or nothing configured).
        return Some(if state.busy {
            TrayStatus::Active
        } else {
            TrayStatus::Inactive
        });
    };
    match s.status {
        // A pure poll scan has not changed anything yet: leave the tray
        // untouched instead of flashing "synchronizing".
        SyncStatus::Syncing if s.phase == Some(SyncPhase::Scan) => None,
        SyncStatus::Offline => Some(TrayStatus::Offline),
        SyncStatus::Warning => Some(TrayStatus::Warning),
        SyncStatus::Error => Some(TrayStatus::Error),
        SyncStatus::Paused => Some(TrayStatus::Paused),
        SyncStatus::Running | SyncStatus::Syncing => {
            if s.settled {
                Some(TrayStatus::Synchronized)
            } else {
                Some(TrayStatus::Synchronizing)
            }
        }
        SyncStatus::Unconfigured => Some(TrayStatus::Inactive),
    }
}

/// Account dashboard data (email, plan, storage usage). `stale` marks a
/// cached fallback: the live fetch failed and the values are the last
/// known ones.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountUi {
    pub email: String,
    pub display_name: Option<String>,
    pub used_space: u64,
    pub max_space: u64,
    pub plan: String,
    #[serde(default)]
    pub stale: bool,
    /// Unix seconds of the successful fetch that produced these values
    /// (kept on the stale fallback so the UI can show "last updated").
    #[serde(default)]
    pub updated_at: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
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
    /// A CLI version check is in flight (the login footer shows a spinner).
    #[serde(default)]
    pub cli_checking: bool,
    pub sync: Option<SyncState>,
    /// A SetPair request is running its CLI probes; disable double submits.
    #[serde(default)]
    pub pair_busy: bool,
    /// Account dashboard panel; None hides it (no session in the keyring,
    /// or the fetch never succeeded).
    #[serde(default)]
    pub account: Option<AccountUi>,
    /// Ready-to-load URL of the local profile image (avatar), with the
    /// install generation baked into the query so the UI reloads the
    /// image even when the path itself did not change. None shows the
    /// silhouette fallback.
    #[serde(default)]
    pub profile_image_url: Option<String>,
    /// Error from the last profile image operation (pick or removal);
    /// shown inside the profile popup, separate from the general
    /// `error` used by sync/CLI/login failures.
    #[serde(default)]
    pub profile_error: Option<String>,
    /// Selective sync picker state (listing data, busy flag, errors).
    #[serde(default)]
    pub exclusion_picker: ExclusionPickerUi,
}

impl From<rusty_drive_core::AccountInfo> for AccountUi {
    fn from(info: rusty_drive_core::AccountInfo) -> Self {
        Self {
            email: info.email,
            display_name: info.display_name,
            used_space: info.used_space,
            max_space: info.max_space,
            plan: info.plan,
            stale: false,
            updated_at: None,
        }
    }
}

impl UiState {
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("UiState serialization cannot fail")
    }
}
