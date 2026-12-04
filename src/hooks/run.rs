//! Running hooks: each one through the user's shell in the chat's folder,
//! with a JSON description of the event on stdin, stopped at its time
//! limit. A hook that fails to start, times out or exits with an unexpected
//! code is logged and otherwise ignored, so hooks never break a turn.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde_json::{Map, Value, json};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

use super::{Event, Hook};
use crate::tools::shell::ProcessGroup;

/// The exit code that blocks a tool call or a message, or (after a tool
/// ran) hands the model the hook's stderr.
pub const BLOCK_EXIT_CODE: i32 = 2;
/// The most text a hook adds to a tool result or a message, or gives as the
/// reason for blocking.
pub const NOTE_LIMIT: usize = 4 * 1024;
/// Output kept from each stream of a hook.
const OUTPUT_LIMIT: usize = 64 * 1024;
/// How long to wait, once a hook has exited, for the rest of its output: a
/// process it left running in the background may hold the pipes open.
const OUTPUT_GRACE: Duration = Duration::from_millis(500);

/// Where an event happens, for a hook's input.
#[derive(Clone, Debug, Default)]
pub struct HookContext {
    pub chat_id: String,
    /// The chat's folder: hooks run here, and see it as `cwd`.
    pub folder: PathBuf,
    /// The sub-agent's task id, for calls a sub-agent makes.
    pub agent: Option<String>,
}

/// How one hook ended.
#[derive(Debug, Default)]
pub struct HookRun {
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
    /// It could not be started at all.
    pub error: Option<String>,
}

/// What the PreToolUse hooks decided about a call.
#[derive(Clone, Debug, PartialEq)]
pub enum PreOutcome {
    Allow,
    /// A hook exited with code 2; the reason is what it printed.
    Block(String),
}

/// What the UserPromptSubmit hooks made of a message.
#[derive(Clone, Debug, PartialEq)]
pub enum PromptOutcome {
    /// Send it, with this added context for the model, if any.
    Continue(Option<String>),
    /// A hook exited with code 2; the reason is what it printed.
    Block(String),
}

impl HookRun {
    fn blocks(&self) -> bool {
        !self.timed_out && self.exit_code == Some(BLOCK_EXIT_CODE)
    }

    fn succeeded(&self) -> bool {
        !self.timed_out && self.exit_code == Some(0)
    }

    /// Why it blocked: its stderr, else its stdout.
    fn reason(&self) -> String {
        let text = match self.stderr.trim() {
            "" => self.stdout.trim(),
            stderr => stderr,
        };
        if text.is_empty() {
            "the hook gave no reason.".to_owned()
        } else {
            cap(text, NOTE_LIMIT)
        }
    }

    /// Logs a run that neither succeeded nor blocked. The hook is named by
    /// its place in hooks.json and its matcher, never its command or output,
    /// which may hold a token.
    fn warn_unless_ok(&self, event: Event, hook: &Hook) {
        if let Some(problem) = self.problem(hook) {
            crate::logging::warn!("{} {problem}", describe(event, hook));
        }
    }

    /// What went wrong, if the run neither succeeded nor blocked.
    fn problem(&self, hook: &Hook) -> Option<String> {
        Some(match (&self.error, self.timed_out, self.exit_code) {
            (Some(error), _, _) => error.clone(),
            (None, true, _) => format!("timed out after {:?}", hook.timeout),
            (None, false, Some(0 | BLOCK_EXIT_CODE)) => return None,
            (None, false, Some(code)) => format!("exited with code {code}"),
            (None, false, None) => "was stopped by a signal".to_owned(),
        })
    }
}

/// A hook as logs name it: its event, its place among the event's hooks in
/// hooks.json and, for tool events, its matcher.
fn describe(event: Event, hook: &Hook) -> String {
    let matcher = hook.matcher.describe();
    if event.is_tool_event() {
        let matcher = if matcher.is_empty() { "*" } else { &matcher };
        format!(
            "{} hook {} (matcher `{matcher}`)",
            event.name(),
            hook.number
        )
    } else {
        format!("{} hook {}", event.name(), hook.number)
    }
}

