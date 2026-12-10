//! Process facts for `estado wait`: who is my parent, is that process still there.
//! Linux reads `/proc/<pid>/stat`; macOS asks the kernel through `proc_pidinfo`.

/// What the kernel says about a pid.
enum Probe {
    /// Running, with this parent.
    Running(u32),
    /// Exited but not yet reaped (as good as gone), or not there at all.
    Gone,
    /// The kernel would not say (another user's process, say).
    Unknown,
}

#[cfg(target_os = "linux")]
fn probe(pid: u32) -> Probe {
    let text = match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Probe::Gone,
        Err(_) => return Probe::Unknown,
    };
    // "pid (comm) S ppid ...": comm may hold spaces and parentheses.
    let Some(rest) = text.rfind(')').and_then(|i| text.get(i + 1..)) else {
        return Probe::Unknown;
    };
    let mut f = rest.split_whitespace();
    match (f.next(), f.next().and_then(|p| p.parse().ok())) {
        (Some("Z" | "X"), _) => Probe::Gone,
        (Some(_), Some(ppid)) => Probe::Running(ppid),
        _ => Probe::Unknown,
    }
}

#[cfg(target_os = "macos")]
fn probe(pid: u32) -> Probe {
    // SAFETY: an all-zero proc_bsdinfo is valid plain data.
    let mut b: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    // SAFETY: `b` is a correctly sized proc_bsdinfo that the kernel fills in.
    let n = unsafe {
        libc::proc_pidinfo(
            pid as libc::c_int,
            libc::PROC_PIDTBSDINFO,
            0,
            (&mut b as *mut libc::proc_bsdinfo).cast(),
            size,
        )
    };
    if n == size {
        return if b.pbi_status == libc::SZOMB {
            Probe::Gone
        } else {
            Probe::Running(b.pbi_ppid)
        };
    }
    // A zombie reports ESRCH here, like a pid that never existed.
    match std::io::Error::last_os_error().raw_os_error() {
        Some(libc::ESRCH) => Probe::Gone,
        _ => Probe::Unknown,
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn probe(_pid: u32) -> Probe {
    Probe::Unknown
}

/// The parent of `pid`, if the process is running.
pub fn parent_of(pid: u32) -> Option<u32> {
    match probe(pid) {
        Probe::Running(p) => Some(p),
        _ => None,
    }
}

/// Is `pid` a running process? (A zombie is not.)
pub fn alive(pid: u32) -> bool {
    match probe(pid) {
        Probe::Running(_) => true,
        Probe::Gone => false,
        Probe::Unknown => {
            // Signal 0 tells "gone" (ESRCH) from "not ours" (EPERM, running).
            // SAFETY: signal 0 only checks that the process exists.
            let r = unsafe { libc::kill(pid as libc::pid_t, 0) };
            r == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
        }
    }
}

/// Ask `pid` to stop (SIGTERM). Best effort.
pub fn terminate(pid: u32) {
    // SAFETY: plain kill(2) on a pid read from our own registration file.
    unsafe {
        libc::kill(pid as libc::pid_t, libc::SIGTERM);
    }
}

/// The parent process of this one.
pub fn parent() -> u32 {
    std::os::unix::process::parent_id()
}

/// The agent process that (indirectly) started this one: the parent's parent.
/// Under Claude Code the parent is a `zsh -c` wrapper and the agent is above it.
/// Falls back to the parent when there is no usable grandparent.
pub fn agent_pid() -> u32 {
    let parent = parent();
    parent_of(parent).filter(|g| *g > 1).unwrap_or(parent)
}
