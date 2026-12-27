//! Child processes for Projects. On Linux and macOS each tool leads its own
//! session, so cancel, timeout and shutdown can signal the whole tree: SIGINT
//! first (Terraform releases its state lock), then SIGTERM, then SIGKILL.
//! Elsewhere only the direct child is killed. Descendants that start their own
//! session (for example daemonized SSH masters) are not reached.
//!
//! A tool is supervised on a blocking thread with its own event loop. Dropping
//! the caller (shutdown, or a client that disconnects) therefore never blocks a
//! worker or closes the tool's pipes, and runtime shutdown waits for that thread.
use std::{
    process::{ExitStatus, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::{Child, Command},
    sync::watch,
};

use super::output::{Log, MAX_LINE};

const PARSE_LIMIT: usize = 8 * 1024 * 1024;
const POLL: Duration = Duration::from_millis(50);
/// How long a finished tool's leftover children may keep its pipes open.
const LINGER: Duration = Duration::from_secs(5);
const KILLED: Duration = Duration::from_secs(1);

#[derive(Clone, Copy)]
pub(super) struct Grace {
    pub interrupt: Duration,
    pub terminate: Duration,
}
const GRACE: Grace = Grace {
    interrupt: Duration::from_secs(30),
    terminate: Duration::from_secs(5),
};
/// Shutdown cannot wait as long as an explicit cancel.
const ABANDONED: Grace = Grace {
    interrupt: Duration::from_secs(10),
    terminate: Duration::from_secs(2),
};
/// Terraform takes a second signal as an order to abort, which can lose state
/// for resources it is still changing.
const APPLY: Grace = Grace {
    interrupt: Duration::from_secs(600),
    terminate: Duration::from_secs(5),
};
/// For probes that hold nothing worth releasing.
pub(super) const PROBE: Grace = Grace {
    interrupt: Duration::from_millis(500),
    terminate: Duration::from_millis(500),
};
/// Whether a tool can be asked to stop instead of being killed.
const SIGNALS: bool = cfg!(any(target_os = "linux", target_os = "macos"));

/// What to tell the user once a cancel was requested.
pub(super) fn stopping(apply: bool) -> String {
    let minutes = APPLY.interrupt.as_secs() / 60;
    match (apply, SIGNALS) {
        (false, _) => "Stopping the tool and waiting for it to exit…".into(),
        (true, true) => format!(
            "Interrupt sent. Terraform finishes changes already in progress, saves state and releases its lock. It gets {minutes} minutes before it is forced to stop, because forcing an apply can lose state."
        ),
        (true, false) => format!(
            "An apply cannot be interrupted safely on this system. It is stopped if it has not finished in {minutes} minutes, because stopping an apply can lose state."
        ),
    }
}

#[derive(Clone)]
pub(super) struct Control {
    pub log: Arc<Mutex<Log>>,
    pub cancel: watch::Receiver<bool>,
    pub timeout: Duration,
    pub grace: Grace,
    /// Changing infrastructure: never shorten the grace, even at shutdown.
    apply: bool,
}

impl Control {
    pub fn new(timeout: Duration, log: Log) -> (watch::Sender<bool>, Self) {
        let (sender, cancel) = watch::channel(false);
        let control = Self {
            log: Arc::new(Mutex::new(log)),
            cancel,
            timeout,
            grace: GRACE,
            apply: false,
        };
        (sender, control)
    }

    pub fn for_apply(mut self) -> Self {
        self.grace = APPLY;
        self.apply = true;
        self
    }

    fn grace(&self, abandoned: bool) -> Grace {
        if self.apply || !abandoned {
            return self.grace;
        }
        Grace {
            interrupt: self.grace.interrupt.min(ABANDONED.interrupt),
            terminate: self.grace.terminate.min(ABANDONED.terminate),
        }
    }

    pub fn line(&self, line: &[u8]) {
        if let Ok(mut log) = self.log.lock() {
            log.line(line);
        }
    }

    /// Run `f` on the log, also after a panic elsewhere held its lock.
    pub fn with_log<T>(&self, f: impl FnOnce(&mut Log) -> T) -> T {
        f(&mut self
            .log
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner))
    }

    pub fn output(&self) -> String {
        self.log.lock().map(|log| log.render()).unwrap_or_default()
    }
}