/// Runs the PreToolUse hooks for a call side by side. Any hook that exits
/// with code 2 blocks it; every other ending lets it go on.
pub async fn pre_tool_use(
    hooks: &[Hook],
    context: &HookContext,
    tool: &str,
    arguments: &str,
) -> PreOutcome {
    let input = tool_input(Event::PreToolUse, context, tool, arguments, None);
    let runs = run_all(Event::PreToolUse, hooks, &input, &context.folder).await;
    let reasons: Vec<String> = runs
        .iter()
        .filter(|run| run.blocks())
        .map(HookRun::reason)
        .collect();
    if reasons.is_empty() {
        PreOutcome::Allow
    } else {
        PreOutcome::Block(cap(&reasons.join("\n"), NOTE_LIMIT))
    }
}

/// Runs the PostToolUse hooks for a call that ran and returns the note for
/// the model, if any: what hooks that succeeded printed, and the stderr of
/// hooks that exited with code 2.
pub async fn post_tool_use(
    hooks: &[Hook],
    context: &HookContext,
    tool: &str,
    arguments: &str,
    result: &str,
) -> Option<String> {
    let input = tool_input(Event::PostToolUse, context, tool, arguments, Some(result));
    let runs = run_all(Event::PostToolUse, hooks, &input, &context.folder).await;
    let notes: Vec<&str> = runs
        .iter()
        .filter_map(|run| {
            if run.succeeded() {
                Some(run.stdout.trim())
            } else if run.blocks() {
                Some(run.stderr.trim())
            } else {
                None
            }
        })
        .filter(|note| !note.is_empty())
        .collect();
    (!notes.is_empty()).then(|| cap(&notes.join("\n"), NOTE_LIMIT))
}

/// Runs the UserPromptSubmit hooks for a message the user sent. Any hook
/// that exits with code 2 blocks it; what hooks that succeeded printed is
/// added for the model.
pub async fn user_prompt_submit(
    hooks: &[Hook],
    context: &HookContext,
    prompt: &str,
) -> PromptOutcome {
    let mut extra = Map::new();
    extra.insert("prompt".into(), json!(prompt));
    let input = event_input(Event::UserPromptSubmit, context, extra);
    let runs = run_all(Event::UserPromptSubmit, hooks, &input, &context.folder).await;
    let reasons: Vec<String> = runs
        .iter()
        .filter(|run| run.blocks())
        .map(HookRun::reason)
        .collect();
    if !reasons.is_empty() {
        return PromptOutcome::Block(cap(&reasons.join("\n"), NOTE_LIMIT));
    }
    let context: Vec<&str> = runs
        .iter()
        .filter(|run| run.succeeded())
        .map(|run| run.stdout.trim())
        .filter(|text| !text.is_empty())
        .collect();
    PromptOutcome::Continue((!context.is_empty()).then(|| cap(&context.join("\n"), NOTE_LIMIT)))
}

/// Runs the Stop hooks for a turn that ended (`reason` says how); what they
/// print is ignored.
pub async fn stop(hooks: &[Hook], context: &HookContext, reason: &str) {
    let mut extra = Map::new();
    extra.insert("stop_reason".into(), json!(reason));
    let input = event_input(Event::Stop, context, extra);
    run_all(Event::Stop, hooks, &input, &context.folder).await;
}

/// Runs `hooks` side by side with `input` on stdin, logging any that fail.
async fn run_all(event: Event, hooks: &[Hook], input: &str, dir: &Path) -> Vec<HookRun> {
    let runs =
        futures_util::future::join_all(hooks.iter().map(|hook| run_hook(hook, input, dir))).await;
    for (hook, run) in hooks.iter().zip(&runs) {
        run.warn_unless_ok(event, hook);
    }
    runs
}

/// The JSON a tool event's hooks get on stdin. `tool_input` is the call's
/// arguments as JSON, or as text when they aren't JSON (a freeform patch).
fn tool_input(
    event: Event,
    context: &HookContext,
    tool: &str,
    arguments: &str,
    result: Option<&str>,
) -> String {
    let arguments = serde_json::from_str::<Value>(arguments).unwrap_or_else(|_| json!(arguments));
    let mut extra = Map::new();
    extra.insert("tool_name".into(), json!(tool));
    extra.insert("tool_input".into(), arguments);
    if let Some(result) = result {
        extra.insert("tool_response".into(), json!(result));
    }
    event_input(event, context, extra)
}

