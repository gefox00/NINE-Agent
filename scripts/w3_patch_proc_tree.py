import pathlib
p = pathlib.Path("crates/nine-tools/src/proc_tree.rs")
s = p.read_text(encoding="utf-8")

anchor = "/// Whether a process with `pid` currently exists (Windows)."
assert anchor in s and "JobGuard" not in s

job_code = '''/// RAII Job Object guard (W3, Windows only).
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
impl JobGuard {
    /// Create a kill-on-close job and assign `pid` to it.
    /// Returns `None` if any Win32 call fails (caller falls back to
    /// explicit `taskkill /F /T` reaping).
    pub fn assign(pid: u32) -> Option<Self> {
        use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            SetInformationJobObject,
        };
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_SET_INFORMATION,
        };

        unsafe {
            let job: HANDLE = CreateJobObjectW(std::ptr::null_mut(), std::ptr::null());
            if job.is_null() {
                return None;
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
                CloseHandle(job);
                return None;
            }
            let proc: HANDLE = OpenProcess(PROCESS_SET_INFORMATION, 0, pid);
            if proc.is_null() {
                CloseHandle(job);
                return None;
            }
            let assigned = AssignProcessToJobObject(job, proc);
            CloseHandle(proc);
            if assigned == 0 {
                CloseHandle(job);
                return None;
            }
            Some(Self { job })
        }
    }
}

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
    pub fn assign(_pid: u32) -> Option<Self> {
        None
    }
}

'''
p.write_text(s.replace(anchor, job_code + anchor, 1), encoding="utf-8", newline="")
print("patched proc_tree.rs")
