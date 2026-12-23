//! Browser login attempt.
//!
//! Spawns `auth login --json`, streams stdout to find the sign-in URL, and
//! supports process-group cancellation and exit classification. The CLI
//! opens the browser itself; the URL is surfaced for copy/paste and a
//! manual "open" fallback. The URL is sensitive: it is never logged.

use std::collections::VecDeque;
use std::path::Path;
use std::time::Duration;

use tokio::io::AsyncReadExt;
use tokio::process::{Child, ChildStderr, ChildStdout};

use crate::argv;
use crate::errors::{CliErrorKind, Error, Result, classify};
use crate::subprocess::{
    CliEnv, SpawnMode, build_command, kill_group_if_running, kill_process_group, tail_chars,
};

/// Capped stderr accumulator: keeps at most the trailing bytes needed for
/// `cap_chars` characters (UTF-8 uses at most 4 bytes per character).
#[doc(hidden)]
pub struct StderrBuf {
    #[doc(hidden)]
    pub buf: VecDeque<u8>,
    cap_chars: usize,
}

impl StderrBuf {
    #[doc(hidden)]
    pub fn new(stderr_cap: usize) -> Self {
        Self {
            buf: VecDeque::new(),
            cap_chars: stderr_cap.max(512),
        }
    }

    #[doc(hidden)]
    pub fn push(&mut self, chunk: &[u8]) {
        self.buf.extend(chunk);
        let max_bytes = self.cap_chars.saturating_mul(4);
        while self.buf.len() > max_bytes {
            self.buf.pop_front();
        }
    }

    /// Whole retained stderr as a lossy string (capped at the configured
    /// limit, not just the tail).
    #[doc(hidden)]
    pub fn full(&self) -> String {
        let (a, b) = self.buf.as_slices();
        let mut bytes = Vec::with_capacity(a.len() + b.len());
        bytes.extend_from_slice(a);
        bytes.extend_from_slice(b);
        String::from_utf8_lossy(&bytes).into_owned()
    }

    #[doc(hidden)]
    pub fn tail(&mut self) -> String {
        let bytes = self.buf.make_contiguous();
        let s = String::from_utf8_lossy(bytes);
        tail_chars(&s, self.cap_chars)
    }
}

/// Capped line splitter over the child's stdout: bytes accumulate in a
/// bounded carry buffer until a newline, and exceeding the cap returns
/// [`Error::OutputOverflow`] instead of growing without bound.
struct CappedLines {
    stdout: ChildStdout,
    carry: Vec<u8>,
    cap: usize,
    /// `carry[..scanned]` has no newline (already searched).
    scanned: usize,
}

impl CappedLines {
    fn new(stdout: ChildStdout, cap: usize) -> Self {
        Self {
            stdout,
            carry: Vec::new(),
            cap,
            scanned: 0,
        }
    }

    async fn read_chunk(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.stdout.read(buf).await
    }

    /// Append a chunk and return every complete line it finished. Only the
    /// bytes past the last newline are searched on each call, so a very
    /// long line costs one pass total, not one pass per chunk.
    fn push(&mut self, chunk: &[u8]) -> Result<Vec<String>> {
        self.carry.extend_from_slice(chunk);
        let mut lines = Vec::new();
        loop {
            let rest = &self.carry[self.scanned..];
            let Some(pos) = rest.iter().position(|&b| b == b'\n') else {
                self.scanned = self.carry.len();
                break;
            };
            let end = self.scanned + pos;
            if end > self.cap {
                return Err(Error::OutputOverflow(self.cap));
            }
            let mut line: Vec<u8> = self.carry.drain(..=end).collect();
            line.pop();
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            lines.push(String::from_utf8_lossy(&line).into_owned());
            self.scanned = 0;
        }
        if self.carry.len() > self.cap {
            return Err(Error::OutputOverflow(self.cap));
        }
        Ok(lines)
    }

    /// Trailing bytes at EOF as a final unterminated line.
    fn finish(&mut self) -> Result<Option<String>> {
        if self.carry.is_empty() {
            return Ok(None);
        }
        if self.carry.len() > self.cap {
            return Err(Error::OutputOverflow(self.cap));
        }
        let mut line = std::mem::take(&mut self.carry);
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        Ok(Some(String::from_utf8_lossy(&line).into_owned()))
    }
}

