//! Process table rows and tree expansion. The Windows reader uses Toolhelp32
//! directly: no `powershell.exe`, no WMI/CIM, nothing for EDR to score.

use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessRow {
    pub pid: u32,
    pub ppid: u32,
    pub name: String,
}

/// All transitive children of `root` (excluding `root`), breadth first.
/// Cycle-safe: a reused PID can make the table loop back on itself.
pub fn descendants(rows: &[ProcessRow], root: u32) -> Vec<u32> {
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    for r in rows {
        if r.pid != r.ppid {
            children.entry(r.ppid).or_default().push(r.pid);
        }
    }
    let mut seen = HashSet::from([root]);
    let mut out = Vec::new();
    let mut queue = std::collections::VecDeque::from([root]);
    while let Some(pid) = queue.pop_front() {
        for &c in children.get(&pid).map(Vec::as_slice).unwrap_or(&[]) {
            if seen.insert(c) {
                out.push(c);
                queue.push_back(c);
            }
        }
    }
    out
}

#[cfg(windows)]
pub fn read_process_table() -> std::io::Result<Vec<ProcessRow>> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };

    // SAFETY: plain Win32 call with a constant flag; the result is checked below.
    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snap == INVALID_HANDLE_VALUE {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: PROCESSENTRY32W is plain data; all-zero is a valid initial value.
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
    let mut rows = Vec::new();
    // SAFETY: `snap` is a live snapshot handle and `entry.dwSize` is set.
    let mut ok = unsafe { Process32FirstW(snap, &mut entry) } != 0;
    while ok {
        let len = entry
            .szExeFile
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(entry.szExeFile.len());
        rows.push(ProcessRow {
            pid: entry.th32ProcessID,
            ppid: entry.th32ParentProcessID,
            name: String::from_utf16_lossy(&entry.szExeFile[..len]),
        });
        // SAFETY: same handle and entry as above.
        ok = unsafe { Process32NextW(snap, &mut entry) } != 0;
    }
    let error = std::io::Error::last_os_error();
    // SAFETY: `snap` was opened above and is closed exactly once.
    unsafe { CloseHandle(snap) };
    if error.raw_os_error() != Some(windows_sys::Win32::Foundation::ERROR_NO_MORE_FILES as i32) {
        return Err(error);
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(pid: u32, ppid: u32) -> ProcessRow {
        ProcessRow {
            pid,
            ppid,
            name: String::new(),
        }
    }

    #[test]
    fn expands_transitive_children_and_survives_cycles() {
        let rows = [
            row(1, 0),
            row(2, 1),
            row(3, 2),
            row(4, 2),
            row(5, 9),
            row(1, 3),
        ];
        let mut d = descendants(&rows, 1);
        d.sort_unstable();
        assert_eq!(d, vec![2, 3, 4]);
        assert!(descendants(&rows, 7).is_empty());
    }
}
