//! TCP ports that processes under a workspace's terminals listen on (the
//! Swift `PortScanner`, which asks libproc): shown on the workspace's
//! sidebar row and in the status bar. Linux reads them from `/proc`
//! (`/proc/<pid>/fd` socket inodes matched in `/proc/net/tcp{,6}`), parsed
//! here, and macOS from libproc; this module merges what either finds.

use std::collections::BTreeMap;

/// A TCP port some process is listening on.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ListeningPort {
    pub port: u16,
    pub pid: i32,
    /// The listening process's name ("node", "python3.12").
    pub process: String,
}

/// TCP's LISTEN state in `/proc/net/tcp`.
const LISTEN: &str = "0A";

/// The listening sockets in a `/proc/net/tcp` or `tcp6` table, as
/// (socket inode, port).
pub fn proc_net_listeners(table: &str) -> Vec<(u64, u16)> {
    table
        .lines()
        .skip(1)
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            // sl local_address rem_address st tx:rx tr:when retrnsmt uid timeout inode
            if fields.len() < 10 || fields[3] != LISTEN {
                return None;
            }
            let port = fields[1].rsplit(':').next()?;
            let port = u16::from_str_radix(port, 16).ok()?;
            let inode = fields[9].parse::<u64>().ok()?;
            (port > 0 && inode > 0).then_some((inode, port))
        })
        .collect()
}

/// The socket inode a `/proc/<pid>/fd` link points at ("socket:[12345]").
pub fn socket_inode(link: &str) -> Option<u64> {
    link.strip_prefix("socket:[")?
        .strip_suffix(']')?
        .parse()
        .ok()
}

/// Whether `process` looks like a user/agent-launched app or dev server rather
/// than an internal coding-agent CLI, language server, or Impulse itself.
/// Linux `/proc/<pid>/comm` truncates process names to 15 bytes, so prefix
/// checks are included for longer names like `language_server` or `typescript-lang`.
pub fn is_app_process(process: &str) -> bool {
    let name = process.trim().to_ascii_lowercase();
    if name.is_empty() {
        return true;
    }
    if matches!(
        name.as_str(),
        "agy"
            | "antigravity"
            | "claude"
            | "codex"
            | "opencode"
            | "pi"
            | "omp"
            | "aider"
            | "amp"
            | "copilot"
            | "cursor"
            | "goose"
            | "qwen"
            | "crush"
            | "gemini"
            | "impulse"
            | "impulse-app"
            | "rust-analyzer"
            | "tsserver"
            | "gopls"
            | "pyright"
            | "pyright-langser"
            | "clangd"
            | "zls"
            | "sourcekit-lsp"
            | "svelte-language"
            | "lua-language-se"
            | "typescript-lang"
            | "language_server"
            | "language-server"
    ) {
        return false;
    }
    if name.ends_with("-lsp")
        || name.starts_with("language_server")
        || name.starts_with("language-server")
        || name.starts_with("antigravity")
    {
        return false;
    }
    true
}

/// One entry per port (the first process found for it), by port.
pub fn merge(ports: impl IntoIterator<Item = ListeningPort>) -> Vec<ListeningPort> {
    let mut by_port: BTreeMap<u16, ListeningPort> = BTreeMap::new();
    for port in ports {
        by_port.entry(port.port).or_insert(port);
    }
    by_port.into_values().collect()
}

/// A workspace row's port chip: ":3000", or ":3000+" when there are more.
pub fn chip(ports: &[ListeningPort]) -> Option<String> {
    let first = ports.first()?;
    Some(if ports.len() > 1 {
        format!(":{}+", first.port)
    } else {
        format!(":{}", first.port)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_listening_sockets_from_proc() {
        let table = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 00000000:0BB8 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 41234 1 0000000000000000 100 0 0 10 0
   1: 0100007F:1435 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 41250 1 0000000000000000 100 0 0 10 0
   2: 0100007F:9C40 0100007F:0BB8 01 00000000:00000000 00:00000000 00000000  1000        0 41300 1 0000000000000000 20 4 30 10 -1";
        assert_eq!(
            proc_net_listeners(table),
            vec![(41234, 3000), (41250, 5173)]
        );
        let tcp6 = "  sl  local_address                         remote_address                        st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 00000000000000000000000000000000:1F90 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 50001 1 0000000000000000 100 0 0 10 0";
        assert_eq!(proc_net_listeners(tcp6), vec![(50001, 8080)]);
        assert_eq!(socket_inode("socket:[41234]"), Some(41234));
        assert_eq!(socket_inode("pipe:[9]"), None);
        assert_eq!(socket_inode("/dev/null"), None);
    }

    #[test]
    fn merges_by_port() {
        let port = |port, pid, process: &str| ListeningPort {
            port,
            pid,
            process: process.into(),
        };
        let ports = merge([
            port(8000, 5151, "python3.12"),
            port(3000, 4242, "node"),
            port(3000, 4242, "node"),
        ]);
        assert_eq!(
            ports,
            vec![
                ListeningPort {
                    port: 3000,
                    pid: 4242,
                    process: "node".into()
                },
                ListeningPort {
                    port: 8000,
                    pid: 5151,
                    process: "python3.12".into()
                },
            ]
        );
        assert_eq!(chip(&ports).as_deref(), Some(":3000+"));
        assert_eq!(chip(&ports[1..]).as_deref(), Some(":8000"));
        assert_eq!(chip(&[]), None);
    }

    #[test]
    fn filters_agent_and_language_server_processes_from_app_ports() {
        for internal in [
            "agy",
            "antigravity",
            "claude",
            "codex",
            "pi",
            "rust-analyzer",
            "language_server_linux_x64",
            "sourcekit-lsp",
            "impulse-app",
        ] {
            assert!(
                !is_app_process(internal),
                "expected {internal} to be filtered"
            );
        }
        for app in [
            "node",
            "vite",
            "python3.12",
            "next-server",
            "cargo",
            "ruby",
            "go",
            "",
        ] {
            assert!(is_app_process(app), "expected {app} to be kept");
        }
    }
}
