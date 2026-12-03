//! The `exec_command` tool: runs one shell command and captures its output.
//! Named and shaped like Codex's tool of the same name, which its models are trained on.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::process::Command;

pub const NAME: &str = "exec_command";

const DEFAULT_TIMEOUT_MS: u64 = 120_000;
const MAX_TIMEOUT_MS: u64 = 600_000;
/// Output the model sees; longer output keeps its start and end.
const MODEL_OUTPUT_LIMIT: usize = 16 * 1024;
/// Output kept for the UI and saved with the chat.
const DISPLAY_OUTPUT_LIMIT: usize = 64 * 1024;

pub fn spec() -> Value {
    json!({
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
    })
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ShellCall {
    pub cmd: String,
    #[serde(default)]
    pub workdir: Option<String>,
    #[serde(default)]
    pub timeout_ms: Option<f64>,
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

    /// Where the command runs: `workdir` if given (relative to `default_dir`), else `default_dir`.
    pub fn resolve_workdir(&self, default_dir: &Path) -> PathBuf {
        resolve_dir(self.workdir.as_deref(), default_dir)
    }

    pub async fn run(&self, default_dir: &Path) -> ShellOutput {
        let started = Instant::now();
        let dir = self.resolve_workdir(default_dir);
        let mut command = shell_command(&self.cmd);
        command
            .current_dir(&dir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // Stopping the chat drops this future, which must stop the command too.
            .kill_on_drop(true);

        let child = match command.spawn() {
            Ok(child) => child,
            Err(e) => {
                return ShellOutput::failed(
                    format!("Could not start the command in {}: {e}", dir.display()),
                    started,
                );
            }
        };
        match tokio::time::timeout(self.timeout(), child.wait_with_output()).await {
            Ok(Ok(out)) => {
                let mut output = String::from_utf8_lossy(&out.stdout).into_owned();
                let stderr = String::from_utf8_lossy(&out.stderr);
                if !stderr.is_empty() {
                    if !output.is_empty() && !output.ends_with('\n') {
                        output.push('\n');
                    }
                    output.push_str(&stderr);
                }
                ShellOutput {
                    exit_code: out.status.code(),
                    output,
                    timed_out: false,
                    wall_time: started.elapsed(),
                    error: None,
                }
            }
            Ok(Err(e)) => ShellOutput::failed(format!("The command failed to run: {e}"), started),
            // Dropping the timed-out future kills the child (kill_on_drop).
            Err(_) => ShellOutput {
                exit_code: None,
                output: String::new(),
                timed_out: true,
                wall_time: started.elapsed(),
                error: None,
            },
        }
    }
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

/// The user's shell as a login shell, so PATH matches their terminal.
/// stderr is merged into stdout inside the shell to keep the two in order.
#[cfg(unix)]
fn shell_command(cmd: &str) -> Command {
    let shell = std::env::var("SHELL")
        .ok()
        .filter(|s| {
            ["bash", "zsh", "sh", "ksh", "dash"]
                .iter()
                .any(|name| s.ends_with(name))
        })
        .unwrap_or_else(|| "/bin/sh".to_owned());
    let mut command = Command::new(shell);
    command.arg("-lc").arg(format!("exec 2>&1\n{cmd}"));
    command
}

#[cfg(windows)]
fn shell_command(cmd: &str) -> Command {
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
        let result = call.run(&dir).await;
        assert_eq!(result.exit_code, Some(3));
        assert!(
            result.output.contains("out") && result.output.contains("err"),
            "{}",
            result.output
        );
        assert!(result.for_model().starts_with("Process exited with code 3"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stops_commands_that_time_out() {
        let call = ShellCall::parse(r#"{"cmd":"sleep 5","timeout_ms":200}"#).unwrap();
        let result = call.run(&std::env::temp_dir()).await;
        assert!(result.timed_out);
        assert!(result.wall_time < Duration::from_secs(4));
    }
}
