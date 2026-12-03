//! Tools for work that runs alongside the chat: `spawn_agent` hands a task to
//! a sub-agent, `task_output` reads a background task, `write_stdin` types
//! into an interactive command and `stop_task` stops a task. Background
//! shell commands start with `exec_command`'s `run_in_background`, and
//! interactive ones with its `tty`. Only typing needs approval: a
//! sub-agent's own commands and patches are checked when it makes them.

use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};

use crate::conversation::ToolKind;
use crate::tools::{shell, terminal};

pub const SPAWN: &str = "spawn_agent";
pub const OUTPUT: &str = "task_output";
pub const STOP: &str = "stop_task";
pub const WRITE: &str = "write_stdin";

pub const NAMES: [&str; 4] = [SPAWN, OUTPUT, STOP, WRITE];

/// Longest `task_output` waits for a task to finish.
const MAX_WAIT_MS: u64 = 600_000;

/// How the model should use these tools, for the system prompt.
pub const GUIDANCE: &str = "- Commands that keep running or take long (dev servers, watchers, \
long builds or test runs) can run in the background: call `exec_command` with \
`run_in_background: true` and it returns a task id at once while the command keeps running. \
Read what it printed with `task_output` and stop it with `stop_task`. When you need a \
command's result before you can go on, run it normally instead.\n- Programs you need to keep \
talking to (a REPL, an interactive shell, a debugger, a CLI that prompts, ssh) run with \
`exec_command` and `tty: true`: it returns a task id with the first output, and `write_stdin` \
types into it and returns what it prints next. End lines with `\\n` to press Enter; send \
`\\u0003` for Ctrl-C. Several can run at once, each with its own id, so you can drive several \
programs side by side. The terminal is plain text, so full-screen programs (editors, `top`) are \
of little use. Stop them with `stop_task` when you are done.\n- `spawn_agent` hands a \
self-contained task to a sub-agent with a fresh context, such as research across many files or \
an independent investigation; call it several times in one round to run several side by side. \
It sees nothing of this conversation, so the prompt must say everything it needs. It can read \
files and search the web, and run commands or edit files only when they would run without \
asking. Its final report is all you see of its work. With `run_in_background: true` it returns \
at once and you keep working; otherwise the call returns the report.\n- When a background task \
ends, a message starting with `<task-notification>` tells you; don't poll for it. Use \
`task_output` with `wait_ms` only when you have nothing else to do until it ends.";

pub fn specs() -> Vec<Value> {
    vec![spawn_spec(), output_spec(), write_spec(), stop_spec()]
}

fn write_spec() -> Value {
    json!({
        "type": "function",
        "name": WRITE,
        "description": "Types into an interactive command started with `exec_command` and \
    `tty: true`, then waits and returns what it printed since the last read and whether it is \
    still running. With empty `chars` it only waits and reads.",
        "strict": false,
        "parameters": {
            "type": "object",
            "properties": {
                "task_id": {
                    "type": "string",
                    "description": "The interactive command's task id, such as `shell-1`.",
                },
                "chars": {
                    "type": "string",
                    "description": "What to type. `\\n` presses Enter; control keys are \
    control characters, such as `\\u0003` for Ctrl-C and `\\u0004` for Ctrl-D. Empty to only \
    read.",
                },
                "yield_time_ms": {
                    "type": "number",
                    "description": "How long to wait for output before returning, unless the \
    command ends first. Defaults to 1000; at most 30000.",
                },
            },
            "required": ["task_id"],
            "additionalProperties": false,
        },
    })
}

fn spawn_spec() -> Value {
    json!({
        "type": "function",
        "name": SPAWN,
        "description": "Starts a sub-agent that works on a task on its own, with its own \
    context, and reports back. Use it for self-contained work: research across many files, an \
    independent investigation, or several tasks side by side. The sub-agent sees none of this \
    conversation.",
        "strict": false,
        "parameters": {
            "type": "object",
            "properties": {
                "description": {
                    "type": "string",
                    "description": "A short title for the task (3 to 6 words), shown to the user.",
                },
                "prompt": {
                    "type": "string",
                    "description": "Everything the sub-agent needs to know: the goal, what you \
    already know, where to look, and what to report back.",
                },
                "run_in_background": {
                    "type": "boolean",
                    "description": "Return at once with a task id instead of waiting for the \
    report; a <task-notification> message brings the report when it is done. Defaults to false.",
                },
            },
            "required": ["description", "prompt"],
            "additionalProperties": false,
        },
    })
}

