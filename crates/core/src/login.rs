//! Browser login attempt.
//!
//! Spawns `auth login --json`, streams stdout to find the sign-in URL, and
//! supports process-group cancellation and exit classification. The CLI
//! opens the browser itself; the URL is surfaced for copy/paste and a
//! manual "open" fallback. The URL is sensitive: it is never logged.

use std::path::Path;
use std::process::Stdio;

use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, ChildStderr, ChildStdout, Command};

use crate::argv;
use crate::errors::{CliErrorKind, Error, Result, classify};
use crate::subprocess::{CliEnv, SpawnMode, kill_process_group};

pub struct LoginAttempt {
    child: Option<Child>,
    lines: Option<tokio::io::Lines<BufReader<ChildStdout>>>,
    stderr: Option<ChildStderr>,
    stderr_cap: usize,
    stderr_tail: Option<String>,
    reaped: bool,
}

impl LoginAttempt {
    pub(crate) async fn spawn(
        binary: &Path,
        env: &CliEnv,
        mode: SpawnMode,
        stderr_cap: usize,
    ) -> Result<Self> {
        // Same command-line construction as SubprocessCli::run so the two
        // spawn paths cannot drift (FlatpakHost forwards env via
        // flatpak-spawn --env flags and keeps the host environment).
        let (program, args) =
            crate::subprocess::command_line(mode, binary, &argv::auth_login(), env);
        let mut cmd = Command::new(program);
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if mode == SpawnMode::Direct {
            for (key, value) in crate::subprocess::env_pairs(env) {
                cmd.env(key, value);
            }
        }
        #[cfg(unix)]
        {
            cmd.process_group(0);
        }
        let mut child = cmd.spawn()?;
        let stdout = child.stdout.take().expect("stdout piped");
        let stderr = child.stderr.take().expect("stderr piped");
        Ok(Self {
            child: Some(child),
            lines: Some(BufReader::new(stdout).lines()),
            stderr: Some(stderr),
            stderr_cap,
            stderr_tail: None,
            reaped: false,
        })
    }

    /// A completed, successful attempt (for `InMemoryCli` and tests).
    pub(crate) fn fake() -> Self {
        Self {
            child: None,
            lines: None,
            stderr: None,
            stderr_cap: 0,
            stderr_tail: None,
            reaped: true,
        }
    }

    /// Stream stdout until the sign-in URL appears or the child exits.
    /// Returns `None` when the child exited without emitting one.
    pub async fn wait_for_sign_in_url(&mut self) -> Result<Option<String>> {
        loop {
            let line = {
                let Some(lines) = self.lines.as_mut() else {
                    return Ok(None);
                };
                match lines.next_line().await {
                    Ok(Some(line)) => line,
                    Ok(None) => return Ok(None),
                    Err(e) => return Err(Error::Other(format!("reading login output: {e}"))),
                }
            };
            if let Some(url) = extract_sign_in_url(&line) {
                return Ok(Some(url));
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

    /// Wait for the child to exit and classify the outcome.
    pub async fn wait_exit(mut self) -> Result<LoginExit> {
        let status = match self.child.as_mut() {
            Some(child) => Some(child.wait().await?),
            None => None,
        };
        let stderr_tail = self.drain_stderr().await;
        self.reaped = true;

        let success = status.as_ref().map(|s| s.success()).unwrap_or(true);
        let code = status.as_ref().and_then(|s| s.code());
        let kind = if success {
            CliErrorKind::Generic
        } else {
            classify(code, &stderr_tail)
        };
        Ok(LoginExit {
            success,
            code,
            kind,
            stderr_tail,
        })
    }

    async fn drain_stderr(&mut self) -> String {
        if let Some(tail) = &self.stderr_tail {
            return tail.clone();
        }
        let Some(mut stderr) = self.stderr.take() else {
            return String::new();
        };
        use tokio::io::AsyncReadExt;
        let mut buf = Vec::new();
        let _ = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            stderr.read_to_end(&mut buf),
        )
        .await;
        let s = String::from_utf8_lossy(&buf);
        let tail: String = if s.chars().count() > self.stderr_cap.max(512) {
            s.chars()
                .rev()
                .take(self.stderr_cap.max(512))
                .collect::<String>()
                .chars()
                .rev()
                .collect()
        } else {
            s.into_owned()
        };
        self.stderr_tail = Some(tail.clone());
        tail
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
        if let Ok(Some(_)) = child.try_wait() {
            if let Some(pid) = child.id() {
                kill_process_group(pid);
            }
        }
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
        if let Some(url) = crate::parse::pick(&v, &["signInUrl", "url", "verificationUrl"])
            .and_then(serde_json::Value::as_str)
        {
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
