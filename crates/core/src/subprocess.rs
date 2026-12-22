//! `SubprocessCli`: the real CLI binary behind a [`DriveCli`] implementation.
//!
//! Process management rules:
//! - The child is spawned in its own process group; cancellation (dropping
//!   the future) kills the whole group, so no orphaned CLI survives.
//! - stdout/stderr are read concurrently with hard caps; overflowing output
//!   is an error, not an unbounded buffer.
//! - Non-transfer commands have a timeout (120 s default); transfers have
//!   none, only cancellation, because large uploads take as long as they
//!   take.
//! - Environment overrides ([`CliEnv`]) are applied to every invocation,
//!   including login.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::{Child, Command};

use crate::argv;
use crate::cli::DriveCli;
use crate::errors::{Error, Result, classify};
use crate::login::LoginAttempt;
use crate::parse;
use crate::remote_path::RemotePath;
use crate::types::{CliVersion, DownloadOpts, RemoteNode, TransferSummary, UploadOpts};

pub const DEFAULT_STDOUT_CAP: usize = 64 * 1024 * 1024; // 64 MiB
pub const DEFAULT_STDERR_CAP: usize = 1024 * 1024; // 1 MiB
pub const DEFAULT_COMMAND_TIMEOUT: Duration = Duration::from_secs(120);

/// Environment overrides applied to every CLI invocation.
#[derive(Debug, Clone, Default)]
pub struct CliEnv {
    /// `PROTON_DRIVE_CREDENTIALS_STORE`, e.g. `"pass"`. Applied to every
    /// invocation including login so sessions stay in one store. `None`
    /// inherits the environment (default: OS keyring via libsecret).
    pub credentials_store: Option<String>,
    /// `PROTON_DRIVE_CACHE_DIR`.
    pub cache_dir: Option<PathBuf>,
    /// `PROTON_DRIVE_LOG_LEVEL`.
    pub log_level: Option<String>,
    /// Additional environment variables applied to every invocation.
    /// Primarily a test hook (mock scenario selection); applied last.
    pub extra_env: Vec<(std::ffi::OsString, std::ffi::OsString)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RunKind {
    /// Quick metadata command: the command timeout applies.
    Command,
    /// Upload/download: no timeout, only cancellation.
    Transfer,
}

pub struct SubprocessCli {
    path: PathBuf,
    env: CliEnv,
    stdout_cap: usize,
    stderr_cap: usize,
    command_timeout: Duration,
}

impl SubprocessCli {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            env: CliEnv::default(),
            stdout_cap: DEFAULT_STDOUT_CAP,
            stderr_cap: DEFAULT_STDERR_CAP,
            command_timeout: DEFAULT_COMMAND_TIMEOUT,
        }
    }

    pub fn with_env(mut self, env: CliEnv) -> Self {
        self.env = env;
        self
    }

    pub fn with_command_timeout(mut self, timeout: Duration) -> Self {
        self.command_timeout = timeout;
        self
    }

    /// Only for tests: shrink the output caps to make overflow testable.
    pub fn with_caps(mut self, stdout_cap: usize, stderr_cap: usize) -> Self {
        self.stdout_cap = stdout_cap;
        self.stderr_cap = stderr_cap;
        self
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn env(&self) -> &CliEnv {
        &self.env
    }

    fn apply_env(&self, cmd: &mut Command) {
        if let Some(store) = &self.env.credentials_store {
            cmd.env("PROTON_DRIVE_CREDENTIALS_STORE", store);
        }
        if let Some(dir) = &self.env.cache_dir {
            cmd.env("PROTON_DRIVE_CACHE_DIR", dir);
        }
        if let Some(level) = &self.env.log_level {
            cmd.env("PROTON_DRIVE_LOG_LEVEL", level);
        }
        for (key, value) in &self.env.extra_env {
            cmd.env(key, value);
        }
    }

    /// Run one CLI invocation; returns stdout bytes on success.
    async fn run(&self, argv: Vec<OsString>, kind: RunKind) -> Result<Vec<u8>> {
        let mut cmd = Command::new(&self.path);
        cmd.args(argv)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        self.apply_env(&mut cmd);
        #[cfg(unix)]
        {
            cmd.process_group(0);
        }

        let mut guard = ChildGuard::new(cmd.spawn()?);
        let pid = guard.pid();
        tracing::debug!(pid, "cli child spawned");
        let stdout = guard.stdout_take().expect("stdout piped");
        let stderr = guard.stderr_take().expect("stderr piped");

        // Plain futures polled by join! in this task. No tokio::spawn.
        // (Spawned tasks turned out to be unreliable on some of the app's
        // single-threaded runtimes and deadlocked the whole command.)
        let stdout_task = read_limited(stdout, self.stdout_cap);
        let stderr_task = read_limited(stderr, self.stderr_cap);

        let wait = async {
            match kind {
                RunKind::Command => {
                    match tokio::time::timeout(self.command_timeout, guard.wait()).await {
                        Ok(res) => res.map_err(Error::Launch),
                        Err(_) => {
                            guard.kill_group();
                            let _ = guard.wait().await; // reap
                            Err(Error::Timeout)
                        }
                    }
                }
                RunKind::Transfer => guard.wait().await.map_err(Error::Launch),
            }
        };

        tracing::debug!(pid, "cli waiting for completion");
        let (status, stdout, stderr) = tokio::join!(wait, stdout_task, stderr_task);
        tracing::debug!(pid, "cli completed");
        let status = status?;
        let stdout = stdout?;
        let stderr = stderr?;
        guard.mark_reaped();

        if !status.success() {
            let tail = tail_text(&stderr, 4096);
            tracing::debug!(full_stderr = %String::from_utf8_lossy(&stderr), "cli failed");
            return Err(Error::CliFailed {
                code: status.code(),
                kind: classify(status.code(), &tail),
                stderr: tail,
            });
        }
        Ok(stdout)
    }
}