fn output_spec() -> Value {
    json!({
        "type": "function",
        "name": OUTPUT,
        "description": "Reports on a background task (a background shell command or a \
    sub-agent): whether it is still running, the output a command printed since the last read, or \
    a sub-agent's report.",
        "strict": false,
        "parameters": {
            "type": "object",
            "properties": {
                "task_id": {
                    "type": "string",
                    "description": "The task's id, such as `shell-1` or `agent-2`.",
                },
                "wait_ms": {
                    "type": "number",
                    "description": "If the task is still running, wait up to this many \
    milliseconds for it to end before reporting. Defaults to 0; at most 600000.",
                },
            },
            "required": ["task_id"],
            "additionalProperties": false,
        },
    })
}

fn stop_spec() -> Value {
    json!({
        "type": "function",
        "name": STOP,
        "description": "Stops a background task: kills a background shell command (and the \
    processes it started) or ends a sub-agent.",
        "strict": false,
        "parameters": {
            "type": "object",
            "properties": {
                "task_id": {
                    "type": "string",
                    "description": "The task's id, such as `shell-1` or `agent-2`.",
                },
            },
            "required": ["task_id"],
            "additionalProperties": false,
        },
    })
}

/// A `spawn_agent` call.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct SpawnCall {
    #[serde(default)]
    pub description: String,
    pub prompt: String,
    #[serde(default)]
    pub run_in_background: bool,
}

impl SpawnCall {
    pub fn parse(arguments: &str) -> Result<Self, String> {
        let mut call: SpawnCall = serde_json::from_str(arguments)
            .map_err(|e| format!("Invalid arguments for {SPAWN}: {e}"))?;
        if call.prompt.trim().is_empty() {
            return Err("The prompt is empty.".into());
        }
        call.description = call.description.trim().to_owned();
        if call.description.is_empty() {
            call.description = first_words(&call.prompt, 6);
        }
        Ok(call)
    }
}

/// A `task_output` call.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct OutputCall {
    pub task_id: String,
    #[serde(default)]
    pub wait_ms: Option<f64>,
}

impl OutputCall {
    pub fn parse(arguments: &str) -> Result<Self, String> {
        let mut call: OutputCall = serde_json::from_str(arguments)
            .map_err(|e| format!("Invalid arguments for {OUTPUT}: {e}"))?;
        call.task_id = checked_id(&call.task_id)?;
        Ok(call)
    }

    /// How long to wait for a running task; `None` reports at once.
    pub fn wait(&self) -> Option<Duration> {
        self.wait_ms
            .filter(|ms| ms.is_finite() && *ms >= 1.0)
            .map(|ms| Duration::from_millis((ms as u64).min(MAX_WAIT_MS)))
    }
}

/// A `stop_task` call.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct StopCall {
    pub task_id: String,
}

impl StopCall {
    pub fn parse(arguments: &str) -> Result<Self, String> {
        let mut call: StopCall = serde_json::from_str(arguments)
            .map_err(|e| format!("Invalid arguments for {STOP}: {e}"))?;
        call.task_id = checked_id(&call.task_id)?;
        Ok(call)
    }
}

/// A `write_stdin` call.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct WriteCall {
    pub task_id: String,
    #[serde(default)]
    pub chars: String,
    #[serde(default)]
    pub yield_time_ms: Option<f64>,
}

impl WriteCall {
    pub fn parse(arguments: &str) -> Result<Self, String> {
        let mut call: WriteCall = serde_json::from_str(arguments)
            .map_err(|e| format!("Invalid arguments for {WRITE}: {e}"))?;
        call.task_id = checked_id(&call.task_id)?;
        Ok(call)
    }

    /// How long to wait for output after typing.
    pub fn wait(&self) -> Duration {
        shell::yield_time(self.yield_time_ms)
    }

