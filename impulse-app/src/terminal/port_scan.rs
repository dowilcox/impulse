//! Listening ports (the Swift `PortScanner` and `scanPorts`): every 3
//! seconds while the window is active, the TCP ports the processes under
//! each workspace's terminals listen on, for the port chip on its sidebar
//! row and the status bar's items (a click opens `http://localhost:<port>`).
//! While nothing changes the scans slow down to one every 12 seconds; a
//! command starting or ending brings them back (`Pace`). Linux reads
//! `/proc`, macOS asks libproc, for every workspace in one go and in the
//! background.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use gpui_kit::{Context, Window};
use impulse_kit::listening_ports::{self, ListeningPort};

use crate::workbench::Workbench;

/// How often the ports are looked at, and how often whether to is asked.
const INTERVAL: Duration = Duration::from_secs(3);

/// The most intervals between scans while nothing changes.
const SLOWEST: u32 = 4;

/// Each terminal's shell, whether a command is running, and whether an agent owns it.
type Commands = Vec<(i32, bool, bool)>;

/// A workspace terminal shell paired with whether it is running or opened by an agent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ShellEntry {
    pid: i32,
    is_agent: bool,
}

/// What a scan saw: each workspace's processes, its listening ports, and the
/// subset of ports attributed to agent-owned terminals.
type Scan = HashMap<u64, (Vec<i32>, Vec<ListeningPort>, HashSet<u16>)>;

/// When to scan: every interval while the terminals' commands, processes or
/// ports change, and twice as seldom each time nothing has.
#[derive(Default)]
struct Pace {
    commands: Commands,
    seen: Scan,
    /// Intervals between scans, and how many have passed since the last.
    every: u32,
    passed: u32,
}

impl Pace {
    /// An interval passed: whether to scan now.
    fn is_due(&mut self, commands: Commands) -> bool {
        self.passed += 1;
        if commands != self.commands {
            self.commands = commands;
            self.every = 1;
        }
        self.passed >= self.every
    }

    fn scanned(&mut self, scan: &Scan) {
        self.passed = 0;
        if *scan == self.seen {
            self.every = (self.every.max(1) * 2).min(SLOWEST);
        } else {
            self.every = 1;
            self.seen.clone_from(scan);
        }
    }
}

/// `pid` and every process under it, deduplicated in O(N) and sorted so
/// `Pace::scanned` equality checks stay deterministic across `/proc` runs.
fn tree(pid: i32) -> Vec<i32> {
    let mut seen = HashSet::new();
    let mut all = Vec::new();
    let mut pending = vec![pid];
    while let Some(pid) = pending.pop() {
        if pid <= 0 || !seen.insert(pid) {
            continue;
        }
        all.push(pid);
        pending.extend(crate::agents::process::children(pid));
    }
    all.sort_unstable();
    all
}

/// Looks up the TCP ports processes listen on.
#[cfg(target_os = "linux")]
struct Listeners {
    /// Every listening socket's port, by its inode.
    sockets: HashMap<u64, u16>,
}

#[cfg(target_os = "linux")]
impl Listeners {
    fn new() -> Self {
        let mut sockets = HashMap::new();
        for table in ["/proc/net/tcp", "/proc/net/tcp6"] {
            if let Ok(text) = std::fs::read_to_string(table) {
                sockets.extend(listening_ports::proc_net_listeners(&text));
            }
        }
        Listeners { sockets }
    }

    fn of(&self, pid: i32) -> Vec<ListeningPort> {
        if self.sockets.is_empty() {
            return Vec::new();
        }
        let Ok(fds) = std::fs::read_dir(format!("/proc/{pid}/fd")) else {
            return Vec::new();
        };
        let mut found = Vec::new();
        for fd in fds.flatten() {
            let Ok(link) = std::fs::read_link(fd.path()) else {
                continue;
            };
            let inode = listening_ports::socket_inode(&link.to_string_lossy());
            if let Some(&port) = inode.and_then(|i| self.sockets.get(&i)) {
                found.push(ListeningPort {
                    port,
                    pid,
                    process: String::new(),
                });
            }
        }
        if !found.is_empty() {
            let process = std::fs::read_to_string(format!("/proc/{pid}/comm"))
                .map(|c| c.trim().to_string())
                .unwrap_or_default();
            for port in &mut found {
                port.process.clone_from(&process);
            }
        }
        found
    }
}

