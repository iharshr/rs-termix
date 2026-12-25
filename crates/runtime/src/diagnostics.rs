//! Local diagnostics: a redacting rotating log, crash reports and the text
//! bundle behind `rs-termix diagnostics`. Nothing here leaves the machine.
#[cfg(windows)]
pub(crate) mod console;
mod export;
mod redact;

pub(crate) use export::report;
pub(crate) use redact::redact;

use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const LOG_NAME: &str = "rs-termix.log";
/// Held while rotating. It stays empty.
const LOCK_NAME: &str = "rs-termix.log.lock";
const LOG_BYTES: u64 = 1024 * 1024;
/// Rotated files kept besides the current one.
const LOG_ROTATIONS: u32 = 2;
const LINE_BYTES: usize = 8 * 1024;
const CRASH_PREFIX: &str = "rs-termix-crash-";
const CRASHES: usize = 5;
const MESSAGE_BYTES: usize = 4 * 1024;
const BACKTRACE_BYTES: usize = 64 * 1024;
/// Time for connections to close after a panic on the main thread.
const CRASH_GRACE: Duration = Duration::from_secs(20);
const CRASH_TICK: Duration = Duration::from_millis(100);

static LOG: OnceLock<Log> = OnceLock::new();
static CRASHED: AtomicBool = AtomicBool::new(false);
/// The final error dialog is open and waits for the user.
static DIALOG: AtomicBool = AtomicBool::new(false);
/// Live [`ExitHold`]s.
static HOLDS: AtomicUsize = AtomicUsize::new(0);

/// Pauses the crash watchdog while held, for work that bounds itself and must
/// not be cut short, such as stopping a Terraform apply.
pub(crate) struct ExitHold(());
impl ExitHold {
    pub(crate) fn new() -> Self {
        HOLDS.fetch_add(1, Ordering::AcqRel);
        Self(())
    }
}
impl Drop for ExitHold {
    fn drop(&mut self) {
        HOLDS.fetch_sub(1, Ordering::AcqRel);
    }
}
pub(crate) fn exit_paused() -> bool {
    DIALOG.load(Ordering::Acquire) || HOLDS.load(Ordering::Acquire) > 0
}

/// The directory shared by everything stored beside the catalog.
pub(crate) fn data_dir(db: &Path) -> PathBuf {
    match db.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.into(),
        _ => ".".into(),
    }
}
fn log_dir(db: &Path) -> PathBuf {
    data_dir(db).join("logs")
}

fn level(verbose: bool, setting: Option<&str>) -> log::LevelFilter {
    let configured = setting
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(log::LevelFilter::Info);
    if verbose {
        configured.max(log::LevelFilter::Debug)
    } else {
        configured
    }
}

/// Start file logging and crash reports. Call once, on the main thread.
/// An unwritable directory never prevents the application from running.
pub(crate) fn init(db: &Path, verbose: bool) {
    let dir = log_dir(db);
    // A later change of working directory must not split the log.
    let dir = std::path::absolute(&dir).unwrap_or(dir);
    let _ = create_private_dir(&dir);
    let logger = LOG.get_or_init(|| Log {
        dir: dir.clone(),
        limit: LOG_BYTES,
        lock: Mutex::new(()),
    });
    if log::set_logger(logger).is_ok() {
        let setting = std::env::var("RS_TERMIX_LOG").ok();
        log::set_max_level(level(verbose, setting.as_deref()));
        install_panic_hook(dir);
    }
}

