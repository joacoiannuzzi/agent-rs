//! Background tasks: shell commands left running (`exec_command` with
//! `run_in_background`) and sub-agents (`spawn_agent`). The backend runs
//! them; this keeps what the app knows about each one, what the model has
//! read of it, and the news to give the model once one ends.
//!
//! Tasks belong to a chat but are not saved with it: their processes end
//! when the app quits.

pub mod agent;

use std::time::{Duration, Instant};

use crate::tools::shell;

/// Output the model gets from a task in one report; longer keeps the end.
const REPORT_OUTPUT_LIMIT: usize = 12 * 1024;
/// Output quoted in the news that a command ended.
const NOTICE_OUTPUT_LIMIT: usize = 3 * 1024;
/// A sub-agent's report quoted in the news that it finished.
const NOTICE_REPORT_LIMIT: usize = 24 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskKind {
    Shell,
    Agent,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TaskStatus {
    Running,
    /// A command ended with this exit code; `None` when a signal ended it.
    Exited(Option<i32>),
    /// A sub-agent finished; its report is in `result`.
    Done,
    /// It could not start or run to the end.
    Failed(String),
    /// The user or the model stopped it.
    Stopped {
        by_model: bool,
    },
}

/// One background task.
#[derive(Debug)]
pub struct Task {
    pub id: String,
    pub chat_id: String,
    pub kind: TaskKind,
    /// The command line, or the sub-agent's title.
    pub title: String,
    /// The sub-agent's prompt, or the folder a command runs in.
    pub detail: String,
    pub status: TaskStatus,
    /// What a command printed (the latest part), or a sub-agent's log.
    pub output: String,
    /// A sub-agent's final report.
    pub result: Option<String>,
    /// What a sub-agent is doing now.
    pub activity: Option<String>,
    /// The model (and effort) a sub-agent runs on, as shown to the user.
    pub model: Option<String>,
    pub started: Instant,
    pub ended: Option<Instant>,
    /// The `spawn_agent` call waiting for this sub-agent's report, if it was
    /// not started in the background.
    pub call_id: Option<String>,
    /// The `spawn_agent` call that started this sub-agent, waiting or not;
    /// its patches are recorded under it for undo.
    pub spawned_by: Option<String>,
    /// Hidden from the task list by the user.
    pub dismissed: bool,
    /// A command running in a terminal, which takes input (`tty`).
    pub interactive: bool,
    /// The user lets the model type into it without asking.
    pub input_allowed: bool,
    /// Bytes of output ever added, and how many of them the model has read.
    written: usize,
    read: usize,
    /// The model has been told how it ended, or doesn't need to be.
    reported: bool,
}

impl Task {
    pub fn is_running(&self) -> bool {
        self.status == TaskStatus::Running
    }

    /// How long it ran, or has run so far.
    pub fn elapsed(&self) -> Duration {
        self.ended.unwrap_or_else(Instant::now) - self.started
    }

    /// Whether the model can type into it now.
    pub fn takes_input(&self) -> bool {
        self.interactive && self.is_running()
    }

    /// What it is, in a few words: "`npm test`" or "sub-agent “Find the bug”".
    pub fn label(&self) -> String {
        match self.kind {
            TaskKind::Shell if self.interactive => {
                format!("interactive command `{}`", one_line(&self.title))
            }
            TaskKind::Shell => format!("background command `{}`", one_line(&self.title)),
            TaskKind::Agent => format!("sub-agent “{}”", self.title),
        }
    }

    /// The status in words, for the model and the task list.
    pub fn status_text(&self) -> String {
        let seconds = format_duration(self.elapsed());
        match &self.status {
            TaskStatus::Running => format!("running for {seconds}"),
            TaskStatus::Exited(Some(code)) => {
                format!("exited with code {code} after {seconds}")
            }
            TaskStatus::Exited(None) => format!("was ended by a signal after {seconds}"),
            TaskStatus::Done => format!("finished after {seconds}"),
            TaskStatus::Failed(error) => format!("failed after {seconds}: {error}"),
            TaskStatus::Stopped { by_model: true } => format!("was stopped by you after {seconds}"),
            TaskStatus::Stopped { by_model: false } => {
                format!("was stopped by the user after {seconds}")
            }
        }
    }

    /// Output added since the model last read it (all of it the first time),
    /// as far as it is still kept.
    fn unread_output(&self) -> &str {
        let unread = self.written - self.read;
        let kept = self.output.len();
        if unread >= kept {
            return &self.output;
        }
        let mut start = kept - unread;
        while !self.output.is_char_boundary(start) {
            start += 1;
        }
        &self.output[start..]
    }
}

/// Every task started since the app launched, oldest first.
#[derive(Default)]
pub struct Tasks {
    tasks: Vec<Task>,
    next: u64,
    /// Background tasks that ended, ever; changes when one does.
    ended: u64,
}

impl Tasks {
    /// Records a new running task and returns its id.
    pub fn start(
        &mut self,
        chat_id: &str,
        kind: TaskKind,
        title: String,
        detail: String,
        call_id: Option<String>,
    ) -> String {
        self.next += 1;
        let prefix = match kind {
            TaskKind::Shell => "shell",
            TaskKind::Agent => "agent",
        };
        let id = format!("{prefix}-{}", self.next);
        self.tasks.push(Task {
            id: id.clone(),
            chat_id: chat_id.to_owned(),
            kind,
            title,
            detail,
            status: TaskStatus::Running,
            output: String::new(),
            result: None,
            activity: None,
            model: None,
            started: Instant::now(),
            ended: None,
            reported: call_id.is_some(),
            call_id,
            spawned_by: None,
            dismissed: false,
            interactive: false,
            input_allowed: false,
            written: 0,
            read: 0,
        });
        id
    }

    pub fn get(&self, id: &str) -> Option<&Task> {
        self.tasks.iter().find(|t| t.id == id)
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut Task> {
        self.tasks.iter_mut().find(|t| t.id == id)
    }

    /// A task of chat `chat_id`, for the model: tasks of other chats don't exist.
    pub fn in_chat(&self, chat_id: &str, id: &str) -> Option<&Task> {
        self.get(id).filter(|t| t.chat_id == chat_id)
    }

    /// The chat's tasks, oldest first.
    pub fn for_chat<'a>(&'a self, chat_id: &'a str) -> impl Iterator<Item = &'a Task> + 'a {
        self.tasks.iter().filter(move |t| t.chat_id == chat_id)
    }

    /// The chat's tasks the user hasn't dismissed, oldest first.
    pub fn visible<'a>(&'a self, chat_id: &'a str) -> impl Iterator<Item = &'a Task> + 'a {
        self.for_chat(chat_id).filter(|t| !t.dismissed)
    }

    /// Background tasks that ended so far; goes up when one ends.
    pub fn ended_count(&self) -> u64 {
        self.ended
    }

    /// The background task that ended last, if any.
    pub fn last_ended(&self) -> Option<&Task> {
        self.tasks
            .iter()
            .filter(|t| t.call_id.is_none())
            .filter(|t| t.ended.is_some())
            .max_by_key(|t| t.ended)
    }

    /// Adds output from a running task.
    pub fn push_output(&mut self, id: &str, chunk: &str) {
        if let Some(task) = self.get_mut(id)
            && task.is_running()
        {
            task.written += chunk.len();
            shell::append_live_output(&mut task.output, chunk);
        }
    }

    /// Records how a running task ended. Returns whether it was running.
    pub fn finish(&mut self, id: &str, status: TaskStatus, result: Option<String>) -> bool {
        let Some(task) = self.get_mut(id).filter(|t| t.is_running()) else {
            return false;
        };
        task.status = status;
        task.ended = Some(Instant::now());
        task.activity = None;
        if result.is_some() {
            task.result = result;
        }
        // The model stopped it, so it knows.
        if matches!(task.status, TaskStatus::Stopped { by_model: true }) {
            task.reported = true;
        }
        if task.call_id.is_none() {
            self.ended += 1;
        }
        true
    }

    /// Hides an ended task from the task list.
    pub fn dismiss(&mut self, id: &str) {
        if let Some(task) = self.get_mut(id).filter(|t| !t.is_running()) {
            task.dismissed = true;
        }
    }

    /// Hides every ended task of chat `chat_id` from the task list.
    pub fn dismiss_ended(&mut self, chat_id: &str) {
        for task in &mut self.tasks {
            if task.chat_id == chat_id && !task.is_running() {
                task.dismissed = true;
            }
        }
    }

    /// What `task_output` tells the model, marking the output as read (and an
    /// ended task as reported).
    pub fn report(&mut self, chat_id: &str, id: &str) -> String {
        let Some(task) = self
            .tasks
            .iter_mut()
            .find(|t| t.id == id && t.chat_id == chat_id)
        else {
            return format!(
                "There is no task `{id}` in this chat. Tasks end when the app quits, and their \
ids don't carry over."
            );
        };
        let mut text = format!("Task {}: {}\nStatus: {}", task.id, task.label(), {
            task.status_text()
        });
        match task.kind {
            TaskKind::Shell => {
                let unread = tail(task.unread_output(), REPORT_OUTPUT_LIMIT);
                let heading = if task.read == 0 {
                    "Output"
                } else {
                    "New output since the last check"
                };
                if unread.trim().is_empty() {
                    text.push_str(&format!("\n{heading}: none"));
                } else {
                    text.push_str(&format!("\n{heading}:\n{unread}"));
                }
                task.read = task.written;
            }
            TaskKind::Agent => {
                if let Some(activity) = &task.activity {
                    text.push_str(&format!("\nNow: {activity}"));
                }
                if let Some(result) = &task.result {
                    text.push_str(&format!("\nReport:\n{result}"));
                }
            }
        }
        if !task.is_running() {
            task.reported = true;
        }
        text
    }

    /// Whether chat `chat_id` has news for the model; `wake` counts only news
    /// worth starting a turn for (not tasks the user stopped).
    #[cfg(test)]
    pub fn has_news(&self, chat_id: &str, wake: bool) -> bool {
        self.news(chat_id).any(|t| !wake || wakes(t))
    }

    /// Chats with news worth starting a turn for, in the order it came.
    pub fn chats_to_wake(&self) -> Vec<String> {
        let mut ended: Vec<&Task> = self
            .tasks
            .iter()
            .filter(|t| !t.reported && t.ended.is_some() && wakes(t))
            .collect();
        ended.sort_by_key(|t| t.ended);
        let mut chats: Vec<String> = Vec::new();
        for task in ended {
            if !chats.contains(&task.chat_id) {
                chats.push(task.chat_id.clone());
            }
        }
        chats
    }

    /// The `<task-notification>` message telling the model how the chat's
    /// background tasks ended since it last heard, marking them reported.
    pub fn take_news(&mut self, chat_id: &str) -> Option<String> {
        let ids: Vec<String> = self.news(chat_id).map(|t| t.id.clone()).collect();
        if ids.is_empty() {
            return None;
        }
        let notes: Vec<String> = ids
            .iter()
            .filter_map(|id| {
                let task = self.get_mut(id)?;
                task.reported = true;
                let note = notice_for(task);
                task.read = task.written;
                Some(note)
            })
            .collect();
        Some(format!(
            "<task-notification>\n{}\n</task-notification>",
            notes.join("\n\n")
        ))
    }

    fn news<'a>(&'a self, chat_id: &'a str) -> impl Iterator<Item = &'a Task> + 'a {
        self.for_chat(chat_id)
            .filter(|t| !t.reported && t.ended.is_some())
    }

    /// The chat's running tasks, for the system prompt.
    pub fn environment_note(&self, chat_id: &str) -> Option<String> {
        let lines: Vec<String> = self
            .for_chat(chat_id)
            .filter(|t| t.is_running() && t.call_id.is_none())
            .map(|t| format!("  - {}: {}", t.id, t.label()))
            .collect();
        (!lines.is_empty())
            .then(|| format!("- Background tasks still running:\n{}", lines.join("\n")))
    }
}

