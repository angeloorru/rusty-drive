//! Login task: streams the sign-in URL, polls the liveness probe until
//! authenticated, and reports progress back to the service actor.

use std::sync::Arc;
use std::time::Duration;

use rusty_drive_core::{CliErrorKind, DriveCli, SubprocessCli};
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::watch;
use tracing::{debug, error};

use super::Internal;

/// Overall login deadline: the user has this long to finish in the browser.
const LOGIN_DEADLINE: Duration = Duration::from_secs(300);
/// How often the liveness probe runs while waiting for sign-in.
const LIVENESS_INTERVAL: Duration = Duration::from_secs(2);
/// Grace period after liveness succeeds so the CLI can finish writing the
/// session before its login process is cancelled.
const SESSION_GRACE: Duration = Duration::from_secs(3);

/// Progress messages from the login task to the service actor. Every
/// message carries the attempt generation so stale tasks are ignored.
#[derive(Debug)]
#[doc(hidden)]
pub enum LoginEvent {
    Url { id: u64, url: String },
    Failed { id: u64, message: String },
    TimedOut { id: u64 },
    Succeeded { id: u64 },
}

impl LoginEvent {
    pub(super) fn id(&self) -> u64 {
        match self {
            Self::Url { id, .. }
            | Self::Failed { id, .. }
            | Self::TimedOut { id }
            | Self::Succeeded { id } => *id,
        }
    }
}

enum FirstStep {
    Url(rusty_drive_core::Result<Option<String>>),
    Cancelled,
    TimedOut,
}

/// Watches a running `auth login`: streams the sign-in URL, then polls the
/// liveness probe until authenticated (or the child exits unsuccessfully).
/// The task owns the attempt exclusively; cancellation arrives through the
/// watch channel and kills the child locally.
pub(super) async fn login_task(
    id: u64,
    mut attempt: rusty_drive_core::login::LoginAttempt,
    liveness_cli: Arc<SubprocessCli>,
    internal: UnboundedSender<Internal>,
    mut cancel: watch::Receiver<bool>,
) {
    let deadline = tokio::time::Instant::now() + LOGIN_DEADLINE;

    let first = tokio::select! {
        res = attempt.wait_for_sign_in_url() => FirstStep::Url(res),
        _ = cancel.changed() => FirstStep::Cancelled,
        _ = tokio::time::sleep_until(deadline) => FirstStep::TimedOut,
    };
    let url = match first {
        FirstStep::Cancelled => {
            attempt.cancel();
            return;
        }
        FirstStep::TimedOut => {
            attempt.cancel();
            let _ = internal.send(Internal::Login(LoginEvent::TimedOut { id }));
            return;
        }
        FirstStep::Url(Ok(url)) => url,
        FirstStep::Url(Err(e)) => {
            error!(error = %e, "reading login output");
            None
        }
    };

    if let Some(url) = url {
        debug!("sign-in URL available");
        if internal
            .send(Internal::Login(LoginEvent::Url { id, url }))
            .is_err()
        {
            attempt.cancel();
            return;
        }
    }

    // Poll liveness periodically. Also watch the child exit and the deadline.
    loop {
        let cancelled = tokio::select! {
            _ = tokio::time::sleep(LIVENESS_INTERVAL) => false,
            _ = cancel.changed() => true,
            _ = tokio::time::sleep_until(deadline) => {
                attempt.cancel();
                let _ = internal.send(Internal::Login(LoginEvent::TimedOut { id }));
                return;
            }
        };
        if cancelled {
            attempt.cancel();
            return;
        }

        if !attempt.is_running() {
            match attempt.wait_exit().await {
                Ok(exit) if exit.success => {
                    let _ = internal.send(Internal::Login(LoginEvent::Succeeded { id }));
                }
                Ok(exit) => {
                    let message = match exit.kind {
                        CliErrorKind::Keyring => {
                            "Login failed: no usable keyring. See help.".into()
                        }
                        other => format!("Login failed ({other}): {}", exit.stderr_tail),
                    };
                    let _ = internal.send(Internal::Login(LoginEvent::Failed { id, message }));
                }
                Err(e) => {
                    let _ = internal.send(Internal::Login(LoginEvent::Failed {
                        id,
                        message: e.to_string(),
                    }));
                }
            }
            return;
        }

        match liveness_cli.is_authenticated().await {
            Ok(true) => {
                // Give the CLI a moment to finish writing the session
                // before cancelling its login process.
                let cancelled = tokio::select! {
                    _ = tokio::time::sleep(SESSION_GRACE) => false,
                    _ = cancel.changed() => true,
                };
                if cancelled {
                    attempt.cancel();
                    return;
                }
                if attempt.is_running() {
                    attempt.cancel();
                }
                let _ = internal.send(Internal::Login(LoginEvent::Succeeded { id }));
                return;
            }
            Ok(false) => {}
            Err(e) => {
                debug!(error = %e, "liveness probe during login");
            }
        }

        if tokio::time::Instant::now() > deadline {
            attempt.cancel();
            let _ = internal.send(Internal::Login(LoginEvent::TimedOut { id }));
            return;
        }
    }
}
