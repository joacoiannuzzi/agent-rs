//! A small file logger and the crash reporter.
//!
//! Lines go to `<config dir>/agent-rs/logs/agent-rs.log`, readable only by the
//! user. When the file passes `MAX_LOG_BYTES` it becomes `agent-rs.log.1` and a
//! new one starts, so at most two files are kept. Debug builds also echo every
//! line to stderr, and any build falls back to stderr when the file can't be
//! written. Never log tokens, API keys, auth headers or message contents.
//!
//! A panic writes `logs/crash-<timestamp>.log` with the message, the location
//! and a backtrace.

use std::backtrace::Backtrace;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::panic::PanicHookInfo;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError, TryLockError};

use chrono::{DateTime, Local};

/// The log file is rotated once it passes this many bytes.
const MAX_LOG_BYTES: u64 = 5 * 1024 * 1024;
/// A panic message is cut to this many bytes, as it may quote user text.
const MAX_PANIC_MESSAGE_BYTES: usize = 2 * 1024;

const LOG_FILE: &str = "agent-rs.log";

/// How serious a log line is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Error,
    Warn,
    Info,
}

impl Level {
    fn label(self) -> &'static str {
        match self {
            Level::Error => "ERROR",
            Level::Warn => "WARN",
            Level::Info => "INFO",
        }
    }
}

/// The open log file, once `init` found one.
static LOG: Mutex<Option<LogFile>> = Mutex::new(None);

/// Logs an error: something failed and the user may notice.
macro_rules! log_error {
    ($($arg:tt)*) => {
        $crate::logging::write($crate::logging::Level::Error, format_args!($($arg)*))
    };
}

/// Logs a warning: something went wrong but the app carried on.
macro_rules! log_warn {
    ($($arg:tt)*) => {
        $crate::logging::write($crate::logging::Level::Warn, format_args!($($arg)*))
    };
}

/// Logs something worth knowing when reading the log later.
macro_rules! log_info {
    ($($arg:tt)*) => {
        $crate::logging::write($crate::logging::Level::Info, format_args!($($arg)*))
    };
}

// Named apart from `warn`, which is also a built-in attribute, then
// exported as `logging::error!`, `logging::warn!` and `logging::info!`.
pub(crate) use {log_error as error, log_info as info, log_warn as warn};

/// The folder logs and crash reports are kept in.
pub fn logs_dir() -> Option<PathBuf> {
    dirs::config_dir().map(|dir| dir.join("agent-rs").join("logs"))
}

/// Opens the log file. Until this runs, and if it fails, lines go to stderr.
pub fn init() {
    let Some(dir) = logs_dir() else {
        to_stderr("agent-rs: no config folder was found, so logs go to stderr only\n");
        return;
    };
    match LogFile::open(dir.join(LOG_FILE), MAX_LOG_BYTES) {
        Ok(file) => *LOG.lock().unwrap_or_else(PoisonError::into_inner) = Some(file),
        Err(e) => to_stderr(&format!(
            "agent-rs: could not open the log in {}: {e}\n",
            dir.display()
        )),
    }
}

/// Writes one line at `level`. Use the `error!`, `warn!` and `info!` macros.
pub fn write(level: Level, args: fmt::Arguments<'_>) {
    let line = format_line(Local::now(), level, &args.to_string());
    if cfg!(debug_assertions) {
        to_stderr(&line);
    }
    let written = LOG
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_mut()
        .is_some_and(|file| file.write_line(&line).is_ok());
    if !written && !cfg!(debug_assertions) {
        to_stderr(&line);
    }
}

/// Writes one error line from the panic hook. The log is only written when
/// it is free: the panic may have happened while this thread was writing it,
/// and waiting for it then would never end. Otherwise the line goes to stderr.
fn write_from_panic(message: &str) {
    let line = format_line(Local::now(), Level::Error, message);
    let written = match LOG.try_lock() {
        Ok(mut log) => log.as_mut().is_some_and(|f| f.write_line(&line).is_ok()),
        Err(TryLockError::Poisoned(poisoned)) => poisoned
            .into_inner()
            .as_mut()
            .is_some_and(|f| f.write_line(&line).is_ok()),
        Err(TryLockError::WouldBlock) => false,
    };
    if !written || cfg!(debug_assertions) {
        to_stderr(&line);
    }
}