/// News worth starting a turn for: anything but a task the user stopped.
fn wakes(task: &Task) -> bool {
    !matches!(task.status, TaskStatus::Stopped { by_model: false })
}

/// One task's paragraph in a `<task-notification>`.
fn notice_for(task: &Task) -> String {
    let mut text = format!(
        "Task {} ({}) {}.",
        task.id,
        task.label(),
        task.status_text()
    );
    match task.kind {
        TaskKind::Shell => {
            let unread = tail(task.unread_output(), NOTICE_OUTPUT_LIMIT);
            if !unread.trim().is_empty() {
                text.push_str(&format!("\nIts last output:\n{}", unread.trim_end()));
            }
        }
        TaskKind::Agent => match &task.result {
            Some(result) => text.push_str(&format!(
                "\nIts report:\n{}",
                tail(result, NOTICE_REPORT_LIMIT).trim_end()
            )),
            None => text.push_str("\nIt sent no report."),
        },
    }
    text
}

/// The last `max` bytes of `text`, starting on a whole character.
fn tail(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let mut start = text.len() - max;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    format!("[… earlier output omitted …]\n{}", &text[start..])
}

fn one_line(text: &str) -> String {
    let line = text.lines().next().unwrap_or_default();
    if text.lines().nth(1).is_some() {
        format!("{line} …")
    } else {
        line.to_owned()
    }
}

