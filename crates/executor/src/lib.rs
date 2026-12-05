//! Subprocess execution, backpressure-aware line streaming, process-tree termination,
//! and cooperative cancellation utilities.
//!
//! Portions of this crate (`OrCancelExt`, `CancelErr`, `backoff`, and `background_command`)
//! are adapted from OpenAI Codex (`codex-rs/async-utils` and `codex-rs/utils/process`,
//! commit `ebd0765aafa255d63ebf690ebdffe0164dc14a0c`) under the Apache License, Version 2.0.
//! See the repository `NOTICE` file for full attribution.

use rand::Rng;
use std::collections::{HashMap, VecDeque};
use std::ffi::OsStr;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use thiserror::Error;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout, Command as TokioCommand};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

mod process_tree;

use process_tree::ProcessTree;
pub use process_tree::terminate_process_tree;

const INITIAL_DELAY_MS: u64 = 200;
const BACKOFF_FACTOR: f64 = 2.0;

/// Error returned when an awaited future is aborted via `CancellationToken`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum CancelErr {
    #[error("operation cancelled")]
    Cancelled,
}

/// Extension trait for racing any `Send` future against a `CancellationToken`.
///
/// Adapted from `codex-async-utils` (`codex-rs/async-utils/src/lib.rs`).
pub trait OrCancelExt: Sized {
    type Output;

    fn or_cancel(
        self,
        token: &CancellationToken,
    ) -> impl Future<Output = Result<Self::Output, CancelErr>> + Send;
}

impl<F> OrCancelExt for F
where
    F: Future + Send,
    F::Output: Send,
{
    type Output = F::Output;

    async fn or_cancel(self, token: &CancellationToken) -> Result<Self::Output, CancelErr> {
        tokio::select! {
            biased;
            _ = token.cancelled() => Err(CancelErr::Cancelled),
            res = self => Ok(res),
        }
    }
}

/// Return an exponential retry delay starting at 200 ms with +/-10% jitter.
///
/// Adapted from `codex-async-utils` (`codex-rs/async-utils/src/backoff.rs`).
pub fn backoff(attempt: u64) -> Duration {
    let exp = BACKOFF_FACTOR.powi(attempt.saturating_sub(1).min(30) as i32);
    let base = (INITIAL_DELAY_MS as f64 * exp) as u64;
    let jitter = rand::rng().random_range(0.9..1.1);
    Duration::from_millis((base as f64 * jitter) as u64)
}

/// Construct a background command, suppressing console window allocation on Windows.
///
/// Adapted from `codex-utils-process` (`codex-rs/utils/process/src/lib.rs`).
pub fn background_command(program: impl AsRef<OsStr>) -> std::process::Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;

        let mut command = std::process::Command::new(program);
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        command
    }
    #[cfg(not(windows))]
    {
        std::process::Command::new(program)
    }
}

