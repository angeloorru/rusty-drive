//! CLI version freshness: which official Proton Drive CLI version this
//! build was tested against, and how the installed version compares.
//!
//! The tested version comes from the repo-root `cli-tested.txt`, embedded
//! at build time (no network calls at runtime).

use serde::{Deserialize, Serialize};

/// CLI version this build was verified against (repo-root cli-tested.txt).
pub const CLI_TESTED_VERSION: &str = env!("PDW_CLI_TESTED_VERSION");

/// How the installed CLI version compares to the tested version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CliFreshness {
    /// Installed matches the tested version.
    Current,
    /// Installed is older than tested: the user should update the CLI.
    Outdated,
    /// Installed is newer than tested: untested surface.
    Newer,
}

/// Compare an installed version (already stripped of build metadata, e.g.
/// `Surface::version`) with the tested version. Dotted numeric components
/// only, compared zero-padded so `0.9` equals `0.9.0`. Returns `None`
/// when either side is unparseable: unknown must not show a misleading
/// banner.
pub fn freshness(installed: &str, tested: &str) -> Option<CliFreshness> {
    let mut a = parse_dotted(installed)?;
    let mut b = parse_dotted(tested)?;
    let n = a.len().max(b.len());
    a.resize(n, 0);
    b.resize(n, 0);
    use std::cmp::Ordering;
    Some(match a.cmp(&b) {
        Ordering::Less => CliFreshness::Outdated,
        Ordering::Equal => CliFreshness::Current,
        Ordering::Greater => CliFreshness::Newer,
    })
}

/// Split into numeric components, zero-padded to the longer length.
fn parse_dotted(s: &str) -> Option<Vec<u64>> {
    let parts: Vec<&str> = s.split('.').collect();
    if parts.is_empty() || parts.iter().any(|p| p.is_empty()) {
        return None;
    }
    parts.iter().map(|p| p.parse().ok()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn current_when_equal() {
        assert_eq!(freshness("0.9.0", "0.9.0"), Some(CliFreshness::Current));
    }

    #[test]
    fn outdated_when_installed_older() {
        assert_eq!(freshness("0.8.9", "0.9.0"), Some(CliFreshness::Outdated));
    }

    #[test]
    fn newer_when_installed_newer() {
        assert_eq!(freshness("0.9.1", "0.9.0"), Some(CliFreshness::Newer));
        assert_eq!(freshness("0.10.0", "0.9.0"), Some(CliFreshness::Newer));
    }

    #[test]
    fn zero_padded_components_compare_equal() {
        assert_eq!(freshness("0.9", "0.9.0"), Some(CliFreshness::Current));
    }

    #[test]
    fn unparseable_versions_are_none() {
        for (a, b) in [
            ("", "0.9.0"),
            ("0.9.0-rc1", "0.9.0"),
            ("abc", "0.9.0"),
            ("0.9.0", ""),
            ("0.9.0", "x.y.z"),
        ] {
            assert_eq!(freshness(a, b), None, "{a:?} vs {b:?}");
        }
    }

    #[test]
    fn tested_constant_matches_the_pin() {
        assert_eq!(
            freshness("0.9.0", CLI_TESTED_VERSION),
            Some(CliFreshness::Current)
        );
    }
}