impl DriveCli for SubprocessCli {
    async fn version(&self) -> Result<CliVersion> {
        let out = self.run(argv::version(), RunKind::Command).await?;
        Ok(parse::cli_version_text(&String::from_utf8_lossy(&out)))
    }

    async fn login(&self) -> Result<LoginAttempt> {
        LoginAttempt::spawn(&self.path, &self.env, self.stderr_cap).await
    }

    async fn logout(&self) -> Result<()> {
        self.run(argv::auth_logout(), RunKind::Command).await?;
        Ok(())
    }

    async fn list(&self, path: &RemotePath) -> Result<Vec<RemoteNode>> {
        let out = self.run(argv::list(path, None), RunKind::Command).await?;
        parse::nodes(&parse::parse_output(&out)?)
    }

    async fn info(&self, path: &RemotePath) -> Result<RemoteNode> {
        let out = self.run(argv::info(path), RunKind::Command).await?;
        parse::node(&parse::parse_output(&out)?)
    }

    async fn size(&self, path: &RemotePath) -> Result<u64> {
        let out = self.run(argv::size(path), RunKind::Command).await?;
        parse::size_bytes(&parse::parse_output(&out)?)
    }

    async fn create_folder(&self, parent: &RemotePath, name: &str) -> Result<RemoteNode> {
        let out = self
            .run(argv::create_folder(parent, name), RunKind::Command)
            .await?;
        let v = parse::parse_output(&out)?;
        // Tolerate {"created": {...}} wrappers.
        let node_v = parse::pick_path(&v, &["created", "folder", "node"]).unwrap_or(&v);
        parse::node(node_v)
    }

    async fn upload(
        &self,
        local: &[PathBuf],
        parent: &RemotePath,
        opts: &UploadOpts,
    ) -> Result<TransferSummary> {
        let out = self
            .run(argv::upload(local, parent, opts), RunKind::Transfer)
            .await?;
        parse::transfer_summary(&parse::parse_output(&out)?)
    }