#[derive(Debug)]
pub(super) enum Failure {
    Start,
    Io,
    Cancelled,
    TimedOut,
    TooLarge,
}

#[derive(Clone, Copy)]
enum Signal {
    Interrupt,
    Terminate,
    Kill,
}

#[cfg(target_os = "linux")]
fn isolate(command: &mut Command) {
    // SAFETY: setsid is async-signal-safe and touches no parent state.
    unsafe {
        command.pre_exec(|| {
            rustix::process::setsid()?;
            Ok(())
        });
    }
}

#[cfg(target_os = "macos")]
fn isolate(command: &mut Command) {
    // SAFETY: setsid is async-signal-safe and touches no parent state.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

#[cfg(windows)]
fn isolate(command: &mut Command) {
    command.creation_flags(0x08000000); // CREATE_NO_WINDOW
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn isolate(_: &mut Command) {}

/// Returns whether the group still had a member to signal.
#[cfg(target_os = "linux")]
fn signal_group(group: u32, signal: Option<Signal>) -> bool {
    use rustix::process::{Pid, Signal as Unix, kill_process_group, test_kill_process_group};
    let Some(group) = i32::try_from(group).ok().and_then(Pid::from_raw) else {
        return false;
    };
    match signal {
        Some(Signal::Interrupt) => kill_process_group(group, Unix::INT),
        Some(Signal::Terminate) => kill_process_group(group, Unix::TERM),
        Some(Signal::Kill) => kill_process_group(group, Unix::KILL),
        None => test_kill_process_group(group),
    }
    .is_ok()
}

#[cfg(target_os = "macos")]
fn signal_group(group: u32, signal: Option<Signal>) -> bool {
    let Some(group) = i32::try_from(group).ok().filter(|g| *g > 1) else {
        return false;
    };
    let signal = match signal {
        Some(Signal::Interrupt) => libc::SIGINT,
        Some(Signal::Terminate) => libc::SIGTERM,
        Some(Signal::Kill) => libc::SIGKILL,
        None => 0,
    };
    // SAFETY: kill takes plain integers; a negative pid addresses the group.
    unsafe { libc::kill(-group, signal) == 0 }
}

struct Tree {
    child: Child,
    group: Option<u32>,
}

impl Tree {
    fn signal(&mut self, signal: Signal) {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if let Some(group) = self.group {
            signal_group(group, Some(signal));
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            let _ = signal;
            let _ = self.child.start_kill();
        }
    }

    fn alive(&mut self) -> bool {
        // Reap the leader first: an unreaped zombie still counts as a member.
        let running = matches!(self.child.try_wait(), Ok(None));
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            running || self.group.is_some_and(|g| signal_group(g, None))
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            running
        }
    }

    /// Wait for the tree to exit. Workers that outlive the leader get only the
    /// shorter terminate grace.
    async fn exited(&mut self, wait: impl Fn() -> Duration, leftover: Duration) -> bool {
        let started = Instant::now();
        let mut leader_left = None;
        loop {
            if !self.alive() {
                self.group = None;
                return true;
            }
            if matches!(self.child.try_wait(), Ok(Some(_)))
                && leader_left.get_or_insert_with(Instant::now).elapsed() >= leftover
                || started.elapsed() >= wait()
            {
                return false;
            }
            tokio::time::sleep(POLL).await;
        }
    }

    async fn stop(&mut self, control: &Control, caller: &Caller) {
        // Read the grace again on every poll: shutdown shortens a running stop.
        let grace = || control.grace(caller.gone());
        if SIGNALS || !control.apply {
            self.signal(Signal::Interrupt);
        }
        if self.exited(|| grace().interrupt, grace().terminate).await {
            return;
        }
        self.signal(Signal::Terminate);
        if self.exited(|| grace().terminate, grace().terminate).await {
            return;
        }
        self.signal(Signal::Kill);
        let _ = self.child.wait().await;
        // The rest of the group dies a moment later. Do not wait for zombies.
        self.exited(|| KILLED, KILLED).await;
        self.group = None;
    }
}

impl Drop for Tree {
    /// Only reached with a group when the supervisor itself fails.
    fn drop(&mut self) {
        if self.group.is_some() {
            self.signal(Signal::Kill);
        }
    }
}

/// Notices when the future returned by `run` is dropped.
struct Caller(watch::Receiver<()>);

impl Caller {
    fn gone(&self) -> bool {
        self.0.has_changed().is_err()
    }

    async fn left(&self) {
        let mut caller = self.0.clone();
        while caller.changed().await.is_ok() {}
    }
}

#[derive(Default)]
struct Stream {
    parsed: Vec<u8>,
    line: Vec<u8>,
}

/// Copy a pipe into the parse buffer and, by whole lines, into the local log.
async fn drain(
    mut pipe: impl AsyncRead + Unpin,
    stream: &mut Stream,
    log: Option<&Control>,
    parse: bool,
) -> std::io::Result<()> {
    let mut buffer = [0; 8192];
    loop {
        let count = pipe.read(&mut buffer).await?;
        if count == 0 {
            return Ok(());
        }
        if parse {
            let remaining = (PARSE_LIMIT + 1).saturating_sub(stream.parsed.len());
            stream
                .parsed
                .extend_from_slice(&buffer[..count.min(remaining)]);
        }
        let Some(control) = log else { continue };
        for part in buffer[..count].split_inclusive(|b| *b == b'\n') {
            let complete = part.ends_with(b"\n");
            let part = part.strip_suffix(b"\n").unwrap_or(part);
            // One byte over the limit tells the log that the line was cut.
            let room = (MAX_LINE + 1).saturating_sub(stream.line.len());
            stream.line.extend_from_slice(&part[..part.len().min(room)]);
            if complete {
                control.line(&stream.line);
                stream.line.clear();
            }
        }
    }
}

async fn cancelled(mut cancel: watch::Receiver<bool>) {
    if cancel.wait_for(|v| *v).await.is_err() {
        std::future::pending::<()>().await;
    }
}

/// Run to completion, cancel or timeout. `log_stdout` is false for machine
/// output that holds unmasked values; stderr always reaches the local log.
pub(super) async fn run(
    command: Command,
    control: &Control,
    log_stdout: bool,
) -> Result<(ExitStatus, Vec<u8>), Failure> {
    let control = control.clone();
    let (_present, caller) = watch::channel(());
    tokio::task::spawn_blocking(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| Failure::Start)?
            .block_on(supervise(command, &control, log_stdout, Caller(caller)))
    })
    .await
    .unwrap_or(Err(Failure::Io))
}

