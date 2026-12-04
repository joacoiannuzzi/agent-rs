//! The `exec_command` tool: runs one shell command and captures its output.
//! Named and shaped like Codex's tool of the same name, which its models are trained on.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;

pub const NAME: &str = "exec_command";

const DEFAULT_TIMEOUT_MS: u64 = 120_000;
/// How long a call that starts or types into an interactive command waits
/// for its output, by default and at most.
pub const DEFAULT_YIELD_MS: u64 = 1_000;
pub const MAX_YIELD_MS: u64 = 30_000;
const MAX_TIMEOUT_MS: u64 = 600_000;
/// Output the model sees; longer output keeps its start and end.
const MODEL_OUTPUT_LIMIT: usize = 16 * 1024;
/// Output kept for the UI and saved with the chat.
const DISPLAY_OUTPUT_LIMIT: usize = 64 * 1024;
/// Output shown while a command runs; older output is dropped from the start.
pub const LIVE_OUTPUT_LIMIT: usize = 32 * 1024;
/// Marks live output whose start was dropped.
const LIVE_OMITTED: &str = "[… earlier output omitted …]\n";
/// Bytes read from the command per chunk.
const READ_CHUNK: usize = 8 * 1024;

/// The tool definition; `background` offers `run_in_background`.
pub fn spec(background: bool) -> Value {
    let mut spec = json!({
        "type": "function",
        "name": NAME,
        "description": "Runs a shell command on the user's computer and returns its output. \
    The user may need to approve each command before it runs. Commands run without a terminal or stdin, \
    so they must not wait for input, and are stopped when they time out.",
        "strict": false,
        "parameters": {
            "type": "object",
            "properties": {
                "cmd": {
                    "type": "string",
                    "description": "Shell command to execute.",
                },
                "workdir": {
                    "type": "string",
                    "description": "Working directory for the command. Defaults to the default working directory.",
                },
                "timeout_ms": {
                    "type": "number",
                    "description": "Stop the command after this many milliseconds. Defaults to 120000; at most 600000.",
                },
            },
            "required": ["cmd"],
            "additionalProperties": false,
        },
    });
    if background {
        spec["description"] = json!(
            "Runs a shell command on the user's computer and returns its output. The user may \
    need to approve each command before it runs. Without `tty`, commands run without a terminal \
    or stdin, so they must not wait for input, and are stopped when they time out."
        );
        spec["parameters"]["properties"]["run_in_background"] = json!({
            "type": "boolean",
            "description": "Start the command and return at once with a task id, leaving it \
        running with no time limit (for servers, watchers and long builds). Read its output with \
        task_output and stop it with stop_task. Defaults to false.",
        });
        spec["parameters"]["properties"]["tty"] = json!({
            "type": "boolean",
            "description": "Run the command in a terminal you can keep typing into, as a \
        background task: for REPLs, interactive shells, prompts and anything that reads stdin. The \
        call returns the task id and what the command printed within `yield_time_ms`; send input \
        and read what follows with write_stdin. Defaults to false.",
        });
        spec["parameters"]["properties"]["yield_time_ms"] = json!({
            "type": "number",
            "description": "With `tty`: how long to wait for the command's first output before \
        returning. Defaults to 1000; at most 30000.",
        });
    }
    spec
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ShellCall {
    pub cmd: String,
    #[serde(default)]
    pub workdir: Option<String>,
    #[serde(default)]
    pub timeout_ms: Option<f64>,
    /// Keep it running as a background task instead of waiting for it.
    #[serde(default)]
    pub run_in_background: bool,
    /// Run it in a terminal that takes input, as a background task.
    #[serde(default)]
    pub tty: bool,
    /// With `tty`, how long the call waits for output before returning.
    #[serde(default)]
    pub yield_time_ms: Option<f64>,
}

impl ShellCall {
    /// Reads the call from the model's JSON arguments.
    pub fn parse(arguments: &str) -> Result<Self, String> {
        let call: ShellCall = serde_json::from_str(arguments)
            .map_err(|e| format!("Invalid arguments for {NAME}: {e}"))?;
        if call.cmd.trim().is_empty() {
            return Err("The command is empty.".into());
        }
        Ok(call)
    }

    fn timeout(&self) -> Duration {
        let ms = self
            .timeout_ms
            .filter(|ms| ms.is_finite() && *ms > 0.0)
            .map_or(DEFAULT_TIMEOUT_MS, |ms| ms as u64)
            .min(MAX_TIMEOUT_MS);
        Duration::from_millis(ms)
    }

    /// How long a `tty` call waits for output before returning.
    pub fn yield_time(&self) -> Duration {
        yield_time(self.yield_time_ms)
    }

    /// Where the command runs: `workdir` if given (relative to `default_dir`), else `default_dir`.
    pub fn resolve_workdir(&self, default_dir: &Path) -> PathBuf {
        resolve_dir(self.workdir.as_deref(), default_dir)
    }

    /// Runs the command, calling `on_output` with its output as it arrives.
    pub async fn run(&self, default_dir: &Path, on_output: impl FnMut(&str) + Send) -> ShellOutput {
        self.execute(default_dir, Some(self.timeout()), true, on_output)
            .await
    }

    /// Runs the command with no time limit until it ends or the future is
    /// dropped, which kills it and every process it started. Its output only
    /// goes to `on_output`: a long-running command could print without end.
    pub async fn run_in_background(
        &self,
        default_dir: &Path,
        on_output: impl FnMut(&str) + Send,
    ) -> ShellOutput {
        self.execute(default_dir, None, false, on_output).await
    }

    /// Runs the command, stopping it after `timeout` if given; `keep` collects
    /// its output into the result.
    async fn execute(
        &self,
        default_dir: &Path,
        timeout: Option<Duration>,
        keep: bool,
        on_output: impl FnMut(&str) + Send,
    ) -> ShellOutput {
        let started = Instant::now();
        let dir = self.resolve_workdir(default_dir);
        // Wait for the shell snapshot if it's being taken; `shell_command` uses it.
        super::shell_env::ensure().await;
        let mut command = shell_command(&self.cmd);
        command
            .current_dir(&dir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // Stopping the chat drops this future, which must stop the command too.
            .kill_on_drop(true);
        // A background command gets its own process group, so stopping it
        // also stops the servers and watchers it started.
        #[cfg(unix)]
        if timeout.is_none() {
            command.process_group(0);
        }

        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(e) => {
                return ShellOutput::failed(
                    format!("Could not start the command in {}: {e}", dir.display()),
                    started,
                );
            }
        };
        let mut group = ProcessGroup::new(timeout.is_none().then(|| child.id()).flatten());
        let sink = Mutex::new(OutputSink {
            text: String::new(),
            keep,
            on_output,
        });
        let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
        let work = async {
            futures_util::future::join(pump(stdout, &sink), pump(stderr, &sink)).await;
            child.wait().await
        };
        let finished = match timeout {
            Some(timeout) => tokio::time::timeout(timeout, work).await,
            None => Ok(work.await),
        };
        let output = sink
            .into_inner()
            .unwrap_or_else(PoisonError::into_inner)
            .text;
        match finished {
            Ok(Ok(status)) => {
                // It ended by itself: whatever it left running stays.
                group.disarm();
                ShellOutput {
                    exit_code: status.code(),
                    output,
                    timed_out: false,
                    wall_time: started.elapsed(),
                    error: None,
                }
            }
            Ok(Err(e)) => ShellOutput::failed(format!("The command failed to run: {e}"), started),
            Err(_) => {
                let _ = child.start_kill();
                ShellOutput {
                    exit_code: None,
                    output: String::new(),
                    timed_out: true,
                    wall_time: started.elapsed(),
                    error: None,
                }
            }
        }
    }
}

/// Kills a background command's process group when dropped, unless disarmed.
pub(crate) struct ProcessGroup(Option<u32>);

impl ProcessGroup {
    pub(crate) fn new(leader: Option<u32>) -> Self {
        Self(leader)
    }

    pub(crate) fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for ProcessGroup {
    fn drop(&mut self) {
        #[cfg(unix)]
        if let Some(pid) = self.0.and_then(|pid| i32::try_from(pid).ok()) {
            // SAFETY: `kill` only sends a signal; a negative pid names the
            // group the command leads, which holds nothing else.
            unsafe {
                libc::kill(-pid, libc::SIGKILL);
            }
        }
    }
}

/// Collects a command's output and passes each new piece on.
struct OutputSink<F> {
    text: String,
    /// Collect the output into `text`, besides passing it on.
    keep: bool,
    on_output: F,
}

impl<F: FnMut(&str)> OutputSink<F> {
    fn push(&mut self, chunk: &str) {
        if !chunk.is_empty() {
            if self.keep {
                self.text.push_str(chunk);
            }
            (self.on_output)(chunk);
        }
    }
}

/// Reads `reader` to the end into `sink`, as text.
async fn pump<R, F>(reader: Option<R>, sink: &Mutex<OutputSink<F>>)
where
    R: AsyncRead + Unpin,
    F: FnMut(&str),
{
    let Some(mut reader) = reader else {
        return;
    };
    let mut decoder = Utf8Decoder::default();
    let mut buf = vec![0; READ_CHUNK];
    while let Ok(n @ 1..) = reader.read(&mut buf).await {
        let text = decoder.push(&buf[..n]);
        sink.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(&text);
    }
    let rest = decoder.finish();
    sink.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(&rest);
}

/// Turns bytes that arrive in pieces into text, holding back a character
/// split between two pieces until the rest of it arrives.
#[derive(Default)]
pub struct Utf8Decoder {
    pending: Vec<u8>,
}

impl Utf8Decoder {
    /// The text in `bytes` and any held-back bytes, up to an unfinished character.
    pub fn push(&mut self, bytes: &[u8]) -> String {
        self.pending.extend_from_slice(bytes);
        let split = self.pending.len() - unfinished_char_len(&self.pending);
        let text = String::from_utf8_lossy(&self.pending[..split]).into_owned();
        self.pending.drain(..split);
        text
    }

    /// Whatever is still held back, once no more bytes will come.
    pub fn finish(&mut self) -> String {
        let text = String::from_utf8_lossy(&self.pending).into_owned();
        self.pending.clear();
        text
    }
}

/// How many bytes at the end of `bytes` start a character that isn't complete yet.
fn unfinished_char_len(bytes: &[u8]) -> usize {
    for back in 1..=bytes.len().min(3) {
        let byte = bytes[bytes.len() - back];
        if byte & 0b1100_0000 == 0b1000_0000 {
            continue; // A continuation byte; the start is further back.
        }
        let needed = match byte {
            0b1100_0000..=0b1101_1111 => 2,
            0b1110_0000..=0b1110_1111 => 3,
            0b1111_0000..=0b1111_0111 => 4,
            _ => 1,
        };
        return if needed > back { back } else { 0 };
    }
    0
}

/// Appends `chunk` to the output shown while a command runs, dropping the
/// oldest output past `LIVE_OUTPUT_LIMIT`.
pub fn append_live_output(output: &mut String, chunk: &str) {
    output.push_str(chunk);
    if output.len() <= LIVE_OUTPUT_LIMIT + LIVE_OMITTED.len() {
        return;
    }
    let body = output.strip_prefix(LIVE_OMITTED).unwrap_or(output);
    let mut start = body.len() - LIVE_OUTPUT_LIMIT;
    while !body.is_char_boundary(start) {
        start += 1;
    }
    // Start on a fresh line when one begins soon after the cut.
    if let Some(newline) = body[start..].find('\n').filter(|&i| i < 256) {
        start += newline + 1;
    }
    *output = format!("{LIVE_OMITTED}{}", &body[start..]);
}

#[derive(Debug, Clone)]
pub struct ShellOutput {
    pub exit_code: Option<i32>,
    pub output: String,
    pub timed_out: bool,
    pub wall_time: Duration,
    /// The command could not be run at all.
    pub error: Option<String>,
}

impl ShellOutput {
    /// A command that could not be started.
    pub fn error(error: String) -> Self {
        Self::failed(error, Instant::now())
    }

    fn failed(error: String, started: Instant) -> Self {
        Self {
            exit_code: None,
            output: String::new(),
            timed_out: false,
            wall_time: started.elapsed(),
            error: Some(error),
        }
    }

    /// The tool result sent back to the model.
    pub fn for_model(&self) -> String {
        if let Some(error) = &self.error {
            return format!("Error: {error}");
        }
        let seconds = self.wall_time.as_secs_f64();
        let status = match (self.timed_out, self.exit_code) {
            (true, _) => format!("Process timed out and was stopped after {seconds:.1} seconds"),
            (false, Some(code)) => format!("Process exited with code {code}"),
            (false, None) => "Process was terminated by a signal".to_owned(),
        };
        format!(
            "{status}\nWall time: {seconds:.1} seconds\nOutput:\n{}",
            truncate_middle(&self.output, MODEL_OUTPUT_LIMIT)
        )
    }

    /// The output shown in the chat.
    pub fn for_display(&self) -> String {
        match &self.error {
            Some(error) => error.clone(),
            None if self.timed_out => format!(
                "Timed out after {:.1} seconds; the command was stopped.",
                self.wall_time.as_secs_f64()
            ),
            None => truncate_middle(&self.output, DISPLAY_OUTPUT_LIMIT),
        }
    }
}

/// The user's shell, set up the way their terminal is: with the shell
/// snapshot if it is ready now, else as a login shell.
/// stderr is merged into stdout inside the shell to keep the two in order.
#[cfg(unix)]
fn shell_command(cmd: &str) -> Command {
    shell_command_with(cmd, super::shell_env::current().as_deref())
}

/// The user's shell running `cmd` after loading `snapshot` (see
/// `shell_env`), or as a login shell (`-lc`) without one, which reads the
/// login files but not ~/.zshrc or ~/.bashrc.
#[cfg(unix)]
fn shell_command_with(cmd: &str, snapshot: Option<&super::shell_env::Snapshot>) -> Command {
    match snapshot {
        Some(snapshot) => {
            let mut command = Command::new(&snapshot.shell);
            let body = format!("exec 2>&1\n{}", super::shell_env::eval_line(cmd));
            command.arg("-c").arg(snapshot.script(&[], &body));
            command
        }
        None => {
            let mut command = Command::new(user_shell());
            command.arg("-lc").arg(format!("exec 2>&1\n{cmd}"));
            command
        }
    }
}

/// The user's shell, if it is one commands can run in, else `/bin/sh`.
#[cfg(unix)]
pub(crate) fn user_shell() -> String {
    std::env::var("SHELL")
        .ok()
        .filter(|s| {
            ["bash", "zsh", "sh", "ksh", "dash"]
                .iter()
                .any(|name| s.ends_with(name))
        })
        .unwrap_or_else(|| "/bin/sh".to_owned())
}

#[cfg(windows)]
fn shell_command(cmd: &str) -> Command {
    shell_command_with(cmd, None)
}

#[cfg(windows)]
fn shell_command_with(cmd: &str, _snapshot: Option<&super::shell_env::Snapshot>) -> Command {
    let mut command = Command::new("cmd");
    command.arg("/C").arg(cmd);
    command
}

/// The shell used for commands, for telling the model.
pub fn shell_name() -> String {
    if cfg!(windows) {
        return "cmd".to_owned();
    }
    std::env::var("SHELL")
        .ok()
        .and_then(|s| s.rsplit('/').next().map(str::to_owned))
        .filter(|s| ["bash", "zsh", "sh", "ksh", "dash"].contains(&s.as_str()))
        .unwrap_or_else(|| "sh".to_owned())
}

/// How long to wait for an interactive command's output: `ms` if given and
/// sensible, at most `MAX_YIELD_MS`.
pub fn yield_time(ms: Option<f64>) -> Duration {
    let ms = ms
        .filter(|ms| ms.is_finite() && *ms >= 0.0)
        .map_or(DEFAULT_YIELD_MS, |ms| ms as u64)
        .min(MAX_YIELD_MS);
    Duration::from_millis(ms)
}

/// `dir` if given (relative to `default_dir`, `~` for home), else `default_dir`.
pub fn resolve_dir(dir: Option<&str>, default_dir: &Path) -> PathBuf {
    match dir.map(str::trim) {
        Some(dir) if !dir.is_empty() => {
            let dir = expand_home(dir);
            if dir.is_absolute() {
                dir
            } else {
                default_dir.join(dir)
            }
        }
        _ => default_dir.to_owned(),
    }
}

fn expand_home(dir: &str) -> PathBuf {
    match (dir.strip_prefix('~'), dirs::home_dir()) {
        (Some(""), Some(home)) => home,
        (Some(rest), Some(home)) if rest.starts_with('/') => home.join(&rest[1..]),
        _ => PathBuf::from(dir),
    }
}

/// Keeps the first and last `max / 2` bytes of `text`, noting what was cut.
fn truncate_middle(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let mut head = max / 2;
    while !text.is_char_boundary(head) {
        head -= 1;
    }
    let mut tail = text.len() - max / 2;
    while !text.is_char_boundary(tail) {
        tail += 1;
    }
    format!(
        "{}\n[… {} bytes omitted …]\n{}",
        &text[..head],
        tail - head,
        &text[tail..]
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_arguments() {
        let call =
            ShellCall::parse(r#"{"cmd":"ls -la","workdir":"src","timeout_ms":5000}"#).unwrap();
        assert_eq!(call.cmd, "ls -la");
        assert_eq!(call.timeout(), Duration::from_millis(5000));
        assert_eq!(
            call.resolve_workdir(Path::new("/tmp/project")),
            PathBuf::from("/tmp/project/src")
        );
        assert!(ShellCall::parse(r#"{"cmd":"  "}"#).is_err());
        assert!(ShellCall::parse("not json").is_err());
        let huge = ShellCall::parse(r#"{"cmd":"x","timeout_ms":99999999}"#).unwrap();
        assert_eq!(huge.timeout(), Duration::from_millis(MAX_TIMEOUT_MS));
    }

    #[test]
    fn truncates_long_output_in_the_middle() {
        let text = format!("{}{}", "a".repeat(100), "b".repeat(100));
        let cut = truncate_middle(&text, 50);
        assert!(cut.starts_with(&"a".repeat(25)));
        assert!(cut.ends_with(&"b".repeat(25)));
        assert!(cut.contains("150 bytes omitted"));
        assert_eq!(truncate_middle("short", 50), "short");
        // Never splits a multi-byte character.
        truncate_middle(&"é".repeat(100), 51);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn runs_commands_and_reports_exit_code() {
        let dir = std::env::temp_dir();
        let call = ShellCall::parse(r#"{"cmd":"echo out; echo err >&2; exit 3"}"#).unwrap();
        let mut streamed = String::new();
        let result = call.run(&dir, |chunk| streamed.push_str(chunk)).await;
        assert_eq!(result.exit_code, Some(3));
        assert!(
            result.output.contains("out") && result.output.contains("err"),
            "{}",
            result.output
        );
        assert!(result.for_model().starts_with("Process exited with code 3"));
        assert_eq!(streamed, result.output);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stops_commands_that_time_out() {
        let call = ShellCall::parse(r#"{"cmd":"sleep 5","timeout_ms":200}"#).unwrap();
        let result = call.run(&std::env::temp_dir(), |_| {}).await;
        assert!(result.timed_out);
        assert!(result.wall_time < Duration::from_secs(4));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn background_commands_report_how_they_end() {
        let call = ShellCall::parse(
            r#"{"cmd":"echo hi; exit 4","run_in_background":true,"timeout_ms":1}"#,
        )
        .unwrap();
        assert!(call.run_in_background);
        let streamed = std::sync::Mutex::new(String::new());
        let result = call
            .run_in_background(&std::env::temp_dir(), |chunk| {
                streamed.lock().unwrap().push_str(chunk)
            })
            .await;
        // No time limit applies, and the output only streams.
        assert_eq!((result.exit_code, result.timed_out), (Some(4), false));
        assert_eq!(result.output, "");
        assert_eq!(streamed.into_inner().unwrap(), "hi\n");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stopping_a_background_command_kills_what_it_started() {
        let call = ShellCall::parse(r#"{"cmd":"sleep 30 & echo $!; wait"}"#).unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let task = tokio::spawn(async move {
            call.run_in_background(&std::env::temp_dir(), move |chunk| {
                let _ = tx.send(chunk.to_owned());
            })
            .await
        });
        let pid: i32 = rx.recv().await.unwrap().trim().parse().unwrap();
        let alive = || unsafe { libc::kill(pid, 0) } == 0;
        assert!(alive());
        task.abort();
        let _ = task.await;
        for _ in 0..50 {
            if !alive() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
        panic!("the command's child {pid} outlived it");
    }

    #[test]
    fn decodes_characters_split_between_chunks() {
        let bytes = "aé€😀b".as_bytes();
        // Every way of cutting the text in two gives it back whole.
        for cut in 0..=bytes.len() {
            let mut decoder = Utf8Decoder::default();
            let mut text = decoder.push(&bytes[..cut]);
            text.push_str(&decoder.push(&bytes[cut..]));
            text.push_str(&decoder.finish());
            assert_eq!(text, "aé€😀b", "cut at {cut}");
        }
        // One byte at a time, too.
        let mut decoder = Utf8Decoder::default();
        let text: String = bytes.iter().map(|b| decoder.push(&[*b])).collect();
        assert_eq!(text, "aé€😀b");
        // Invalid bytes are replaced, not held back forever.
        let mut decoder = Utf8Decoder::default();
        assert_eq!(decoder.push(&[b'x', 0xff, b'y']), "x\u{fffd}y");
        assert_eq!(decoder.push(&[0xe2, 0x82]), "");
        assert_eq!(decoder.finish(), "\u{fffd}");
    }

    #[test]
    fn live_output_keeps_the_latest_part() {
        let mut output = String::new();
        append_live_output(&mut output, "first\n");
        append_live_output(&mut output, "second\n");
        assert_eq!(output, "first\nsecond\n");

        let line = format!("{}\n", "x".repeat(99));
        for _ in 0..1000 {
            append_live_output(&mut output, &line);
        }
        append_live_output(&mut output, "last\n");
        assert!(output.starts_with(LIVE_OMITTED));
        assert!(output.ends_with("x\nlast\n"));
        assert!(output.len() <= LIVE_OUTPUT_LIMIT + LIVE_OMITTED.len());
        // Cut on a line boundary, and the marker appears once.
        assert!(output[LIVE_OMITTED.len()..].starts_with('x'));
        assert_eq!(output.matches("omitted").count(), 1);

        // Multi-byte characters are never split.
        let mut output = String::new();
        for _ in 0..20_000 {
            append_live_output(&mut output, "é");
        }
        assert!(output.ends_with('é'));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn streams_output_while_running() {
        let call = ShellCall::parse(r#"{"cmd":"echo one; sleep 0.3; echo two"}"#).unwrap();
        let chunks = std::sync::Mutex::new(Vec::new());
        let result = call
            .run(&std::env::temp_dir(), |chunk| {
                chunks.lock().unwrap().push(chunk.to_owned())
            })
            .await;
        let chunks = chunks.into_inner().unwrap();
        assert!(chunks.len() >= 2, "{chunks:?}");
        assert_eq!(chunks.concat(), "one\ntwo\n");
        assert_eq!(result.output, "one\ntwo\n");
    }
}
