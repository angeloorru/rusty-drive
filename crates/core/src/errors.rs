//! Error type and CLI error classification.

use std::fmt;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("Proton Drive CLI not found ({0})")]
    CliNotFound(String),

    #[error("Failed to launch the CLI: {0}")]
    Launch(#[from] std::io::Error),

    #[error("CLI exited with code {code:?} ({kind}): {stderr}")]
    CliFailed {
        code: Option<i32>,
        kind: CliErrorKind,
        stderr: String,
    },

    #[error("CLI output was not valid JSON: {0}")]
    Json(#[from] serde_json::Error),

    #[error("CLI JSON output did not match the expected schema: {0}")]
    Schema(String),

    #[error("CLI output exceeded the {0}-byte cap")]
    OutputOverflow(usize),

    #[error("Operation timed out")]
    Timeout,

    #[error("Operation cancelled")]
    Cancelled,

    #[error("Invalid remote path: {0}")]
    InvalidPath(String),

    #[error("Invalid name: {0}")]
    InvalidName(String),

    #[error("{0}")]
    Other(String),
}

/// Classification of a failed CLI run, derived from stderr text and exit
/// code. Substring-based and conservative: unmatched text falls back to
/// [`CliErrorKind::Generic`] so callers never misread an unknown failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CliErrorKind {
    NotAuthenticated,
    Keyring,
    Offline,
    Throttled,
    Quota,
    NotFound,
    Generic,
}

impl fmt::Display for CliErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            Self::NotAuthenticated => "not authenticated",
            Self::Keyring => "keyring",
            Self::Offline => "offline",
            Self::Throttled => "throttled",
            Self::Quota => "quota",
            Self::NotFound => "not found",
            Self::Generic => "unknown",
        };
        f.write_str(s)
    }
}

/// Classify a failed CLI run from its stderr (lowercased for matching).
pub fn classify(exit_code: Option<i32>, stderr: &str) -> CliErrorKind {
    let s = stderr.to_lowercase();

    let rules: &[(CliErrorKind, &[&str])] = &[
        (
            CliErrorKind::Keyring,
            &[
                "secret service",
                "keyring",
                "d-bus",
                "dbus",
                "cannot create an item",
                "locked collection",
                "autolaunch",
                "libsecret",
            ],
        ),
        (
            CliErrorKind::NotAuthenticated,
            &[
                "not authenticated",
                "not logged in",
                "need to login",
                "login first",
                "session expired",
                "unauthorized",
                "refresh token",
                "401",
            ],
        ),
        (
            CliErrorKind::Throttled,
            &["429", "rate limit", "too many requests", "throttl"],
        ),
        (
            CliErrorKind::Quota,
            &["quota", "insufficient", "storage limit"],
        ),
        (
            CliErrorKind::NotFound,
            &["not found", "no such file", "no such node", "404"],
        ),
        (
            CliErrorKind::Offline,
            &[
                "network",
                "offline",
                "enotfound",
                "etimedout",
                "econnrefused",
                "econnreset",
                "dns",
                "tls",
                "socket",
                "no route",
                "unreachable",
            ],
        ),
    ];

    for (kind, needles) in rules {
        if needles.iter().any(|n| s.contains(n)) {
            return *kind;
        }
    }

    // The CLI reports some transient failures (e.g. cache-lock contention
    // between concurrent invocations) as a bare "====...====" banner with
    // no message. Treat those as throttled so callers retry with backoff.
    let stripped: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    if !stripped.is_empty() && stripped.chars().all(|c| c == '=') {
        return CliErrorKind::Throttled;
    }

    // Exit-code fallbacks once probed (see docs/cli-surface.md); for now
    // only the generic path remains.
    let _ = exit_code;
    CliErrorKind::Generic
}

impl Error {
    /// Convenience: is this error the "not authenticated" classification?
    pub fn is_not_authenticated(&self) -> bool {
        matches!(
            self,
            Error::CliFailed {
                kind: CliErrorKind::NotAuthenticated,
                ..
            }
        )
    }

    pub fn kind(&self) -> Option<CliErrorKind> {
        match self {
            Error::CliFailed { kind, .. } => Some(*kind),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_known_texts() {
        let cases: &[(&str, CliErrorKind)] = &[
            (
                "Cannot create an item in a locked collection",
                CliErrorKind::Keyring,
            ),
            ("Cannot autolaunch D-Bus without X11", CliErrorKind::Keyring),
            (
                "Session expired, please log in again",
                CliErrorKind::NotAuthenticated,
            ),
            // Exact probed 0.9.0 messages:
            ("You need to login first", CliErrorKind::NotAuthenticated),
            (
                "Node not found: __pdw_probe_does_not_exist__",
                CliErrorKind::NotFound,
            ),
            ("getaddrinfo ENOTFOUND api.proton.me", CliErrorKind::Offline),
            ("429 Too Many Requests", CliErrorKind::Throttled),
            ("Storage quota exceeded", CliErrorKind::Quota),
            ("No such node: /my-files/x", CliErrorKind::NotFound),
            ("something entirely unexpected", CliErrorKind::Generic),
            // Bare banner = transient CLI failure (cache-lock contention).
            (
                "========================================",
                CliErrorKind::Throttled,
            ),
        ];
        for (text, want) in cases {
            assert_eq!(classify(Some(1), text), *want, "text: {text}");
        }
    }

    #[test]
    fn auth_takes_precedence_over_offline() {
        // "token" plus network words should still read as auth.
        assert_eq!(
            classify(Some(1), "refresh token invalid: network error",),
            CliErrorKind::NotAuthenticated
        );
    }

    #[test]
    fn helpers_classify_offline_and_auth() {
        let offline = Error::CliFailed {
            code: Some(1),
            kind: CliErrorKind::Offline,
            stderr: "getaddrinfo ENOTFOUND api.proton.me".into(),
        };
        assert_eq!(offline.kind(), Some(CliErrorKind::Offline));
        assert!(!offline.is_not_authenticated());

        let auth = Error::CliFailed {
            code: Some(1),
            kind: CliErrorKind::NotAuthenticated,
            stderr: "You need to login first".into(),
        };
        assert!(auth.is_not_authenticated());

        assert_eq!(Error::Timeout.kind(), None);
        assert_eq!(Error::Other("x".into()).kind(), None);
    }

    #[test]
    fn display_messages_are_stable() {
        let e = Error::CliFailed {
            code: Some(1),
            kind: CliErrorKind::Generic,
            stderr: "boom".into(),
        };
        assert!(e.to_string().contains("boom"), "{}", e);
        assert_eq!(Error::Timeout.to_string(), "Operation timed out");
    }
}
