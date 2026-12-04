//! Tools the app answers itself, in its own interface, instead of running
//! anything on the computer: `update_plan` and `ask_user`. They never need
//! approval: a plan update is done as soon as it arrives, and a question
//! waits for the user's answer.

use serde_json::Value;

use super::ask::{self, Question};
use super::plan::{self, Plan};
use crate::conversation::{ToolKind, ToolRun, ToolState};

pub const NAMES: [&str; 2] = [plan::NAME, ask::NAME];

/// How the model should use these tools, for the system prompt.
pub const GUIDANCE: &str = "- For a task with several distinct steps, call `update_plan` with \
a short plan before you start, and call it again to keep it current as you finish each step. \
Skip it for simple questions.\n- Call `ask_user` when you need the user to decide something you \
can't reasonably decide yourself; the turn waits for the answer. Don't ask about things you can \
find out or choose on your own.";

pub fn specs() -> Vec<Value> {
    vec![plan::spec(), ask::spec()]
}

/// The kind of call a tool named `name` makes, if it is one of these.
pub fn kind_of(name: &str) -> Option<ToolKind> {
    match name {
        plan::NAME => Some(ToolKind::Plan),
        ask::NAME => Some(ToolKind::Ask),
        _ => None,
    }
}

/// Checks a call to one of these tools: what kind of call it is, and the
/// line that describes it (the plan's progress, or the question).
pub fn prepare(name: &str, arguments: &str) -> Result<(ToolKind, String), String> {
    let kind = kind_of(name).ok_or_else(|| format!("`{name}` is not an interface tool."))?;
    let line = match kind {
        ToolKind::Plan => Plan::parse(arguments)?.describe(),
        _ => Question::parse(arguments)?.question,
    };
    Ok((kind, line))
}

/// Starts a checked call: a plan update is done at once, and a question
/// waits for the user. Other calls are left as they are.
pub fn open(run: &mut ToolRun) {
    match run.kind {
        ToolKind::Plan => {
            run.state = ToolState::Finished;
            run.exit_code = Some(0);
            run.result = Some(plan::UPDATED.to_owned());
        }
        ToolKind::Ask => run.state = ToolState::Asking,
        ToolKind::Shell
        | ToolKind::Patch
        | ToolKind::Read
        | ToolKind::Mcp
        | ToolKind::Agent
        | ToolKind::Task
        | ToolKind::Input
        | ToolKind::Computer => {}
    }
}

/// Records the user's answer to a waiting question. Returns whether it was
/// waiting.
pub fn answer(run: &mut ToolRun, answer: &str) -> bool {
    let answer = answer.trim();
    if run.state != ToolState::Asking || answer.is_empty() {
        return false;
    }
    run.state = ToolState::Finished;
    run.exit_code = Some(0);
    run.output = answer.to_owned();
    run.result = Some(ask::answer_result(answer));
    true
}

/// The plan a finished `update_plan` call set.
pub fn plan_of(run: &ToolRun) -> Option<Plan> {
    (run.kind == ToolKind::Plan && run.state == ToolState::Finished)
        .then(|| Plan::parse(&run.arguments).ok())
        .flatten()
}

/// The question an `ask_user` call asks.
pub fn question_of(run: &ToolRun) -> Option<Question> {
    (run.kind == ToolKind::Ask)
        .then(|| Question::parse(&run.arguments).ok())
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(name: &str, arguments: &str) -> ToolRun {
        let (kind, command) = prepare(name, arguments).unwrap();
        let mut run = ToolRun {
            call_id: "c1".into(),
            name: name.into(),
            arguments: arguments.into(),
            kind,
            custom: false,
            command,
            workdir: None,
            state: ToolState::Pending,
            output: String::new(),
            exit_code: None,
            result: None,
            auto_approved: false,
            auto_check: Default::default(),
            task: None,
            image: None,
        };
        open(&mut run);
        run
    }

    #[test]
    fn plan_updates_finish_at_once() {
        let run = run(
            "update_plan",
            r#"{"plan":[{"step":"a","status":"completed"},{"step":"b","status":"pending"}]}"#,
        );
        assert_eq!(
            (run.kind, &run.state),
            (ToolKind::Plan, &ToolState::Finished)
        );
        assert_eq!(run.command, "Updated plan: 1 of 2 done");
        assert_eq!(run.result.as_deref(), Some("Plan updated"));
        assert!(!run.is_open());
        assert_eq!(plan_of(&run).unwrap().steps.len(), 2);
    }

    #[test]
    fn questions_wait_for_an_answer() {
        let mut run = run("ask_user", r#"{"question":"Which?","options":["A","B"]}"#);
        assert_eq!((run.kind, &run.state), (ToolKind::Ask, &ToolState::Asking));
        assert_eq!(run.command, "Which?");
        assert!(run.is_open() && run.result.is_none());
        assert_eq!(question_of(&run).unwrap().options, ["A", "B"]);
        assert!(plan_of(&run).is_none());

        assert!(!answer(&mut run, "   "), "a blank answer doesn't count");
        assert!(answer(&mut run, " B "));
        assert_eq!(run.state, ToolState::Finished);
        assert_eq!(run.output, "B");
        assert_eq!(run.result.as_deref(), Some("The user chose: B"));
        assert!(!answer(&mut run, "A"), "answered once");
        assert_eq!(run.output, "B");
    }

    #[test]
    fn rejects_other_tools_and_bad_arguments() {
        assert!(prepare("exec_command", "{}").is_err());
        assert!(prepare("ask_user", r#"{"question":"q","options":[]}"#).is_err());
        assert!(prepare("update_plan", "nope").is_err());
    }
}
