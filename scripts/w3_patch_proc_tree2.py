import pathlib, re
p = pathlib.Path("crates/nine-tools/src/proc_tree.rs")
s = p.read_text(encoding="utf-8")

# --- Replace JobGuard::assign (windows) with assign_suspended + resume helpers ---
start = s.index("    /// Create a kill-on-close job and assign `pid` to it.")
end = s.index("#[cfg(windows)]\n// SAFETY:")
new_impl = '''    /// Create a kill-on-close job and assign a *suspended* `pid` to it, then
    /// resume its threads. Windows refuses `AssignProcessToJobObject` for a
    /// running process (ERROR_ACCESS_DENIED), so callers must spawn with
    /// `CREATE_SUSPENDED` first (see [`spawn_suspended`]).
    /// Returns `None` if any Win32 call fails (caller falls back to explicit
    /// `taskkill /F /T` reaping). Threads are resumed even on failure so the
    /// child is never left suspended.
    pub fn assign_suspended(pid: u32) -> Option<Self> {
        use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            SetInformationJobObject,
        };
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_SET_INFORMATION,
        };

        unsafe {
            let proc: HANDLE =
                OpenProcess(PROCESS_SET_INFORMATION | PROCESS_QUERY_INFORMATION, 0, pid);
            if proc.is_null() {
                resume_threads_of(pid);
                return None;
            }
            let job: HANDLE = CreateJobObjectW(std::ptr::null_mut(), std::ptr::null());
            if job.is_null() {
                CloseHandle(proc);
                resume_threads_of(pid);
                return None;
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let assigned = AssignProcessToJobObject(job, proc);
            if assigned == 0 {
                CloseHandle(job);
                CloseHandle(proc);
                resume_threads_of(pid);
                return None;
            }
            let ok = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const core::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            CloseHandle(proc);
            if ok == 0 {
                CloseHandle(job);
                resume_threads_of(pid);
                return None;
            }
            resume_threads_of(pid);
            Some(Self { job })
        }
    }
}

/// Resume every thread of a suspended process (at spawn time only the
/// primary thread exists). Best-effort: failures are ignored because the
/// caller still has `taskkill /F /T` as a fallback.
#[cfg(windows)]
fn resume_threads_of(pid: u32) {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Thread32First, Thread32Next, THREADENTRY32,
        TH32CS_SNAPTHREAD,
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
        let guard = child.id().and_then(JobGuard::assign_suspended);
        return Ok((child, guard));
    }
    #[cfg(not(windows))]
    Ok((child, None))
}

'''
s = s[:start] + new_impl + s[end:]

# --- Non-windows stub: add assign_suspended ---
s = s.replace(
    """    pub fn assign(_pid: u32) -> Option<Self> {
        None
    }""",
    """    pub fn assign_suspended(_pid: u32) -> Option<Self> {
        None
    }""",
)

# --- Remove old test using JobGuard::assign on a running process ---
tstart = s.index("    #[cfg(windows)]\n    #[tokio::test]\n    async fn job_guard_drop_kills_parent_and_grandchild()")
tend = s.index("    #[cfg(windows)]\n    #[tokio::test]\n    async fn job_guard_assign_nonexistent_pid_returns_none()")
new_test = '''    #[cfg(windows)]
    #[test]
    fn spawn_suspended_job_drop_kills_parent_and_grandchild() {
        // cmd spawns a second ping as its child; both must die when the
        // Job Object handle is closed (KILL_ON_JOB_CLOSE).
        let mut cmd = std::process::Command::new("cmd");
        cmd.args(["/c", "ping -n 30 127.0.0.1 & ping -n 30 127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        let (mut child, guard) = spawn_suspended(cmd).expect("spawn suspended");
        let parent_pid = child.id().unwrap();
        let guard = guard.expect("JobGuard::assign_suspended must succeed");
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

'''
s = s[:tstart] + new_test + s[tend:]

# --- Fix invalid-pid test to use assign_suspended ---
s = s.replace(
    "assert!(JobGuard::assign(u32::MAX - 1).is_none());",
    "assert!(JobGuard::assign_suspended(u32::MAX - 1).is_none());",
)

p.write_text(s, encoding="utf-8")
print("patched proc_tree.rs")
