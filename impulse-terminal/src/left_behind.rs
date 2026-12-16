//! What a closed terminal's shell leaves behind: programs still in its
//! session once it's gone.
//!
//! Ones the user detached (`nohup`, `disown`) run on. A suspended one can't:
//! there's no shell to continue it and no terminal to see it by. The system
//! hangs up and continues a stopped job whose shell ends, but misses one
//! that stops just then, such as a full-screen program that reads the
//! terminal (SIGTTIN) as its exiting shell takes it back. So it's looked for
//! here, and sent the same two signals.

use std::collections::HashSet;
use std::time::Duration;

/// How long after the shell's end to look, while the terminal closes (which
/// quitting waits for, where anything is left at all)…
const FIRST_LOOKS: [Duration; 3] = [
    Duration::ZERO,
    Duration::from_millis(20),
    Duration::from_millis(60),
];
/// …and after that, for a program that stops as it handles the hang-up.
const LATER_LOOKS: [Duration; 3] = [
    Duration::from_millis(300),
    Duration::from_millis(700),
    Duration::from_millis(2000),
];

/// Continue and hang up what's suspended in the session of the shell `pid`,
/// which has exited and not been reaped (so its id is still its own).
pub(crate) fn continue_stopped(pid: libc::pid_t) {
    let mut known = None;
    for pause in FIRST_LOOKS {
        std::thread::sleep(pause);
        if !look(pid, &mut known) {
            return;
        }
    }
    let _ = std::thread::Builder::new()
        .name("impulse-pty-left-behind".into())
        .spawn(move || {
            for pause in LATER_LOOKS {
                std::thread::sleep(pause);
                if !look(pid, &mut known) {
                    return;
                }
            }
        });
}

/// One look. False once nothing is left. `known` is what the first one
/// found: the later ones keep to that, as the shell's id may be another's
/// by then.
fn look(session: libc::pid_t, known: &mut Option<HashSet<libc::pid_t>>) -> bool {
    let mut left = session_processes(session);
    if let Some(known) = known {
        left.retain(|(pid, _)| known.contains(pid));
    }
    for (pid, stopped) in &left {
        if *stopped {
            log::info!("continuing {pid}, left suspended by a closed terminal");
            unsafe {
                libc::kill(*pid, libc::SIGHUP);
                libc::kill(*pid, libc::SIGCONT);
            }
        }
    }
    let any = !left.is_empty();
    known.get_or_insert_with(|| left.into_iter().map(|(pid, _)| pid).collect());
    any
}

/// The processes in a session apart from its leader, and whether each is
/// stopped. Zombies aren't listed.
#[cfg(target_os = "macos")]
fn session_processes(session: libc::pid_t) -> Vec<(libc::pid_t, bool)> {
    // sys/proc.h's.
    const STOPPED: u32 = 4;
    const ZOMBIE: u32 = 5;
    let size = std::mem::size_of::<libc::pid_t>();
    let count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    // Room for ones started meanwhile.
    let mut pids = vec![0 as libc::pid_t; usize::try_from(count).unwrap_or(0) + 64];
    let bytes = (pids.len() * size) as libc::c_int;
    let count = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
    pids.truncate(usize::try_from(count).unwrap_or(0));
    pids.into_iter()
        .filter(|pid| *pid > 0 && *pid != session)
        .filter(|pid| unsafe { libc::getsid(*pid) } == session)
        .filter_map(|pid| {
            let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
            let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
            let read = unsafe {
                libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast(), size)
            };
            (read == size && info.pbi_status != ZOMBIE).then_some((pid, info.pbi_status == STOPPED))
        })
        .collect()
}

#[cfg(target_os = "linux")]
fn session_processes(session: libc::pid_t) -> Vec<(libc::pid_t, bool)> {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| entry.file_name().to_str()?.parse::<libc::pid_t>().ok())
        .filter(|pid| *pid != session)
        .filter(|pid| unsafe { libc::getsid(*pid) } == session)
        .filter_map(|pid| {
            let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
            // pid (name) state …, where the name may hold anything.
            let state = stat.rsplit_once(')')?.1.trim_start().chars().next()?;
            (!matches!(state, 'Z' | 'X')).then_some((pid, state == 'T'))
        })
        .collect()
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn session_processes(_: libc::pid_t) -> Vec<(libc::pid_t, bool)> {
    Vec::new()
}