/// Resolve a CLI executable either from an explicit path override, `PATH`, or common user-level
/// installer directories on Windows (so CLIs installed while the server is running are found).
pub fn resolve_binary(binary_name: &str, explicit_override: Option<&Path>) -> Option<PathBuf> {
    if let Some(override_path) = explicit_override {
        if override_path.exists() {
            return Some(override_path.to_path_buf());
        }
        if let Ok(found) = which::which(override_path) {
            return Some(found);
        }
        return None;
    }
    if let Ok(found) = which::which(binary_name) {
        return Some(found);
    }
    #[cfg(windows)]
    {
        let mut search_dirs: Vec<PathBuf> = Vec::new();
        if let Some(profile) = std::env::var_os("USERPROFILE") {
            search_dirs.push(PathBuf::from(profile).join(".local").join("bin"));
        }
        if let Some(appdata) = std::env::var_os("APPDATA") {
            search_dirs.push(PathBuf::from(appdata).join("npm"));
        }
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            let local = PathBuf::from(local);
            search_dirs.push(local.join("agy").join("bin"));
            search_dirs.push(local.join("Programs").join("OpenAI").join("Codex").join("bin"));
        }
        for dir in search_dirs {
            for ext in ["exe", "cmd", "bat"] {
                let candidate = dir.join(format!("{binary_name}.{ext}"));
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

/// Errors produced while launching or managing external CLI subprocesses.
#[derive(Debug, Error)]
pub enum ExecutorError {
    #[error("failed to spawn process '{program}': {source}")]
    SpawnFailed {
        program: String,
        #[source]
        source: std::io::Error,
    },

    #[error("process I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("process probe timed out after {0}s")]
    TimedOut(u64),
}

/// Output captured by a short-lived probe command (e.g. `--version` or `auth status`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeOutput {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// Run a short-lived non-interactive probe command with process-tree cleanup on timeout.
pub async fn run_probe_command(
    program: &Path,
    args: &[&str],
    timeout: Duration,
) -> Result<ProbeOutput, ExecutorError> {
    let mut cmd = TokioCommand::from(background_command(program));
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    ProcessTree::prepare(&mut cmd);

    let mut child = cmd.spawn().map_err(|source| ExecutorError::SpawnFailed {
        program: program.display().to_string(),
        source,
    })?;
    let mut tree = ProcessTree::attach(&child);

    let mut stdout_pipe = child.stdout.take().expect("stdout piped");
    let mut stderr_pipe = child.stderr.take().expect("stderr piped");
    let collect_output = async {
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let (status, _, _) = tokio::try_join!(
            child.wait(),
            stdout_pipe.read_to_end(&mut stdout),
            stderr_pipe.read_to_end(&mut stderr),
        )?;
        Ok::<_, std::io::Error>((status, stdout, stderr))
    };

    match tokio::time::timeout(timeout, collect_output).await {
        Ok(Ok((status, stdout, stderr))) => Ok(ProbeOutput {
            exit_code: status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&stdout).trim().to_string(),
            stderr: String::from_utf8_lossy(&stderr).trim().to_string(),
        }),
        Ok(Err(io_err)) => {
            tree.terminate(&mut child).await;
            Err(ExecutorError::Io(io_err))
        }
        Err(_) => {
            tree.terminate(&mut child).await;
            Err(ExecutorError::TimedOut(timeout.as_secs()))
        }
    }
}

/// Specification for launching a streaming CLI subprocess.
#[derive(Debug, Clone)]
pub struct ProcessSpec {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env_set: HashMap<String, String>,
    pub env_remove: Vec<String>,
    pub stdin_payload: Option<String>,
    pub timeout: Option<Duration>,
}

impl ProcessSpec {
    pub fn new(program: PathBuf, args: Vec<String>, cwd: PathBuf) -> Self {
        Self {
            program,
            args,
            cwd,
            env_set: HashMap::new(),
            env_remove: Vec::new(),
            stdin_payload: None,
            timeout: None,
        }
    }
}

/// Line emitted by a running subprocess on stdout or stderr.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamLine {
    Stdout(String),
    Stderr(String),
}

/// Final outcome of a streaming subprocess run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamingProcessOutput {
    pub exit_code: i32,
    pub stderr_lines: Vec<String>,
    pub duration_ms: u64,
    pub cancelled: bool,
    pub timed_out: bool,
}

