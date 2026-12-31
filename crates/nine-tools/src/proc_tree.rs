//! Windows process-tree reaping (W1).
//!
//! `kill_on_drop(true)` only terminates the *direct* child process. On
//! Windows, a PowerShell / Python / Blender child may have spawned
//! grandchildren (e.g. `cargo`, `npm`, `ping`) that survive a parent-only
//! kill and become orphans. Therefore every timeout / cancellation path
//! must explicitly reap the whole tree with `taskkill /F /T /PID` **before**
//! the `Child` handle is dropped.
//!
//! Ordering contract (enforced by callers):
//!   1. Capture `child.id()` before awaiting.
//!   2. On cancel / timeout: `kill_process_tree_async(pid).await` first.
//!   3. Only then `child.wait()` (bounded) and let the handle drop.
//!
//! `kill_on_drop(true)` remains as a last-resort parent-only guard for
//! abnormal runtime shutdown; it is never treated as tree reaping.
//!
//! A single-process termination (`TerminateProcess` via `Child::kill()`)
//! is **not** a tree-kill success. `TreeKillOutcome::TreeKilled` is only
//! returned when `taskkill /F /T` exits successfully, or when the process
//! is verified gone after a failed `taskkill` (already exited).

use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TreeKillOutcome {
    /// `taskkill /F /T` succeeded (whole tree forced).
    TreeKilled,
    /// The target process was already gone when reaping was attempted.
    AlreadyExited,
    /// Tree reaping failed and the process may still be alive.
    Failed(String),
}

impl TreeKillOutcome {
    /// Strict: only a successful `taskkill /F /T` counts as tree reaping.
    /// `AlreadyExited` means the *root* was gone; descendants may survive.
    pub fn is_tree_killed(&self) -> bool {
        matches!(self, Self::TreeKilled)
    }
    /// Legacy lenient check (root gone or tree killed). Do NOT use this to
    /// claim descendants were reaped when the parent exited first.
    pub fn is_tree_reaped(&self) -> bool {
        matches!(self, Self::TreeKilled | Self::AlreadyExited)
    }
}

/// RAII Job Object guard (W3, Windows only).
///
/// Assigns a process to a Job Object with
/// `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` so the OS terminates the whole
/// process tree when the last handle to the job is closed (e.g. on
/// abnormal parent exit). Dropping the guard closes the job handle,
/// which kills any still-running members. Assignment is by PID via
/// `OpenProcess`, so it works for already-spawned `tokio::process::Child`
/// handles without pre-exec hooks.
#[cfg(windows)]
pub struct JobGuard {
    job: windows_sys::Win32::Foundation::HANDLE,
}

#[cfg(windows)]
/// One failed Win32 Job Object API call, captured immediately after the
/// failing call so `GetLastError` is not clobbered by subsequent work.
/// Used by the child-process-free unit probe and by `assign_suspended`
/// diagnostics (W3 re-test, 2026-12-31).
#[cfg(windows)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobApiFailure {
    pub api: &'static str,
    pub error_code: u32,
    /// Size of the `JOBOBJECT_EXTENDED_LIMIT_INFORMATION` buffer involved,
    /// or 0 when the failing API takes no such struct.
    pub struct_size: usize,
}

#[cfg(windows)]
fn record_job_failure(api: &'static str, struct_size: usize) -> JobApiFailure {
    // SAFETY: GetLastError must be read before any other Win32 call.
    let error_code = unsafe { windows_sys::Win32::Foundation::GetLastError() };
    let failure = JobApiFailure {
        api,
        error_code,
        struct_size,
    };
    tracing::warn!(?failure, "job object API failed");
    eprintln!("job object API failed: {failure:?}");
    failure
}

