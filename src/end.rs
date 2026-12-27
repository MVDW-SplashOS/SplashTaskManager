//! Ending processes. The helper that runs as root uses this file too, so
//! there is nothing of GTK in it.

use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

/// A process, and when it began (clock ticks since the computer started).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Target {
    pub pid: i32,
    pub start: u64,
}

impl Target {
    pub fn parse(s: &str) -> Option<Target> {
        let (pid, start) = s.split_once(':')?;
        Some(Target { pid: pid.parse().ok().filter(|p| *p > 1)?, start: start.parse().ok()? })
    }
}

impl std::fmt::Display for Target {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{}:{}", self.pid, self.start)
    }
}

/// When a process began, from the text of its `stat` file. Its name comes
/// second, in brackets, and may have brackets and spaces of its own.
pub fn start_of(stat: &str) -> Option<u64> {
    stat[stat.rfind(')')? + 1..].split_whitespace().nth(19)?.parse().ok()
}

/// Asks it to stop, or stops it. One that is gone already is fine.
pub fn signal(t: Target, force: bool) -> io::Result<()> {
    if t.pid <= 1 {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let gone = |e: io::Error| if e.raw_os_error() == Some(libc::ESRCH) { Ok(()) } else { Err(e) };
    // holds on to this very process: the number cannot go to another one
    // SAFETY: plain system calls; the descriptor is new and ours
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, t.pid, 0) };
    if fd < 0 {
        return gone(io::Error::last_os_error());
    }
    let fd = unsafe { OwnedFd::from_raw_fd(fd as i32) };
    match std::fs::read_to_string(format!("/proc/{}/stat", t.pid)) {
        Ok(s) if start_of(&s) == Some(t.start) => {}
        _ => return Ok(()),
    }
    let sig = if force { libc::SIGKILL } else { libc::SIGTERM };
    let r = unsafe { libc::syscall(libc::SYS_pidfd_send_signal, fd.as_raw_fd(), sig, std::ptr::null::<libc::siginfo_t>(), 0) };
    if r < 0 { gone(io::Error::last_os_error()) } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::process::ExitStatusExt;
    use std::process::Command;

    #[test]
    fn only_the_one_that_was_meant() {
        let mut c = Command::new("sleep").arg("60").spawn().unwrap();
        let pid = c.id() as i32;
        let start = start_of(&std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap()).unwrap();
        // the number was another process before
        signal(Target { pid, start: start - 1 }, true).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert!(c.try_wait().unwrap().is_none());
        signal(Target { pid, start }, false).unwrap();
        assert_eq!(c.wait().unwrap().signal(), Some(libc::SIGTERM));
        // gone
        signal(Target { pid, start }, true).unwrap();
        // never everything, never the first process
        for s in ["1:5", "0:5", "-1:5", "5", "a:b", ""] {
            assert_eq!(Target::parse(s), None, "{s}");
        }
        assert_eq!(Target::parse("12:34").map(|t| t.to_string()).as_deref(), Some("12:34"));
    }

    #[test]
    fn odd_names() {
        let tail = " S 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 777 20";
        assert_eq!(start_of(&format!("5 (a) b (c){tail}")), Some(777));
        assert_eq!(start_of("5 (a"), None);
    }
}