/// Looks up the TCP ports processes listen on.
#[cfg(target_os = "macos")]
struct Listeners;

#[cfg(target_os = "macos")]
impl Listeners {
    fn new() -> Self {
        Listeners
    }

    fn of(&self, pid: i32) -> Vec<ListeningPort> {
        let ports: Vec<u16> = libproc::sockets(pid)
            .into_iter()
            .filter_map(|fd| libproc::listening_port(pid, fd))
            .collect();
        if ports.is_empty() {
            return Vec::new();
        }
        let process = libproc::name(pid);
        ports
            .into_iter()
            .map(|port| ListeningPort {
                port,
                pid,
                process: process.clone(),
            })
            .collect()
    }
}

/// What `lsof` reads too, without starting it.
#[cfg(target_os = "macos")]
mod libproc {
    use std::ffi::c_void;

    /// The descriptors of a process that are sockets.
    pub fn sockets(pid: i32) -> Vec<i32> {
        let size = std::mem::size_of::<libc::proc_fdinfo>();
        // SAFETY: with no buffer it returns the size the list needs.
        let needed =
            unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDLISTFDS, 0, std::ptr::null_mut(), 0) };
        if needed <= 0 {
            return Vec::new();
        }
        let mut list: Vec<libc::proc_fdinfo> = Vec::with_capacity(needed as usize / size);
        let room = (list.capacity() * size) as i32;
        // SAFETY: `room` is the buffer's size in bytes, and what's returned
        // how much of it was filled, with whole entries.
        unsafe {
            let filled = libc::proc_pidinfo(
                pid,
                libc::PROC_PIDLISTFDS,
                0,
                list.as_mut_ptr().cast::<c_void>(),
                room,
            );
            list.set_len((filled.clamp(0, room) as usize) / size);
        }
        list.iter()
            .filter(|fd| fd.proc_fdtype == libc::PROX_FDTYPE_SOCKET as u32)
            .map(|fd| fd.proc_fd)
            .collect()
    }

    /// `PROC_PIDFDSOCKETINFO`, its answer's size (`struct socket_fdinfo`),
    /// and where in it are the kind of socket, a TCP one's local port and
    /// its state, from `sys/proc_info.h`, which libc doesn't have.
    const SOCKET_INFO: i32 = 3;
    const INFO_SIZE: usize = 792;
    const KIND: usize = 256;
    const LOCAL_PORT: usize = 268;
    const STATE: usize = 344;
    const KIND_TCP: i32 = 2;
    const STATE_LISTEN: i32 = 1;

    /// The port a process's socket listens on over TCP, if it does.
    pub fn listening_port(pid: i32, fd: i32) -> Option<u16> {
        let mut info = [0u64; INFO_SIZE / 8];
        // SAFETY: the buffer is as large as said and aligned for the struct.
        let filled = unsafe {
            libc::proc_pidfdinfo(
                pid,
                fd,
                SOCKET_INFO,
                info.as_mut_ptr().cast::<c_void>(),
                INFO_SIZE as i32,
            )
        };
        if filled != INFO_SIZE as i32 {
            return None;
        }
        // SAFETY: each is an aligned int inside the buffer.
        let field = |at: usize| unsafe { *info.as_ptr().cast::<i32>().add(at / 4) };
        if field(KIND) != KIND_TCP || field(STATE) != STATE_LISTEN {
            return None;
        }
        // In network order, in the int's first two bytes.
        let port = u16::from_be(field(LOCAL_PORT) as u16);
        (port > 0).then_some(port)
    }

    /// The process's name ("node").
    pub fn name(pid: i32) -> String {
        let mut buffer = [0u8; 64];
        // SAFETY: the buffer is as large as said.
        let length = unsafe {
            libc::proc_name(
                pid,
                buffer.as_mut_ptr().cast::<c_void>(),
                buffer.len() as u32,
            )
        };
        let length = (length.max(0) as usize).min(buffer.len());
        String::from_utf8_lossy(&buffer[..length]).into_owned()
    }
}

