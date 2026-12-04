//! Background tasks in the agent loop: starting background and interactive
//! commands and sub-agents, the `task_output`, `write_stdin` and `stop_task`
//! tools, and telling the model when a task ends. A task that ends while its chat is idle starts a turn
//! there with a `<task-notification>` message, so the model can react; news
//! for a busy chat waits for its turn to end, or goes before the user's next
//! message.

use std::path::Path;

use crate::app::AgentApp;
use crate::backend::TaskOutcome;
use crate::tasks::agent::AgentJob;
use crate::tasks::{TaskKind, TaskStatus};
use std::time::Duration;

use serde_json::json;

use crate::tools::shell::{self, ShellCall};
use crate::tools::tasks::{self as task_tools, OutputCall, SpawnCall, StopCall, WriteCall};
use crate::tools::terminal;
use crate::turn::Operation;

/// Turns in a row a chat can start by itself for task news before the user
/// says something; keeps tasks that end at once from looping without end.
const MAX_WAKES: u32 = 10;

/// A call waiting for a task to end or for time to pass: `task_output`
/// with `wait_ms`, or a call that started or typed into an interactive
/// command, waiting for what it prints.
pub(in crate::app) struct TaskWait {
    call_id: String,
    chat_id: String,
    task_id: String,
    /// Goes before the task's report in the answer.
    preface: Option<String>,
}

impl AgentApp {
    /// Starts a waiting `exec_command` call in the background; the call ends
    /// at once with the task's id.
    pub(super) fn start_background_shell(
        &mut self,
        call_id: &str,
        call: ShellCall,
        workdir: &Path,
    ) {
        let Some(chat_id) = self.streaming.clone() else {
            return;
        };
        let Some(operation) = self.turn.operation(call_id) else {
            return;
        };
        let dir = call.resolve_workdir(workdir);
        let id = self.tasks.start(
            &chat_id,
            TaskKind::Shell,
            call.cmd.clone(),
            dir.display().to_string(),
            None,
        );
        self.backend
            .start_background_shell(operation, id.clone(), call, workdir.to_owned());
        let result = format!(
            "The command is running in the background as task `{id}`. Read its output with \
`{}` and stop it with `{}`; a <task-notification> message tells you when it exits.",
            task_tools::OUTPUT,
            task_tools::STOP
        );
        self.finish_task_call(
            call_id,
            Some(id.clone()),
            true,
            result,
            format!("Running in the background as {id}."),
        );
    }

    /// Starts a waiting `exec_command` call with `tty` in a terminal, as a
    /// background task; the call returns what it prints in its first moments.
    pub(super) fn start_interactive_shell(
        &mut self,
        call_id: &str,
        call: ShellCall,
        workdir: &Path,
    ) {
        let Some(chat_id) = self.streaming.clone() else {
            return;
        };
        let Some(operation) = self.turn.operation(call_id) else {
            return;
        };
        let dir = call.resolve_workdir(workdir);
        let wait = call.yield_time();
        let id = self.tasks.start(
            &chat_id,
            TaskKind::Shell,
            call.cmd.clone(),
            dir.display().to_string(),
            None,
        );
        if let Some(task) = self.tasks.get_mut(&id) {
            task.interactive = true;
        }
        self.backend
            .start_interactive_shell(operation, id.clone(), call, workdir.to_owned());
        let preface = format!(
            "The command is running in a terminal as task `{id}`. Type into it with `{}`, \
which returns what it prints next; read it with `{}` and stop it with `{}`. A \
<task-notification> message tells you when it exits.",
            task_tools::WRITE,
            task_tools::OUTPUT,
            task_tools::STOP
        );
        self.wait_for_task(call_id, chat_id, id, wait, Some(preface));
    }

    /// Answers `call_id` with the task's report after `wait`, or as soon as
    /// the task ends.
    fn wait_for_task(
        &mut self,
        call_id: &str,
        chat_id: String,
        task_id: String,
        wait: Duration,
        preface: Option<String>,
    ) {
        self.update_tool(call_id, |run| run.task = Some(task_id.clone()));
        let running = self
            .tasks
            .in_chat(&chat_id, &task_id)
            .is_some_and(|task| task.is_running());
        if !running || wait.is_zero() {
            return self.answer_task_output(call_id, &chat_id, &task_id, preface.as_deref());
        }
        self.task_waits.push(TaskWait {
            call_id: call_id.to_owned(),
            chat_id,
            task_id,
            preface,
        });
        if let Some(operation) = self.turn.operation(call_id) {
            self.backend.wake_after(operation, wait);
        }
    }