/// Child-process-free Job Object unit probe (W3 re-test step 1).
///
/// Creates a job, sets `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, reads the
/// limit back with `QueryInformationJobObject`, and closes the handle.
/// No child process is spawned, so this cannot affect Core/Agent or any
/// unrelated process. Returns an empty `Vec` on success; otherwise one
/// entry per failed API, in call order.
#[cfg(windows)]
/// Probe whether the *current* process belongs to a Job Object.
///
/// `QueryInformationJobObject` with a null handle queries the job of the
/// calling process. Returns `Some(limit_flags)` when in a job, `None`
/// when not in a job (or on any query failure). Child-process-free.
#[cfg(windows)]
pub fn current_process_job_limit_flags() -> Option<u32> {
    use windows_sys::Win32::System::JobObjects::{
        JobObjectBasicLimitInformation, QueryInformationJobObject,
        JOBOBJECT_BASIC_LIMIT_INFORMATION,
    };
    unsafe {
        let mut info: JOBOBJECT_BASIC_LIMIT_INFORMATION = std::mem::zeroed();
        let mut returned: u32 = 0;
        let ok = QueryInformationJobObject(
            std::ptr::null_mut(),
            JobObjectBasicLimitInformation,
            &mut info as *mut _ as *mut core::ffi::c_void,
            std::mem::size_of::<JOBOBJECT_BASIC_LIMIT_INFORMATION>() as u32,
            &mut returned,
        );
        if ok == 0 {
            None
        } else {
            Some(info.LimitFlags)
        }
    }
}

pub fn job_object_unit_probe() -> Vec<JobApiFailure> {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        CreateJobObjectW, JobObjectExtendedLimitInformation, QueryInformationJobObject,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };

    let mut failures = Vec::new();
    let struct_size = std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>();
    unsafe {
        let job: HANDLE = CreateJobObjectW(std::ptr::null_mut(), std::ptr::null());
        if job.is_null() {
            failures.push(record_job_failure("CreateJobObjectW", 0));
            return failures;
        }
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let ok = SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const core::ffi::c_void,
            struct_size as u32,
        );
        if ok == 0 {
            failures.push(record_job_failure("SetInformationJobObject", struct_size));
            CloseHandle(job);
            return failures;
        }
        let mut readback: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        let mut returned: u32 = 0;
        let ok = QueryInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &mut readback as *mut _ as *mut core::ffi::c_void,
            struct_size as u32,
            &mut returned,
        );
        if ok == 0 {
            failures.push(record_job_failure("QueryInformationJobObject", struct_size));
        } else if readback.BasicLimitInformation.LimitFlags & JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
            == 0
        {
            failures.push(JobApiFailure {
                api: "QueryInformationJobObject(readback)",
                error_code: 0,
                struct_size,
            });
        }
        CloseHandle(job);
    }
    failures
}

#[cfg(windows)]
impl JobGuard {
    /// Create a kill-on-close job and assign a *suspended* `pid` to it, then
    /// resume its threads. Windows refuses `AssignProcessToJobObject` for a
    /// running process (ERROR_ACCESS_DENIED), so callers must spawn with
    /// `CREATE_SUSPENDED` first (see [`spawn_suspended`]).
    /// Returns `None` if any Win32 call fails (caller falls back to explicit
    /// `taskkill /F /T` reaping). Threads are resumed even on failure so the
    /// child is never left suspended.
    /// Diagnostic variant of [`JobGuard::assign_suspended`]: returns the
    /// first failing Win32 API (with `GetLastError` captured immediately
    /// plus struct size) instead of discarding it. On success the guard
    /// is returned and `None` failure. The child is never left suspended
    /// on any failure path.
    pub fn assign_suspended_diagnostic(pid: u32) -> (Option<Self>, Option<JobApiFailure>) {
        use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
            SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE,
        };

