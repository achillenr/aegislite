use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::mem::size_of;
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::ProcessStatus::{
    K32EmptyWorkingSet, K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    PROCESS_MEMORY_COUNTERS_EX,
};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA,
    SetProcessWorkingSetSize,
};

use crate::job::JobGuard;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProcessMemInfo {
    pub pid: u32,
    pub name: String,
    pub working_set_bytes: u64,
    pub private_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrowserMemoryReport {
    pub self_mem: ProcessMemInfo,
    pub children: Vec<ProcessMemInfo>,
    pub total_working_set_bytes: u64,
    pub total_private_bytes: u64,
    pub system_memory_load_pct: u32,
    pub system_avail_phys_bytes: u64,
}

impl BrowserMemoryReport {
    pub fn total_private_mb(&self) -> f64 {
        self.total_private_bytes as f64 / (1024.0 * 1024.0)
    }

    pub fn total_working_set_mb(&self) -> f64 {
        self.total_working_set_bytes as f64 / (1024.0 * 1024.0)
    }
}

fn query_pid_memory(pid: u32, name: String) -> Option<ProcessMemInfo> {
    // SAFETY: `K32GetProcessMemoryInfo` only requires `PROCESS_QUERY_LIMITED_INFORMATION` on Windows 10/11,
    // which avoids ACCESS_DENIED on sandboxed WebView2 renderer child processes.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()? };

    let mut pmc = PROCESS_MEMORY_COUNTERS_EX::default();
    // SAFETY: `pmc` matches `PROCESS_MEMORY_COUNTERS_EX` layout and size passed matches struct.
    let ok = unsafe {
        K32GetProcessMemoryInfo(
            handle,
            (&raw mut pmc).cast::<PROCESS_MEMORY_COUNTERS>(),
            size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        )
        .as_bool()
    };
    // SAFETY: Close temporary process handle.
    let _ = unsafe { CloseHandle(handle) };

    if !ok {
        return None;
    }

    Some(ProcessMemInfo {
        pid,
        name,
        working_set_bytes: pmc.WorkingSetSize as u64,
        private_bytes: pmc.PrivateUsage as u64,
    })
}

fn snapshot_process_names() -> Vec<(u32, u32, String)> {
    let mut entries = Vec::new();
    // SAFETY: Taking a process list snapshot via ToolHelp32.
    let Ok(snap) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else {
        return entries;
    };

    let mut pe = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };

    // SAFETY: `snap` is valid and `pe.dwSize` is initialized.
    if unsafe { Process32FirstW(snap, &raw mut pe).is_ok() } {
        loop {
            let end = pe
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(pe.szExeFile.len());
            let name = String::from_utf16_lossy(&pe.szExeFile[..end]);
            entries.push((pe.th32ProcessID, pe.th32ParentProcessID, name));

            // SAFETY: Advancing enumeration within valid snapshot.
            if unsafe { Process32NextW(snap, &raw mut pe).is_err() } {
                break;
            }
        }
    }

    // SAFETY: Closing ToolHelp32 snapshot handle.
    let _ = unsafe { CloseHandle(snap) };
    entries
}

/// Collects real memory counters across the main process, all Job Object processes, and direct descendants.
pub fn collect_browser_memory(job: Option<&JobGuard>, extra_pids: &[u32]) -> BrowserMemoryReport {
    let self_pid = std::process::id();
    let proc_table = snapshot_process_names();

    let name_for = |pid: u32| -> String {
        proc_table
            .iter()
            .find(|(p, _, _)| *p == pid)
            .map(|(_, _, n)| n.clone())
            .unwrap_or_else(|| "process".to_string())
    };

    let mut tracked_pids = HashSet::new();
    if let Some(j) = job
        && let Ok(pids) = j.list_pids()
    {
        tracked_pids.extend(pids);
    }
    for &p in extra_pids {
        if p != 0 {
            tracked_pids.insert(p);
        }
    }

    // Also include direct/descendant WebView2 children rooted at `self_pid` or `extra_pids`
    let mut changed = true;
    while changed {
        changed = false;
        for &(pid, ppid, _) in &proc_table {
            if (ppid == self_pid || tracked_pids.contains(&ppid)) && tracked_pids.insert(pid) {
                changed = true;
            }
        }
    }
    tracked_pids.remove(&self_pid);

    let self_mem = query_pid_memory(self_pid, name_for(self_pid)).unwrap_or(ProcessMemInfo {
        pid: self_pid,
        name: "aegislite.exe".to_string(),
        working_set_bytes: 0,
        private_bytes: 0,
    });

    let mut children = Vec::new();
    let mut total_ws = self_mem.working_set_bytes;
    let mut total_priv = self_mem.private_bytes;

    for pid in tracked_pids {
        if let Some(info) = query_pid_memory(pid, name_for(pid)) {
            total_ws = total_ws.saturating_add(info.working_set_bytes);
            total_priv = total_priv.saturating_add(info.private_bytes);
            children.push(info);
        }
    }
    children.sort_by_key(|a| std::cmp::Reverse(a.private_bytes));

    let mut mem_status = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: `mem_status.dwLength` is initialized to exact struct size.
    let _ = unsafe { GlobalMemoryStatusEx(&raw mut mem_status) };

    BrowserMemoryReport {
        self_mem,
        children,
        total_working_set_bytes: total_ws,
        total_private_bytes: total_priv,
        system_memory_load_pct: mem_status.dwMemoryLoad,
        system_avail_phys_bytes: mem_status.ullAvailPhys,
    }
}

/// Trims the working set of the current host process without discarding committed private data.
pub fn trim_current_working_set() {
    // SAFETY: Pseudo-handle from `GetCurrentProcess()` does not require closing.
    let proc = unsafe { GetCurrentProcess() };
    // SAFETY: Passing `usize::MAX` for min/max requests OS working-set trim.
    let _ = unsafe { SetProcessWorkingSetSize(proc, usize::MAX, usize::MAX) };
    // SAFETY: `K32EmptyWorkingSet` trims uncommitted/clean pages from working set.
    let _ = unsafe { K32EmptyWorkingSet(proc) };
}

/// Attempts to trim the working set of a child process (e.g. WebView2 renderer/browser).
pub fn trim_pid_working_set(pid: u32) {
    // SAFETY: Opening process with minimal quota/query rights for trimming.
    let Ok(proc) = (unsafe {
        OpenProcess(
            PROCESS_SET_QUOTA | PROCESS_QUERY_LIMITED_INFORMATION,
            false,
            pid,
        )
    }) else {
        return;
    };
    // SAFETY: Valid process handle obtained above.
    let _ = unsafe { K32EmptyWorkingSet(proc) };
    // SAFETY: Close handle immediately.
    let _ = unsafe { CloseHandle(proc) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_report_returns_nonzero_counters() {
        let job = JobGuard::new().ok();
        let report = collect_browser_memory(job.as_ref(), &[]);
        assert!(report.self_mem.working_set_bytes > 0);
        assert!(report.self_mem.private_bytes > 0);
        assert!(report.system_avail_phys_bytes > 0);
    }

    #[test]
    fn working_set_trim_does_not_panic() {
        trim_current_working_set();
    }
}