    /// Runs a `write_stdin` call: types into the interactive command, then
    /// waits for what it prints.
    fn write_task_input(&mut self, call_id: &str, chat_id: String, arguments: &str) {
        let call = match WriteCall::parse(arguments) {
            Ok(call) => call,
            Err(error) => return self.finish_task_call(call_id, None, false, error.clone(), error),
        };
        let error = match self.tasks.in_chat(&chat_id, &call.task_id) {
            None => Some(format!("There is no task `{}` in this chat.", call.task_id)),
            Some(task) if !task.interactive => Some(format!(
                "Task `{}` doesn't take input: only commands started with `tty: true` do.",
                call.task_id
            )),
            // Typing into a command that ended just reports how it ended.
            Some(task) if !task.is_running() => None,
            Some(_) if call.chars.is_empty() => None,
            Some(_) => self
                .backend
                .write_task_input(&call.task_id, terminal::encode_input(&call.chars))
                .err(),
        };
        if let Some(error) = error {
            return self.finish_task_call(call_id, None, false, error.clone(), error);
        }
        self.wait_for_task(call_id, chat_id, call.task_id.clone(), call.wait(), None);
    }

    /// The user typed into an interactive command from the task list.
    pub(in crate::app) fn send_task_input_by_user(&mut self, task_id: &str, text: &str) {
        if self.tasks.get(task_id).is_some_and(|t| t.takes_input()) {
            let _ = self
                .backend
                .write_task_input(task_id, terminal::encode_input(text));
        }
    }

    /// A waiting `write_stdin` call as the classifier sees it: the keys and
    /// the command they go to.
    pub(super) fn input_for_review(&self, chat_id: &str, arguments: &str) -> String {
        let Ok(call) = WriteCall::parse(arguments) else {
            return arguments.to_owned();
        };
        let command = self
            .tasks
            .in_chat(chat_id, &call.task_id)
            .map(|task| (task.title.clone(), task.detail.clone()));
        let (command, folder) = command.unwrap_or_default();
        json!({
            "task_id": call.task_id,
            "typed_into_interactive_command": command,
            "command_folder": folder,
            "chars": call.chars,
        })
        .to_string()
    }

    /// Lets the model type into the task a waiting `write_stdin` call names
    /// without asking, while it runs.
    pub(super) fn allow_input(&mut self, chat_id: &str, arguments: &str) {
        if let Ok(call) = WriteCall::parse(arguments)
            && self.tasks.in_chat(chat_id, &call.task_id).is_some()
            && let Some(task) = self.tasks.get_mut(&call.task_id)
        {
            task.input_allowed = true;
        }
    }

    /// Whether the user lets the model type into the task a `write_stdin`
    /// call names without asking.
    pub(super) fn input_allowed(&self, chat_id: &str, arguments: &str) -> bool {
        WriteCall::parse(arguments).is_ok_and(|call| {
            self.tasks
                .in_chat(chat_id, &call.task_id)
                .is_some_and(|task| task.input_allowed)
        })
    }