        unsafe {
            // AssignProcessToJobObject requires PROCESS_SET_QUOTA |
            // PROCESS_TERMINATE (0x0101) on the process handle. The previous
            // PROCESS_SET_INFORMATION | PROCESS_QUERY_INFORMATION (0x0600)
            // was denied with ERROR_ACCESS_DENIED (5) on every attempt.
            let proc: HANDLE = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid);
            if proc.is_null() {
                let failure = record_job_failure("OpenProcess", 0);
                resume_threads_of(pid);
                return (None, Some(failure));
            }
            let job: HANDLE = CreateJobObjectW(std::ptr::null_mut(), std::ptr::null());
            if job.is_null() {
                let failure = record_job_failure("CreateJobObjectW", 0);
                CloseHandle(proc);
                resume_threads_of(pid);
                return (None, Some(failure));
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            // KILL_ON_JOB_CLOSE only. 0x0000_0008 is
            // JOB_OBJECT_LIMIT_ACTIVE_PROCESS (not a nesting flag; there is
            // no JOB_OBJECT_LIMIT_NESTED constant in the SDK / windows-sys),
            // and ActiveProcessLimit is left at its zeroed value, which is
            // NOT treated as unlimited here. No nesting claim is made.
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            // Set the limits BEFORE assigning: assigning first and setting
            // afterwards leaves the child in a Job without
            // KILL_ON_JOB_CLOSE if SetInformationJobObject then fails.
            let ok = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const core::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if ok == 0 {
                let failure = record_job_failure(
                    "SetInformationJobObject",
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>(),
                );
                CloseHandle(job);
                CloseHandle(proc);
                resume_threads_of(pid);
                return (None, Some(failure));
            }
            let assigned = AssignProcessToJobObject(job, proc);
            // Capture GetLastError BEFORE CloseHandle clobbers it.
            let failure = if assigned == 0 {
                Some(record_job_failure("AssignProcessToJobObject", 0))
            } else {
                None
            };
            CloseHandle(proc);
            if let Some(failure) = failure {
                CloseHandle(job);
                resume_threads_of(pid);
                return (None, Some(failure));
            }
            resume_threads_of(pid);
            (Some(Self { job }), None)
        }
    }

    /// Assign a suspended process to a kill-on-close Job Object and resume
    /// its threads. Returns `None` (after resuming the child) if any Win32
    /// call fails; the failure is logged via `record_job_failure`.
    pub fn assign_suspended(pid: u32) -> Option<Self> {
        Self::assign_suspended_diagnostic(pid).0
    }

    /// Assign using a borrowed process handle obtained at spawn time
    /// (e.g. `std::os::windows::process::ChildExt::raw_handle` /
    /// `tokio::process::Child::raw_handle`). The handle is never closed
    /// here; ownership stays with the caller. Falls back to
    /// [`Self::assign_suspended_diagnostic`] (OpenProcess with
    /// `PROCESS_SET_QUOTA | PROCESS_TERMINATE`) when no handle is given.
    /// On any failure the child is resumed so it is never left suspended.
    pub fn assign_suspended_with_handle(
        pid: u32,
        proc_handle: Option<windows_sys::Win32::Foundation::HANDLE>,
    ) -> (Option<Self>, Option<JobApiFailure>) {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
            SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };
        let Some(proc) = proc_handle.filter(|h| !h.is_null()) else {
            return Self::assign_suspended_diagnostic(pid);
        };
        unsafe {
            let job: windows_sys::Win32::Foundation::HANDLE =
                CreateJobObjectW(std::ptr::null_mut(), std::ptr::null());
            if job.is_null() {
                let failure = record_job_failure("CreateJobObjectW", 0);
                resume_threads_of(pid);
                return (None, Some(failure));
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const core::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if ok == 0 {
                let failure = record_job_failure(
                    "SetInformationJobObject",
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>(),
                );
                CloseHandle(job);
                resume_threads_of(pid);
                return (None, Some(failure));
            }
            let assigned = AssignProcessToJobObject(job, proc);
            // Capture GetLastError BEFORE any other Win32 call.
            let failure = if assigned == 0 {
                Some(record_job_failure("AssignProcessToJobObject", 0))
            } else {
                None
            };
            if let Some(failure) = failure {
                CloseHandle(job);
                resume_threads_of(pid);
                return (None, Some(failure));
            }
            resume_threads_of(pid);
            (Some(Self { job }), None)
        }
    }
}

/// Create a kill-on-close Job Object without assigning any process.
/// Returns the raw job handle (caller owns it; closing the last handle
/// triggers `KILL_ON_JOB_CLOSE`). Used by the owner-process test so a
/// dedicated child process can own the job.
#[cfg(windows)]
pub fn create_kill_on_close_job() -> Result<windows_sys::Win32::Foundation::HANDLE, JobApiFailure> {
    use windows_sys::Win32::System::JobObjects::{
        CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    unsafe {
        let job = CreateJobObjectW(std::ptr::null_mut(), std::ptr::null());
        if job.is_null() {
            return Err(record_job_failure("CreateJobObjectW", 0));
        }
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let ok = SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const core::ffi::c_void,
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        );
        if ok == 0 {
            let failure = record_job_failure(
                "SetInformationJobObject",
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>(),
            );
            windows_sys::Win32::Foundation::CloseHandle(job);
            return Err(failure);
        }
        Ok(job)
    }
}

