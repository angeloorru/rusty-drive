//! Browser login attempt.
//!
//! Spawns `auth login --json`, streams stdout to find the sign-in URL, and
//! supports process-group cancellation and exit classification. The CLI
//! opens the browser itself; the URL is surfaced for copy/paste and a
//! manual "open" fallback. The URL is sensitive: it is never logged.

use std::collections::VecDeque;
use std::path::Path;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::{Child, ChildStderr, ChildStdout};

use crate::argv;
use crate::errors::{CliErrorKind, Error, Result, classify};
use crate::subprocess::{
    CliEnv, SpawnMode, build_command, kill_group_if_running, kill_process_group, tail_chars,
};

/// Capped stderr accumulator: keeps at most the trailing bytes needed for
/// `cap_chars` characters (UTF-8 uses at most 4 bytes per character).
struct StderrBuf {
    buf: VecDeque<u8>,
    cap_chars: usize,
}

impl StderrBuf {
    fn new(stderr_cap: usize) -> Self {
        Self {
            buf: VecDeque::new(),
            cap_chars: stderr_cap.max(512),
        }
    }

    fn push(&mut self, chunk: &[u8]) {
        self.buf.extend(chunk);
        let max_bytes = self.cap_chars.saturating_mul(4);
        while self.buf.len() > max_bytes {
            self.buf.pop_front();
        }
    }

    fn tail(&mut self) -> String {
        let bytes = self.buf.make_contiguous();
        let s = String::from_utf8_lossy(bytes);
        tail_chars(&s, self.cap_chars)
    }
}

pub struct LoginAttempt {
    child: Option<Child>,
    lines: Option<tokio::io::Lines<BufReader<ChildStdout>>>,
    stderr: Option<ChildStderr>,
    stderr_buf: StderrBuf,
    stderr_eof: bool,
    reaped: bool,
}

impl LoginAttempt {
    pub(crate) async fn spawn(
        binary: &Path,
        env: &CliEnv,
        mode: SpawnMode,
        stderr_cap: usize,
    ) -> Result<Self> {
        let mut child = build_command(mode, binary, &argv::auth_login(), env).spawn()?;
        let stdout = child.stdout.take().expect("stdout piped");
        let stderr = child.stderr.take().expect("stderr piped");
        Ok(Self {
            child: Some(child),
            lines: Some(BufReader::new(stdout).lines()),
            stderr: Some(stderr),
            stderr_buf: StderrBuf::new(stderr_cap),
            stderr_eof: false,
            reaped: false,
        })
    }

    /// A completed, successful attempt (for `InMemoryCli` and tests).
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn fake() -> Self {
        Self {
            child: None,
            lines: None,
            stderr: None,
            stderr_buf: StderrBuf::new(0),
            stderr_eof: false,
            reaped: true,
        }
    }

    /// Stream stdout until the sign-in URL appears or the child exits.
    /// Returns `None` when the child exited without emitting one. Stderr is
    /// drained concurrently into a capped tail buffer so a verbose child
    /// cannot block on a full stderr pipe.
    pub async fn wait_for_sign_in_url(&mut self) -> Result<Option<String>> {
        let Self {
            lines,
            stderr,
            stderr_buf,
            stderr_eof,
            ..
        } = self;
        let Some(lines) = lines.as_mut() else {
            return Ok(None);
        };
        loop {
            if *stderr_eof || stderr.is_none() {
                match lines.next_line().await {
                    Ok(Some(line)) => {
                        if let Some(url) = extract_sign_in_url(&line) {
                            return Ok(Some(url));
                        }
                    }
                    Ok(None) => return Ok(None),
                    Err(e) => return Err(Error::Other(format!("Reading login output: {e}"))),
                }
                continue;
            }
            let mut chunk = [0u8; 8192];
            let Some(stderr) = stderr.as_mut() else {
                continue;
            };
            tokio::select! {
                line = lines.next_line() => {
                    match line {
                        Ok(Some(line)) => {
                            if let Some(url) = extract_sign_in_url(&line) {
                                return Ok(Some(url));
                            }
                        }
                        Ok(None) => return Ok(None),
                        Err(e) => return Err(Error::Other(format!("Reading login output: {e}"))),
                    }
                }
                read = stderr.read(&mut chunk) => {
                    match read {
                        Ok(0) | Err(_) => *stderr_eof = true,
                        Ok(n) => stderr_buf.push(&chunk[..n]),
                    }
                }
            }
        }
    }

    /// True while the login child is still running.
    pub fn is_running(&mut self) -> bool {
        match self.child.as_mut() {
            Some(child) => matches!(child.try_wait(), Ok(None)),
            None => false,
        }
    }

    /// Kill the whole login process group (cancellation).
    pub fn cancel(&mut self) {
        if let Some(child) = self.child.as_mut() {
            if let Some(pid) = child.id() {
                kill_process_group(pid);
            }
        }
    }