/// The JSON for any event: its name, the chat, the folder, and `extra`.
fn event_input(event: Event, context: &HookContext, extra: Map<String, Value>) -> String {
    let mut input = Map::new();
    input.insert("hook_event_name".into(), json!(event.name()));
    input.insert("chat_id".into(), json!(context.chat_id));
    input.insert("cwd".into(), json!(context.folder.display().to_string()));
    if let Some(agent) = &context.agent {
        input.insert("agent_id".into(), json!(agent));
    }
    input.extend(extra);
    Value::Object(input).to_string()
}

/// Runs one hook in `dir` with `input` on stdin, stopping it (and what it
/// started) at its time limit.
pub async fn run_hook(hook: &Hook, input: &str, dir: &Path) -> HookRun {
    let mut command = shell_command(&hook.command).await;
    command
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    command.process_group(0);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(e) => {
            return HookRun {
                error: Some(format!("could not start in {}: {e}", dir.display())),
                ..HookRun::default()
            };
        }
    };
    let mut group = ProcessGroup::new(child.id());
    let stdin = child.stdin.take();
    let input = input.as_bytes().to_vec();
    let write = async move {
        if let Some(mut stdin) = stdin {
            // A hook that doesn't read its input closes the pipe early; that's fine.
            let _ = stdin.write_all(&input).await;
        }
    };
    // The output is read on its own, so the hook counts as done when it exits,
    // even if something it started keeps the pipes open: a hook that blocks
    // and leaves a process behind must still block.
    let stdout = Collector::start(child.stdout.take());
    let stderr = Collector::start(child.stderr.take());
    let work = async {
        let ((), status) = futures_util::future::join(write, child.wait()).await;
        status
    };
    match tokio::time::timeout(hook.timeout, work).await {
        Ok(Ok(status)) => {
            // It ended by itself: whatever it left running stays.
            group.disarm();
            HookRun {
                exit_code: status.code(),
                stdout: text(&stdout.finish().await),
                stderr: text(&stderr.finish().await),
                timed_out: false,
                error: None,
            }
        }
        Ok(Err(e)) => HookRun {
            error: Some(format!("failed to run: {e}")),
            ..HookRun::default()
        },
        // Dropping the child, the group and the collectors kills and stops them.
        Err(_) => HookRun {
            timed_out: true,
            ..HookRun::default()
        },
    }
}

