use std::net::{Ipv4Addr, SocketAddr, TcpListener};
use std::os::fd::OwnedFd;

use anyhow::{Context, ensure};
use rustix::io::{FdFlags, fcntl_setfd};

const REINSTALL: &str = "run `nunchi service uninstall`, then `nunchi service install` again";

/// Takes over the listening socket launchd holds for this job. Never binds one itself.
///
/// Call it before anything can spawn a child process: until it returns, the descriptor is
/// inheritable.
pub(crate) fn listener(port: u16) -> anyhow::Result<TcpListener> {
    let descriptors = activate()
        .with_context(|| format!("launchd did not hand over the listening socket; {REINSTALL}"))?;
    adopt(descriptors, port)
}

fn adopt(descriptors: Vec<OwnedFd>, port: u16) -> anyhow::Result<TcpListener> {
    for descriptor in &descriptors {
        fcntl_setfd(descriptor, FdFlags::CLOEXEC)?;
    }
    let count = descriptors.len();
    let [descriptor] = <[OwnedFd; 1]>::try_from(descriptors)
        .map_err(|_| anyhow::anyhow!("launchd handed over {count} sockets, not 1; {REINSTALL}"))?;
    let listener = TcpListener::from(descriptor);
    let expected = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let actual = listener
        .local_addr()
        .with_context(|| format!("launchd's socket has no IP address; {REINSTALL}"))?;
    ensure!(
        actual == expected,
        "launchd listens on {actual}, but config.toml expects {expected}; {REINSTALL}"
    );
    listener.set_nonblocking(true)?;
    Ok(listener)
}

#[cfg(target_os = "macos")]
fn activate() -> std::io::Result<Vec<OwnedFd>> {
    use std::ffi::{CString, c_char, c_int, c_void};
    use std::os::fd::FromRawFd;

    // Both are in libSystem, which every macOS binary links. See `man 3 launch_activate_socket`.
    unsafe extern "C" {
        fn launch_activate_socket(
            name: *const c_char,
            fds: *mut *mut c_int,
            count: *mut usize,
        ) -> c_int;
        fn free(pointer: *mut c_void);
    }

    let name = CString::new(super::SOCKET_NAME)?;
    let mut fds: *mut c_int = std::ptr::null_mut();
    let mut count = 0;
    // SAFETY: `name` is NUL-terminated and outlives the call; `fds` and `count` are valid,
    // exclusively borrowed out-parameters.
    let code = unsafe { launch_activate_socket(name.as_ptr(), &mut fds, &mut count) };
    if code != 0 {
        return Err(std::io::Error::from_raw_os_error(code));
    }
    if fds.is_null() {
        return Ok(Vec::new());
    }
    // SAFETY: on success `fds` points to `count` initialized descriptors in a heap array that
    // the caller owns. launchd hands each socket over once per process, so nothing else in this
    // process owns them. The array is freed exactly once and not used afterwards.
    unsafe {
        let descriptors = std::slice::from_raw_parts(fds, count)
            .iter()
            .map(|fd| OwnedFd::from_raw_fd(*fd))
            .collect();
        free(fds.cast());
        Ok(descriptors)
    }
}

#[cfg(not(target_os = "macos"))]
fn activate() -> std::io::Result<Vec<OwnedFd>> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "unsupported: --launchd needs macOS",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustix::io::fcntl_getfd;

    fn bound(address: Ipv4Addr) -> (OwnedFd, u16) {
        let listener = TcpListener::bind((address, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let descriptor = OwnedFd::from(listener);
        // As inherited from launchd: open across exec and blocking.
        fcntl_setfd(&descriptor, FdFlags::empty()).unwrap();
        (descriptor, port)
    }

    #[test]
    fn adopted_socket_is_closed_on_exec_and_nonblocking() {
        let (descriptor, port) = bound(Ipv4Addr::LOCALHOST);
        let listener = adopt(vec![descriptor], port).unwrap();
        assert!(fcntl_getfd(&listener).unwrap().contains(FdFlags::CLOEXEC));
        let err = listener.accept().unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::WouldBlock);
    }

    #[test]
    fn only_a_single_socket_on_the_configured_loopback_port_is_adopted() {
        let (descriptor, port) = bound(Ipv4Addr::LOCALHOST);
        assert!(adopt(vec![descriptor], port ^ 1).is_err());
        let (descriptor, port) = bound(Ipv4Addr::UNSPECIFIED);
        assert!(adopt(vec![descriptor], port).is_err());
        let (first, port) = bound(Ipv4Addr::LOCALHOST);
        let (second, _) = bound(Ipv4Addr::LOCALHOST);
        assert!(adopt(vec![first, second], port).is_err());
        assert!(adopt(Vec::new(), port).is_err());
        let (unix, _) = std::os::unix::net::UnixStream::pair().unwrap();
        assert!(adopt(vec![unix.into()], port).is_err());
    }
}