async fn supervise(
    mut command: Command,
    control: &Control,
    log_stdout: bool,
    caller: Caller,
) -> Result<(ExitStatus, Vec<u8>), Failure> {
    if *control.cancel.borrow() || caller.gone() {
        return Err(Failure::Cancelled);
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    isolate(&mut command);
    // A crashing process must still give an apply its whole grace.
    let _hold = control.apply.then(crate::diagnostics::ExitHold::new);
    let child = command.spawn().map_err(|_| Failure::Start)?;
    let mut tree = Tree {
        group: child.id(),
        child,
    };
    let stdout = tree.child.stdout.take().ok_or(Failure::Io)?;
    let stderr = tree.child.stderr.take().ok_or(Failure::Io)?;
    let (mut out, mut err) = (Stream::default(), Stream::default());
    let result = {
        let pipes = async {
            tokio::try_join!(
                drain(stdout, &mut out, log_stdout.then_some(control), true),
                drain(stderr, &mut err, Some(control), false),
            )
        };
        tokio::pin!(pipes);
        let mut drained = false;
        let exit = async {
            loop {
                tokio::select! {
                    result = &mut pipes, if !drained => {
                        // Set first: a finished future must not be polled again.
                        drained = true;
                        result?;
                    }
                    status = tree.child.wait() => return status,
                }
            }
        };
        let result = tokio::select! {
            status = exit => status.map_err(|_| Failure::Io),
            _ = cancelled(control.cancel.clone()) => Err(Failure::Cancelled),
            _ = caller.left() => {
                log::info!("stopping a project tool and waiting for it to exit");
                Err(Failure::Cancelled)
            }
            _ = tokio::time::sleep(control.timeout) => Err(Failure::TimedOut),
        };
        let finished =
            result.is_ok() && (drained || tokio::time::timeout(LINGER, &mut pipes).await.is_ok());
        if finished {
            tree.group = None;
        } else {
            // Keep reading: a stopping tool must neither block on a full pipe
            // nor die from writing to a closed one.
            {
                let stop = tree.stop(control, &caller);
                tokio::pin!(stop);
                loop {
                    tokio::select! {
                        _ = &mut stop => break,
                        _ = &mut pipes, if !drained => drained = true,
                    }
                }
            }
            if !drained {
                let _ = tokio::time::timeout(LINGER, &mut pipes).await;
            }
        }
        result
    };
    for stream in [&out, &err] {
        if !stream.line.is_empty() && (log_stdout || std::ptr::eq(stream, &err)) {
            control.line(&stream.line);
        }
    }
    let status = result?;
    if out.parsed.len() > PARSE_LIMIT {
        return Err(Failure::TooLarge);
    }
    Ok((status, out.parsed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_apply_always_gets_a_generous_window() {
        let (_sender, control) = Control::new(Duration::from_secs(1), Log::new([]));
        assert_eq!(control.grace(false).interrupt, GRACE.interrupt);
        assert_eq!(control.grace(true).interrupt, ABANDONED.interrupt);
        let apply = control.for_apply();
        for abandoned in [false, true] {
            assert!(apply.grace(abandoned).interrupt >= Duration::from_secs(300));
        }
        assert!(stopping(true).contains("10 minutes"));
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_supervised_apply_pauses_the_crash_watchdog() {
        let (cancel, control) = Control::new(Duration::from_secs(60), Log::new([]));
        let control = control.for_apply();
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "echo ready; exec sleep 30"]);
        let job = run(command, &control, true);
        tokio::pin!(job);
        while !control.output().contains("ready") {
            let wait = tokio::time::timeout(Duration::from_millis(20), &mut job).await;
            assert!(wait.is_err(), "the tool ended early");
        }
        assert!(crate::diagnostics::exit_paused());
        cancel.send(true).unwrap();
        assert!(matches!(job.await, Err(Failure::Cancelled)));
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn dropping_the_caller_neither_blocks_nor_breaks_the_tool() {
        let temp = tempfile::tempdir().unwrap();
        let (_sender, control) = Control::new(Duration::from_secs(60), Log::new([]));
        let mut command = Command::new("/bin/sh");
        command.current_dir(temp.path()).args([
            "-c",
            "trap 'echo stopping; echo stopping >&2; sleep 0.3; echo > released; exit 1' INT; echo ready; while :; do sleep 0.1; done",
        ]);
        {
            let job = run(command, &control, true);
            tokio::pin!(job);
            while !control.output().contains("ready") {
                let wait = tokio::time::timeout(Duration::from_millis(20), &mut job).await;
                assert!(wait.is_err(), "the tool ended early");
            }
        }
        // The job is dropped. A blocking drop would have waited for the release.
        let started = Instant::now();
        assert!(!temp.path().join("released").exists());
        while !temp.path().join("released").exists() {
            assert!(started.elapsed() < Duration::from_secs(9), "not released");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}
