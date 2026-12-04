//! Runs network work on a tokio runtime and reports back to the UI thread
//! through a channel, waking egui on every event.

mod effects;
mod foreground;
mod tool_events;
use tool_events::ToolEmitter;
pub use tool_events::ToolEvent;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use eframe::egui;
use tokio::task::JoinHandle;

use crate::auth::{Account, AuthStore};
use crate::chats::ChatId;
use crate::checkpoints::FileChange;
use crate::codex::{
    ApiError, ChatRequest, CodexClient, CompactRequest, HintRequest, ModelInfo, RateLimits,
    SideRequest, StreamEvent, TitleRequest,
};
use crate::hooks::run as hook_run;
use crate::hooks::{Event, HookConfig, HookContext, PromptOutcome};
use crate::mcp::{McpEvent, McpManager};
use crate::permissions::classifier;
use crate::tasks::agent::{self as subagent, AgentJob, Update};
use crate::tools::computer;
use crate::tools::files::{FileCall, FileOutput};
use crate::tools::patch;
use crate::tools::shell::{ShellCall, ShellOutput};
use crate::tools::terminal;
use crate::turn::{Operation, TurnId};

pub type TaskId = u64;

pub enum BackendEvent {
    Stream {
        id: TaskId,
        turn: TurnId,
        event: StreamEvent,
    },
    StreamFailed {
        id: TaskId,
        turn: TurnId,
        error: String,
    },
    StreamSignedOut {
        id: TaskId,
        turn: TurnId,
        reason: String,
    },
    Models(Result<Vec<ModelInfo>, String>),
    Title {
        chat_id: ChatId,
        result: Result<String, String>,
    },
    /// A guess at the user's next message; `request` is the id the app gave it.
    Hint {
        chat_id: ChatId,
        request: u64,
        result: Result<Option<String>, String>,
    },
    /// Foreground results must be checked against their owner before changing a reply.
    Tool {
        operation: Operation,
        event: ToolEvent,
    },
    LoginUrl {
        id: TaskId,
        url: String,
    },
    LoginFinished {
        id: TaskId,
        result: Result<Account, String>,
    },
    /// The session is no longer valid.
    SignedOut(String),
    /// A conversation summary for compaction is ready (or failed).
    Compacted {
        id: TaskId,
        result: Result<String, String>,
    },
    /// An MCP server started, changed or stopped, or a call to one finished.
    Mcp(McpEvent),
    /// More output from a background command, or a line of a sub-agent's log.
    TaskOutput {
        operation: Operation,
        task_id: String,
        chunk: String,
    },
    /// What a sub-agent is doing now.
    TaskActivity {
        operation: Operation,
        task_id: String,
        activity: String,
    },
    /// A sub-agent's patch changed files, for undo.
    TaskPatch {
        operation: Operation,
        call_id: String,
        changes: Vec<FileChange>,
    },
    /// A background command or sub-agent ended by itself.
    TaskFinished {
        operation: Operation,
        task_id: String,
        outcome: TaskOutcome,
    },
    /// The ChatGPT plan's usage limits, as the latest response reported them.
    Limits(RateLimits),
    /// The UserPromptSubmit hooks for a message finished.
    PromptHooks {
        id: TaskId,
        turn: TurnId,
        outcome: PromptOutcome,
    },
}

/// How a background task ended.
pub enum TaskOutcome {
    Shell(ShellOutput),
    /// A sub-agent's report, or why it failed.
    Agent(Result<String, String>),
}

#[derive(Clone)]
struct Emitter {
    tx: Sender<BackendEvent>,
    ctx: egui::Context,
}

impl Emitter {
    fn send(&self, event: BackendEvent) {
        let _ = self.tx.send(event);
        self.ctx.request_repaint();
    }
}

struct Task {
    id: TaskId,
    handle: JoinHandle<()>,
}

struct LoginTask {
    task: Task,
    cancel: Arc<AtomicBool>,
}

