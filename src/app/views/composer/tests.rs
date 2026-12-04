//! Exercises composer submission while persistence temporarily disables sending.

use super::*;
use egui_kittest::Harness;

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