    /// Starts a sub-agent for a `spawn_agent` call. In the background the call
    /// ends at once; otherwise it waits for the report.
    pub(super) fn spawn_agent(&mut self, call_id: &str, arguments: &str, workdir: &Path) {
        let Some(operation) = self.turn.operation(call_id) else {
            return;
        };
        let call = match SpawnCall::parse(arguments) {
            Ok(call) => call,
            Err(error) => return self.finish_task_call(call_id, None, false, error.clone(), error),
        };
        let (Some(chat_id), Some(current)) = (self.streaming.clone(), self.current_model()) else {
            return;
        };
        let models = self.models.list();
        let effort = self.settings.effort.as_deref();
        let (model, effort) = match task_tools::pick_model(&call, models, current, effort) {
            Ok((model, effort)) => (model.clone(), effort),
            Err(error) => return self.finish_task_call(call_id, None, false, error.clone(), error),
        };
        let chat = self.chats.get(&chat_id);
        let mut job = AgentJob {
            model: model.slug.clone(),
            effort: effort.clone(),
            freeform_apply_patch: model.freeform_apply_patch,
            parallel_tool_calls: model.parallel_tool_calls,
            description: call.description.clone(),
            prompt: call.prompt.clone(),
            workdir: workdir.to_owned(),
            environment: agent_environment(workdir) + &self.project_docs_section(workdir),
            mode: self.shared_mode.clone(),
            allowed: chat
                .map(|chat| chat.allowed_commands.clone())
                .unwrap_or_default(),
            saved: self.saved_rules.clone(),
            allowed_tools: chat
                .map(|chat| chat.allowed_tools.clone())
                .unwrap_or_default(),
            mcp: self.backend.mcp().share(),
            skills: self.enabled_skills().into_iter().cloned().collect(),
            max_rounds: call.rounds(),
            classifier: self.classifier_model().cloned(),
            user_messages: self.recent_user_messages(&chat_id),
            hooks: self.hooks.config.clone(),
            hook_context: crate::hooks::HookContext {
                chat_id: chat_id.clone(),
                folder: workdir.to_owned(),
                agent: None,
            },
        };
        let waiting = (!call.run_in_background).then(|| call_id.to_owned());
        let id = self.tasks.start(
            &chat_id,
            TaskKind::Agent,
            call.description,
            call.prompt,
            waiting,
        );
        if let Some(task) = self.tasks.get_mut(&id) {
            task.spawned_by = Some(call_id.to_owned());
            task.model = Some(match effort {
                Some(effort) => format!("{} · {effort}", model.display_name),
                None => model.display_name.clone(),
            });
        }
        job.hook_context.agent = Some(id.clone());
        self.backend.start_agent(operation, id.clone(), job);
        if call.run_in_background {
            let result = format!(
                "The sub-agent is working in the background as task `{id}`. Keep going; a \
<task-notification> message brings its report when it finishes. Check on it with `{}`.",
                task_tools::OUTPUT
            );
            let output = format!("Working in the background as {id}.");
            self.finish_task_call(call_id, Some(id), true, result, output);
        } else {
            self.update_tool(call_id, |run| run.task = Some(id));
        }
    }

    /// Runs `task_output`, `write_stdin` or `stop_task`.
    pub(super) fn run_task_tool(&mut self, call_id: &str, name: &str, arguments: &str) {
        let Some(chat_id) = self.streaming.clone() else {
            return;
        };
        if name == task_tools::WRITE {
            return self.write_task_input(call_id, chat_id, arguments);
        }
        if name == task_tools::STOP {
            let (ok, result) = match StopCall::parse(arguments) {
                Ok(call) => self.stop_task_for_model(&chat_id, &call.task_id),
                Err(error) => (false, error),
            };
            return self.finish_task_call(call_id, None, ok, result.clone(), result);
        }
        let call = match OutputCall::parse(arguments) {
            Ok(call) => call,
            Err(error) => return self.finish_task_call(call_id, None, false, error.clone(), error),
        };
        let wait = call.wait().unwrap_or_default();
        self.wait_for_task(call_id, chat_id, call.task_id, wait, None);
    }

    /// Stops a task the model asked to stop. Returns whether it was found,
    /// and what to tell the model.
    fn stop_task_for_model(&mut self, chat_id: &str, task_id: &str) -> (bool, String) {
        let Some(task) = self.tasks.in_chat(chat_id, task_id) else {
            return (false, format!("There is no task `{task_id}` in this chat."));
        };
        if !task.is_running() {
            let text = format!("Task `{task_id}` already {}.", task.status_text());
            return (true, text);
        }
        self.end_task(task_id, TaskStatus::Stopped { by_model: true });
        (true, format!("Stopped task `{task_id}`."))
    }