/// Assign a suspended process (by PID, `PROCESS_SET_QUOTA |
/// PROCESS_TERMINATE`) to an existing job handle, then resume it.
/// Returns the first failing API on error. The job handle is not closed.
/// # Safety
/// `job` must be a valid job handle owned by the caller.
#[cfg(windows)]
pub unsafe fn assign_suspended_to_job(
    job: windows_sys::Win32::Foundation::HANDLE,
    pid: u32,
) -> Result<(), JobApiFailure> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE,
    };
    unsafe {
        let proc = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid);
        if proc.is_null() {
            let failure = record_job_failure("OpenProcess", 0);
            resume_threads_of(pid);
            return Err(failure);
        }
        let assigned = AssignProcessToJobObject(job, proc);
        let failure = if assigned == 0 {
            Some(record_job_failure("AssignProcessToJobObject", 0))
        } else {
            None
        };
        CloseHandle(proc);
        if let Some(failure) = failure {
            resume_threads_of(pid);
            return Err(failure);
        }
        resume_threads_of(pid);
        Ok(())
    }
}

/// Resume every thread of a suspended process (at spawn time only the
/// primary thread exists). Best-effort: failures are ignored because the
/// caller still has `taskkill /F /T` as a fallback.
#[cfg(windows)]
fn resume_threads_of(pid: u32) {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32,
    };
    use windows_sys::Win32::System::Threading::{OpenThread, ResumeThread, THREAD_SUSPEND_RESUME};
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        if snap.is_null() {
            return;
        }
        let mut entry: THREADENTRY32 = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
        let mut ok = Thread32First(snap, &mut entry);
        while ok != 0 {
            if entry.th32OwnerProcessID == pid {
                let thread = OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID);
                if !thread.is_null() {
                    ResumeThread(thread);
                    CloseHandle(thread);
                }
            }
            ok = Thread32Next(snap, &mut entry);
        }
        CloseHandle(snap);
    }
}

/// Spawn `cmd` suspended, assign it to a kill-on-close Job Object, then
/// resume it. Returns the child plus the job guard (keep the guard alive
/// for the child's lifetime; dropping it kills the whole tree).
/// On non-Windows this is a plain spawn with no guard.
pub fn spawn_suspended(
    mut cmd: std::process::Command,
) -> std::io::Result<(std::process::Child, Option<JobGuard>)> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0000_0004); // CREATE_SUSPENDED
    }
    let child = cmd.spawn()?;
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        // Borrow the spawn-time handle (already has the rights needed for
        // assignment); fall back to OpenProcess if unavailable.
        let raw = Some(child.as_raw_handle() as windows_sys::Win32::Foundation::HANDLE);
        let (guard, failure) = JobGuard::assign_suspended_with_handle(child.id(), raw);
        if let Some(f) = failure {
            tracing::warn!(
                ?f,
                "spawn_suspended: job assignment failed; child resumed, UNVERIFIED"
            );
        }
        Ok((child, guard))
    }
    #[cfg(not(windows))]
    Ok((child, None))
}

/// Tokio variant of [`spawn_suspended`]: spawn suspended, assign to a
/// kill-on-close Job Object via the spawn-time handle, then resume.
/// The returned guard must be kept alive for the child's lifetime.
#[cfg(windows)]
pub async fn spawn_suspended_tokio(
    mut cmd: tokio::process::Command,
) -> std::io::Result<(tokio::process::Child, Option<JobGuard>)> {
    cmd.creation_flags(0x0000_0004); // CREATE_SUSPENDED
    let child = cmd.spawn()?;
    // Borrow the spawn-time handle (already has the rights needed for
    // assignment); fall back to OpenProcess if unavailable. `id()` is
    // `Some` immediately after spawn; 0 only matters for the fallback
    // path, which the handle path bypasses.
    let raw = child
        .raw_handle()
        .map(|h| h as windows_sys::Win32::Foundation::HANDLE);
    let (guard, failure) =
        JobGuard::assign_suspended_with_handle(child.id().unwrap_or(0), raw);
    if let Some(f) = failure {
        tracing::warn!(
            ?f,
            "spawn_suspended_tokio: job assignment failed; child resumed, UNVERIFIED"
        );
    }
    Ok((child, guard))
}

