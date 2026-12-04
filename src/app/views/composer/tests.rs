//! Exercises composer submission while persistence temporarily disables sending.

use super::*;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

#[test]
fn unavailable_send_keeps_the_draft_when_enter_is_pressed() {
    let composer = Composer {
        text: "keep this draft".into(),
        focus: true,
        ..Default::default()
    };
    let mut harness = Harness::builder()
        .with_size(vec2(800.0, 300.0))
        .with_context_setup(theme::apply)
        .build_ui_state(
            |ui, (composer, actions): &mut (Composer, Vec<Action>)| {
                let models = ModelsState::Ready(Vec::new());
                let settings = Settings::default();
                actions.extend(show(
                    ui,
                    composer,
                    ComposerProps {
                        busy: false,
                        queued: Vec::new(),
                        answering: false,
                        ready: false,
                        models: &models,
                        settings: &settings,
                        permission_mode: PermissionMode::Ask,
                        hint: None,
                        messages: &[],
                        skills: Vec::new(),
                        files: &[],
                    },
                ));
            },
            (composer, Vec::new()),
        );
    harness.run_ok();
    harness.key_press(egui::Key::Enter);
    harness.run_ok();
    assert_eq!(harness.state().0.text, "keep this draft");
    assert!(harness.state().1.is_empty());
}

/// A composer drawn while the agent works, with `queued` messages waiting.
fn busy_harness(text: &str, queued: Vec<String>) -> Harness<'static, (Composer, Vec<Action>)> {
    let composer = Composer {
        text: text.into(),
        focus: true,
        ..Default::default()
    };
    Harness::builder()
        .with_size(vec2(800.0, 300.0))
        .with_context_setup(theme::apply)
        .build_ui_state(
            move |ui, (composer, actions): &mut (Composer, Vec<Action>)| {
                let models = ModelsState::Ready(Vec::new());
                let settings = Settings::default();
                actions.extend(show(
                    ui,
                    composer,
                    ComposerProps {
                        busy: true,
                        queued: queued.clone(),
                        answering: false,
                        ready: true,
                        models: &models,
                        settings: &settings,
                        permission_mode: PermissionMode::Ask,
                        hint: None,
                        messages: &[],
                        skills: Vec::new(),
                        files: &[],
                    },
                ));
            },
            (composer, Vec::new()),
        )
}

#[test]
fn enter_while_busy_sends_the_message_to_steer_the_turn() {
    let mut harness = busy_harness("use tabs instead", Vec::new());
    harness.run_ok();
    harness.key_press(egui::Key::Enter);
    harness.run_ok();
    assert!(harness.state().0.text.is_empty());
    assert!(matches!(
        harness.state().1.as_slice(),
        [Action::Send(text)] if text == "use tabs instead"
    ));
}

#[test]
fn busy_with_an_empty_box_only_offers_stop() {
    let mut harness = busy_harness("", Vec::new());
    harness.run_ok();
    harness.key_press(egui::Key::Enter);
    harness.run_ok();
    assert!(harness.state().1.is_empty());
    harness.get_by_label("■").click();
    harness.run_ok();
    assert!(matches!(harness.state().1.as_slice(), [Action::Stop]));
}

#[test]
fn queued_messages_show_and_can_be_taken_back() {
    let mut harness = busy_harness("", vec!["first".into(), "second\nline".into()]);
    harness.run_ok();
    harness.get_by_label("first");
    harness.get_by_label("second");
    harness.get_all_by_label("Edit").nth(1).unwrap().click();
    harness.run_ok();
    assert!(matches!(harness.state().1.as_slice(), [Action::Unqueue(1)]));
}
