use super::*;
use std::{
    collections::HashMap,
    mem::{size_of, size_of_val},
};
use windows_sys::Win32::{
    Foundation::*,
    NetworkManagement::IpHelper::*,
    Networking::WinSock::{AF_INET, AF_INET6},
    System::Diagnostics::ToolHelp::*,
};
fn table(family: u16) -> io::Result<Vec<u32>> {
    let mut buf = vec![0u32; 1024];
    loop {
        let mut n = size_of_val(buf.as_slice()) as u32;
        // SAFETY: buf is DWORD-aligned and n specifies its writable byte length.
        let status = unsafe {
            GetExtendedTcpTable(
                buf.as_mut_ptr().cast(),
                &mut n,
                0,
                family.into(),
                TCP_TABLE_OWNER_PID_LISTENER,
                0,
            )
        };
        match status {
            NO_ERROR => return Ok(buf),
            ERROR_INSUFFICIENT_BUFFER => buf.resize((n as usize).div_ceil(4), 0),
            _ => return Err(io::Error::from_raw_os_error(status as i32)),
        }
    }
}
pub fn scan(roots: &[u32]) -> io::Result<Vec<Listener>> {
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    // SAFETY: snapshot is checked and closed once, and entry has its mandated size.
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut ok = Process32FirstW(snap, &mut entry);
        while ok != 0 {
            children
                .entry(entry.th32ParentProcessID)
                .or_default()
                .push(entry.th32ProcessID);
            ok = Process32NextW(snap, &mut entry);
        }
        CloseHandle(snap);
    }
    let mut owners = HashSet::new();
    walk(roots, |pid, next| {
        owners.insert(pid);
        if let Some(kids) = children.get(&pid) {
            next.extend_from_slice(kids)
        }
    });
    let mut rows = vec![];
    for family in [AF_INET, AF_INET6] {
        let data = table(family)?;
        let width = if family == AF_INET {
            size_of::<MIB_TCPROW_OWNER_PID>()
        } else {
            size_of::<MIB_TCP6ROW_OWNER_PID>()
        };
        for row in data[1..].chunks_exact(width / 4).take(data[0] as usize) {
            // SAFETY: each complete chunk holds the indicated integer-only Windows row.
            let (pid, ip, port, scope) = unsafe {
                if family == AF_INET {
                    let r = row.as_ptr().cast::<MIB_TCPROW_OWNER_PID>().read_unaligned();
                    (
                        r.dwOwningPid,
                        IpAddr::from(r.dwLocalAddr.to_ne_bytes()),
                        r.dwLocalPort,
                        0,
                    )
                } else {
                    let r = row
                        .as_ptr()
                        .cast::<MIB_TCP6ROW_OWNER_PID>()
                        .read_unaligned();
                    (
                        r.dwOwningPid,
                        IpAddr::from(r.ucLocalAddr),
                        r.dwLocalPort,
                        r.dwLocalScopeId,
                    )
                }
            };
            if owners.contains(&pid) {
                let mut address = SocketAddr::new(ip, u16::from_be(port as u16));
                if let SocketAddr::V6(a) = &mut address {
                    a.set_scope_id(scope)
                }
                rows.push(Listener { pid, address })
            }
        }
    }
    Ok(rows)
}