/// `message` as a log line: local time with milliseconds, the level, then the
/// message. Later lines of a multi-line message are indented, so every entry
/// starts with a timestamp.
fn format_line(time: DateTime<Local>, level: Level, message: &str) -> String {
    let message = message.trim_end().replace('\n', "\n    ");
    format!(
        "{} {:<5} {message}\n",
        time.format("%Y-%m-%d %H:%M:%S%.3f"),
        level.label()
    )
}

/// Writes to stderr without panicking when it's closed. Tests use `eprint!`,
/// which the test harness captures.
fn to_stderr(text: &str) {
    #[cfg(test)]
    eprint!("{text}");
    #[cfg(not(test))]
    let _ = io::stderr().write_all(text.as_bytes());
}

/// A log file that knows its size, so it can rotate without asking the system.
struct LogFile {
    path: PathBuf,
    file: File,
    size: u64,
    max_bytes: u64,
}

impl LogFile {
    fn open(path: PathBuf, max_bytes: u64) -> io::Result<Self> {
        let file = open_private(&path)?;
        let size = file.metadata()?.len();
        Ok(Self {
            path,
            file,
            size,
            max_bytes,
        })
    }

    /// Appends `line`, first rotating the file if the line would take it past
    /// the limit.
    fn write_line(&mut self, line: &str) -> io::Result<()> {
        let len = line.len() as u64;
        if self.size > 0 && self.size + len > self.max_bytes {
            self.rotate()?;
        }
        self.file.write_all(line.as_bytes())?;
        self.size += len;
        Ok(())
    }

    /// Renames the file to `<name>.1`, replacing an older one, and starts a new file.
    fn rotate(&mut self) -> io::Result<()> {
        fs::rename(&self.path, rotated_path(&self.path))?;
        self.file = open_private(&self.path)?;
        self.size = 0;
        Ok(())
    }
}

/// Where the previous log goes when the current one is rotated.
fn rotated_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".1");
    PathBuf::from(name)
}

/// Opens `path` for appending, creating it and its folder so only the
/// current user can read them.
fn open_private(path: &Path) -> io::Result<File> {
    if let Some(dir) = path.parent() {
        create_private_dir(dir)?;
    }
    let mut options = OpenOptions::new();
    options.append(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

fn create_private_dir(dir: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir)
}

/// Writes a crash report and a log line on every panic, then runs the
/// default hook, which prints the panic to stderr.
pub fn install_panic_hook() {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        report_panic(info);
        default_hook(info);
    }));
}

fn report_panic(info: &PanicHookInfo<'_>) {
    let message = truncate(
        info.payload_as_str().unwrap_or("(no message)"),
        MAX_PANIC_MESSAGE_BYTES,
    );
    let location = info
        .location()
        .map_or_else(|| "an unknown location".to_string(), ToString::to_string);
    let thread = std::thread::current();
    let thread = thread.name().unwrap_or("unnamed");
    let backtrace = Backtrace::force_capture().to_string();
    let now = Local::now();
    let report = crash_report(now, thread, &message, &location, &backtrace);
    let saved = logs_dir()
        .ok_or_else(|| "no config folder".to_string())
        .and_then(|dir| write_crash_file(&dir, now, &report).map_err(|e| e.to_string()));
    write_from_panic(&match saved {
        Ok(path) => format!(
            "Panic in thread '{thread}' at {location}: {message} (report: {})",
            path.display()
        ),
        Err(e) => format!(
            "Panic in thread '{thread}' at {location}: {message} (could not save a report: {e})"
        ),
    });
}

/// `text` cut to at most `max` bytes on a character boundary, with a note
/// saying how much was left out.
fn truncate(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}… ({} more bytes)", &text[..end], text.len() - end)
}

/// The text of a crash report.
fn crash_report(
    time: DateTime<Local>,
    thread: &str,
    message: &str,
    location: &str,
    backtrace: &str,
) -> String {
    format!(
        "agent-rs {} crashed at {}\n\nThread: {thread}\nLocation: {location}\nMessage: {message}\n\nBacktrace:\n{backtrace}\n",
        env!("CARGO_PKG_VERSION"),
        time.format("%Y-%m-%d %H:%M:%S%.3f %:z"),
    )
}