struct Log {
    dir: PathBuf,
    limit: u64,
    lock: Mutex<()>,
}
impl Log {
    /// Reopen for each record: records are rare, and the desktop, `serve` and
    /// MCP processes can share one directory and rotate each other's file.
    fn append(&self, line: &str) -> io::Result<()> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let current = self.dir.join(LOG_NAME);
        if self.full(&current, line.len()) {
            self.rotate(&current, line.len());
        }
        private_file()
            .append(true)
            .create(true)
            .open(current)?
            .write_all(line.as_bytes())
    }
    fn full(&self, current: &Path, adding: usize) -> bool {
        let size = fs::metadata(current).map_or(0, |m| m.len());
        size > 0 && size + adding as u64 > self.limit
    }
    /// Only one process may rename at a time, or a second one would move the
    /// new, nearly empty log over the history. Never wait for the lock: the
    /// record is appended either way, and a later one rotates.
    fn rotate(&self, current: &Path, adding: usize) {
        // Not append-only: Windows cannot lock a file opened that way.
        let lock = private_file()
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.dir.join(LOCK_NAME));
        let Ok(lock) = lock else { return };
        // A file system without locks still needs a bounded log.
        // A child being spawned elsewhere in this process briefly holds a copy
        // of the previous lock handle, so try a few times before giving up.
        let mut tries = 0;
        while matches!(lock.try_lock(), Err(fs::TryLockError::WouldBlock)) {
            tries += 1;
            if tries == 5 {
                return;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        // Another process may have rotated since the first look.
        if !self.full(current, adding) {
            return;
        }
        for n in (1..=LOG_ROTATIONS).rev() {
            let from = match n {
                1 => current.to_path_buf(),
                _ => rotated(&self.dir, n - 1),
            };
            let _ = fs::rename(from, rotated(&self.dir, n));
        }
    }
}
fn rotated(dir: &Path, n: u32) -> PathBuf {
    dir.join(format!("{LOG_NAME}.{n}"))
}
impl log::Log for Log {
    // Dependencies can log request bodies and SQL. Record only this application.
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        let root = metadata.target().split("::").next().unwrap_or_default();
        matches!(root, "rs_termix" | "rs_termix_core" | "rs_termix_sync")
    }
    fn log(&self, record: &log::Record) {
        if self.enabled(record.metadata()) {
            // Finish formatting before taking the lock, because it can panic.
            let line = format_line(
                SystemTime::now(),
                record.level(),
                record.target(),
                &record.args().to_string(),
            );
            let _ = self.append(&line);
        }
    }
    fn flush(&self) {}
}
fn format_line(time: SystemTime, level: log::Level, target: &str, message: &str) -> String {
    let message = bounded(&redact(message), LINE_BYTES);
    let mut line = format!("{} {level:<5} {target}: ", utc(time));
    // One record is always one line, even when it quotes remote content.
    for c in message.chars() {
        if c.is_control() {
            line.extend(c.escape_default());
        } else {
            line.push(c);
        }
    }
    line.push('\n');
    line
}

fn create_private_dir(dir: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    if let Some(parent) = dir.parent() {
        fs::create_dir_all(parent)?;
    }
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.recursive(true).create(dir)
}
/// Options for a new file that only the current user can read.
pub(crate) fn private_file() -> fs::OpenOptions {
    #[allow(unused_mut)]
    let mut options = fs::OpenOptions::new();
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options
}

fn bounded(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.into();
    }
    format!("{}… [truncated]", &text[..text.floor_char_boundary(limit)])
}

/// RFC 3339 in UTC with whole seconds.
fn utc(time: SystemTime) -> String {
    let seconds = time.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    // Gregorian date from a day count, using years that start in March.
    let days = seconds / 86_400 + 719_468;
    let era = days / 146_097;
    let day = days % 146_097;
    let year = (day - day / 1460 + day / 36_524 - day / 146_096) / 365;
    let day = day - (365 * year + year / 4 - year / 100);
    let month = (5 * day + 2) / 153;
    let date = day - (153 * month + 2) / 5 + 1;
    let (month, carry) = if month < 10 {
        (month + 3, 0)
    } else {
        (month - 9, 1)
    };
    format!(
        "{:04}-{month:02}-{date:02}T{:02}:{:02}:{:02}Z",
        year + era * 400 + carry,
        seconds / 3600 % 24,
        seconds / 60 % 60,
        seconds % 60
    )
}

/// Operating system, with the distribution name where it is cheap to read.
fn system() -> String {
    let name = fs::read_to_string("/etc/os-release")
        .ok()
        .and_then(|text| {
            let name = text.lines().find_map(|l| l.strip_prefix("PRETTY_NAME="))?;
            Some(format!(" ({})", bounded(name.trim_matches('"'), 100)))
        })
        .unwrap_or_default();
    format!("{} {}{name}", std::env::consts::OS, std::env::consts::ARCH)
}