/// Spawn a subprocess and stream lines through a bounded `mpsc::Sender<StreamLine>` with
/// real backpressure, concurrent stdin writing, unified timeout/cancellation across writing,
/// reading, and final process exit wait, and full process-tree termination on abort.
pub async fn run_streaming_channel(
    spec: ProcessSpec,
    cancel: CancellationToken,
    line_tx: mpsc::Sender<StreamLine>,
) -> Result<StreamingProcessOutput, ExecutorError> {
    let started = Instant::now();
    let deadline = spec.timeout.map(|d| tokio::time::Instant::now() + d);

    let mut cmd = TokioCommand::from(background_command(&spec.program));
    cmd.args(&spec.args)
        .current_dir(&spec.cwd)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    if spec.stdin_payload.is_some() {
        cmd.stdin(Stdio::piped());
    } else {
        cmd.stdin(Stdio::null());
    }

    for key in &spec.env_remove {
        cmd.env_remove(key);
    }
    for (k, v) in &spec.env_set {
        cmd.env(k, v);
    }

    ProcessTree::prepare(&mut cmd);
    let mut child = cmd.spawn().map_err(|source| ExecutorError::SpawnFailed {
        program: spec.program.display().to_string(),
        source,
    })?;
    let mut tree = ProcessTree::attach(&child);

    // Write stdin concurrently so large payloads cannot deadlock before stdout reading or timeout.
    let stdin_task = if let Some(payload) = spec.stdin_payload {
        child.stdin.take().map(|mut stdin| {
            let stdin_cancel = cancel.clone();
            tokio::spawn(async move {
                let write_fut = async {
                    let _ = stdin.write_all(payload.as_bytes()).await;
                    let _ = stdin.shutdown().await;
                };
                let sleep_fut = sleep_until_opt(deadline);
                tokio::select! {
                    biased;
                    _ = stdin_cancel.cancelled() => {},
                    _ = sleep_fut => {},
                    _ = write_fut => {},
                }
            })
        })
    } else {
        None
    };

    let stdout = child.stdout.take().expect("stdout piped");
    let stderr = child.stderr.take().expect("stderr piped");
    let mut stdout_lines = BufReader::new(stdout).lines();
    let mut stderr_lines_reader = BufReader::new(stderr).lines();

    let mut stdout_done = false;
    let mut stderr_done = false;
    let mut collected_stderr = Vec::new();
    let mut cancelled = false;
    let mut timed_out = false;

    while !(stdout_done && stderr_done) {
        let sleep_fut = sleep_until_opt(deadline);

        tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                cancelled = true;
                break;
            }
            _ = sleep_fut => {
                timed_out = true;
                break;
            }
            line = stdout_lines.next_line(), if !stdout_done => {
                match line? {
                    Some(text) => {
                        if !send_with_budget(&line_tx, StreamLine::Stdout(text), &cancel, deadline, &mut cancelled, &mut timed_out).await {
                            break;
                        }
                    }
                    None => stdout_done = true,
                }
            }
            line = stderr_lines_reader.next_line(), if !stderr_done => {
                match line? {
                    Some(text) => {
                        collected_stderr.push(text.clone());
                        if !send_with_budget(&line_tx, StreamLine::Stderr(text), &cancel, deadline, &mut cancelled, &mut timed_out).await {
                            break;
                        }
                    }
                    None => stderr_done = true,
                }
            }
        }
    }

    // Wait for process exit under the EXACT same deadline and cancellation guard.
    let exit_code = if cancelled || timed_out {
        if let Some(handle) = stdin_task {
            handle.abort();
        }
        tree.terminate(&mut child).await;
        -1
    } else {
        let sleep_fut = sleep_until_opt(deadline);
        tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                cancelled = true;
                if let Some(handle) = stdin_task {
                    handle.abort();
                }
                tree.terminate(&mut child).await;
                -1
            }
            _ = sleep_fut => {
                timed_out = true;
                if let Some(handle) = stdin_task {
                    handle.abort();
                }
                tree.terminate(&mut child).await;
                -1
            }
            status_res = child.wait() => {
                if let Some(handle) = stdin_task {
                    handle.abort();
                }
                status_res?.code().unwrap_or(-1)
            }
        }
    };

    let duration_ms = started.elapsed().as_millis() as u64;

    Ok(StreamingProcessOutput {
        exit_code,
        stderr_lines: collected_stderr,
        duration_ms,
        cancelled,
        timed_out,
    })
}

/// Number of trailing stderr lines kept by [`InteractiveProcess`] for error reports.
const STDERR_TAIL_LINES: usize = 50;

/// Long-lived subprocess exchanging newline-delimited messages over stdin/stdout, for
/// request/response protocols such as `codex app-server`. The whole process tree is contained
/// like in [`run_streaming_channel`] and is terminated when this value is dropped.
pub struct InteractiveProcess {
    child: Child,
    tree: ProcessTree,
    stdin: Option<ChildStdin>,
    stdout: Lines<BufReader<ChildStdout>>,
    stderr_tail: Arc<Mutex<VecDeque<String>>>,
    stderr_task: tokio::task::JoinHandle<()>,
}

