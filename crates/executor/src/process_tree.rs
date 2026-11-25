//! Containment of a spawned CLI together with every process it starts, so that timeouts and
//! cancellation terminate the whole tree, including descendants whose parent already exited.
//!
//! Follows the approach of OpenAI Codex `codex-rs/utils/pty` (commit
//! `ebd0765aafa255d63ebf690ebdffe0164dc14a0c`, Apache License 2.0): a Windows Job Object with
//! `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, and a dedicated process group on Unix.
//!
//! `taskkill /T` and `pkill -P` walk parent links, so they miss a grandchild once the
//! intermediate process (for example a `.cmd` wrapper) has exited. Job membership and process
//! groups are inherited at creation time and do not depend on the parent staying alive.

use std::process::Stdio;
use std::time::Duration;
use tokio::process::{Child, Command as TokioCommand};

/// Handle that keeps a spawned process tree contained until it is terminated or dropped.
///
/// On Windows, dropping it closes the job, which also ends any descendant still running after
/// the main process exited. On Unix, leftovers are only killed by [`ProcessTree::terminate`].
pub(crate) struct ProcessTree {
    #[cfg(windows)]
    job: Option<windows_job::Job>,
    #[cfg(unix)]
    pgid: Option<u32>,
}

impl ProcessTree {
    /// Configure `cmd` before spawning so its descendants can be found later.
    pub(crate) fn prepare(cmd: &mut TokioCommand) {
        #[cfg(unix)]
        {
            // New process group led by the child: the group id equals the child's pid.
            cmd.process_group(0);
        }
        #[cfg(not(unix))]
        {
            let _ = cmd;
        }
    }

    /// Start tracking `child` right after it was spawned.
    ///
    /// Windows: a process started by the child in the few microseconds between `spawn`
    /// returning and the job assignment would escape the job. CLI wrappers take far longer
    /// than that to start their first descendant, and [`terminate_process_tree`] remains the
    /// fallback when the job cannot be created.
    pub(crate) fn attach(child: &Child) -> Self {
        #[cfg(windows)]
        {
            let job = child.raw_handle().and_then(|process| {
                match windows_job::Job::new_kill_on_close()
                    .and_then(|job| job.assign(process).map(|()| job))
                {
                    Ok(job) => Some(job),
                    Err(err) => {
                        tracing::warn!(
                            "could not place process in a job object; falling back to taskkill: {err}"
                        );
                        None
                    }
                }
            });
            Self { job }
        }
        #[cfg(unix)]
        {
            Self { pgid: child.id() }
        }
        #[cfg(not(any(windows, unix)))]
        {
            let _ = child;
            Self {}
        }
    }

    /// Terminate the child and all of its descendants, then reap the child.
    pub(crate) async fn terminate(&mut self, child: &mut Child) {
        #[cfg(windows)]
        {
            match self.job.as_ref().map(windows_job::Job::terminate) {
                Some(Ok(())) => {}
                Some(Err(err)) => {
                    tracing::warn!("TerminateJobObject failed; falling back to taskkill: {err}");
                    terminate_process_tree(child).await;
                }
                None => terminate_process_tree(child).await,
            }
        }
        #[cfg(unix)]
        {
            if let Some(pgid) = self.pgid {
                let mut kill_cmd = TokioCommand::from(crate::background_command("kill"));
                kill_cmd
                    .args(["-KILL", "--", &format!("-{pgid}")])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
                if let Ok(mut killer) = kill_cmd.spawn() {
                    let _ = tokio::time::timeout(Duration::from_secs(2), killer.wait()).await;
                }
            }
            // Also catch direct children that moved to another group.
            terminate_process_tree(child).await;
        }
        #[cfg(not(any(windows, unix)))]
        {
            terminate_process_tree(child).await;
        }

        let _ = child.kill().await;
        let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
    }
}

/// Legacy best-effort termination by walking parent links (`taskkill /T`, `pkill -P`).
///
/// Used as a fallback when the process could not be contained by [`ProcessTree`]. It cannot
/// reach descendants whose parent already exited.
pub async fn terminate_process_tree(child: &mut Child) {
    if let Some(pid) = child.id() {
        let pid_str = pid.to_string();
        #[cfg(windows)]
        let (program, args, wait) = ("taskkill", vec!["/PID", pid_str.as_str(), "/T", "/F"], 3);
        #[cfg(not(windows))]
        let (program, args, wait) = ("pkill", vec!["-KILL", "-P", pid_str.as_str()], 2);

        let mut kill_cmd = TokioCommand::from(crate::background_command(program));
        kill_cmd
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if let Ok(mut killer) = kill_cmd.spawn() {
            let _ = tokio::time::timeout(Duration::from_secs(wait), killer.wait()).await;
        }
    }

    let _ = child.kill().await;
    let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod windows_job {
    //! The only `unsafe` code in Orchestra: thin wrappers over the Win32 Job Object API.

    use std::io;
    use std::os::windows::io::RawHandle;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject, TerminateJobObject,
    };

    /// Owned job object handle, closed on drop.
    pub(super) struct Job(HANDLE);

    // SAFETY: a job object handle is a kernel handle that may be used and closed from any
    // thread; `Job` owns it exclusively and only passes it to thread-safe Win32 calls.
    unsafe impl Send for Job {}
    // SAFETY: all methods take `&self` and only call thread-safe Win32 functions on the handle.
    unsafe impl Sync for Job {}

    impl Job {
        /// Create an anonymous job that kills every process in it when its last handle closes.
        pub(super) fn new_kill_on_close() -> io::Result<Self> {
            // SAFETY: null security attributes and a null name are documented as valid; the
            // function returns null on failure, which is checked below.
            let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
            if handle.is_null() {
                return Err(io::Error::last_os_error());
            }
            let job = Job(handle);

            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let size = u32::try_from(size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>())
                .expect("struct size fits in u32");
            // SAFETY: `job.0` is a valid job handle; `info` is a live, initialized structure of
            // the type required by `JobObjectExtendedLimitInformation`, and `size` is its size.
            let ok = unsafe {
                SetInformationJobObject(
                    job.0,
                    JobObjectExtendedLimitInformation,
                    (&raw const info).cast(),
                    size,
                )
            };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(job)
        }

        /// Add a running process (and, from now on, the processes it creates) to the job.
        pub(super) fn assign(&self, process: RawHandle) -> io::Result<()> {
            // SAFETY: `self.0` is a valid job handle and `process` is the live process handle
            // owned by the `tokio::process::Child` that the caller still holds.
            let ok = unsafe { AssignProcessToJobObject(self.0, process) };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }

        /// Terminate every process currently in the job.
        pub(super) fn terminate(&self) -> io::Result<()> {
            // SAFETY: `self.0` is a valid job handle owned by `self`.
            let ok = unsafe { TerminateJobObject(self.0, 1) };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }
    }

    impl Drop for Job {
        fn drop(&mut self) {
            // SAFETY: `self.0` is a valid handle owned exclusively by `self` and closed once.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}