struct Crash<'a> {
    thread: &'a str,
    message: &'a str,
    location: &'a str,
    backtrace: &'a str,
}
fn crash_text(time: SystemTime, crash: &Crash) -> String {
    format!(
        "rs-termix crash report\ntime: {}\nversion: {}\nsystem: {}\nthread: {}\nlocation: {}\nmessage: {}\n\nbacktrace:\n{}\n",
        utc(time),
        env!("CARGO_PKG_VERSION"),
        system(),
        bounded(&redact(crash.thread), 100),
        crash.location,
        bounded(&redact(crash.message), MESSAGE_BYTES),
        bounded(&redact(crash.backtrace), BACKTRACE_BYTES),
    )
}
/// Crash reports, oldest first.
fn crash_files(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<_> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with(CRASH_PREFIX))
        .map(|e| e.path())
        .collect();
    files.sort();
    files
}
fn write_crash(dir: &Path, time: SystemTime, crash: &Crash) -> io::Result<PathBuf> {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    create_private_dir(dir)?;
    // The name sorts by time and stays unique across threads and processes.
    let path = dir.join(format!(
        "{CRASH_PREFIX}{}-{}-{:04}.txt",
        utc(time).replace([':', '-'], ""),
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    private_file()
        .write(true)
        .create_new(true)
        .open(&path)?
        .write_all(crash_text(time, crash).as_bytes())?;
    let files = crash_files(dir);
    for old in &files[..files.len().saturating_sub(CRASHES)] {
        let _ = fs::remove_file(old);
    }
    Ok(path)
}

fn install_panic_hook(dir: PathBuf) {
    let main = std::thread::current().id();
    std::panic::set_hook(Box::new(move |info| {
        let payload = info.payload();
        let message = payload
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
            .unwrap_or("panic without a message");
        let location = info.location().map(ToString::to_string).unwrap_or_default();
        let thread = std::thread::current();
        let result = write_crash(
            &dir,
            SystemTime::now(),
            &Crash {
                thread: thread.name().unwrap_or("unnamed"),
                message,
                location: &location,
                backtrace: &std::backtrace::Backtrace::force_capture().to_string(),
            },
        );
        let summary = bounded(&redact(message), MESSAGE_BYTES);
        let saved = match &result {
            Ok(path) => format!("Crash report: {}", path.display()),
            Err(_) => "The crash report could not be saved.".into(),
        };
        log::error!("panic at {location}: {summary}");
        log::error!("{saved}");
        // Unlike eprintln!, a closed stderr must not panic again here.
        let _ = writeln!(
            io::stderr(),
            "rs-termix stopped an operation unexpectedly at {location}: {summary}\n{saved}"
        );
        // Tokio reports a panicked worker task to its owner and carries on. The
        // main thread owns the window, so the process ends, even if a blocked
        // thread or destructor would keep the unwinding process alive.
        if thread.id() == main && !CRASHED.swap(true, Ordering::AcqRel) {
            let _ = std::thread::Builder::new()
                .name("crash-exit".into())
                .spawn(|| {
                    wait_out(CRASH_GRACE, CRASH_TICK, exit_paused);
                    std::process::exit(101);
                });
        }
    }));
}
/// Return after `grace` of time during which `paused` was false, so that an
/// open error dialog or a running apply does not use up the time left for cleanup.
fn wait_out(grace: Duration, tick: Duration, paused: impl Fn() -> bool) {
    let mut left = grace;
    while !left.is_zero() {
        std::thread::sleep(tick);
        if !paused() {
            left = left.saturating_sub(tick);
        }
    }
}
/// Whether the main thread has panicked and the process is on its way out.
pub(crate) fn crashed() -> bool {
    CRASHED.load(Ordering::Acquire)
}

/// Record the error that ends the process. On Windows the desktop has no
/// terminal to print it to, so it is shown in a message box.
pub(crate) fn fatal(error: &anyhow::Error, desktop: bool) {
    let text = fatal_text(error);
    log::error!("fatal: {text}");
    #[cfg(windows)]
    if desktop {
        DIALOG.store(true, Ordering::Release);
        console::show_error(&bounded(&text, 1000));
        DIALOG.store(false, Ordering::Release);
    }
    #[cfg(not(windows))]
    let _ = desktop;
}
fn fatal_text(error: &anyhow::Error) -> String {
    let causes: Vec<_> = error
        .chain()
        .map(|cause| {
            // serde_json quotes unrecognized input in its messages.
            if cause.is::<serde_json::Error>() {
                "invalid JSON".into()
            } else {
                cause.to_string()
            }
        })
        .collect();
    bounded(&redact(&causes.join(": ")), MESSAGE_BYTES)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(seconds: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(seconds)
    }
    #[test]
    fn formats_utc_dates() {
        for (seconds, text) in [
            (0, "1970-01-01T00:00:00Z"),
            (951_782_399, "2000-02-28T23:59:59Z"),
            (951_782_400, "2000-02-29T00:00:00Z"),
            (1_709_251_199, "2024-02-29T23:59:59Z"),
            (1_767_225_599, "2025-12-31T23:59:59Z"),
            (1_767_225_600, "2026-01-01T00:00:00Z"),
        ] {
            assert_eq!(utc(at(seconds)), text);
        }
    }
    #[test]
    fn verbose_and_environment_raise_the_level() {
        use log::LevelFilter::*;
        assert_eq!(level(false, None), Info);
        assert_eq!(level(false, Some("nonsense")), Info);
        assert_eq!(level(false, Some(" warn ")), Warn);
        assert_eq!(level(false, Some("off")), Off);
        assert_eq!(level(true, Some("warn")), Debug);
        assert_eq!(level(true, Some("trace")), Trace);
    }
    #[test]
    fn records_are_redacted_single_bounded_lines() {
        let line = format_line(
            at(0),
            log::Level::Warn,
            "rs_termix",
            "first\nforged\u{1b}[2J Bearer abc.def",
        );
        assert_eq!(
            line,
            "1970-01-01T00:00:00Z WARN  rs_termix: first\\nforged\\u{1b}[2J Bearer [redacted]\n"
        );
        let long = format_line(at(0), log::Level::Info, "x", &"é ".repeat(LINE_BYTES));
        assert!(long.len() < LINE_BYTES + 100 && long.ends_with("[truncated]\n"));
    }
    #[test]
    fn only_application_records_are_kept() {
        let log = Log {
            dir: "unused".into(),
            limit: 1,
            lock: Mutex::new(()),
        };
        for (target, kept) in [
            ("rs_termix::desktop", true),
            ("rs_termix_core", true),
            ("hyper::proto", false),
            ("sqlx::query", false),
        ] {
            let metadata = log::Metadata::builder().target(target).build();
            assert_eq!(log::Log::enabled(&log, &metadata), kept, "{target}");
        }
    }
    #[test]
    fn log_rotates_within_its_size_limit() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("data/logs");
        create_private_dir(&dir).unwrap();
        let log = Log {
            dir: dir.clone(),
            limit: 100,
            lock: Mutex::new(()),
        };
        for n in 0..50 {
            log.append(&format!("record {n:02} {}\n", "x".repeat(20)))
                .unwrap();
        }
        let mut names: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(
            names,
            [LOG_NAME, "rs-termix.log.1", "rs-termix.log.2", LOCK_NAME]
        );
        for name in names {
            let meta = fs::metadata(dir.join(name)).unwrap();
            // A rotation skipped while the lock is busy adds one record.
            assert!(meta.len() <= 200);
            #[cfg(unix)]
            assert_eq!(
                std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o777,
                0o600
            );
        }
        let current = fs::read_to_string(dir.join(LOG_NAME)).unwrap();
        assert!(current.ends_with(&format!("record 49 {}\n", "x".repeat(20))));
    }
    #[test]
    fn rotation_waits_for_another_process() {
        let root = tempfile::tempdir().unwrap();
        let log = Log {
            dir: root.path().into(),
            limit: 10,
            lock: Mutex::new(()),
        };
        log.append("first record\n").unwrap();
        // A second open file locks like a second process.
        let other = private_file()
            .write(true)
            .create(true)
            .truncate(false)
            .open(root.path().join(LOCK_NAME))
            .unwrap();
        other.lock().unwrap();
        log.append("second record\n").unwrap();
        assert!(!rotated(root.path(), 1).exists());
        other.unlock().unwrap();
        log.append("third record\n").unwrap();
        assert_eq!(
            fs::read_to_string(rotated(root.path(), 1)).unwrap(),
            "first record\nsecond record\n"
        );
        assert_eq!(
            fs::read_to_string(root.path().join(LOG_NAME)).unwrap(),
            "third record\n"
        );
    }
    #[test]
    fn concurrent_writers_never_rotate_a_partly_filled_log() {
        let root = tempfile::tempdir().unwrap();
        let line = format!("{}\n", "x".repeat(31));
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    // Separate values share no mutex, like separate processes.
                    let log = Log {
                        dir: root.path().into(),
                        limit: 320,
                        lock: Mutex::new(()),
                    };
                    for _ in 0..2000 {
                        log.append(&line).unwrap();
                        for n in 1..=LOG_ROTATIONS {
                            if let Ok(meta) = fs::metadata(rotated(&log.dir, n)) {
                                assert!(meta.len() > 320 - line.len() as u64);
                            }
                        }
                    }
                });
            }
        });
    }
    #[test]
    fn an_open_dialog_does_not_use_up_the_crash_grace() {
        static PAUSED: AtomicBool = AtomicBool::new(true);
        let tick = Duration::from_millis(5);
        let waiting =
            std::thread::spawn(move || wait_out(4 * tick, tick, || PAUSED.load(Ordering::Acquire)));
        std::thread::sleep(20 * tick);
        assert!(!waiting.is_finished());
        PAUSED.store(false, Ordering::Release);
        waiting.join().unwrap();
    }
    #[test]
    fn a_hold_pauses_the_crash_watchdog() {
        let tick = Duration::from_millis(5);
        let hold = ExitHold::new();
        let waiting = std::thread::spawn(move || wait_out(4 * tick, tick, exit_paused));
        std::thread::sleep(20 * tick);
        assert!(!waiting.is_finished());
        drop(hold);
        waiting.join().unwrap();
    }
    #[test]
    fn crash_reports_are_redacted_bounded_and_pruned() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("logs");
        let write = |seconds, message: &str| {
            write_crash(
                &dir,
                at(seconds),
                &Crash {
                    thread: "main",
                    message,
                    location: "src/example.rs:7:3",
                    backtrace: "0: rs_termix::main",
                },
            )
            .unwrap()
        };
        let first = write(0, "could not log in with password=hunter2");
        let text = fs::read_to_string(&first).unwrap();
        for expected in [
            "time: 1970-01-01T00:00:00Z",
            concat!("version: ", env!("CARGO_PKG_VERSION")),
            std::env::consts::OS,
            "thread: main",
            "location: src/example.rs:7:3",
            "message: could not log in with password=[redacted]",
            "0: rs_termix::main",
        ] {
            assert!(text.contains(expected), "{expected}\n{text}");
        }
        assert!(!text.contains("hunter2"));
        let mut last = first.clone();
        for n in 1..=CRASHES {
            last = write(n as u64, &"long ".repeat(MESSAGE_BYTES));
        }
        assert!(fs::metadata(&last).unwrap().len() < 2 * MESSAGE_BYTES as u64);
        assert!(!first.exists());
        let files = crash_files(&dir);
        assert_eq!((files.len(), files.last()), (CRASHES, Some(&last)));
    }
    #[test]
    fn fatal_errors_keep_causes_without_quoting_json() {
        let json = serde_json::from_str::<u8>("\"private value\"").unwrap_err();
        let error = anyhow::Error::new(json).context("Could not read settings");
        assert_eq!(fatal_text(&error), "Could not read settings: invalid JSON");
        let io = io::Error::new(io::ErrorKind::AddrInUse, "port is busy");
        let error = anyhow::Error::new(io).context("Could not listen");
        assert_eq!(fatal_text(&error), "Could not listen: port is busy");
    }

    // The hook is process-wide, so exercise it in a child test process.
    #[test]
    fn main_thread_panic_is_reported_and_marked() {
        const CHILD: &str = "RS_TERMIX_TEST_PANIC_DB";
        if let Some(db) = std::env::var_os(CHILD) {
            init(Path::new(&db), false);
            let worker = std::thread::spawn(|| panic!("worker token=abc")).join();
            assert!(worker.is_err() && !crashed());
            assert!(std::panic::catch_unwind(|| panic!("window failed")).is_err());
            assert!(crashed());
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "diagnostics::tests::main_thread_panic_is_reported_and_marked",
            ])
            .env(CHILD, root.path().join("hosts.sqlite3"))
            .env_remove("RS_TERMIX_LOG")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());
        let logs = root.path().join("logs");
        assert_eq!(crash_files(&logs).len(), 2);
        let log = fs::read_to_string(logs.join(LOG_NAME)).unwrap();
        assert!(log.contains("window failed") && log.contains("worker token=[redacted]"));
        assert!(!log.contains("abc"));
    }
}