pub struct Backend {
    rt: tokio::runtime::Runtime,
    emitter: Emitter,
    rx: Receiver<BackendEvent>,
    auth: AuthStore,
    client: Arc<CodexClient>,
    next_id: TaskId,
    chat: Option<Task>,
    /// Commands and Auto-mode checks started for the current turn; aborting
    /// one kills its process.
    tools: Vec<JoinHandle<()>>,
    login: Option<LoginTask>,
    /// MCP servers, started at launch.
    mcp: McpManager,
    /// Background commands and sub-agents, by task id. They outlive turns;
    /// aborting one kills its processes.
    background: HashMap<String, JoinHandle<()>>,
    /// Where to send what is typed into each interactive command.
    inputs: HashMap<String, tokio::sync::mpsc::UnboundedSender<Vec<u8>>>,
    /// Includes blocking patches that outlive their aborted async wrapper.
    effects: effects::Effects,
}

impl Backend {
    pub fn new(ctx: egui::Context) -> Self {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("failed to start the tokio runtime");
        let http = reqwest::Client::builder()
            .user_agent(concat!("agent-rs/", env!("CARGO_PKG_VERSION")))
            .build()
            .expect("failed to build the HTTP client");
        let auth = AuthStore::load(http.clone());
        let (tx, rx) = channel();
        let emitter = Emitter { tx, ctx };
        let limits_emitter = emitter.clone();
        let client = Arc::new(
            CodexClient::new(http.clone(), auth.clone()).on_limits(Arc::new(move |limits| {
                limits_emitter.send(BackendEvent::Limits(limits))
            })),
        );
        // Before MCP servers start, so they and the first command needn't
        // wait long for the shell snapshot.
        warm_shell_snapshot(&rt, &emitter.ctx);
        let mcp_emitter = emitter.clone();
        let mut mcp = McpManager::new(
            rt.handle().clone(),
            Arc::new(move |event| mcp_emitter.send(BackendEvent::Mcp(event))),
            http,
        );
        mcp.reload();
        Self {
            rt,
            emitter,
            rx,
            auth,
            client,
            next_id: 1,
            chat: None,
            tools: Vec::new(),
            login: None,
            mcp,
            background: HashMap::new(),
            inputs: HashMap::new(),
            effects: Default::default(),
        }
    }

    pub fn account(&self) -> Option<Account> {
        self.auth.account()
    }

    pub fn poll(&self) -> Vec<BackendEvent> {
        self.rx.try_iter().collect()
    }

    pub fn has_pending_effects(&self) -> bool {
        self.effects.is_pending()
    }

    /// Shutdown only: stop producers, then wait for durable file-effect events.
    /// The caller must drain these into checkpoint storage before flushing it.
    pub fn shutdown_work(&mut self) -> Vec<BackendEvent> {
        let mut handles = std::mem::take(&mut self.tools);
        if let Some(task) = self.chat.take() {
            handles.push(task.handle);
        }
        handles.extend(self.background.drain().map(|(_, task)| task));
        self.inputs.clear();
        self.cancel_login();
        for task in &handles {
            task.abort();
        }
        self.rt.block_on(async {
            for task in handles {
                let _ = task.await;
            }
        });
        self.effects.wait();
        self.poll()
    }

