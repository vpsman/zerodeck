use std::{fs::File, io, os::fd::FromRawFd};
pub use ui::console::{Vt, shutdown_fd};
/// Wake poll when DHCP adds or removes an IPv4 address, independently of association.
pub fn address_events() -> io::Result<File> {
    unsafe {
        let fd = libc::socket(
            libc::AF_NETLINK,
            libc::SOCK_RAW | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC,
            libc::NETLINK_ROUTE,
        );
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let file = File::from_raw_fd(fd);
        let mut addr: libc::sockaddr_nl = std::mem::zeroed();
        addr.nl_family = libc::AF_NETLINK as _;
        addr.nl_groups = libc::RTMGRP_IPV4_IFADDR as _;
        if libc::bind(
            fd,
            (&raw const addr).cast(),
            std::mem::size_of_val(&addr) as _,
        ) < 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(file)
    }
}

/// While CodeDeck owns the input and LCD, only its exit and desk shutdown
/// matter. Forward shutdown even when the service manager signals just us.
pub fn codedeck(stop: &File) -> io::Result<std::process::ExitStatus> {
    use std::os::fd::AsRawFd;
    let mut child = std::process::Command::new("/usr/bin/codedeck")
        .env("ZERODECK_DESK_OWNS_VT", "1")
        .spawn()?;
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, child.id(), 0) };
    if fd < 0 {
        let error = io::Error::last_os_error();
        let _ = child.kill();
        let _ = child.wait();
        return Err(error);
    }
    let pid = unsafe { File::from_raw_fd(fd as i32) };
    let mut fds = [pid.as_raw_fd(), stop.as_raw_fd()].map(|fd| libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    });
    loop {
        if unsafe { libc::poll(fds.as_mut_ptr(), 2, -1) } >= 0 {
            if fds[1].revents != 0 {
                unsafe {
                    libc::kill(child.id() as _, libc::SIGKILL);
                }
            }
            return child.wait();
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
    }
}