/// `3.2s`, `42s`, `5m 03s`, `2h 10m`.
pub fn format_duration(duration: Duration) -> String {
    let secs = duration.as_secs();
    match secs {
        0..10 => format!("{:.1}s", duration.as_secs_f64()),
        10..60 => format!("{secs}s"),
        60..3600 => format!("{}m {:02}s", secs / 60, secs % 60),
        _ => format!("{}h {:02}m", secs / 3600, secs % 3600 / 60),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell(tasks: &mut Tasks, chat: &str) -> String {
        tasks.start(
            chat,
            TaskKind::Shell,
            "npm run dev".into(),
            "/p".into(),
            None,
        )
    }

    #[test]
    fn clearing_hides_ended_tasks_of_one_chat_only() {
        let mut tasks = Tasks::default();
        let running = tasks.start("a", TaskKind::Shell, "top".into(), String::new(), None);
        let ended = tasks.start("a", TaskKind::Shell, "ls".into(), String::new(), None);
        tasks.finish(&ended, TaskStatus::Exited(Some(0)), None);
        let other = tasks.start("b", TaskKind::Shell, "ls".into(), String::new(), None);
        tasks.finish(&other, TaskStatus::Exited(Some(0)), None);
        tasks.dismiss_ended("a");
        let visible: Vec<&str> = tasks.visible("a").map(|t| t.id.as_str()).collect();
        assert_eq!(visible, [running.as_str()]);
        assert_eq!(tasks.visible("b").count(), 1);
    }

    #[test]
    fn ids_name_the_kind() {
        let mut tasks = Tasks::default();
        assert_eq!(shell(&mut tasks, "a"), "shell-1");
        let agent = tasks.start("a", TaskKind::Agent, "Look".into(), "p".into(), None);
        assert_eq!(agent, "agent-2");
        assert!(tasks.in_chat("a", "shell-1").is_some());
        assert!(tasks.in_chat("b", "shell-1").is_none());
    }

    #[test]
    fn reports_only_new_output() {
        let mut tasks = Tasks::default();
        let id = shell(&mut tasks, "a");
        tasks.push_output(&id, "one\n");
        let first = tasks.report("a", &id);
        assert!(first.contains("Status: running for"), "{first}");
        assert!(first.contains("Output:\none\n"), "{first}");
        let second = tasks.report("a", &id);
        assert!(
            second.contains("New output since the last check: none"),
            "{second}"
        );
        tasks.push_output(&id, "two\n");
        let third = tasks.report("a", &id);
        assert!(
            third.ends_with("New output since the last check:\ntwo\n"),
            "{third}"
        );
        assert!(tasks.report("b", &id).contains("no task"));
    }

    #[test]
    fn news_comes_once_for_tasks_the_model_didnt_see_end() {
        let mut tasks = Tasks::default();
        let id = shell(&mut tasks, "a");
        tasks.push_output(&id, "listening on 3000\nerror: crashed\n");
        assert!(!tasks.has_news("a", true));
        assert!(tasks.finish(&id, TaskStatus::Exited(Some(1)), None));
        assert!(!tasks.finish(&id, TaskStatus::Exited(Some(2)), None));
        assert_eq!(tasks.ended_count(), 1);
        assert_eq!(tasks.chats_to_wake(), ["a"]);
        let news = tasks.take_news("a").unwrap();
        assert!(
            news.starts_with("<task-notification>\nTask shell-1"),
            "{news}"
        );
        assert!(news.contains("exited with code 1"), "{news}");
        assert!(news.contains("error: crashed"), "{news}");
        assert!(tasks.take_news("a").is_none());
        assert!(tasks.chats_to_wake().is_empty());

        // Reading how it ended counts as being told.
        let seen = shell(&mut tasks, "a");
        tasks.finish(&seen, TaskStatus::Exited(Some(0)), None);
        tasks.report("a", &seen);
        assert!(!tasks.has_news("a", false));

        // Stopped by the model: nothing to tell. By the user: told, but no wake.
        let by_model = shell(&mut tasks, "a");
        tasks.finish(&by_model, TaskStatus::Stopped { by_model: true }, None);
        assert!(!tasks.has_news("a", false));
        let by_user = shell(&mut tasks, "a");
        tasks.finish(&by_user, TaskStatus::Stopped { by_model: false }, None);
        assert!(tasks.has_news("a", false) && !tasks.has_news("a", true));
        assert!(tasks.chats_to_wake().is_empty());
        assert!(
            tasks
                .take_news("a")
                .unwrap()
                .contains("stopped by the user")
        );
    }

    #[test]
    fn waited_for_agents_bring_no_news() {
        let mut tasks = Tasks::default();
        let id = tasks.start(
            "a",
            TaskKind::Agent,
            "Look".into(),
            "p".into(),
            Some("call".into()),
        );
        tasks.finish(&id, TaskStatus::Done, Some("Found it.".into()));
        assert!(!tasks.has_news("a", false));
        assert_eq!(tasks.ended_count(), 0);
        assert!(tasks.report("a", &id).ends_with("Report:\nFound it."));
    }

    #[test]
    fn lists_running_background_tasks() {
        let mut tasks = Tasks::default();
        assert!(tasks.environment_note("a").is_none());
        let id = shell(&mut tasks, "a");
        let note = tasks.environment_note("a").unwrap();
        assert!(
            note.contains("shell-1: background command `npm run dev`"),
            "{note}"
        );
        tasks.finish(&id, TaskStatus::Exited(Some(0)), None);
        assert!(tasks.environment_note("a").is_none());
        let repl = shell(&mut tasks, "a");
        tasks.get_mut(&repl).unwrap().interactive = true;
        let note = tasks.environment_note("a").unwrap();
        assert!(note.contains("interactive command `npm run dev`"), "{note}");
        assert!(tasks.get(&repl).unwrap().takes_input());
    }

    #[test]
    fn formats_durations() {
        assert_eq!(format_duration(Duration::from_millis(3200)), "3.2s");
        assert_eq!(format_duration(Duration::from_secs(42)), "42s");
        assert_eq!(format_duration(Duration::from_secs(303)), "5m 03s");
        assert_eq!(format_duration(Duration::from_secs(7800)), "2h 10m");
    }
}