    /// Stops a running task with `status`, answering whatever waits on it.
    fn end_task(&mut self, task_id: &str, status: TaskStatus) {
        self.backend.stop_task(task_id);
        let by_user = status == TaskStatus::Stopped { by_model: false };
        if !self.tasks.finish(task_id, status, None) {
            return;
        }
        if let Some(call_id) = self.tasks.get(task_id).and_then(|t| t.call_id.clone()) {
            let result = if by_user {
                "The user stopped the sub-agent before it finished."
            } else {
                "The sub-agent was stopped before it finished."
            }
            .to_owned();
            self.finish_task_call(&call_id, None, false, result.clone(), result);
        }
        self.answer_task_waits(task_id);
    }

    /// The user stopped a task from the task list.
    pub(in crate::app) fn stop_task_by_user(&mut self, task_id: &str) {
        if self.tasks.get(task_id).is_some_and(|t| t.is_running()) {
            self.end_task(task_id, TaskStatus::Stopped { by_model: false });
        }
    }

    /// Stops every running task of a chat, as when it is deleted.
    pub(in crate::app) fn stop_chat_tasks(&mut self, chat_id: &str) {
        let running: Vec<String> = self
            .tasks
            .for_chat(chat_id)
            .filter(|t| t.is_running())
            .map(|t| t.id.clone())
            .collect();
        for id in running {
            self.end_task(&id, TaskStatus::Stopped { by_model: false });
        }
    }

    /// When a turn ends: sub-agents it was waiting for stop, and so do its
    /// waits. Background tasks keep running.
    pub(super) fn end_turn_tasks(&mut self, chat_id: &str) {
        self.task_waits.retain(|wait| wait.chat_id != chat_id);
        let waited_for: Vec<String> = self
            .tasks
            .for_chat(chat_id)
            .filter(|t| t.is_running() && t.call_id.is_some())
            .map(|t| t.id.clone())
            .collect();
        for id in waited_for {
            self.backend.stop_task(&id);
            self.tasks
                .finish(&id, TaskStatus::Stopped { by_model: true }, None);
        }
    }

    pub(in crate::app) fn on_task_output(
        &mut self,
        operation: &Operation,
        task_id: &str,
        chunk: &str,
    ) {
        self.tasks.push_output(task_id, chunk);
        if !self.turn.owns(&operation.turn) {
            return;
        }
        // A sub-agent the turn waits for shows its log on the call's card.
        if let Some(call_id) = self
            .tasks
            .get(task_id)
            .filter(|t| t.is_running())
            .and_then(|t| t.call_id.clone())
        {
            self.update_tool(&call_id, |run| {
                if run.state == crate::conversation::ToolState::Running {
                    shell::append_live_output(&mut run.output, chunk);
                }
            });
        }
    }

    pub(in crate::app) fn on_task_activity(
        &mut self,
        operation: &Operation,
        task_id: &str,
        activity: String,
    ) {
        if let Some(task) = self
            .tasks
            .get_mut(task_id)
            .filter(|t| t.is_running() && t.chat_id == operation.turn.chat_id)
        {
            task.activity = Some(activity);
        }
    }

    pub(in crate::app) fn on_task_finished(
        &mut self,
        operation: &Operation,
        task_id: &str,
        outcome: TaskOutcome,
    ) {
        let (status, report) = match outcome {
            TaskOutcome::Shell(output) => match output.error {
                Some(error) => (TaskStatus::Failed(error), None),
                None => (TaskStatus::Exited(output.exit_code), None),
            },
            TaskOutcome::Agent(Ok(report)) => (TaskStatus::Done, Some(report)),
            TaskOutcome::Agent(Err(error)) => (TaskStatus::Failed(error), None),
        };
        let failure = match &status {
            TaskStatus::Failed(error) => Some(format!("The sub-agent failed: {error}")),
            _ => None,
        };
        if !self.tasks.finish(task_id, status, report.clone()) {
            return; // Stopped already.
        }
        if self.turn.owns(&operation.turn)
            && let Some(call_id) = self.tasks.get(task_id).and_then(|t| t.call_id.clone())
        {
            let ok = failure.is_none();
            let text = report.or(failure).unwrap_or_default();
            self.finish_task_call(&call_id, None, ok, text.clone(), text);
        }
        self.answer_task_waits(task_id);
        self.deliver_task_news();
    }