pub struct LoginAttempt {
    child: Option<Child>,
    stdout: Option<CappedLines>,
    stderr: Option<ChildStderr>,
    stderr_buf: StderrBuf,
    stderr_eof: bool,
    reaped: bool,
    /// URL observed while draining; surfaced by the next
    /// [`wait_for_sign_in_url`](Self::wait_for_sign_in_url) call.
    pending_url: Option<String>,
}

impl LoginAttempt {
    pub(crate) async fn spawn(
        binary: &Path,
        env: &CliEnv,
        mode: SpawnMode,
        stdout_cap: usize,
        stderr_cap: usize,
    ) -> Result<Self> {
        let mut child = build_command(mode, binary, &argv::auth_login(), env).spawn()?;
        let stdout = child.stdout.take().expect("stdout piped");
        let stderr = child.stderr.take().expect("stderr piped");
        Ok(Self {
            child: Some(child),
            stdout: Some(CappedLines::new(stdout, stdout_cap)),
            stderr: Some(stderr),
            stderr_buf: StderrBuf::new(stderr_cap),
            stderr_eof: false,
            reaped: false,
            pending_url: None,
        })
    }

    /// A completed, successful attempt (for `InMemoryCli` and tests).
    #[doc(hidden)]
    #[cfg(any(test, feature = "test-support"))]
    pub fn fake() -> Self {
        Self {
            child: None,
            stdout: None,
            stderr: None,
            stderr_buf: StderrBuf::new(0),
            stderr_eof: true,
            reaped: true,
            pending_url: None,
        }
    }

    /// Stream stdout until the sign-in URL appears or the child exits.
    /// Returns `None` when the child exited without emitting one. Stderr is
    /// drained concurrently into a capped buffer so a verbose child cannot
    /// block on a full stderr pipe.
    pub async fn wait_for_sign_in_url(&mut self) -> Result<Option<String>> {
        if let Some(url) = self.pending_url.take() {
            return Ok(Some(url));
        }
        loop {
            let Self {
                stdout,
                stderr,
                stderr_buf,
                stderr_eof,
                ..
            } = self;
            if stdout.is_none() {
                return Ok(None);
            }
            let stderr_active = !*stderr_eof && stderr.is_some();
            let mut out_chunk = [0u8; 8192];
            let mut err_chunk = [0u8; 8192];
            if !stderr_active {
                let read = match stdout.as_mut() {
                    Some(reader) => reader.read_chunk(&mut out_chunk).await,
                    None => Ok(0),
                };
                let n = read.map_err(|e| Error::Other(format!("Reading login output: {e}")))?;
                let Some(reader) = stdout.as_mut() else {
                    return Ok(None);
                };
                if n == 0 {
                    let last = reader.finish()?;
                    *stdout = None;
                    if let Some(line) = last {
                        if let Some(url) = extract_sign_in_url(&line) {
                            return Ok(Some(url));
                        }
                    }
                    return Ok(None);
                }
                for line in reader.push(&out_chunk[..n])? {
                    if let Some(url) = extract_sign_in_url(&line) {
                        return Ok(Some(url));
                    }
                }
                continue;
            }
            tokio::select! {
                read = async {
                    match stdout.as_mut() {
                        Some(reader) => reader.read_chunk(&mut out_chunk).await,
                        None => Ok(0),
                    }
                } => {
                    let n = read.map_err(|e| Error::Other(format!("Reading login output: {e}")))?;
                    let Some(reader) = stdout.as_mut() else {
                        return Ok(None);
                    };
                    if n == 0 {
                        let last = reader.finish()?;
                        *stdout = None;
                        if let Some(line) = last {
                            if let Some(url) = extract_sign_in_url(&line) {
                                return Ok(Some(url));
                            }
                        }
                        return Ok(None);
                    }
                    let lines = reader.push(&out_chunk[..n])?;
                    for line in lines {
                        if let Some(url) = extract_sign_in_url(&line) {
                            return Ok(Some(url));
                        }
                    }
                }
                read = async {
                    match stderr.as_mut() {
                        Some(stderr) => stderr.read(&mut err_chunk).await,
                        None => Ok(0),
                    }
                }, if stderr_active => {
                    match read {
                        Ok(0) | Err(_) => {
                            *stderr_eof = true;
                            *stderr = None;
                        }
                        Ok(n) => stderr_buf.push(&err_chunk[..n]),
                    }
                }
            }
        }
    }