    /// What it types, as shown to the user.
    pub fn describe(&self) -> String {
        format!(
            "Type into {}: {}",
            self.task_id,
            terminal::visible_input(&self.chars)
        )
    }
}

fn checked_id(id: &str) -> Result<String, String> {
    let id = id.trim().trim_matches('`');
    if id.is_empty() {
        return Err("The task id is empty.".into());
    }
    Ok(id.to_owned())
}

/// Checks a call to one of these tools: its kind, and the line that
/// describes it on its card.
pub fn prepare(name: &str, arguments: &str) -> Result<(ToolKind, String), String> {
    match name {
        SPAWN => Ok((ToolKind::Agent, SpawnCall::parse(arguments)?.description)),
        OUTPUT => {
            let call = OutputCall::parse(arguments)?;
            let line = match call.wait() {
                Some(_) => format!("Wait for {}", call.task_id),
                None => format!("Check on {}", call.task_id),
            };
            Ok((ToolKind::Task, line))
        }
        STOP => Ok((
            ToolKind::Task,
            format!("Stop {}", StopCall::parse(arguments)?.task_id),
        )),
        // Only reading needs no approval.
        WRITE => {
            let call = WriteCall::parse(arguments)?;
            Ok(match call.chars.is_empty() {
                true => (ToolKind::Task, format!("Read {}", call.task_id)),
                false => (ToolKind::Input, call.describe()),
            })
        }
        _ => Err(format!("`{name}` is not a task tool.")),
    }
}

/// The first `count` words of `text`, on one line.
fn first_words(text: &str, count: usize) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    let mut line = words[..words.len().min(count)].join(" ");
    if words.len() > count {
        line.push('…');
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_spawn_calls() {
        let call = SpawnCall::parse(
            r#"{"description":" Find auth ","prompt":"Where is login handled?","run_in_background":true}"#,
        )
        .unwrap();
        assert_eq!(call.description, "Find auth");
        assert!(call.run_in_background);
        // A missing description comes from the prompt.
        let call = SpawnCall::parse(r#"{"prompt":"one two three four five six seven"}"#).unwrap();
        assert_eq!(call.description, "one two three four five six…");
        assert!(!call.run_in_background);
        assert!(SpawnCall::parse(r#"{"prompt":"  "}"#).is_err());
        assert!(SpawnCall::parse("nope").is_err());
    }

    #[test]
    fn parses_output_and_stop_calls() {
        let call = OutputCall::parse(r#"{"task_id":" `shell-1` "}"#).unwrap();
        assert_eq!((call.task_id.as_str(), call.wait()), ("shell-1", None));
        let call = OutputCall::parse(r#"{"task_id":"agent-2","wait_ms":99999999}"#).unwrap();
        assert_eq!(call.wait(), Some(Duration::from_millis(MAX_WAIT_MS)));
        assert!(OutputCall::parse(r#"{"task_id":""}"#).is_err());
        assert_eq!(
            StopCall::parse(r#"{"task_id":"shell-3"}"#).unwrap().task_id,
            "shell-3"
        );
    }

    #[test]
    fn prepares_cards() {
        assert_eq!(
            prepare(SPAWN, r#"{"description":"Scan","prompt":"p"}"#).unwrap(),
            (ToolKind::Agent, "Scan".into())
        );
        assert_eq!(
            prepare(OUTPUT, r#"{"task_id":"shell-1","wait_ms":500}"#).unwrap(),
            (ToolKind::Task, "Wait for shell-1".into())
        );
        assert_eq!(
            prepare(STOP, r#"{"task_id":"shell-1"}"#).unwrap(),
            (ToolKind::Task, "Stop shell-1".into())
        );
        assert_eq!(
            prepare(WRITE, r#"{"task_id":"shell-2","chars":"1+1\n"}"#).unwrap(),
            (ToolKind::Input, "Type into shell-2: 1+1⏎".into())
        );
        assert_eq!(
            prepare(WRITE, r#"{"task_id":"shell-2"}"#).unwrap(),
            (ToolKind::Task, "Read shell-2".into())
        );
        assert!(prepare("exec_command", "{}").is_err());
    }
}
