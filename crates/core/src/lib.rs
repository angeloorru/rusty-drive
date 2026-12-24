//! Typed wrapper around the official CLI client.
//!
//! The wrapper shells out to the official `proton-drive` binary (see
//! `docs/cli-surface.md` for the probed command surface) and never invokes
//! permanent deletion (`filesystem delete`, `empty-trash` are refused at
//! the API level by simply not existing here).
//!
//! One deliberate exception to "never speaks the cloud API directly":
//! the [`account`] module reads the CLI's stored session from the OS
//! keyring and queries Proton's user endpoint for the account dashboard
//! (email, plan, storage usage). It is strictly read-only; it never
//! refreshes tokens, because Proton refresh tokens are single-use and the
//! CLI deletes its session when a refresh fails.
//!
//! `async fn` is used in the [`cli::DriveCli`] trait deliberately: the trait
//! is consumed generically (impls are concrete types), never as a `dyn`
//! object, so the auto-trait-bounds limitation of the
//! `async_fn_in_trait` lint does not apply.

#![allow(async_fn_in_trait)]

pub mod account;
pub mod argv;
pub mod cli;
pub mod errors;
pub mod keyring;
pub mod locate;
pub mod login;
#[cfg(any(test, feature = "test-support"))]
pub mod mock;
pub mod parse;
pub mod remote_path;
pub mod secret;
pub mod subprocess;
pub mod surface;
pub mod types;

pub use account::AccountInfo;
pub use cli::DriveCli;
pub use errors::{CliErrorKind, Error, Result};
pub use remote_path::RemotePath;
pub use subprocess::SubprocessCli;
pub use types::{
    CliVersion, DownloadFileStrategy, DownloadFolderStrategy, DownloadOpts, NodeType, RemoteNode,
    TransferFailure, TransferOp, TransferSkip, TransferSummary, UploadFileStrategy,
    UploadFolderStrategy, UploadOpts,
};
