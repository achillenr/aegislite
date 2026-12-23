use std::mem::size_of;
use thiserror::Error;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_BASIC_PROCESS_ID_LIST, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectBasicProcessIdList, JobObjectExtendedLimitInformation, QueryInformationJobObject,
    SetInformationJobObject,
};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE};

#[derive(Debug, Error)]
pub enum JobError {
    #[error("Windows Job Object operation failed: {0}")]
    Win32(#[from] windows::core::Error),
}

/// RAII wrapper around a Windows Job Object configured with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`.
/// All child processes (and their descendants) assigned to this guard are automatically terminated
/// when the guard drops or when the host process exits/crashes.
pub struct JobGuard {
    handle: HANDLE,
}

// SAFETY: Windows Job Object handles are kernel handles safe to send/share across threads;
// all Win32 operations on the handle are kernel-synchronized.
unsafe impl Send for JobGuard {}
// SAFETY: Same kernel handle guarantee for shared references.
unsafe impl Sync for JobGuard {}

impl JobGuard {
    /// Creates a Job Object with `KILL_ON_JOB_CLOSE` for child process trees (such as WebView2).
    pub fn new() -> Result<Self, JobError> {
        // SAFETY: Creating an anonymous Job Object with default security attributes.
        let handle = unsafe { CreateJobObjectW(None, None)? };

        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;

        // SAFETY: `handle` is valid and `info` is properly initialized with exact struct size.
        let res = unsafe {
            SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                (&raw const info).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if let Err(err) = res {
            // SAFETY: Close the newly created handle before returning error.
            let _ = unsafe { CloseHandle(handle) };
            return Err(JobError::Win32(err));
        }

        Ok(Self { handle })
    }

    /// Explicitly assigns a child process ID (for example WebView2 `BrowserProcessId`) to this job.
    /// All descendants subsequently spawned by that process automatically inherit job membership.
    pub fn assign_pid(&self, pid: u32) -> Result<(), JobError> {
        if pid == 0 || pid == std::process::id() {
            return Ok(());
        }
        // SAFETY: Opening process with minimal rights required for job assignment.
        let proc_handle =
            unsafe { OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, false, pid)? };
        // SAFETY: Both job handle and opened process handle are valid.
        let res = unsafe { AssignProcessToJobObject(self.handle, proc_handle) };
        // SAFETY: Close temporary process handle immediately.
        let _ = unsafe { CloseHandle(proc_handle) };
        res.map_err(JobError::Win32)
    }

    /// Lists all Process IDs currently tracked inside this Job Object.
    pub fn list_pids(&self) -> Result<Vec<u32>, JobError> {
        const BUF_U64_LEN: usize = 520;
        let mut buf = vec![0u64; BUF_U64_LEN];
        let buf_bytes = (buf.len() * size_of::<u64>()) as u32;

        // SAFETY: Buffer is 8-byte aligned and sized properly for `JOBOBJECT_BASIC_PROCESS_ID_LIST`.
        unsafe {
            QueryInformationJobObject(
                Some(self.handle),
                JobObjectBasicProcessIdList,
                buf.as_mut_ptr().cast(),
                buf_bytes,
                None,
            )?;
        }

        // SAFETY: Kernel populated `JOBOBJECT_BASIC_PROCESS_ID_LIST` at the start of `buf`.
        let header = unsafe { &*(buf.as_ptr().cast::<JOBOBJECT_BASIC_PROCESS_ID_LIST>()) };
        let count = header.NumberOfProcessIdsInList as usize;
        let base_ptr = (&raw const header.ProcessIdList).cast::<usize>();

        let max_fit = (buf_bytes as usize
            - std::mem::offset_of!(JOBOBJECT_BASIC_PROCESS_ID_LIST, ProcessIdList))
            / size_of::<usize>();
        let safe_count = count.min(max_fit);

        let mut pids = Vec::with_capacity(safe_count);
        for i in 0..safe_count {
            // SAFETY: `i < safe_count <= max_fit`, strictly within `buf` allocation.
            let pid = unsafe { base_ptr.add(i).read_unaligned() };
            if pid != 0 {
                pids.push(pid as u32);
            }
        }
        Ok(pids)
    }
}

impl Drop for JobGuard {
    fn drop(&mut self) {
        // SAFETY: `self.handle` is owned exclusively by `JobGuard` and valid until drop.
        // Closing it triggers `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` for all assigned child trees.
        let _ = unsafe { CloseHandle(self.handle) };
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::process::Command;
    use std::time::{Duration, Instant};

    #[test]
    fn job_guard_tracks_child_pid_and_kills_on_drop() {
        let job = JobGuard::new().expect("JobGuard creation must succeed");

        let mut child = Command::new("cmd")
            .args(["/C", "ping", "-n", "30", "127.0.0.1", ">NUL"])
            .spawn()
            .expect("spawn dummy child");
        let child_pid = child.id();

        job.assign_pid(child_pid)
            .expect("assign child pid to job object");
        let pids = job.list_pids().expect("list_pids must succeed");
        assert!(
            pids.contains(&child_pid),
            "Job Object should contain child pid {child_pid}, got {pids:?}"
        );

        let start = Instant::now();
        drop(job);
        let _ = child.wait().expect("wait child");
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "Child should be killed immediately on JobGuard drop"
        );
    }
}