/// Merge listening ports across a workspace's shells and record which ports
/// belong to at least one agent-owned shell.
fn collect_workspace_ports(
    shell_ports: impl IntoIterator<Item = (bool, Vec<ListeningPort>)>,
) -> (Vec<ListeningPort>, HashSet<u16>) {
    let mut all = Vec::new();
    let mut agent_ports = HashSet::new();
    for (is_agent, ports) in shell_ports {
        for port in ports
            .into_iter()
            .filter(|p| listening_ports::is_app_process(&p.process))
        {
            if is_agent {
                agent_ports.insert(port.port);
            }
            all.push(port);
        }
    }
    let merged = listening_ports::merge(all);
    let live: HashSet<u16> = merged.iter().map(|p| p.port).collect();
    agent_ports.retain(|port| live.contains(port));
    (merged, agent_ports)
}

/// The processes under each workspace's shells, the ports they listen on, and
/// which of those ports come from agent-owned terminals.
fn scan(shells: Vec<(u64, Vec<ShellEntry>)>) -> Scan {
    let listeners = Listeners::new();
    shells
        .into_iter()
        .map(|(id, shells)| {
            let mut pids = Vec::new();
            let mut per_shell = Vec::with_capacity(shells.len());
            for shell in shells {
                let shell_pids = tree(shell.pid);
                let shell_ports: Vec<ListeningPort> = shell_pids
                    .iter()
                    .flat_map(|pid| listeners.of(*pid))
                    .collect();
                pids.extend(shell_pids);
                per_shell.push((shell.is_agent, shell_ports));
            }
            pids.sort_unstable();
            pids.dedup();
            let (ports, agent_ports) = collect_workspace_ports(per_shell);
            (id, (pids, ports, agent_ports))
        })
        .collect()
}