    fn take_id(&mut self) -> TaskId {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    // ---- chat ----

    pub fn send_chat(&mut self, turn: TurnId, request: ChatRequest) {
        self.stop_chat();
        let id = self.take_id();
        let client = self.client.clone();
        let emit = self.emitter.clone();
        let handle = self.rt.spawn(async move {
            let sink = emit.clone();
            let owner = turn.clone();
            let result = client
                .stream_chat(request, move |event| {
                    sink.send(BackendEvent::Stream {
                        id,
                        turn: owner.clone(),
                        event,
                    })
                })
                .await;
            match result {
                Ok(()) => {}
                Err(ApiError::SignedOut(reason)) => {
                    emit.send(BackendEvent::StreamSignedOut { id, turn, reason })
                }
                Err(ApiError::Message(error)) => {
                    emit.send(BackendEvent::StreamFailed { id, turn, error })
                }
            }
        });
        self.chat = Some(Task { id, handle });
    }

    pub fn is_current_chat(&self, id: TaskId) -> bool {
        self.chat.as_ref().is_some_and(|t| t.id == id)
    }

    /// A reply is streaming (tool commands don't count).
    pub fn is_chatting(&self) -> bool {
        self.chat.is_some()
    }

    /// Marks the current chat as finished (it ended on its own).
    pub fn finish_chat(&mut self) {
        self.chat = None;
    }

    /// Cancels the streaming reply and any running commands.
    /// Returns whether a reply was streaming.
    pub fn stop_chat(&mut self) -> bool {
        foreground::cancel(&mut self.tools);
        match self.chat.take() {
            Some(task) => {
                task.handle.abort();
                true
            }
            None => false,
        }
    }

    // ---- tools ----

    /// Runs a shell command, reporting its output as it arrives and its result at the end.
    pub fn run_shell(&mut self, operation: Operation, call: ShellCall, default_dir: PathBuf) {
        let emit = ToolEmitter::new(self.emitter.clone(), operation);
        let handle = self.rt.spawn(async move {
            let output = call
                .run(&default_dir, |chunk| {
                    emit.send(ToolEvent::Output(chunk.to_owned()))
                })
                .await;
            emit.send(ToolEvent::ShellFinished(output));
        });
        self.tools.retain(|task| !task.is_finished());
        self.tools.push(handle);
    }

    /// Applies a patch with paths relative to `dir`. A started blocking worker
    /// reports its effects to the original owner even after cancellation.
    pub fn run_patch(&mut self, operation: Operation, patch_text: String, dir: PathBuf) {
        let emit = ToolEmitter::new(self.emitter.clone(), operation);
        let handle = foreground::patch(self.rt.handle(), emit, self.effects.track(), move || {
            patch::apply(&patch_text, &dir)
        });
        self.tools.retain(|task| !task.is_finished());
        self.tools.push(handle);
    }

    /// Runs a `computer` action and takes the screenshot after it; reports
    /// like a file tool.
    pub fn run_computer(&mut self, operation: Operation, action: computer::Action) {
        let emit = ToolEmitter::new(self.emitter.clone(), operation);
        let handle = self.rt.spawn(async move {
            let output = tokio::task::spawn_blocking(move || action.run())
                .await
                .unwrap_or_else(|e| FileOutput::error(format!("The tool failed: {e}")));
            emit.send(ToolEvent::FileFinished(output));
        });
        self.tools.retain(|task| !task.is_finished());
        self.tools.push(handle);
    }

    /// Runs a read-only file tool; relative paths start at `dir`.
    pub fn run_file_tool(&mut self, operation: Operation, call: FileCall, dir: PathBuf) {
        let emit = ToolEmitter::new(self.emitter.clone(), operation);
        let handle = self.rt.spawn(async move {
            let output = tokio::task::spawn_blocking(move || call.run(&dir))
                .await
                .unwrap_or_else(|e| FileOutput::error(format!("The tool failed: {e}")));
            emit.send(ToolEvent::FileFinished(output));
        });
        self.tools.retain(|task| !task.is_finished());
        self.tools.push(handle);
    }

    /// Calls an MCP tool; `ToolEvent::McpFinished` brings the result. Fails right
    /// away if the tool is gone or the arguments are malformed.
    pub fn run_mcp_tool(
        &mut self,
        operation: Operation,
        function: &str,
        arguments: &str,
    ) -> Result<(), String> {
        let emit = ToolEmitter::new(self.emitter.clone(), operation.clone());
        let handle = self
            .mcp
            .call(operation.call_id, function, arguments, move |event| {
                if let McpEvent::CallFinished { output, .. } = event {
                    emit.send(ToolEvent::McpFinished(output));
                }
            })?;
        self.tools.retain(|task| !task.is_finished());
        self.tools.push(handle);
        Ok(())
    }

    // ---- background tasks ----

    /// Starts a command that keeps running after the call returns, until it
    /// ends or `stop_task` kills it (and what it started).
    pub fn start_background_shell(
        &mut self,
        operation: Operation,
        task_id: String,
        call: ShellCall,
        dir: PathBuf,
    ) {
        let emit = self.emitter.clone();
        let id = task_id.clone();
        let handle = self.rt.spawn(async move {
            let output = call
                .run_in_background(&dir, |chunk| {
                    emit.send(BackendEvent::TaskOutput {
                        operation: operation.clone(),
                        task_id: id.clone(),
                        chunk: chunk.to_owned(),
                    })
                })
                .await;
            emit.send(BackendEvent::TaskFinished {
                operation,
                task_id: id,
                outcome: TaskOutcome::Shell(output),
            });
        });
        self.add_background(task_id, handle);
    }

    /// Starts a command in a terminal that takes input from
    /// `write_task_input`, running until it ends or `stop_task` kills it.
    pub fn start_interactive_shell(
        &mut self,
        operation: Operation,
        task_id: String,
        call: ShellCall,
        dir: PathBuf,
    ) {
        let emit = self.emitter.clone();
        let id = task_id.clone();
        let (input, input_rx) = tokio::sync::mpsc::unbounded_channel();
        let handle = self.rt.spawn(async move {
            let output = terminal::run(&call, &dir, input_rx, |chunk| {
                emit.send(BackendEvent::TaskOutput {
                    operation: operation.clone(),
                    task_id: id.clone(),
                    chunk: chunk.to_owned(),
                })
            })
            .await;
            emit.send(BackendEvent::TaskFinished {
                operation,
                task_id: id,
                outcome: TaskOutcome::Shell(output),
            });
        });
        self.add_background(task_id.clone(), handle);
        self.inputs.insert(task_id, input);
    }

    /// Types `bytes` into an interactive command. Fails if it isn't running.
    pub fn write_task_input(&mut self, task_id: &str, bytes: Vec<u8>) -> Result<(), String> {
        let running = self
            .background
            .get(task_id)
            .is_some_and(|task| !task.is_finished());
        match self.inputs.get(task_id) {
            Some(input) if running && input.send(bytes).is_ok() => Ok(()),
            Some(_) => Err(format!("Task `{task_id}` is no longer running.")),
            None => Err(format!(
                "Task `{task_id}` doesn't take input: only commands started with `tty` do."
            )),
        }
    }

    /// Starts a sub-agent; `TaskFinished` brings its report.
    pub fn start_agent(&mut self, operation: Operation, task_id: String, job: AgentJob) {
        let client = self.client.clone();
        let emit = self.emitter.clone();
        let id = task_id.clone();
        let lease = self.effects.track();
        let handle = self.rt.spawn(async move {
            let updates = emit.clone();
            let update_id = id.clone();
            let owner = operation.clone();
            let result = subagent::run(&client, job, move |update| {
                // A blocking patch keeps a clone of this callback after abort.
                let _lease = &lease;
                match update {
                    Update::Activity(activity) => updates.send(BackendEvent::TaskActivity {
                        operation: owner.clone(),
                        task_id: update_id.clone(),
                        activity,
                    }),
                    Update::Log(line) => updates.send(BackendEvent::TaskOutput {
                        operation: owner.clone(),
                        task_id: update_id.clone(),
                        chunk: format!("{}\n", line.trim_end()),
                    }),
                    Update::Patch { call_id, changes } => updates.send(BackendEvent::TaskPatch {
                        operation: owner.clone(),
                        call_id,
                        changes,
                    }),
                }
            })
            .await;
            emit.send(BackendEvent::TaskFinished {
                operation,
                task_id: id,
                outcome: TaskOutcome::Agent(result),
            });
        });
        self.add_background(task_id, handle);
    }

    fn add_background(&mut self, task_id: String, handle: JoinHandle<()>) {
        self.background.retain(|_, task| !task.is_finished());
        let background = &self.background;
        self.inputs.retain(|id, _| background.contains_key(id));
        self.background.insert(task_id, handle);
    }

    /// Stops a background task, killing its processes. No `TaskFinished`
    /// follows. Returns whether it was still running.
    pub fn stop_task(&mut self, task_id: &str) -> bool {
        self.inputs.remove(task_id);
        match self.background.remove(task_id) {
            Some(task) => {
                let running = !task.is_finished();
                task.abort();
                running
            }
            None => false,
        }
    }

    /// Sends `ToolEvent::WaitElapsed` after `after`, unless the turn stops first.
    pub fn wake_after(&mut self, operation: Operation, after: Duration) {
        let emit = ToolEmitter::new(self.emitter.clone(), operation);
        let handle = self.rt.spawn(async move {
            tokio::time::sleep(after).await;
            emit.send(ToolEvent::WaitElapsed);
        });
        self.tools.retain(|task| !task.is_finished());
        self.tools.push(handle);
    }

    pub fn mcp(&self) -> &McpManager {
        &self.mcp
    }

    pub fn mcp_mut(&mut self) -> &mut McpManager {
        &mut self.mcp
    }

    /// Asks the classifier whether a waiting tool call can run without asking,
    /// giving up after `classifier::TIMEOUT`. Stopping the turn cancels it.
    /// Returns the id its `Reviewed` event carries.
    pub fn review_call(&mut self, operation: Operation, request: SideRequest) -> TaskId {
        let id = self.take_id();
        let client = self.client.clone();
        let emit = ToolEmitter::new(self.emitter.clone(), operation);
        let handle = self.rt.spawn(async move {
            let result =
                match tokio::time::timeout(classifier::TIMEOUT, client.complete(request)).await {
                    Ok(Ok(text)) => classifier::parse_decision(&text),
                    Ok(Err(ApiError::SignedOut(e) | ApiError::Message(e))) => Err(e),
                    Err(_) => Err("It took too long.".into()),
                };
            emit.send(ToolEvent::Reviewed { id, result });
        });
        self.tools.retain(|task| !task.is_finished());
        self.tools.push(handle);
        id
    }

    // ---- hooks ----

    /// Runs the PreToolUse hooks that match a call; `ToolEvent::PreHooks` brings
    /// what they decided. Stopping the turn stops them.
    pub fn run_pre_tool_hooks(
        &mut self,
        operation: Operation,
        hooks: &HookConfig,
        context: HookContext,
        tool: String,
        arguments: String,
    ) {
        let hooks = hooks.matching(Event::PreToolUse, &tool);
        let emit = ToolEmitter::new(self.emitter.clone(), operation);
        let handle = self.rt.spawn(async move {
            let outcome = hook_run::pre_tool_use(&hooks, &context, &tool, &arguments).await;
            emit.send(ToolEvent::PreHooks(outcome));
        });
        self.tools.retain(|task| !task.is_finished());
        self.tools.push(handle);
    }

    /// Runs the PostToolUse hooks that match a call that ran with `result`;
    /// `ToolEvent::PostHooks` brings their note. Stopping the turn stops them.
    pub fn run_post_tool_hooks(
        &mut self,
        operation: Operation,
        hooks: &HookConfig,
        context: HookContext,
        call: (String, String),
        result: String,
    ) {
        let (tool, arguments) = call;
        let hooks = hooks.matching(Event::PostToolUse, &tool);
        let emit = ToolEmitter::new(self.emitter.clone(), operation);
        let handle = self.rt.spawn(async move {
            let note = hook_run::post_tool_use(&hooks, &context, &tool, &arguments, &result).await;
            emit.send(ToolEvent::PostHooks(note));
        });
        self.tools.retain(|task| !task.is_finished());
        self.tools.push(handle);
    }

    /// Runs the UserPromptSubmit hooks for a message sent in `chat_id`.
    /// Returns the id its `PromptHooks` event carries. Stopping the turn
    /// stops them.
    pub fn run_prompt_hooks(
        &mut self,
        turn: TurnId,
        hooks: &HookConfig,
        context: HookContext,
        prompt: String,
    ) -> TaskId {
        let id = self.take_id();
        let hooks = hooks.for_event(Event::UserPromptSubmit).to_vec();
        let emit = self.emitter.clone();
        let handle = self.rt.spawn(async move {
            let outcome = hook_run::user_prompt_submit(&hooks, &context, &prompt).await;
            emit.send(BackendEvent::PromptHooks { id, turn, outcome });
        });
        self.tools.retain(|task| !task.is_finished());
        self.tools.push(handle);
        id
    }

    /// Runs the Stop hooks for a turn that ended; nothing waits for them.
    pub fn run_stop_hooks(&self, hooks: &HookConfig, context: HookContext, reason: &str) {
        let hooks = hooks.for_event(Event::Stop).to_vec();
        let reason = reason.to_owned();
        self.rt
            .spawn(async move { hook_run::stop(&hooks, &context, &reason).await });
    }

    // ---- models ----

    pub fn fetch_models(&self) {
        let client = self.client.clone();
        let emit = self.emitter.clone();
        self.rt.spawn(async move {
            match client.list_models().await {
                Ok(models) => emit.send(BackendEvent::Models(Ok(models))),
                Err(ApiError::SignedOut(reason)) => emit.send(BackendEvent::SignedOut(reason)),
                Err(ApiError::Message(e)) => emit.send(BackendEvent::Models(Err(e))),
            }
        });
    }

    /// Generates a title in the background; independent of the streaming chat.
    pub fn generate_title(&self, chat_id: ChatId, request: TitleRequest) {
        let client = self.client.clone();
        let emit = self.emitter.clone();
        self.rt.spawn(async move {
            let result = client.generate_title(request).await.map_err(|e| match e {
                ApiError::SignedOut(msg) | ApiError::Message(msg) => msg,
            });
            emit.send(BackendEvent::Title { chat_id, result });
        });
    }

    /// Guesses the user's next message in the background; independent of the streaming chat.
    pub fn generate_hint(&self, chat_id: ChatId, request_id: u64, request: HintRequest) {
        let client = self.client.clone();
        let emit = self.emitter.clone();
        self.rt.spawn(async move {
            let result = client.generate_hint(request).await.map_err(|e| match e {
                ApiError::SignedOut(msg) | ApiError::Message(msg) => msg,
            });
            emit.send(BackendEvent::Hint {
                chat_id,
                request: request_id,
                result,
            });
        });
    }

    /// Summarizes a conversation in the background; independent of the
    /// streaming chat. Returns the id its `Compacted` event carries.
    pub fn summarize_conversation(&mut self, request: CompactRequest) -> TaskId {
        let id = self.take_id();
        let client = self.client.clone();
        let emit = self.emitter.clone();
        self.rt.spawn(async move {
            let result = client
                .summarize_conversation(request)
                .await
                .map_err(|e| match e {
                    ApiError::SignedOut(msg) | ApiError::Message(msg) => msg,
                });
            emit.send(BackendEvent::Compacted { id, result });
        });
        id
    }

    // ---- auth ----

    pub fn start_login(&mut self) {
        self.cancel_login();
        let id = self.take_id();
        let cancel = Arc::new(AtomicBool::new(false));
        let auth = self.auth.clone();
        let emit = self.emitter.clone();
        let flag = cancel.clone();
        let handle = self.rt.spawn(async move {
            let url_emit = emit.clone();
            let result = auth
                .login(flag, move |url| {
                    let _ = webbrowser::open(url);
                    url_emit.send(BackendEvent::LoginUrl {
                        id,
                        url: url.to_owned(),
                    });
                })
                .await;
            emit.send(BackendEvent::LoginFinished { id, result });
        });
        self.login = Some(LoginTask {
            task: Task { id, handle },
            cancel,
        });
    }

    pub fn is_current_login(&self, id: TaskId) -> bool {
        self.login.as_ref().is_some_and(|l| l.task.id == id)
    }

    pub fn finish_login(&mut self) {
        self.login = None;
    }

    pub fn cancel_login(&mut self) {
        if let Some(login) = self.login.take() {
            // The flag stops the blocking callback wait, which frees the port.
            login.cancel.store(true, Ordering::Relaxed);
            login.task.handle.abort();
        }
    }

    pub fn sign_out(&mut self) {
        self.stop_chat();
        self.cancel_login();
        self.rt.block_on(self.auth.sign_out());
    }

    pub fn open_url(&self, url: &str) {
        let _ = webbrowser::open(url);
    }

    // ---- shell snapshot ----

    /// Takes the shell snapshot in the background if it's on and not taken yet.
    pub fn warm_shell_snapshot(&self) {
        warm_shell_snapshot(&self.rt, &self.emitter.ctx);
    }

    /// Takes the shell snapshot again, after the user changed their startup files.
    pub fn refresh_shell_snapshot(&self) {
        crate::tools::shell_env::refresh();
        self.warm_shell_snapshot();
    }
}

/// Takes the shell snapshot on `rt`, then repaints so Settings and the info
/// panel show how it went.
fn warm_shell_snapshot(rt: &tokio::runtime::Runtime, ctx: &egui::Context) {
    let ctx = ctx.clone();
    rt.spawn(async move {
        crate::tools::shell_env::warm().await;
        ctx.request_repaint();
    });
}

impl Drop for Backend {
    /// Ends remote MCP sessions (briefly) before the runtime goes away.
    fn drop(&mut self) {
        // Dropping their futures kills background commands' process groups.
        for (_, task) in self.background.drain() {
            task.abort();
        }
        let ends = self.mcp.shutdown();
        if !ends.is_empty() {
            self.rt.block_on(async {
                let _ = tokio::time::timeout(
                    McpManager::SHUTDOWN_TIMEOUT,
                    futures_util::future::join_all(ends),
                )
                .await;
            });
        }
        crate::tools::shell_env::discard();
    }
}