impl InteractiveProcess {
    /// Spawn `spec` with piped stdin/stdout/stderr. `stdin_payload` and `timeout` are ignored:
    /// the caller drives the conversation and its deadlines.
    pub fn spawn(spec: &ProcessSpec) -> Result<Self, ExecutorError> {
        let mut cmd = TokioCommand::from(background_command(&spec.program));
        cmd.args(&spec.args)
            .current_dir(&spec.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        for key in &spec.env_remove {
            cmd.env_remove(key);
        }
        for (k, v) in &spec.env_set {
            cmd.env(k, v);
        }
        ProcessTree::prepare(&mut cmd);
        let mut child = cmd.spawn().map_err(|source| ExecutorError::SpawnFailed {
            program: spec.program.display().to_string(),
            source,
        })?;
        let tree = ProcessTree::attach(&child);

        let stdin = child.stdin.take();
        let stdout = BufReader::new(child.stdout.take().expect("stdout piped")).lines();
        let stderr = child.stderr.take().expect("stderr piped");
        let stderr_tail = Arc::new(Mutex::new(VecDeque::with_capacity(STDERR_TAIL_LINES)));
        let tail = Arc::clone(&stderr_tail);
        let stderr_task = tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let mut guard = tail.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                if guard.len() == STDERR_TAIL_LINES {
                    guard.pop_front();
                }
                guard.push_back(line);
            }
        });

        Ok(Self {
            child,
            tree,
            stdin,
            stdout,
            stderr_tail,
            stderr_task,
        })
    }

    /// Write one message followed by a newline and flush it.
    pub async fn write_line(&mut self, line: &str) -> std::io::Result<()> {
        let stdin = self.stdin.as_mut().ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::BrokenPipe, "stdin already closed")
        })?;
        stdin.write_all(line.as_bytes()).await?;
        stdin.write_all(b"\n").await?;
        stdin.flush().await
    }

    /// Next stdout line, or `None` at end of stream. Cancel-safe, so it can be used in
    /// `tokio::select!` without losing data.
    pub async fn next_line(&mut self) -> std::io::Result<Option<String>> {
        self.stdout.next_line().await
    }

    /// Most recent stderr lines (at most 50).
    pub fn stderr_tail(&self) -> Vec<String> {
        let guard = self
            .stderr_tail
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.iter().cloned().collect()
    }

    /// Close stdin and give the process `grace` to exit by itself before terminating its tree.
    /// Returns the exit code when the process exited on its own.
    pub async fn shutdown(mut self, grace: Duration) -> Option<i32> {
        self.stdin.take();
        let code = match tokio::time::timeout(grace, self.child.wait()).await {
            Ok(Ok(status)) => status.code(),
            _ => None,
        };
        // Also ends descendants that outlived the main process.
        self.tree.terminate(&mut self.child).await;
        self.stderr_task.abort();
        code
    }

    /// Terminate the process tree immediately.
    pub async fn terminate(mut self) {
        self.stdin.take();
        self.tree.terminate(&mut self.child).await;
        self.stderr_task.abort();
    }
}

/// Convenience wrapper invoking synchronous callbacks for each stdout/stderr line.
pub async fn run_streaming_lines<FOut, FErr>(
    spec: ProcessSpec,
    cancel: CancellationToken,
    mut on_stdout: FOut,
    mut on_stderr: FErr,
) -> Result<StreamingProcessOutput, ExecutorError>
where
    FOut: FnMut(String) + Send,
    FErr: FnMut(String) + Send,
{
    let (tx, mut rx) = mpsc::channel::<StreamLine>(256);
    let run_fut = run_streaming_channel(spec, cancel, tx);
    let drain_fut = async move {
        while let Some(line) = rx.recv().await {
            match line {
                StreamLine::Stdout(s) => on_stdout(s),
                StreamLine::Stderr(s) => on_stderr(s),
            }
        }
    };
    let (result, ()) = tokio::join!(run_fut, drain_fut);
    result
}