    /// Drain pending output while the child runs: stderr goes into the
    /// capped buffer, stdout lines are consumed (a sign-in URL found there
    /// is stashed for a later [`wait_for_sign_in_url`](Self::wait_for_sign_in_url)
    /// call). Resolves when both pipes are closed.
    ///
    /// Dropping the returned future early leaves the login child running and
    /// is safe to re-arm repeatedly in a `tokio::select!` loop with a sleep
    /// arm: all partial-line and stderr state lives on the attempt.
    pub async fn drain(&mut self) {
        loop {
            let stdout_active = self.stdout.is_some();
            let stderr_active = !self.stderr_eof && self.stderr.is_some();
            if !stdout_active && !stderr_active {
                return;
            }
            let mut out_chunk = [0u8; 8192];
            let mut err_chunk = [0u8; 8192];
            tokio::select! {
                read = async {
                    match self.stdout.as_mut() {
                        Some(reader) => reader.read_chunk(&mut out_chunk).await,
                        None => Ok(0),
                    }
                }, if stdout_active => {
                    match read {
                        Ok(0) | Err(_) => {
                            if let Some(reader) = self.stdout.as_mut() {
                                if let Ok(Some(line)) = reader.finish() {
                                    self.note_line(&line);
                                }
                            }
                            self.stdout = None;
                        }
                        Ok(n) => {
                            let lines = match self.stdout.as_mut() {
                                Some(reader) => reader.push(&out_chunk[..n]),
                                None => Ok(Vec::new()),
                            };
                            match lines {
                                Ok(lines) => {
                                    for line in lines {
                                        self.note_line(&line);
                                    }
                                }
                                Err(_) => {
                                    // Overlong stdout line: stop consuming
                                    // stdout (bounded memory) and keep
                                    // draining stderr.
                                    self.stdout = None;
                                }
                            }
                        }
                    }
                }
                read = async {
                    match self.stderr.as_mut() {
                        Some(stderr) => stderr.read(&mut err_chunk).await,
                        None => Ok(0),
                    }
                }, if stderr_active => {
                    match read {
                        Ok(0) | Err(_) => {
                            self.stderr_eof = true;
                            self.stderr = None;
                        }
                        Ok(n) => self.stderr_buf.push(&err_chunk[..n]),
                    }
                }
            }
        }
    }

    fn note_line(&mut self, line: &str) {
        if self.pending_url.is_none() {
            self.pending_url = extract_sign_in_url(line);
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
            stdout,
            stderr,
            stderr_buf,
            stderr_eof,
            reaped,
            ..
        } = &mut self;

        let mut child_done = child.is_none();
        let mut status: Option<std::process::ExitStatus> = None;
        let mut grace_deadline: Option<tokio::time::Instant> = None;

        loop {
            let stderr_active = !*stderr_eof && stderr.is_some();
            let stdout_active = stdout.is_some();
            if child_done && !stdout_active && !stderr_active {
                break;
            }
            if child_done && grace_deadline.is_none() {
                grace_deadline = Some(tokio::time::Instant::now() + Duration::from_secs(5));
            }
            let mut out_chunk = [0u8; 8192];
            let mut err_chunk = [0u8; 8192];
            let timeout = async {
                match grace_deadline {
                    Some(deadline) => tokio::time::sleep_until(deadline).await,
                    None => std::future::pending::<()>().await,
                }
            };
            tokio::select! {
                read = async {
                    match stderr.as_mut() {
                        Some(stderr) => stderr.read(&mut err_chunk).await,
                        None => Ok(0),
                    }
                }, if stderr_active => {
                    match read {
                        Ok(0) | Err(_) => {
                            *stderr_eof = true;
                            *stderr = None;
                        }
                        Ok(n) => stderr_buf.push(&err_chunk[..n]),
                    }
                }
                read = async {
                    match stdout.as_mut() {
                        Some(reader) => reader.read_chunk(&mut out_chunk).await,
                        None => Ok(0),
                    }
                }, if stdout_active => {
                    match read {
                        Ok(0) | Err(_) => {
                            *stdout = None;
                        }
                        Ok(n) => {
                            if let Some(reader) = stdout.as_mut() {
                                reader.push(&out_chunk[..n])?;
                            }
                        }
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
        let stderr_full = stderr_buf.full();
        let stderr_tail = stderr_buf.tail();

        let success = status.as_ref().map(|s| s.success()).unwrap_or(true);
        let code = status.as_ref().and_then(|s| s.code());
        let kind = if success {
            CliErrorKind::Generic
        } else {
            classify(&stderr_full)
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
#[doc(hidden)]
pub fn extract_sign_in_url(line: &str) -> Option<String> {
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
