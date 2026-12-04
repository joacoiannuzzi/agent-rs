use eframe::egui::vec2;
use egui_commonmark::CommonMarkCache;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

use super::*;
use crate::tasks::{TaskKind, TaskStatus, Tasks};

const CHAT: &str = "chat";
const STEP: &str = "Running `CARGO_BUILD_TARGET=aarch64-apple-darwin CARGO_TARGET_DIR=/Users/someone/dev/agent-rs/target scripts/check.sh --all-targets --locked`";

struct State {
    tasks: Tasks,
    pane: TasksPane,
    actions: Vec<Action>,
    cache: CommonMarkCache,
    available: f32,
    used: f32,
}

fn harness(tasks: Tasks, start: TasksPane) -> Harness<'static, State> {
    let mut harness = Harness::builder()
        .with_size(vec2(420.0, 1100.0))
        .with_context_setup(theme::apply)
        .build_ui_state(
            |ui, state: &mut State| {
                state.available = ui.available_width();
                let shown: Vec<&Task> = state.tasks.visible(CHAT).collect();
                let actions = pane(ui, CHAT, &shown, &state.pane, &mut state.cache);
                state.used = ui.min_rect().width();
                state.actions.extend(actions);
            },
            State {
                tasks,
                pane: start,
                actions: Vec::new(),
                cache: CommonMarkCache::default(),
                available: 0.0,
                used: 0.0,
            },
        );
    harness.run_ok();
    harness
}

/// A sub-agent at work, a command that finished, and one that failed.
fn mixed() -> (Tasks, String, String) {
    let mut tasks = Tasks::default();
    let agent = tasks.start(
        CHAT,
        TaskKind::Agent,
        "Adversarial check of permission rules".into(),
        "Try to break the new rules.".into(),
        None,
    );
    let task = tasks.get_mut(&agent).expect("task was just started");
    task.model = Some("GPT-6-Astra · high".into());
    task.activity = Some(STEP.into());
    let shell = tasks.start(
        CHAT,
        TaskKind::Shell,
        "cargo test".into(),
        "/repo".into(),
        None,
    );
    tasks.push_output(&shell, "test result: ok. 38 passed\n");
    tasks.finish(&shell, TaskStatus::Exited(Some(0)), None);
    let bad = tasks.start(CHAT, TaskKind::Shell, "false".into(), "/repo".into(), None);
    tasks.finish(&bad, TaskStatus::Exited(Some(2)), None);
    (tasks, agent, shell)
}

fn take(harness: &mut Harness<'_, State>) -> Vec<Action> {
    std::mem::take(&mut harness.state_mut().actions)
}

#[test]
fn running_and_finished_tasks_are_listed_apart() {
    let (tasks, agent, _) = mixed();
    let mut harness = harness(tasks, TasksPane::default());
    harness.get_by_label("Running 1");
    harness.get_by_label("Finished 2");
    assert!(harness.query_by_label_contains("Exit 2 ·").is_some());

    harness.get_by_label("Stop").click();
    harness.run_ok();
    assert!(matches!(take(&mut harness).as_slice(), [Action::StopTask(t)] if *t == agent));

    harness
        .get_by_label("Adversarial check of permission rules")
        .click();
    harness.run_ok();
    assert!(matches!(take(&mut harness).as_slice(), [Action::OpenTasks(Some(t))] if *t == agent));

    harness.get_by_label("Clear finished tasks").click();
    harness.run_ok();
    assert!(matches!(take(&mut harness).as_slice(), [Action::ClearEndedTasks(c)] if c == CHAT));
}

#[test]
fn a_finished_command_opens_in_place() {
    let (tasks, _, _) = mixed();
    let mut harness = harness(tasks, TasksPane::default());
    assert!(
        harness
            .query_by_label("test result: ok. 38 passed")
            .is_none()
    );
    harness.get_by_label("cargo test").click();
    harness.run_ok();
    harness.run_ok();
    harness.get_by_label("$ cargo test");
    harness.get_by_label("test result: ok. 38 passed");
    assert!(take(&mut harness).is_empty());
}

#[test]
fn a_long_step_is_cut_instead_of_widening_the_pane() {
    let (tasks, _, _) = mixed();
    let harness = harness(tasks, TasksPane::default());
    let state = harness.state();
    assert!(
        state.used <= state.available + 1.0,
        "the pane grew to {} in {}",
        state.used,
        state.available
    );
    let stop = harness.get_by_label("Stop").rect();
    assert!(stop.right() <= 420.0);
}