async fn send_with_budget(
    tx: &mpsc::Sender<StreamLine>,
    item: StreamLine,
    cancel: &CancellationToken,
    deadline: Option<tokio::time::Instant>,
    cancelled: &mut bool,
    timed_out: &mut bool,
) -> bool {
    let sleep_fut = sleep_until_opt(deadline);
    tokio::select! {
        biased;
        _ = cancel.cancelled() => {
            *cancelled = true;
            false
        }
        _ = sleep_fut => {
            *timed_out = true;
            false
        }
        res = tx.send(item) => res.is_ok(),
    }
}

async fn sleep_until_opt(deadline: Option<tokio::time::Instant>) {
    match deadline {
        Some(dl) => tokio::time::sleep_until(dl).await,
        None => std::future::pending::<()>().await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[tokio::test]
    async fn or_cancel_returns_ok_or_cancelled() {
        let token = CancellationToken::new();
        let val = async { 42 }.or_cancel(&token).await;
        assert_eq!(val, Ok(42));

        token.cancel();
        let cancelled = async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            7
        }
        .or_cancel(&token)
        .await;
        assert_eq!(cancelled, Err(CancelErr::Cancelled));
    }

    #[test]
    fn backoff_scales_exponentially_with_jitter() {
        let d1 = backoff(1);
        let d2 = backoff(2);
        assert!(d1 >= Duration::from_millis(180) && d1 <= Duration::from_millis(220));
        assert!(d2 >= Duration::from_millis(360) && d2 <= Duration::from_millis(440));
    }

    #[tokio::test]
    async fn streaming_lines_executes_cleanly() {
        let cancel = CancellationToken::new();
        let cwd = std::env::temp_dir();

        #[cfg(windows)]
        let spec = ProcessSpec::new(
            PathBuf::from("cmd"),
            vec!["/C".to_string(), "echo line1 & echo line2".to_string()],
            cwd,
        );
        #[cfg(not(windows))]
        let spec = ProcessSpec::new(
            PathBuf::from("sh"),
            vec!["-c".to_string(), "printf 'line1\\nline2\\n'".to_string()],
            cwd,
        );

        let mut lines = Vec::new();
        let out = run_streaming_lines(
            spec,
            cancel,
            |line| lines.push(line.trim().to_string()),
            |_| {},
        )
        .await
        .expect("process runs");

        assert_eq!(out.exit_code, 0);
        assert!(!out.cancelled);
        assert!(!out.timed_out);
        assert_eq!(lines, vec!["line1".to_string(), "line2".to_string()]);
    }

    #[tokio::test]
    async fn timeout_covers_closed_pipes_and_kills_descendant_process_tree() {
        let dir = tempdir().unwrap();
        let marker = dir.path().join("descendant_survived.txt");

        #[cfg(windows)]
        let spec = {
            // Parent spawns a descendant powershell process that sleeps 900ms then writes `marker`,
            // while the parent sleeps 5s. The 300ms timeout must kill the entire process tree.
            let marker_str = marker.display().to_string().replace('\'', "''");
            let child_ps = format!(
                "Start-Sleep -Milliseconds 900; Set-Content -Path '{marker_str}' -Value 'survived'"
            );
            let parent_ps = format!(
                "Start-Process -NoNewWindow -FilePath powershell -ArgumentList '-NoProfile','-Command','{}'; Start-Sleep -Seconds 5",
                child_ps.replace('\'', "''")
            );
            let mut s = ProcessSpec::new(
                PathBuf::from("powershell"),
                vec!["-NoProfile".to_string(), "-Command".to_string(), parent_ps],
                dir.path().to_path_buf(),
            );
            s.timeout = Some(Duration::from_millis(350));
            s
        };

        #[cfg(not(windows))]
        let spec = {
            let child_cmd = format!(
                "(sleep 1; echo survived > '{}') & sleep 5",
                marker.display()
            );
            let mut s = ProcessSpec::new(
                PathBuf::from("sh"),
                vec!["-c".to_string(), child_cmd],
                dir.path().to_path_buf(),
            );
            s.timeout = Some(Duration::from_millis(250));
            s
        };

        let out = run_streaming_lines(spec, CancellationToken::new(), |_| {}, |_| {})
            .await
            .expect("process finishes with timeout");
        assert!(out.timed_out, "expected timeout");

        // Wait longer than the descendant's sleep; descendant must have been terminated.
        tokio::time::sleep(Duration::from_millis(1200)).await;
        assert!(
            !marker.exists(),
            "descendant process survived timeout and wrote marker file!"
        );
    }

    /// A grandchild left behind by a CLI that exited normally is ended when the job closes.
    /// `taskkill /T` cannot reach it once its parent is gone.
    #[cfg(windows)]
    #[tokio::test]
    async fn orphaned_grandchild_is_terminated_when_process_tree_is_released() {
        let dir = tempdir().unwrap();
        let marker = dir.path().join("orphan_marker.txt");
        let inner = format!(
            "Start-Sleep -Milliseconds 1500; Set-Content -Path '{}' -Value orphan",
            marker.display()
        );
        let args = vec![
            "-NoProfile".to_string(),
            "-Command".to_string(),
            format!(
                "Start-Process -WindowStyle Hidden -FilePath powershell -ArgumentList '-NoProfile','-Command',\"{inner}\""
            ),
        ];

        // Control: launched outside the executor, the grandchild outlives its parent and writes.
        let status = std::process::Command::new("powershell")
            .args(&args)
            .current_dir(dir.path())
            .status()
            .unwrap();
        assert!(status.success());
        tokio::time::sleep(Duration::from_millis(2500)).await;
        assert!(marker.exists(), "control run must create the marker");
        std::fs::remove_file(&marker).unwrap();

        let spec = ProcessSpec::new(PathBuf::from("powershell"), args, dir.path().to_path_buf());
        let out = run_streaming_lines(spec, CancellationToken::new(), |_| {}, |_| {})
            .await
            .expect("launcher exits normally");
        assert!(!out.timed_out && !out.cancelled);

        tokio::time::sleep(Duration::from_millis(2500)).await;
        assert!(
            !marker.exists(),
            "orphaned grandchild survived after the CLI process tree was released"
        );
    }

    #[tokio::test]
    async fn probe_timeout_covers_pipes_inherited_by_descendant_after_parent_exit() {
        #[cfg(windows)]
        let (program, args) = (
            Path::new("powershell"),
            vec![
                "-NoProfile",
                "-Command",
                "Start-Process -NoNewWindow -FilePath powershell -ArgumentList '-NoProfile','-Command','Start-Sleep -Seconds 2'",
            ],
        );
        #[cfg(not(windows))]
        let (program, args) = (Path::new("sh"), vec!["-c", "sleep 2 & exit 0"]);

        let result = tokio::time::timeout(
            Duration::from_secs(1),
            run_probe_command(program, &args, Duration::from_millis(500)),
        )
        .await
        .expect("probe must not wait past its deadline for inherited pipes");
        assert!(matches!(result, Err(ExecutorError::TimedOut(_))));
    }

    #[tokio::test]
    async fn timeout_protects_large_stdin_write_without_deadlock() {
        let dir = tempdir().unwrap();

        #[cfg(windows)]
        let mut spec = ProcessSpec::new(
            PathBuf::from("powershell"),
            vec![
                "-NoProfile".to_string(),
                "-Command".to_string(),
                "Start-Sleep -Seconds 3".to_string(),
            ],
            dir.path().to_path_buf(),
        );
        #[cfg(not(windows))]
        let mut spec = ProcessSpec::new(
            PathBuf::from("sh"),
            vec!["-c".to_string(), "sleep 3".to_string()],
            dir.path().to_path_buf(),
        );

        spec.stdin_payload = Some("x".repeat(8 * 1024 * 1024));
        spec.timeout = Some(Duration::from_millis(150));

        let out = tokio::time::timeout(
            Duration::from_secs(4),
            run_streaming_lines(spec, CancellationToken::new(), |_| {}, |_| {}),
        )
        .await
        .expect("executor must not deadlock on large stdin payload")
        .expect("executor returns clean timeout output");
        assert!(out.timed_out);
    }
}