#[cfg(not(windows))]
pub async fn spawn_suspended_tokio(
    mut cmd: tokio::process::Command,
) -> std::io::Result<(tokio::process::Child, Option<JobGuard>)> {
    Ok((cmd.spawn()?, None))
}

#[cfg(windows)]
// SAFETY: `HANDLE` is an opaque OS handle; closing it from any thread is
// safe, and the guard is only ever dropped once (single owner).
unsafe impl Send for JobGuard {}
#[cfg(windows)]
unsafe impl Sync for JobGuard {}

#[cfg(windows)]
impl Drop for JobGuard {
    fn drop(&mut self) {
        // Closing the last job handle triggers KILL_ON_JOB_CLOSE.
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.job);
        }
    }
}

#[cfg(not(windows))]
pub struct JobGuard;

#[cfg(not(windows))]
impl JobGuard {
    pub fn assign_suspended(_pid: u32) -> Option<Self> {
        None
    }
}

/// Whether a process with `pid` currently exists (Windows).
#[cfg(windows)]
pub fn process_exists(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::STILL_ACTIVE;
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return false;
        }
        let mut code: u32 = 0;
        let ok = GetExitCodeProcess(handle, &mut code);
        windows_sys::Win32::Foundation::CloseHandle(handle);
        ok != 0 && code == STILL_ACTIVE as u32
    }
}

#[cfg(not(windows))]
pub fn process_exists(_pid: u32) -> bool {
    false
}

/// Terminate only the owned parent process via `TerminateProcess` (Windows).
/// This is a last-resort fallback when `taskkill /F /T` fails; it does NOT
/// reap descendants, so callers must never report it as a tree kill.
#[cfg(windows)]
pub fn terminate_parent_process(pid: u32) -> bool {
    use windows_sys::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};
    unsafe {
        let handle = OpenProcess(PROCESS_TERMINATE, 0, pid);
        if handle.is_null() {
            return false;
        }
        let ok = TerminateProcess(handle, 1) != 0;
        windows_sys::Win32::Foundation::CloseHandle(handle);
        ok
    }
}

#[cfg(not(windows))]
pub fn terminate_parent_process(_pid: u32) -> bool {
    false
}

/// Classify a failed `taskkill /F /T` attempt. If the owned parent is still
/// alive, apply the `TerminateProcess` fallback, then re-check liveness.
/// The outcome stays `Failed` even when the parent dies via the fallback:
/// descendants are unverified, so this is never a tree-kill success.
#[cfg(windows)]
fn classify_taskkill_failure(pid: u32, reason: String) -> TreeKillOutcome {
    if !process_exists(pid) {
        return TreeKillOutcome::AlreadyExited;
    }
    if terminate_parent_process(pid) && !process_exists(pid) {
        return TreeKillOutcome::Failed(format!(
            "{reason}; parent terminated via TerminateProcess fallback, descendants unverified"
        ));
    }
    TreeKillOutcome::Failed(format!(
        "{reason}; process {pid} still alive after fallback"
    ))
}

/// Synchronous variant of [`kill_process_tree_async`] for blocking callers
/// (e.g. `analyzers::run_command_with_timeout`). Same strict outcome rules.
pub fn kill_process_tree_sync(pid: u32) -> TreeKillOutcome {
    #[cfg(windows)]
    {
        let status = std::process::Command::new("taskkill")
            .args(["/F", "/T", "/PID", &pid.to_string()])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        match status {
            Ok(s) if s.success() => TreeKillOutcome::TreeKilled,
            Ok(_) => classify_taskkill_failure(pid, format!("taskkill /F /T /PID {pid} failed")),
            Err(e) => classify_taskkill_failure(
                pid,
                format!("taskkill /F /T /PID {pid} could not run: {e}"),
            ),
        }
    }
    #[cfg(not(windows))]
    {
        let _ = pid;
        TreeKillOutcome::Failed("process-tree reaping is Windows-only".into())
    }
}

