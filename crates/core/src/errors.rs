//! Error type and CLI error classification.

use std::fmt;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("Failed to launch the CLI: {0}")]
    Launch(#[from] std::io::Error),

    #[error("CLI exited with code {code:?} ({kind}): {stderr}")]
    CliFailed {
        code: Option<i32>,
        kind: CliErrorKind,
        stderr: String,
    },

    #[error("CLI JSON output did not match the expected schema: {0}")]
    Schema(String),

    #[error("CLI output exceeded the {0}-byte cap")]
    OutputOverflow(usize),

    #[error("Operation timed out")]
    Timeout,

    #[error("Invalid remote path: {0}")]
    InvalidPath(String),

    #[error("Invalid name: {0}")]
    InvalidName(String),

    #[error("{0}")]
    Other(String),
}

/// Classification of a failed CLI run, derived from stderr text. Phrase and
/// standalone-token matching, conservative: unmatched text falls back to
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
pub fn classify(stderr: &str) -> CliErrorKind {
    let s = stderr.to_lowercase();

    // Phrase rules match whole words/phrases only, so a keyword embedded
    // in a longer word does not trigger a category. NotFound is checked
    // first so a path like `/my-files/keyring` or `/my-files/quota` in a
    // not-found message is classified by the message, not by the path.
    let rules: &[(CliErrorKind, &[&str])] = &[
        (
            CliErrorKind::NotFound,
            &["not found", "no such file", "no such node"],
        ),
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
            ],
        ),
        (
            CliErrorKind::Throttled,
            &[
                "rate limit",
                "rate limited",
                "rate limiting",
                "rate limits",
                "too many requests",
                "throttle",
                "throttled",
                "throttling",
            ],
        ),
        (
            CliErrorKind::Quota,
            &["quota", "insufficient", "storage limit"],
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
        if needles.iter().any(|n| contains_phrase(&s, n)) {
            return *kind;
        }
    }

    // HTTP status codes match only as standalone tokens so filenames like
    // `IMG_401.jpg` or `photo-429.jpg` do not trigger them.
    let codes: &[(CliErrorKind, &str)] = &[
        (CliErrorKind::NotAuthenticated, "401"),
        (CliErrorKind::Throttled, "429"),
        (CliErrorKind::NotFound, "404"),
    ];
    for (kind, code) in codes {
        if contains_standalone(&s, code) {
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

    CliErrorKind::Generic
}

/// True when `needle` occurs in `haystack` as a whole phrase: the characters
/// directly before and after it are non-alphanumeric (or the string starts
/// or ends there).
fn contains_phrase(haystack: &str, needle: &str) -> bool {
    haystack.match_indices(needle).any(|(i, _)| {
        let before = haystack[..i].chars().next_back();
        let after = haystack[i + needle.len()..].chars().next();
        !before.is_some_and(char::is_alphanumeric) && !after.is_some_and(char::is_alphanumeric)
    })
}

/// True when `needle` occurs in `haystack` without alphanumeric or path-like
/// characters directly before or after it.
fn contains_standalone(haystack: &str, needle: &str) -> bool {
    haystack.match_indices(needle).any(|(i, _)| {
        let before = haystack[..i].chars().next_back();
        let after = haystack[i + needle.len()..].chars().next();
        !before.is_some_and(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | '-' | '/'))
            && !after.is_some_and(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | '-' | '/'))
    })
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

    /// Offline-class failure: the CLI reported a network error, or it hung
    /// until the command timeout (blackholed network: no RST, no refused).
    pub fn is_offline(&self) -> bool {
        self.kind() == Some(CliErrorKind::Offline) || matches!(self, Error::Timeout)
    }
}