    async fn download(
        &self,
        remote: &[RemotePath],
        local_dir: &Path,
        opts: &DownloadOpts,
    ) -> Result<TransferSummary> {
        let out = self
            .run(argv::download(remote, local_dir, opts), RunKind::Transfer)
            .await?;
        parse::transfer_summary(&parse::parse_output(&out)?)
    }

    async fn rename(&self, path: &RemotePath, new_name: &str) -> Result<()> {
        self.run(argv::rename(path, new_name), RunKind::Command)
            .await?;
        Ok(())
    }

    async fn move_nodes(&self, paths: &[RemotePath], target_parent: &RemotePath) -> Result<()> {
        self.run(argv::move_nodes(paths, target_parent), RunKind::Command)
            .await?;
        Ok(())
    }

    async fn trash(&self, paths: &[RemotePath]) -> Result<()> {
        self.run(argv::trash(paths), RunKind::Command).await?;
        Ok(())
    }

    async fn restore(&self, paths: &[RemotePath]) -> Result<()> {
        self.run(argv::restore(paths), RunKind::Command).await?;
        Ok(())
    }
}

/// Owns the child process; kills the whole process group on drop if the
/// child is still running (future cancellation → no orphaned CLI).
struct ChildGuard {
    child: Option<Child>,
}

impl ChildGuard {
    fn new(child: Child) -> Self {
        Self { child: Some(child) }
    }

    fn pid(&self) -> Option<u32> {
        self.child.as_ref().and_then(Child::id)
    }

    fn stdout_take(&mut self) -> Option<tokio::process::ChildStdout> {
        self.child.as_mut()?.stdout.take()
    }

    fn stderr_take(&mut self) -> Option<tokio::process::ChildStderr> {
        self.child.as_mut()?.stderr.take()
    }

    async fn wait(&mut self) -> std::io::Result<std::process::ExitStatus> {
        match &mut self.child {
            Some(child) => child.wait().await,
            None => Err(std::io::Error::other("child already gone")),
        }
    }

    fn kill_group(&mut self) {
        if let Some(pid) = self.pid() {
            kill_process_group(pid);
        }
    }

    /// Mark the child as reaped so Drop does not signal its pid.
    fn mark_reaped(&mut self) {
        self.child = None;
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let Some(child) = self.child.as_mut() else {
            return;
        };
        // Only signal when the child is verifiably still running; never a
        // pid that may have been recycled.
        if let Ok(Some(_)) = child.try_wait() {
            if let Some(pid) = child.id() {
                kill_process_group(pid);
            }
        }
    }
}

/// SIGKILL the whole process group of `pid` (spawned with `process_group(0)`).
pub(crate) fn kill_process_group(pid: u32) {
    let rc = unsafe { libc::kill(-(pid as i32), libc::SIGKILL) };
    if rc != 0 {
        let errno = std::io::Error::last_os_error();
        if errno.raw_os_error() != Some(libc::ESRCH) {
            tracing::debug!(pid, error = %errno, "killpg failed");
        }
    }
}

async fn read_limited<R: AsyncRead + Unpin>(mut reader: R, cap: usize) -> Result<Vec<u8>> {
    let mut buf = vec![0u8; 8192];
    let mut out = Vec::new();
    loop {
        let n = reader.read(&mut buf).await?;
        if n == 0 {
            return Ok(out);
        }
        out.extend_from_slice(&buf[..n]);
        if out.len() > cap {
            return Err(Error::OutputOverflow(cap));
        }
    }
}

/// Last `max` characters of lossy-decoded output, for error messages.
fn tail_text(bytes: &[u8], max: usize) -> String {
    let s = String::from_utf8_lossy(bytes);
    if s.chars().count() <= max {
        s.into_owned()
    } else {
        s.chars()
            .rev()
            .take(max)
            .collect::<String>()
            .chars()
            .rev()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tail_takes_last_characters() {
        let s = tail_text(b"1234567890", 4);
        assert_eq!(s, "7890");
        let s2 = tail_text(b"ab", 4);
        assert_eq!(s2, "ab");
    }
}
