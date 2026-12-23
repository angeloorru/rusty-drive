//! Capabilities of the probed CLI version (see `docs/cli-surface.md`).
//!
//! The surface was probed against CLI 0.9.0. Newer versions run with the
//! same assumed surface and an "untested version" warning; the app can gate
//! individual features on these flags if a future CLI drops or changes a
//! command.

use crate::types::CliVersion;

#[derive(Debug, Clone)]
pub struct Surface {
    /// Semver-ish CLI version (e.g. "0.9.0"); empty if unparseable.
    pub version: String,
    /// True when this version matches the probed/tested range.
    pub known: bool,
    /// There is no `auth status` command; liveness uses `filesystem info`.
    pub has_auth_status: bool,
    pub has_create_folder: bool,
    pub has_rename: bool,
    pub has_move: bool,
    pub has_trash: bool,
    pub has_restore: bool,
    pub has_size: bool,
    pub has_list_type_filter: bool,
    pub has_skip_thumbnails: bool,
    /// Upload auto-skips files with identical content (CLI built-in).
    pub has_content_skip: bool,
    /// Permanent deletion commands exist in the CLI. The wrapper refuses to
    /// use them regardless of this flag.
    pub has_permanent_delete: bool,
}

impl Surface {
    pub fn from_cli_version(v: &CliVersion) -> Self {
        let version = extract_version(&v.cli);
        let known = is_known_version(&version);
        Self {
            version,
            known,
            has_auth_status: false,
            has_create_folder: true,
            has_rename: true,
            has_move: true,
            has_trash: true,
            has_restore: true,
            has_size: true,
            has_list_type_filter: true,
            has_skip_thumbnails: true,
            has_content_skip: true,
            has_permanent_delete: true,
        }
    }
}

/// The probed range is the 0.9 minor line; compare the major.minor pair
/// exactly so versions like 0.90.x or 0.99.x are not treated as known.
fn is_known_version(version: &str) -> bool {
    let mut parts = version.split('.');
    matches!((parts.next(), parts.next()), (Some("0"), Some("9")))
}

/// "cli-drive@0.9.0+75612299" -> "0.9.0"
fn extract_version(cli_banner: &str) -> String {
    let after_at = cli_banner.rsplit('@').next().unwrap_or(cli_banner);
    let before_plus = after_at.split('+').next().unwrap_or(after_at);
    before_plus.trim().to_owned()
}
