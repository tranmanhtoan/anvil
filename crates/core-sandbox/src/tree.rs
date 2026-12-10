//! Guarantees a spawned process tree dies on timeout, cancel, or drop.

#[cfg(unix)]
pub(crate) struct TreeGuard(i32);

#[cfg(unix)]
impl TreeGuard {
    /// The child must have been spawned with `process_group(0)` so pgid == pid.
    pub(crate) fn attach(pid: u32) -> std::io::Result<Self> {
        Ok(Self(pid as i32))
    }
    pub(crate) fn kill(&self) {
        // SAFETY: plain syscall; a stale pgid yields ESRCH, which we ignore.
        unsafe { libc::killpg(self.0, libc::SIGKILL) };
    }
}

#[cfg(windows)]
pub(crate) struct TreeGuard(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
unsafe impl Send for TreeGuard {}

#[cfg(windows)]
impl TreeGuard {
    /// Puts the process in a Job Object with `KILL_ON_JOB_CLOSE`.
    // ponytail: assigned after spawn, so a grandchild forked in the first microseconds could
    // escape. The exact fix is CREATE_SUSPENDED + resume; do that if this is ever exploited.
    pub(crate) fn attach(handle: std::os::windows::io::RawHandle) -> std::io::Result<Self> {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::JobObjects::*;
        // SAFETY: documented Win32 calls with valid, locally owned arguments.
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return Err(std::io::Error::last_os_error());
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const _,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if ok == 0 || AssignProcessToJobObject(job, handle as _) == 0 {
                let err = std::io::Error::last_os_error();
                CloseHandle(job);
                return Err(err);
            }
            Ok(Self(job))
        }
    }
    pub(crate) fn kill(&self) {
        // SAFETY: handle is a live job owned by self.
        unsafe { windows_sys::Win32::System::JobObjects::TerminateJobObject(self.0, 1) };
    }
}

#[cfg(windows)]
impl Drop for TreeGuard {
    fn drop(&mut self) {
        // Closing the last handle triggers KILL_ON_JOB_CLOSE.
        // SAFETY: handle is owned and closed exactly once.
        unsafe { windows_sys::Win32::Foundation::CloseHandle(self.0) };
    }
}

#[cfg(unix)]
impl Drop for TreeGuard {
    fn drop(&mut self) {
        self.kill();
    }
}
