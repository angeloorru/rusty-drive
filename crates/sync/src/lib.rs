//! Two-way sync engine between a local folder and the cloud.
//!
//! Design (see the plan and `docs/cli-surface.md`): three-way baseline
//! diffing (`plan`), watcher-as-hint (`watch`), trash-only deletions,
//! staged downloads with atomic applies (`execute`), and an actor that
//! polls the remote and drains an operation queue (`engine`). Permanent
//! deletion does not exist anywhere in this crate.

pub mod engine;
pub mod execute;
pub mod model;
pub mod plan;
pub mod scan;
pub mod state;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    State(#[from] state::StateError),
    #[error(transparent)]
    Core(#[from] rusty_drive_core::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("invalid remote path: {0}")]
    Path(String),
    #[error("conflict: {0}")]
    Conflict(String),
    #[error("local sync folder is missing")]
    LocalRootMissing,
    #[error("{0}")]
    Other(String),
}

impl Error {
    /// CLI error classification, when the failure came from the CLI.
    pub fn kind(&self) -> Option<rusty_drive_core::CliErrorKind> {
        match self {
            Error::Core(e) => e.kind(),
            _ => None,
        }
    }

    /// Offline-class failure: the CLI reported a network error, or it hung
    /// until the command timeout (blackholed network).
    pub fn is_offline(&self) -> bool {
        matches!(self, Error::Core(e) if e.is_offline())
    }
}

pub type Result<T> = std::result::Result<T, Error>;