/// Reads a hook's stdout or stderr in the background, keeping the first
/// `OUTPUT_LIMIT` bytes and draining the rest.
struct Collector {
    bytes: Arc<Mutex<Vec<u8>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Collector {
    fn start(reader: Option<impl AsyncRead + Unpin + Send + 'static>) -> Self {
        let bytes = Arc::new(Mutex::new(Vec::new()));
        let sink = bytes.clone();
        let task = tokio::spawn(async move {
            let Some(mut reader) = reader else {
                return;
            };
            let mut chunk = [0u8; 8192];
            while let Ok(read @ 1..) = reader.read(&mut chunk).await {
                let mut bytes = sink.lock().unwrap_or_else(PoisonError::into_inner);
                // One byte over the limit, so `text` notes the cut.
                let room = (OUTPUT_LIMIT + 1).saturating_sub(bytes.len());
                bytes.extend_from_slice(&chunk[..read.min(room)]);
            }
        });
        Self { bytes, task }
    }

    /// What was read, waiting at most `OUTPUT_GRACE` for the end.
    async fn finish(mut self) -> Vec<u8> {
        // On time or not, dropping `self` then stops the reader.
        let _ = tokio::time::timeout(OUTPUT_GRACE, &mut self.task).await;
        std::mem::take(&mut *self.bytes.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

impl Drop for Collector {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// The user's shell set up the way their terminal is: with the shell
/// snapshot (~/.zshrc and the like), waiting for it if it is still being
/// taken, else as a login shell.
#[cfg(unix)]
async fn shell_command(cmd: &str) -> Command {
    use crate::tools::shell_env;
    match shell_env::ensure().await {
        Some(snapshot) => {
            let mut command = Command::new(&snapshot.shell);
            command
                .arg("-c")
                .arg(snapshot.script(&[], &shell_env::eval_line(cmd)));
            command
        }
        None => {
            let mut command = Command::new(crate::tools::shell::user_shell());
            command.arg("-lc").arg(cmd);
            command
        }
    }
}

#[cfg(windows)]
async fn shell_command(cmd: &str) -> Command {
    let mut command = Command::new("cmd");
    command.arg("/C").arg(cmd);
    command
}

/// A stream's bytes as text, cut to `OUTPUT_LIMIT`.
fn text(bytes: &[u8]) -> String {
    cap(&String::from_utf8_lossy(bytes), OUTPUT_LIMIT)
}

/// `text` cut to at most `max` bytes on a character boundary, noting the cut.
fn cap(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n[… cut at {max} bytes]", &text[..end])
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::hooks::config::Matcher;

    #[test]
    fn describes_events_as_json() {
        let context = HookContext {
            chat_id: "c1".into(),
            folder: PathBuf::from("/p"),
            agent: None,
        };
        let input = tool_input(
            Event::PostToolUse,
            &context,
            "exec_command",
            r#"{"cmd":"ls"}"#,
            Some("Process exited with code 0"),
        );
        let value: Value = serde_json::from_str(&input).unwrap();
        assert_eq!(
            value,
            json!({
                "hook_event_name": "PostToolUse",
                "chat_id": "c1",
                "cwd": "/p",
                "tool_name": "exec_command",
                "tool_input": {"cmd": "ls"},
                "tool_response": "Process exited with code 0",
            })
        );
        // Freeform input stays text; sub-agents' calls name the agent.
        let context = HookContext {
            agent: Some("agent-1".into()),
            ..context
        };
        let input = tool_input(
            Event::PreToolUse,
            &context,
            "apply_patch",
            "*** Begin",
            None,
        );
        let value: Value = serde_json::from_str(&input).unwrap();
        assert_eq!(value["tool_input"], "*** Begin");
        assert_eq!(value["agent_id"], "agent-1");
        assert!(value.get("tool_response").is_none());
    }

    #[test]
    fn logs_name_hooks_without_their_command() {
        let hook = Hook {
            matcher: Matcher::new("exec_command|mcp__*"),
            command: "curl -H 'Authorization: Bearer sk-secret' example.com".into(),
            timeout: Duration::from_secs(1),
            number: 3,
        };
        assert_eq!(
            describe(Event::PreToolUse, &hook),
            "PreToolUse hook 3 (matcher `exec_command|mcp__*`)"
        );
        let every = Hook {
            matcher: Matcher::default(),
            ..hook.clone()
        };
        assert_eq!(
            describe(Event::PostToolUse, &every),
            "PostToolUse hook 3 (matcher `*`)"
        );
        assert_eq!(describe(Event::Stop, &hook), "Stop hook 3");
        let failed = HookRun {
            exit_code: Some(1),
            stderr: "token sk-secret rejected".into(),
            ..HookRun::default()
        };
        let problem = failed.problem(&hook).unwrap();
        assert_eq!(problem, "exited with code 1");
        let blocked = HookRun {
            exit_code: Some(BLOCK_EXIT_CODE),
            ..HookRun::default()
        };
        assert_eq!(blocked.problem(&hook), None);
    }

    #[test]
    fn caps_text_on_character_boundaries() {
        assert_eq!(cap("short", 10), "short");
        let cut = cap(&"é".repeat(10), 5);
        assert!(cut.starts_with("éé\n"), "{cut}");
    }

    #[cfg(unix)]
    mod unix {
        use super::*;

        fn hook(command: &str) -> Hook {
            Hook {
                matcher: Matcher::default(),
                command: command.into(),
                timeout: Duration::from_secs(10),
                number: 1,
            }
        }

        fn context() -> HookContext {
            HookContext {
                chat_id: "c1".into(),
                folder: std::env::temp_dir(),
                agent: None,
            }
        }

        #[tokio::test]
        async fn hooks_read_the_event_on_stdin() {
            let run = run_hook(
                &hook("cat; echo; echo oops >&2"),
                "{\"a\":1}",
                &context().folder,
            )
            .await;
            assert_eq!(run.exit_code, Some(0));
            assert_eq!(run.stdout, "{\"a\":1}\n");
            assert_eq!(run.stderr, "oops\n");
        }

        #[tokio::test]
        async fn exit_code_2_blocks_a_tool_call() {
            let blocker = hook("grep -q rm && { echo 'no deleting' >&2; exit 2; }; exit 0");
            let outcome = pre_tool_use(
                std::slice::from_ref(&blocker),
                &context(),
                "exec_command",
                r#"{"cmd":"rm -rf build"}"#,
            )
            .await;
            assert_eq!(outcome, PreOutcome::Block("no deleting".into()));
            let outcome =
                pre_tool_use(&[blocker], &context(), "exec_command", r#"{"cmd":"ls"}"#).await;
            assert_eq!(outcome, PreOutcome::Allow);

            // Other failures let the call go on.
            let failing = [hook("exit 1"), hook("exit 7"), hook("no-such-command-xyz")];
            let outcome = pre_tool_use(&failing, &context(), "exec_command", "{}").await;
            assert_eq!(outcome, PreOutcome::Allow);

            // Without stderr, stdout is the reason; without either, a note says so.
            let quiet = [hook("echo from stdout; exit 2"), hook("exit 2")];
            let PreOutcome::Block(reason) =
                pre_tool_use(&quiet, &context(), "exec_command", "{}").await
            else {
                panic!("expected a block");
            };
            assert_eq!(reason, "from stdout\nthe hook gave no reason.");
        }

        #[tokio::test]
        async fn post_hooks_add_notes() {
            let hooks = [
                hook("echo '  formatted 2 files  '"),
                hook("echo ignored; exit 1"),
                hook("true"),
                hook("echo 'lint failed' >&2; exit 2"),
            ];
            let note = post_tool_use(&hooks, &context(), "apply_patch", "{}", "Done").await;
            assert_eq!(note.as_deref(), Some("formatted 2 files\nlint failed"));
            let note =
                post_tool_use(&[hook("true")], &context(), "apply_patch", "{}", "Done").await;
            assert_eq!(note, None);
            // The result reaches the hook.
            let echo = hook("sed -n 's/.*\"tool_response\":\"\\([^\"]*\\)\".*/\\1/p'");
            let note = post_tool_use(&[echo], &context(), "x", "{}", "the result").await;
            assert_eq!(note.as_deref(), Some("the result"));
        }

        #[tokio::test]
        async fn prompt_hooks_add_context_or_block() {
            let context_hook = hook("echo 'Today is Tuesday.'");
            let outcome = user_prompt_submit(&[context_hook], &context(), "hi").await;
            assert_eq!(
                outcome,
                PromptOutcome::Continue(Some("Today is Tuesday.".into()))
            );
            let outcome = user_prompt_submit(&[hook("true")], &context(), "hi").await;
            assert_eq!(outcome, PromptOutcome::Continue(None));
            let blocker = hook("grep -q secret && { echo 'no secrets' >&2; exit 2; }; exit 0");
            let outcome = user_prompt_submit(&[blocker], &context(), "my secret is…").await;
            assert_eq!(outcome, PromptOutcome::Block("no secrets".into()));
        }

        #[tokio::test]
        async fn hooks_that_take_too_long_are_stopped() {
            let slow = Hook {
                timeout: Duration::from_millis(200),
                ..hook("sleep 5; exit 2")
            };
            let started = std::time::Instant::now();
            let run = run_hook(&slow, "{}", &context().folder).await;
            assert!(run.timed_out);
            assert!(started.elapsed() < Duration::from_secs(4));
            // A hook that times out doesn't block.
            let outcome = pre_tool_use(&[slow], &context(), "exec_command", "{}").await;
            assert_eq!(outcome, PreOutcome::Allow);
        }

        #[tokio::test]
        async fn a_hook_that_blocks_and_leaves_a_process_behind_still_blocks() {
            // The background `sleep` keeps stdout and stderr open after the
            // hook exits.
            let blocker = Hook {
                timeout: Duration::from_secs(5),
                ..hook("sleep 30 & echo 'not allowed' >&2; exit 2")
            };
            let started = std::time::Instant::now();
            let outcome = pre_tool_use(&[blocker], &context(), "exec_command", "{}").await;
            assert_eq!(outcome, PreOutcome::Block("not allowed".into()));
            assert!(started.elapsed() < Duration::from_secs(3));
        }

        #[tokio::test]
        async fn hooks_run_in_the_folder() {
            let dir = std::env::temp_dir().canonicalize().unwrap();
            let run = run_hook(&hook("pwd -P"), "{}", &dir).await;
            assert_eq!(run.stdout.trim(), dir.display().to_string());
            let missing = run_hook(&hook("true"), "{}", Path::new("/no/such/folder")).await;
            assert!(missing.error.is_some());
        }
    }
}
