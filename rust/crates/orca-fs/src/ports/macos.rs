use super::*;
use std::ffi::c_void;
unsafe extern "C" {
    fn proc_listchildpids(pid: i32, buf: *mut c_void, size: i32) -> i32;
    fn orca_listeners(
        pid: i32,
        ctx: *mut c_void,
        emit: extern "C" fn(*mut c_void, i32, *const u8, u16),
    );
}
extern "C" fn emit(ctx: *mut c_void, v4: i32, p: *const u8, port: u16) {
    // SAFETY: darwin.c supplies a live 4 or 16 byte address and the exclusive synchronous output vector.
    unsafe {
        let ip = if v4 != 0 {
            IpAddr::from(p.cast::<[u8; 4]>().read())
        } else {
            IpAddr::from(p.cast::<[u8; 16]>().read())
        };
        (*ctx.cast::<Vec<SocketAddr>>()).push(SocketAddr::new(ip, port))
    }
}
pub fn scan(roots: &[u32]) -> io::Result<Vec<Listener>> {
    let mut rows = vec![];
    let mut fds: Vec<SocketAddr> = vec![];
    let mut children = vec![0u32; 128];
    walk(roots, |pid, next| {
        loop {
            // SAFETY: children holds exactly the advertised number of writable bytes.
            let n = unsafe {
                proc_listchildpids(
                    pid as i32,
                    children.as_mut_ptr().cast(),
                    (children.len() * 4) as i32,
                )
            }
            .max(0) as usize;
            if n < children.len() {
                next.extend_from_slice(&children[..n]);
                break;
            }
            children.resize(children.len() * 2, 0);
        }
        // SAFETY: the callback only borrows fds until orca_listeners returns.
        unsafe { orca_listeners(pid as i32, std::ptr::from_mut(&mut fds).cast(), emit) }
        rows.extend(fds.drain(..).map(|address| Listener { pid, address }));
    });
    Ok(rows)
}