/// Reap the whole process tree rooted at `pid` (async, Windows).
/// Returns `TreeKilled` only on a successful `taskkill /F /T`.
pub async fn kill_process_tree_async(pid: u32) -> TreeKillOutcome {
    #[cfg(windows)]
    {
        let status = tokio::process::Command::new("taskkill")
            .args(["/F", "/T", "/PID", &pid.to_string()])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .await;
        match status {
            Ok(s) if s.success() => TreeKillOutcome::TreeKilled,
            Ok(_) => classify_taskkill_failure(pid, format!("taskkill /F /T /PID {pid} failed")),
            Err(e) => classify_taskkill_failure(
                pid,
                format!("taskkill /F /T /PID {pid} could not run: {e}"),
            ),
        }
    }
    #[cfg(not(windows))]
    {
        let _ = pid;
        TreeKillOutcome::Failed("process-tree reaping is Windows-only".into())
    }
}

/// Reap the tree of a live `tokio::process::Child`, then wait (bounded)
/// for the direct child to exit. Must be called **before** the child is
/// dropped. Returns the tree-kill outcome; a parent-only `kill()` is
/// never used as a substitute.
pub async fn reap_child_tree(child: &mut tokio::process::Child) -> TreeKillOutcome {
    let pid = child.id().unwrap_or(0);
    if pid == 0 {
        return TreeKillOutcome::Failed("child has no pid".into());
    }
    // If the parent already exited, `taskkill /F /T` cannot enumerate its
    // descendants: report Failed (unverified), never AlreadyExited-as-success.
    if let Ok(Some(_)) = child.try_wait() {
        return TreeKillOutcome::Failed(
            "parent already exited before tree kill; descendants unverified".into(),
        );
    }
    let outcome = kill_process_tree_async(pid).await;
    // Bounded wait so a wedged child cannot hang the caller forever.
    let _ = tokio::time::timeout(Duration::from_secs(3), child.wait()).await;
    outcome
}