    /// Wait for the child to exit and classify the outcome. Remaining stdout
    /// and stderr are drained concurrently so the child cannot block on a
    /// full pipe before exiting.
    pub async fn wait_exit(mut self) -> Result<LoginExit> {
        let Self {
            child,
            lines,
            stderr,
            stderr_buf,
            stderr_eof,
            reaped,
        } = &mut self;

        let mut child_done = child.is_none();
        let mut status: Option<std::process::ExitStatus> = None;
        let mut grace_deadline: Option<tokio::time::Instant> = None;

        loop {
            let stderr_active = !*stderr_eof && stderr.is_some();
            let stdout_active = lines.is_some();
            if child_done && !stdout_active && !stderr_active {
                break;
            }
            if child_done && grace_deadline.is_none() {
                grace_deadline = Some(tokio::time::Instant::now() + Duration::from_secs(5));
            }
            let mut chunk = [0u8; 8192];
            let timeout = async {
                match grace_deadline {
                    Some(deadline) => tokio::time::sleep_until(deadline).await,
                    None => std::future::pending::<()>().await,
                }
            };
            tokio::select! {
                biased;
                read = async {
                    match stderr.as_mut() {
                        Some(stderr) => stderr.read(&mut chunk).await,
                        None => Ok(0),
                    }
                }, if stderr_active => {
                    match read {
                        Ok(0) | Err(_) => *stderr_eof = true,
                        Ok(n) => stderr_buf.push(&chunk[..n]),
                    }
                }
                line = async {
                    match lines.as_mut() {
                        Some(lines) => lines.next_line().await,
                        None => Ok(None),
                    }
                }, if stdout_active => {
                    match line {
                        Ok(Some(_)) => {}
                        Ok(None) | Err(_) => *lines = None,
                    }
                }
                res = async {
                    match child.as_mut() {
                        Some(child) => child.wait().await,
                        None => std::future::pending().await,
                    }
                }, if !child_done => {
                    status = Some(res?);
                    child_done = true;
                }
                _ = timeout, if grace_deadline.is_some() => break,
            }
        }
        *reaped = true;
        let stderr_tail = stderr_buf.tail();

        let success = status.as_ref().map(|s| s.success()).unwrap_or(true);
        let code = status.as_ref().and_then(|s| s.code());
        let kind = if success {
            CliErrorKind::Generic
        } else {
            classify(&stderr_tail)
        };
        Ok(LoginExit {
            success,
            code,
            kind,
            stderr_tail,
        })
    }
}

impl Drop for LoginAttempt {
    fn drop(&mut self) {
        if self.reaped {
            return;
        }
        let Some(child) = self.child.as_mut() else {
            return;
        };
        kill_group_if_running(child);
    }
}

/// Outcome of a finished login process.
#[derive(Debug, Clone)]
pub struct LoginExit {
    pub success: bool,
    pub code: Option<i32>,
    pub kind: CliErrorKind,
    pub stderr_tail: String,
}

/// Extract a sign-in URL from one stdout line: prefer a JSON field
/// (`signInUrl` and common aliases), fall back to the first `https://`
/// token in the raw text.
fn extract_sign_in_url(line: &str) -> Option<String> {
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(line.trim()) {
        if let Some(url) = crate::parse::opt_str(&v, &["signInUrl", "url", "verificationUrl"]) {
            let url = url.trim();
            if url.starts_with("https://") {
                return Some(url.to_owned());
            }
        }
    }
    raw_https_token(line)
}

fn raw_https_token(line: &str) -> Option<String> {
    let idx = line.find("https://")?;
    let rest = &line[idx..];
    let end = rest
        .find(|c: char| c.is_whitespace() || c == '"' || c == '\'' || c == ',' || c == '}')
        .unwrap_or(rest.len());
    let url = rest[..end].trim_end_matches([')', ']', ';']);
    if url.starts_with("https://") {
        Some(url.to_owned())
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_url_from_json_and_raw_lines() {
        assert_eq!(
            extract_sign_in_url(r#"{"signInUrl":"https://account.proton.me/login?x=1"}"#),
            Some("https://account.proton.me/login?x=1".into())
        );
        assert_eq!(
            extract_sign_in_url("Visit https://account.proton.me/a?b=1 to continue"),
            Some("https://account.proton.me/a?b=1".into())
        );
        assert_eq!(extract_sign_in_url("no url here"), None);
        // Non-https URLs are rejected.
        assert_eq!(
            extract_sign_in_url(r#"{"url":"http://insecure.example.com"}"#),
            None
        );
        // Null or wrong-typed aliases fall through to later ones.
        assert_eq!(
            extract_sign_in_url(
                r#"{"signInUrl":null,"url":"https://account.proton.me/login?x=2"}"#
            ),
            Some("https://account.proton.me/login?x=2".into())
        );
    }

    #[test]
    fn stderr_buffer_is_bounded_and_keeps_tail() {
        let mut buf = StderrBuf::new(512);
        buf.push(&vec![b'a'; 100_000]);
        assert_eq!(buf.buf.len(), 512 * 4);
        assert_eq!(buf.tail().chars().count(), 512);
        let mut small = StderrBuf::new(0);
        small.push(b"hello");
        assert_eq!(small.tail(), "hello");
    }

    #[tokio::test]
    async fn fake_attempt_behaves_completed() {
        let mut attempt = LoginAttempt::fake();
        assert!(!attempt.is_running());
        assert_eq!(attempt.wait_for_sign_in_url().await.unwrap(), None);
        attempt.cancel(); // no-op, must not panic
        let exit = attempt.wait_exit().await.unwrap();
        assert!(exit.success);
    }
}