impl Workbench {
    pub(crate) fn start_port_scan(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |workbench, cx| {
            let mut pace = Pace::default();
            loop {
                let shells = workbench.update_in(cx, |workbench, window, cx| {
                    // Only while the window is in front (Swift: while visible;
                    // the headless snapshot's windows never are).
                    #[allow(unused_mut)]
                    let mut looking = window.is_window_active();
                    #[cfg(debug_assertions)]
                    {
                        looking |= crate::debug_snapshot::config().is_some();
                    }
                    (looking && pace.is_due(workbench.commands(cx))).then(|| workbench.shells(cx))
                });
                let Ok(shells) = shells else {
                    break;
                };
                if let Some(shells) = shells {
                    let found = cx
                        .background_executor()
                        .spawn(async move { scan(shells) })
                        .await;
                    pace.scanned(&found);
                    if workbench
                        .update(cx, |workbench, cx| workbench.set_ports(found, cx))
                        .is_err()
                    {
                        break;
                    }
                }
                cx.background_executor().timer(INTERVAL).await;
            }
        })
        .detach();
    }

    /// Each workspace's shells, by workspace id.
    fn shells(&self, cx: &gpui_kit::App) -> Vec<(u64, Vec<ShellEntry>)> {
        self.workspaces
            .iter()
            .map(|workspace| {
                let shells = workspace
                    .all_surfaces()
                    .filter_map(|s| s.terminal())
                    .filter_map(|t| {
                        let view = t.read(cx);
                        let pid = view.shell_pid()?;
                        let is_agent = view.agent.agent.is_some() || view.opened_by.is_some();
                        Some(ShellEntry { pid, is_agent })
                    })
                    .collect();
                (workspace.id, shells)
            })
            .collect()
    }

    fn commands(&self, cx: &gpui_kit::App) -> Commands {
        self.workspaces
            .iter()
            .flat_map(|w| w.all_surfaces())
            .filter_map(|s| s.terminal())
            .filter_map(|t| {
                let view = t.read(cx);
                let is_agent = view.agent.agent.is_some() || view.opened_by.is_some();
                Some((view.shell_pid()?, view.command_running, is_agent))
            })
            .collect()
    }

    fn set_ports(&mut self, mut found: Scan, cx: &mut Context<Self>) {
        let mut changed = false;
        for workspace in &mut self.workspaces {
            let (next_ports, next_agent_ports) = found.remove(&workspace.id).map_or_else(
                || (Vec::new(), HashSet::new()),
                |(_, ports, agent_ports)| (ports, agent_ports),
            );
            if workspace.ports != next_ports || workspace.agent_ports != next_agent_ports {
                workspace.ports = next_ports;
                workspace.agent_ports = next_agent_ports;
                changed = true;
            }
        }
        if changed {
            crate::agents::messages::bump_activity();
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_ports_a_process_listens_on() {
        let v4 = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = v4.local_addr().unwrap().port();
        // A connection isn't a listener.
        let client = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        let own = client.local_addr().unwrap().port();
        let found = Listeners::new().of(std::process::id() as i32);
        let listed = found.iter().find(|p| p.port == port).expect("the listener");
        assert_eq!(listed.pid, std::process::id() as i32);
        assert!(!listed.process.is_empty());
        assert!(found.iter().all(|p| p.port != own));
    }

    #[test]
    fn scans_slow_down_until_something_changes() {
        let mut pace = Pace::default();
        let idle = vec![(7, false, false)];
        let mut run = |commands: &Commands, scan: &Scan, intervals: u32| -> Vec<u32> {
            (0..intervals)
                .filter(|_| {
                    let due = pace.is_due(commands.clone());
                    if due {
                        pace.scanned(scan);
                    }
                    due
                })
                .collect()
        };
        let quiet = Scan::from([(1, (vec![7], Vec::new(), HashSet::new()))]);
        assert_eq!(run(&idle, &quiet, 16), [0, 1, 3, 7, 11, 15]);
        // A command starts: looked at once, and again as its processes come.
        let running = vec![(7, true, false)];
        let server = Scan::from([(1, (vec![7, 8], Vec::new(), HashSet::new()))]);
        assert_eq!(run(&running, &server, 4), [0, 1, 3]);
        // An agent attaches to the shell: triggers an immediate re-scan.
        let with_agent = vec![(7, true, true)];
        assert!(pace.is_due(with_agent));
    }

    #[test]
    fn attributes_listening_ports_to_agent_shells() {
        let user_port = ListeningPort {
            port: 5173,
            pid: 101,
            process: "vite".into(),
        };
        let agent_port = ListeningPort {
            port: 3000,
            pid: 202,
            process: "node".into(),
        };
        let dup_agent_port = ListeningPort {
            port: 3000,
            pid: 203,
            process: "node".into(),
        };
        let internal_agent_port = ListeningPort {
            port: 34729,
            pid: 204,
            process: "agy".into(),
        };
        let (merged, agent_ports) = collect_workspace_ports([
            (false, vec![user_port.clone()]),
            (
                true,
                vec![agent_port.clone(), dup_agent_port, internal_agent_port],
            ),
        ]);
        assert_eq!(merged.len(), 2);
        assert!(merged.iter().any(|p| p.port == 3000));
        assert!(merged.iter().any(|p| p.port == 5173));
        assert!(!merged.iter().any(|p| p.port == 34729));
        assert!(agent_ports.contains(&3000));
        assert!(!agent_ports.contains(&5173));
        assert!(!agent_ports.contains(&34729));
    }
}