/// Writes `report` to a new `crash-<timestamp>.log` in `dir`, readable only by the user.
fn write_crash_file(dir: &Path, time: DateTime<Local>, report: &str) -> io::Result<PathBuf> {
    create_private_dir(dir)?;
    let path = dir.join(format!("crash-{}.log", time.format("%Y%m%d-%H%M%S-%3f")));
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(&path)?.write_all(report.as_bytes())?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn temp_dir() -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("agent-rs-logs-{}", crate::fs_util::random_hex(8)));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn time() -> DateTime<Local> {
        Local.with_ymd_and_hms(2026, 3, 4, 5, 6, 7).unwrap()
    }

    #[test]
    fn formats_lines() {
        assert_eq!(
            format_line(time(), Level::Warn, "MCP server failed"),
            "2026-03-04 05:06:07.000 WARN  MCP server failed\n"
        );
        assert_eq!(
            format_line(time(), Level::Error, "first\nsecond\n"),
            "2026-03-04 05:06:07.000 ERROR first\n    second\n"
        );
        assert_eq!(
            format_line(time(), Level::Info, "x"),
            "2026-03-04 05:06:07.000 INFO  x\n"
        );
    }

    #[test]
    fn rotates_past_the_limit() {
        let dir = temp_dir();
        let path = dir.join(LOG_FILE);
        let mut log = LogFile::open(path.clone(), 20).unwrap();
        log.write_line("0123456789\n").unwrap();
        log.write_line("abcdefgh\n").unwrap();
        // 11 + 9 bytes fit; the next line doesn't.
        assert!(!rotated_path(&path).exists());
        log.write_line("third\n").unwrap();
        assert_eq!(
            fs::read_to_string(rotated_path(&path)).unwrap(),
            "0123456789\nabcdefgh\n"
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), "third\n");

        // A second rotation replaces the old file, so only one is kept.
        log.write_line("a much longer fourth line\n").unwrap();
        assert_eq!(fs::read_to_string(rotated_path(&path)).unwrap(), "third\n");
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "a much longer fourth line\n"
        );
        assert!(!dir.join(format!("{LOG_FILE}.2")).exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn appends_to_an_existing_log() {
        let dir = temp_dir();
        let path = dir.join(LOG_FILE);
        fs::write(&path, "earlier\n").unwrap();
        let mut log = LogFile::open(path.clone(), 1024).unwrap();
        assert_eq!(log.size, 8);
        log.write_line("later\n").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "earlier\nlater\n");
        fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn keeps_logs_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_dir();
        let logs = dir.join("logs");
        LogFile::open(logs.join(LOG_FILE), 1024).unwrap();
        let crash = write_crash_file(&logs, time(), "report").unwrap();
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&logs), 0o700);
        assert_eq!(mode(&logs.join(LOG_FILE)), 0o600);
        assert_eq!(mode(&crash), 0o600);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn cuts_long_panic_messages() {
        assert_eq!(truncate("short", 10), "short");
        assert_eq!(truncate("abcdefghij", 4), "abcd… (6 more bytes)");
        // Never inside a character: "é" is two bytes.
        assert_eq!(truncate("aéb", 2), "a… (3 more bytes)");
        let long = "x".repeat(10_000);
        assert!(truncate(&long, MAX_PANIC_MESSAGE_BYTES).len() < MAX_PANIC_MESSAGE_BYTES + 32);
    }

    #[test]
    fn panic_lines_dont_wait_for_a_held_log() {
        // A panic while this thread holds the log must not wait for it.
        let held = LOG.lock().unwrap_or_else(PoisonError::into_inner);
        write_from_panic("boom");
        drop(held);
    }

    #[test]
    fn writes_crash_reports() {
        let dir = temp_dir();
        let report = crash_report(time(), "main", "boom", "src/main.rs:1:2", "0: frame");
        assert!(report.contains("Thread: main\n"));
        assert!(report.contains("Location: src/main.rs:1:2\n"));
        assert!(report.contains("Message: boom\n"));
        assert!(report.contains("Backtrace:\n0: frame"));
        let path = write_crash_file(&dir, time(), &report).unwrap();
        assert_eq!(
            path.file_name().unwrap().to_str().unwrap(),
            "crash-20260304-050607-000.log"
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), report);
        fs::remove_dir_all(dir).unwrap();
    }
}