#[test]
fn a_sub_agent_page_shows_its_prompt_model_and_way_back() {
    let (mut tasks, agent, _) = mixed();
    tasks.push_output(&agent, "› Read src/lex.rs\n$ cargo test lex\n");
    let mut harness = harness(
        tasks,
        TasksPane {
            detail: Some(agent.clone()),
        },
    );
    harness.get_by_label("Try to break the new rules.");
    harness.get_by_label("GPT-6-Astra · high");
    harness.get_by_label("Read src/lex.rs");
    harness.get_by_label("cargo test lex");
    harness.get_by_label("All background tasks").click();
    harness.run_ok();
    assert!(matches!(
        take(&mut harness).as_slice(),
        [Action::OpenTasks(None)]
    ));
}

#[test]
fn a_gone_task_shows_the_list() {
    let (tasks, _, _) = mixed();
    let harness = harness(
        tasks,
        TasksPane {
            detail: Some("agent-99".into()),
        },
    );
    harness.get_by_label("Background tasks");
}

#[test]
fn an_interactive_command_takes_input_on_its_page() {
    let mut tasks = Tasks::default();
    let id = tasks.start(
        CHAT,
        TaskKind::Shell,
        "python3".into(),
        "/repo".into(),
        None,
    );
    tasks.get_mut(&id).expect("started").interactive = true;
    let mut harness = harness(
        tasks,
        TasksPane {
            detail: Some(id.clone()),
        },
    );
    harness.get_by_label("^C").click();
    harness.run_ok();
    assert!(
        matches!(take(&mut harness).as_slice(), [Action::SendTaskInput(t, s)] if *t == id && s == "\u{3}")
    );
}

#[test]
fn finished_tasks_come_a_page_at_a_time_and_fold() {
    let mut tasks = Tasks::default();
    for i in 0..13 {
        let id = tasks.start(
            CHAT,
            TaskKind::Shell,
            format!("job-{i:02}"),
            String::new(),
            None,
        );
        tasks.finish(&id, TaskStatus::Exited(Some(0)), None);
    }
    let mut harness = harness(tasks, TasksPane::default());
    harness.get_by_label("Finished 13");
    // Newest first: the last ten started are shown.
    harness.get_by_label("job-12");
    harness.get_by_label("job-03");
    assert!(harness.query_by_label("job-02").is_none());
    harness.get_by_label("Show more").click();
    harness.run_ok();
    harness.get_by_label("job-00");
    assert!(harness.query_by_label("Show more").is_none());

    harness.get_by_label("Finished 13").click();
    harness.run_ok();
    assert!(harness.query_by_label("job-12").is_none());
    harness.get_by_label("Finished 13").click();
    harness.run_ok();
    harness.get_by_label("job-12");
    assert!(take(&mut harness).is_empty());
}

#[test]
fn a_finished_sub_agent_page_shows_how_it_ended_and_its_report() {
    let mut tasks = Tasks::default();
    let long_prompt = (1..=30)
        .map(|i| format!("Line {i} of a long prompt."))
        .collect::<Vec<_>>()
        .join("\n");
    let id = tasks.start(CHAT, TaskKind::Agent, "Review".into(), long_prompt, None);
    // Its last words are the report, which shows once.
    tasks.push_output(&id, "› Read src/lib.rs\nFound two bugs.\n");
    tasks.finish(&id, TaskStatus::Done, Some("Found two bugs.".into()));
    let failed = tasks.start(
        CHAT,
        TaskKind::Agent,
        "Research".into(),
        "Look".into(),
        None,
    );
    tasks.finish(&failed, TaskStatus::Failed("no network".into()), None);

    let mut harness = harness(tasks, TasksPane { detail: Some(id) });
    harness.get_by_label("Done");
    harness.get_by_label("Report");
    harness.get_by_label("Found two bugs.");
    // An ended task has nothing to stop.
    assert!(harness.query_by_label("Stop").is_none());
    // The prompt is cut until Show more, then whole until Show less.
    harness.get_by_label("Show more").click();
    harness.run_ok();
    harness.get_by_label("Show less").click();
    harness.run_ok();
    harness.get_by_label("Show more");

    harness.state_mut().pane.detail = Some(failed);
    harness.run_ok();
    harness.get_by_label("Failed");
    harness.get_by_label("no network");
}

#[test]
fn right_click_hides_one_finished_task() {
    let (tasks, _, shell) = mixed();
    let mut harness = harness(tasks, TasksPane::default());
    harness.get_by_label("cargo test").click_secondary();
    harness.run_ok();
    harness.get_by_label("Hide").click();
    harness.run_ok();
    assert!(matches!(take(&mut harness).as_slice(), [Action::DismissTask(t)] if *t == shell));
}

#[test]
fn an_empty_pane_says_so() {
    let mut harness = harness(Tasks::default(), TasksPane::default());
    harness.get_by_label("No background tasks in this chat.");
    harness.get_by_label("Close background tasks").click();
    harness.run_ok();
    assert!(matches!(
        take(&mut harness).as_slice(),
        [Action::CloseTasks]
    ));
}