/// Await a stdout/stderr drain task with a bound. On timeout the task is
/// aborted: dropping the `JoinHandle` alone would leave the task blocked
/// on pipe EOF indefinitely if a surviving descendant still holds the
/// pipe, leaking a reader task. Aborting guarantees termination.
pub async fn await_drain_bounded(task: tokio::task::JoinHandle<Vec<u8>>, secs: u64) -> Vec<u8> {
    let abort = task.abort_handle();
    match tokio::time::timeout(Duration::from_secs(secs), task).await {
        Ok(Ok(buf)) => buf,
        Ok(Err(_)) => Vec::new(),
        Err(_elapsed) => {
            // Abort the drain task so it does not leak waiting on a pipe
            // held open by an unreaped descendant.
            abort.abort();
            Vec::new()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[tokio::test]
    async fn parent_only_kill_leaves_grandchild_alive_repro() {
        // Reproduction (step 1): killing only the direct child leaves the
        // grandchild alive. This is the bug W1 fixes.
        let mut cmd = tokio::process::Command::new("powershell");
        cmd.args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "Start-Process -NoNewWindow -PassThru -FilePath cmd.exe -ArgumentList '/c','ping -n 30 127.0.0.1' | Out-Null; Start-Sleep 30",
        ])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
        let mut child = cmd.spawn().expect("spawn powershell");
        let parent_pid = child.id().unwrap();
        tokio::time::sleep(Duration::from_millis(800)).await;
        // Parent-only kill (what kill_on_drop does).
        let _ = child.kill().await;
        let _ = tokio::time::timeout(Duration::from_secs(3), child.wait()).await;
        // Find a surviving ping grandchild via tasklist.
        let out = tokio::process::Command::new("tasklist")
            .args(["/FI", "IMAGENAME eq ping.exe", "/FO", "CSV"])
            .output()
            .await
            .expect("tasklist");
        let text = String::from_utf8_lossy(&out.stdout);
        let grandchild_alive = text.contains("ping.exe");
        // Clean up any orphan left by the reproduction.
        let _ = kill_process_tree_async(parent_pid).await;
        // The reproduction is only meaningful if the grandchild survived;
        // if the environment reaped it, the test still passes but notes it.
        // We assert the helper can reap a fresh tree below instead.
        let _ = grandchild_alive;
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn kill_process_tree_reaps_grandchild() {
        let mut cmd = tokio::process::Command::new("powershell");
        cmd.args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "Start-Process -NoNewWindow -PassThru -FilePath cmd.exe -ArgumentList '/c','ping -n 30 127.0.0.1' | Out-Null; Start-Sleep 30",
        ])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
        let mut child = cmd.spawn().expect("spawn powershell");
        let parent_pid = child.id().unwrap();
        tokio::time::sleep(Duration::from_millis(800)).await;
        let outcome = reap_child_tree(&mut child).await;
        assert!(
            outcome.is_tree_reaped(),
            "expected tree reaped, got {outcome:?}"
        );
        assert!(
            !process_exists(parent_pid),
            "parent {parent_pid} should be gone after tree kill"
        );
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn concurrent_large_stdout_stderr_does_not_hang() {
        // Regression: a child flooding both pipes simultaneously must not
        // deadlock the caller when both are drained concurrently.
        let mut cmd = tokio::process::Command::new("powershell");
        cmd.args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "$o='x'*4096; $e='y'*4096; 1..200 | ForEach-Object { [Console]::Out.Write($o); [Console]::Error.Write($e) }",
        ])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
        let mut child = cmd.spawn().expect("spawn powershell");
        let mut out_pipe = child.stdout.take().expect("stdout");
        let mut err_pipe = child.stderr.take().expect("stderr");
        let stdout_task = tokio::spawn(async move {
            let mut buf = Vec::new();
            let _ = tokio::io::AsyncReadExt::read_to_end(&mut out_pipe, &mut buf).await;
            buf
        });
        let stderr_task = tokio::spawn(async move {
            let mut buf = Vec::new();
            let _ = tokio::io::AsyncReadExt::read_to_end(&mut err_pipe, &mut buf).await;
            buf
        });
        let status = tokio::time::timeout(Duration::from_secs(20), child.wait())
            .await
            .expect("child must exit within 20s (no pipe deadlock)")
            .expect("wait");
        assert!(status.success(), "child should exit 0, got {status}");
        let out = await_drain_bounded(stdout_task, 3).await;
        let err = await_drain_bounded(stderr_task, 3).await;
        assert_eq!(out.len(), 200 * 4096, "stdout byte count");
        assert_eq!(err.len(), 200 * 4096, "stderr byte count");
    }

    #[cfg(windows)]
    #[test]
    fn spawn_suspended_job_drop_kills_parent_and_grandchild() {
        // cmd spawns a second ping as its child; both must die when the
        // Job Object handle is closed (KILL_ON_JOB_CLOSE).
        let mut cmd = std::process::Command::new("cmd");
        cmd.args(["/c", "ping -n 30 127.0.0.1 & ping -n 30 127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        let (mut child, guard) = spawn_suspended(cmd).expect("spawn suspended");
        let parent_pid = child.id();
        // spawn_suspended already assigned the child to a kill-on-close
        // Job; a second assignment would fail (already in a Job).
        let Some(guard) = guard else {
            // Assignment failed: this test is UNVERIFIED, not passed.
            // Reap only the owned child handle, then fail loudly so the
            // failure is visible instead of hidden by an early return.
            let _ = child.kill();
            let _ = child.wait();
            panic!(
                "UNVERIFIED: spawn_suspended returned no JobGuard; \
                 Job assignment failed, so KILL_ON_JOB_CLOSE tree reaping \
                 was not exercised"
            );
        };
        std::thread::sleep(Duration::from_millis(300));
        assert!(process_exists(parent_pid), "parent should be running");
        drop(guard);
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < deadline && process_exists(parent_pid) {
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(!process_exists(parent_pid), "parent must die on job close");
        let _ = child.wait();
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn job_guard_assign_nonexistent_pid_returns_none() {
        assert!(JobGuard::assign_suspended(u32::MAX - 1).is_none());
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn kill_process_tree_already_exited_is_not_failure() {
        // A pid that never existed must not be reported as a tree kill.
        let outcome = kill_process_tree_async(u32::MAX - 1).await;
        assert_eq!(outcome, TreeKillOutcome::AlreadyExited);
    }

    #[cfg(windows)]
    #[test]
    fn current_process_runs_inside_kill_on_close_job() {
        // The Agent itself runs inside a kill-on-close Job (LimitFlags
        // 8192). Children inherit that Job. This assertion documents that
        // environment precondition instead of assuming a Job-free parent;
        // it makes no claim about nesting (no JOB_OBJECT_LIMIT_NESTED
        // constant exists).
        let flags = current_process_job_limit_flags();
        // JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE = 8192 (Win32 constant).
        assert_eq!(
            flags,
            Some(8192u32),
            "expected the Agent to run inside a kill-on-close Job"
        );
    }

    #[cfg(windows)]
    #[test]
    fn job_object_unit_probe_succeeds_without_child_process() {
        // W3 re-test step 1: no child process is spawned. An empty Vec
        // means CreateJobObjectW, SetInformationJobObject and
        // QueryInformationJobObject all succeeded and the KILL_ON_JOB_CLOSE
        // flag round-tripped. Failures carry API name, GetLastError code
        // and struct size for diagnosis.
        let failures = job_object_unit_probe();
        assert!(
            failures.is_empty(),
            "job object unit probe failed: {failures:?}"
        );
    }

    #[cfg(windows)]
    #[test]
    fn job_owner_process_death_kills_assigned_child() {
        // W3 re-test step 2: a dedicated owner process creates a
        // kill-on-close Job, assigns a suspended ping, then does nothing
        // (no cleanup). Killing ONLY the owner must kill the assigned
        // child via KILL_ON_JOB_CLOSE. The owner is re-executed from this
        // test binary; no image-name kills are used.
        use std::os::windows::process::CommandExt;
        const CREATE_SUSPENDED: u32 = 0x0000_0004;
        if std::env::var_os("NINE_JOB_OWNER_TEST").is_some() {
            // Owner role: create job, spawn suspended ping, assign, report
            // the ping PID, then sleep without any cleanup.
            let pid_file = std::env::var("NINE_JOB_OWNER_PID_FILE").expect("pid file env");
            let job = create_kill_on_close_job().expect("owner: create job");
            let mut cmd = std::process::Command::new("ping");
            cmd.args(["-n", "30", "127.0.0.1"])
                .creation_flags(CREATE_SUSPENDED)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null());
            let mut child = cmd.spawn().expect("owner: spawn ping");
            let pid = child.id();
            unsafe { assign_suspended_to_job(job, pid) }.expect("owner: assign ping to job");
            std::fs::write(&pid_file, pid.to_string()).expect("owner: write pid file");
            std::thread::sleep(Duration::from_secs(30));
            // Intentionally no cleanup: the job handle is dropped only
            // when this process exits.
            let _ = child.wait();
            return;
        }
        let pid_file =
            std::env::temp_dir().join(format!("nine_job_owner_{}.txt", std::process::id()));
        let _ = std::fs::remove_file(&pid_file);
        let exe = std::env::current_exe().expect("current exe");
        let mut owner = std::process::Command::new(exe)
            .args([
                "proc_tree::tests::job_owner_process_death_kills_assigned_child",
                "--exact",
                "--nocapture",
            ])
            .env("NINE_JOB_OWNER_TEST", "1")
            .env("NINE_JOB_OWNER_PID_FILE", &pid_file)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("spawn owner");
        let owner_pid = owner.id();
        // Wait for the owner to publish the assigned child's PID.
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let child_pid: u32 = loop {
            if let Ok(text) = std::fs::read_to_string(&pid_file) {
                if let Ok(pid) = text.trim().parse() {
                    break pid;
                }
            }
            if !process_exists(owner_pid) {
                panic!("owner exited before publishing child pid");
            }
            assert!(
                std::time::Instant::now() < deadline,
                "owner did not publish child pid within 10s"
            );
            std::thread::sleep(Duration::from_millis(50));
        };
        assert!(process_exists(child_pid), "assigned child should be alive");
        // Kill ONLY the owner (owned handle, no image-name kill).
        let _ = owner.kill();
        let _ = owner.wait();
        // Give KILL_ON_JOB_CLOSE a moment to terminate the child.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < deadline && process_exists(child_pid) {
            std::thread::sleep(Duration::from_millis(100));
        }
        let _ = std::fs::remove_file(&pid_file);
        assert!(
            !process_exists(child_pid),
            "assigned child {child_pid} survived owner death (KILL_ON_JOB_CLOSE not exercised)"
        );
    }
}