    /// A `task_output` call waited as long as it asked to.
    pub(in crate::app) fn on_task_wait_elapsed(&mut self, call_id: &str) {
        let Some(index) = self.task_waits.iter().position(|w| w.call_id == call_id) else {
            return;
        };
        let wait = self.task_waits.remove(index);
        self.answer_wait(&wait);
    }

    /// Answers the `task_output` calls waiting for `task_id`, which ended.
    fn answer_task_waits(&mut self, task_id: &str) {
        let (done, waiting) = std::mem::take(&mut self.task_waits)
            .into_iter()
            .partition(|wait| wait.task_id == task_id);
        self.task_waits = waiting;
        let done: Vec<TaskWait> = done;
        for wait in done {
            self.answer_wait(&wait);
        }
    }

    fn answer_wait(&mut self, wait: &TaskWait) {
        let preface = wait.preface.as_deref();
        self.answer_task_output(&wait.call_id, &wait.chat_id, &wait.task_id, preface);
    }

    fn answer_task_output(
        &mut self,
        call_id: &str,
        chat_id: &str,
        task_id: &str,
        preface: Option<&str>,
    ) {
        if self.streaming.as_deref() != Some(chat_id) {
            return;
        }
        let found = self.tasks.in_chat(chat_id, task_id).is_some();
        let mut report = self.tasks.report(chat_id, task_id);
        if let Some(preface) = preface {
            report = format!("{preface}\n\n{report}");
        }
        let task = found.then(|| task_id.to_owned());
        self.finish_task_call(call_id, task, found, report.clone(), report);
    }

    /// Ends a running task-related call with `result` for the model and
    /// `output` for its card, then moves the turn on.
    fn finish_task_call(
        &mut self,
        call_id: &str,
        task: Option<String>,
        ok: bool,
        result: String,
        output: String,
    ) {
        self.finish_tool(call_id, |run| {
            run.exit_code = Some(if ok { 0 } else { 1 });
            run.result = Some(result);
            run.output = output;
            if task.is_some() {
                run.task = task;
            }
        });
    }

    /// Puts news of ended background tasks before a message about to be sent
    /// in `chat_id`.
    pub(super) fn add_task_news(&mut self, chat_id: &str) {
        self.wakes.remove(chat_id);
        if let Some(news) = self.tasks.take_news(chat_id)
            && let Some(chat) = self.chats.get_mut(chat_id)
        {
            chat.conversation.push_notice(news);
        }
    }

    /// While no turn runs, starts one in a chat that has news of a task that
    /// ended, so the model can act on it.
    pub(super) fn deliver_task_news(&mut self) {
        if self.streaming.is_some()
            || self.current_model().is_none()
            || self.checkpoints.is_applying()
        {
            return;
        }
        for chat_id in self.tasks.chats_to_wake() {
            let wakes = self.wakes.get(&chat_id).copied().unwrap_or(0);
            if self.chats.get(&chat_id).is_none()
                || self.chats.is_deleting(&chat_id)
                || wakes >= MAX_WAKES
            {
                continue;
            }
            let Some(news) = self.tasks.take_news(&chat_id) else {
                continue;
            };
            self.wakes.insert(chat_id.clone(), wakes + 1);
            self.start_notice_turn(&chat_id, news);
            return;
        }
    }

    /// Starts a turn in `chat_id` with `news` as its message, without
    /// switching to that chat.
    fn start_notice_turn(&mut self, chat_id: &str, news: String) {
        let Some(chat) = self.chats.get_mut(chat_id) else {
            return;
        };
        chat.conversation.push_notice(news);
        chat.conversation.start_reply();
        self.chats.touch(chat_id);
        self.persist(chat_id);
        if self.current.as_deref() == Some(chat_id) {
            self.hint.clear();
        }
        self.begin_turn(chat_id);
        if !self.compact_before_send(chat_id) {
            self.request_round(chat_id);
        }
    }
}

/// Facts about this machine for a sub-agent's system prompt.
fn agent_environment(workdir: &Path) -> String {
    format!(
        "Environment:\n- Operating system: {}\n- Shell: {}\n- Working directory: {} (commands \
and relative paths start here)",
        std::env::consts::OS,
        shell::shell_name(),
        workdir.display(),
    )
}
