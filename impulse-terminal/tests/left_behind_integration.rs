//! What a closed terminal leaves running: nothing suspended, as there's no
//! shell left to continue it, and everything the user detached on purpose.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use impulse_terminal::{wait_for_closed_terminals, TerminalBackend, TerminalConfig};

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < deadline, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// An interactive shell, as jobs get process groups of their own there.
fn shell() -> TerminalBackend {
    let config = TerminalConfig {
        shell_path: "/bin/bash".into(),
        shell_args: vec!["--norc".into(), "--noprofile".into(), "-i".into()],
        ..TerminalConfig::default()
    };
    TerminalBackend::new(config, 80, 24, 8, 16)
}

fn temp(name: &str) -> PathBuf {
    let name = format!("impulse-left-behind-{}-{name}", std::process::id());
    let path = std::env::temp_dir().join(name);
    let _ = std::fs::remove_file(&path);
    path
}

/// The pid a job writes once it runs.
fn pid_in(file: &Path) -> libc::pid_t {
    let mut pid = None;
    wait_until("the job to start", || {
        pid = std::fs::read_to_string(file)
            .ok()
            .and_then(|text| text.strip_suffix('\n')?.parse().ok());
        pid.is_some()
    });
    pid.unwrap()
}

fn runs(pid: libc::pid_t) -> bool {
    unsafe { libc::kill(pid, 0) == 0 }
}

/// Ends a job a failed test left.
struct EndsAtLast(libc::pid_t);

impl Drop for EndsAtLast {
    fn drop(&mut self) {
        unsafe { libc::kill(self.0, libc::SIGKILL) };
    }
}

/// A foreground job that stops itself while it handles the hang-up, `after`
/// the shell that could have continued it is gone: the system doesn't.
fn stops_once_hung_up(name: &str, after: &str) {
    let (script, file) = (temp(&format!("{name}.sh")), temp(name));
    std::fs::write(
        &script,
        format!(
            "trap 'trap \"\" HUP; while kill -0 '$PPID' 2>/dev/null; do sleep 0.01; done; \
             sleep {after}; kill -STOP $$; exit 0' HUP\n\
             echo $$ >\"$1\"\n\
             while :; do sleep 0.05; done\n"
        ),
    )
    .unwrap();
    let backend = shell();
    backend.write(format!("/bin/bash {} {}\n", script.display(), file.display()).as_bytes());
    let pid = pid_in(&file);
    let job = EndsAtLast(pid);
    backend.close();
    wait_for_closed_terminals();
    wait_until("the suspended job to end", || !runs(pid));
    // Its id is free for others now.
    std::mem::forget(job);
    let _ = std::fs::remove_file(script);
    let _ = std::fs::remove_file(file);
}

#[test]
fn a_job_that_stops_as_its_shell_ends_is_continued() {
    stops_once_hung_up("at-once", "0");
}

#[test]
fn a_job_that_stops_a_while_after_is_continued() {
    stops_once_hung_up("later", "0.5");
}

#[test]
fn detached_programs_run_on() {
    let file = temp("detached");
    let backend = shell();
    let command = format!(
        "nohup sleep 60 >/dev/null 2>&1 & echo $! >{}\n",
        file.display()
    );
    backend.write(command.as_bytes());
    let nohup = EndsAtLast(pid_in(&file));
    std::fs::remove_file(&file).unwrap();
    let command = format!("sleep 60 & echo $! >{}; disown %%\n", file.display());
    backend.write(command.as_bytes());
    let disowned = EndsAtLast(pid_in(&file));
    // Given time to take effect.
    std::thread::sleep(Duration::from_millis(200));

    let started = Instant::now();
    backend.close();
    wait_for_closed_terminals();
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "closing waited for detached programs: {:?}",
        started.elapsed()
    );
    std::thread::sleep(Duration::from_millis(1500));
    let _ = std::fs::remove_file(file);
    assert!(runs(nohup.0), "the nohup program was ended");
    assert!(runs(disowned.0), "the disowned program was ended");
}
