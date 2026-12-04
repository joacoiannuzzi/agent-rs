//! Exercises transcript rendering and the actions emitted by its controls.

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

use super::*;
use crate::attachment::{Attachment, AttachmentContent};
use crate::conversation::{Part, ToolState};

#[derive(Default)]
struct Fixture {
    conversation: Conversation,
    transcript: TranscriptState,
    cache: CommonMarkCache,
    actions: Vec<Action>,
    storage_busy: bool,
}

impl Fixture {
    fn harness(self) -> Harness<'static, Self> {
        let mut harness = Harness::builder()
            .with_size(vec2(800.0, 800.0))
            .with_context_setup(theme::apply)
            .build_ui_state(
                |ui, fixture: &mut Self| {
                    fixture.actions.extend(show(
                        ui,
                        Some("chat"),
                        &fixture.conversation,
                        fixture.storage_busy,
                        &mut fixture.cache,
                        &mut fixture.transcript,
                    ));
                },
                self,
            );
        harness.run_ok();
        harness
    }
}

#[test]
fn empty_transcript_suggestions_prefill_the_composer() {
    let mut harness = Fixture::default().harness();
    harness.get_by_label("What can I help with?");
    harness.get_by_label("Explain a concept").click();
    harness.run_ok();
    assert!(matches!(
        harness.state().actions.as_slice(),
        [Action::Prefill(text)] if text == SUGGESTIONS[0].1
    ));
}

#[test]
fn failed_reply_renders_both_messages_and_routes_retry() {
    let mut fixture = Fixture::default();
    fixture.conversation.push_user("Please explain this".into());
    fixture.conversation.start_reply();
    fixture
        .conversation
        .streaming_reply()
        .unwrap()
        .push_text("Partial reply");
    fixture
        .conversation
        .finish_reply(Status::Failed("Connection lost".into()));
    let mut harness = fixture.harness();
    harness.get_by_label("Please explain this");
    harness.get_by_label("Partial reply");
    harness.get_by_label("Connection lost");
    harness.get_by_label("Retry").click();
    harness.run_ok();
    assert!(matches!(
        harness.state().actions.as_slice(),
        [Action::Regenerate(1)]
    ));
}

#[test]
fn inline_edit_sends_or_cancels_without_changing_the_original_message() {
    for send in [true, false] {
        let mut fixture = Fixture::default();
        fixture.conversation.push_user("Original message".into());
        let mut harness = fixture.harness();
        harness.state_mut().transcript.edit = Some(Edit {
            index: 0,
            text: "Revised message".into(),
            focus: true,
        });
        harness.run_ok();
        harness
            .get_by_label(if send { "Send" } else { "Cancel" })
            .click();
        harness.run_ok();
        assert!(harness.state().transcript.edit.is_none());
        assert_eq!(
            harness.state().conversation.messages()[0].text(),
            "Original message"
        );
        if send {
            assert!(matches!(
                harness.state().actions.as_slice(),
                [Action::EditMessage { index: 0, text }] if text == "Revised message"
            ));
        } else {
            assert!(harness.state().actions.is_empty());
            harness.get_by_label("Original message");
        }
    }
}

#[test]
fn pending_storage_keeps_an_inline_draft_and_blocks_submission() {
    let mut fixture = Fixture::default();
    fixture.conversation.push_user("Original message".into());
    let mut harness = fixture.harness();
    harness.state_mut().storage_busy = true;
    harness
        .state_mut()
        .transcript
        .restore_edit(0, "unsent edit".into());
    harness.run_ok();
    harness.get_by_label("Send").click();
    harness.key_press(Key::Enter);
    harness.run_ok();
    assert!(harness.state().actions.is_empty());
    assert_eq!(
        harness.state().transcript.edit.as_ref().unwrap().text,
        "unsent edit"
    );
    harness.state_mut().storage_busy = false;
    harness.run_ok();
    harness.get_by_label("Send").click();
    harness.run_ok();
    assert!(matches!(
        harness.state().actions.as_slice(),
        [Action::EditMessage { index: 0, text }] if text == "unsent edit"
    ));
}

#[test]
fn blank_inline_edit_cannot_be_sent() {
    let mut fixture = Fixture::default();
    fixture.conversation.push_user("Original message".into());
    let mut harness = fixture.harness();
    harness.state_mut().transcript.edit = Some(Edit {
        index: 0,
        text: "   ".into(),
        focus: true,
    });
    harness.run_ok();
    harness
        .get_by_role(egui::accesskit::Role::MultilineTextInput)
        .focus();
    harness.run_ok();
    harness.key_press(Key::Enter);
    harness.run_ok();
    assert!(harness.state().actions.is_empty());
    assert!(harness.state().transcript.edit.is_some());
    harness.get_by_label("Cancel").click();
    harness.run_ok();
    assert!(harness.state().transcript.edit.is_none());
    assert!(harness.state().actions.is_empty());
}

#[test]
fn editing_a_skill_message_exposes_the_command_for_removal_or_replacement() {
    let mut c = Conversation::default();
    c.push_user_with(
        "question".into(),
        vec![Attachment {
            name: "review".into(),
            path: None,
            content: AttachmentContent::Skill("instructions".into()),
        }],
    );
    assert_eq!(Edit::new(0, &c.messages()[0]).text, "/review question");
}

#[test]
fn inline_editor_sends_an_image_without_text_but_not_an_empty_message() {
    for image in [true, false] {
        let mut conversation = Conversation::default();
        let files = if image {
            vec![Attachment {
                name: "pasted.png".into(),
                path: None,
                content: AttachmentContent::Image {
                    mime: "image/png".into(),
                    data: "aW1hZ2U=".into(),
                },
            }]
        } else {
            Vec::new()
        };
        conversation.push_user_with("".into(), files);
        let edit = Edit::new(0, &conversation.messages()[0]);
        let mut harness = Harness::builder()
            .with_size(vec2(500.0, 300.0))
            .with_context_setup(theme::apply)
            .build_ui_state(
                |ui, (conversation, edit, sent): &mut (Conversation, Edit, Vec<String>)| {
                    let ctx = MessageCtx {
                        chat_id: Some("chat"),
                        index: 0,
                        last: true,
                        busy: false,
                        query: None,
                        matched: false,
                        current: false,
                        reconnecting: None,
                        plan: None,
                    };
                    if let Some(editor::EditOutcome::Send(text)) =
                        editor::edit_box(ui, edit, &ctx, &conversation.messages()[0])
                    {
                        sent.push(text);
                    }
                },
                (conversation, edit, Vec::new()),
            );
        harness.run_ok();
        harness.get_by_label("Send").click();
        harness.run_ok();
        assert_eq!(harness.state().2.len(), usize::from(image));
        assert!(harness.state().2.iter().all(String::is_empty));
    }
}

#[test]
fn pending_tool_cards_route_approval_and_denial() {
    for (kind, button) in [
        (ToolKind::Shell, "Run"),
        (ToolKind::Shell, "Deny"),
        (ToolKind::Shell, "Always allow"),
        (ToolKind::Patch, "Apply"),
        // Allow covers the rest of the chat, so there is no separate Always allow.
        (ToolKind::Computer, "Allow"),
    ] {
        let mut fixture = Fixture::default();
        fixture.conversation.push_user("Make a change".into());
        fixture.conversation.start_reply();
        fixture
            .conversation
            .streaming_reply()
            .unwrap()
            .parts
            .push(Part::Tool(ToolRun {
                call_id: "call-1".into(),
                name: if kind == ToolKind::Patch {
                    "apply_patch"
                } else {
                    "exec_command"
                }
                .into(),
                arguments: r#"{"cmd":"echo hello"}"#.into(),
                kind,
                custom: kind == ToolKind::Patch,
                command: if kind == ToolKind::Patch {
                    "*** Begin Patch\n*** Add File: hello.txt\n+hello\n*** End Patch"
                } else {
                    "echo hello"
                }
                .into(),
                workdir: None,
                state: ToolState::Pending,
                output: String::new(),
                exit_code: None,
                result: None,
                auto_approved: false,
                auto_check: Default::default(),
                task: None,
                image: None,
            }));
        let mut harness = fixture.harness();
        harness.get_by_label("Needs approval");
        if kind == ToolKind::Patch {
            harness.get_by_label("Diff");
            assert!(harness.query_by_label("Always allow").is_none());
        } else if kind == ToolKind::Shell {
            harness.get_by_label("$ echo hello");
        }
        if kind == ToolKind::Computer {
            assert!(harness.query_by_label("Always allow").is_none());
        }
        if button == "Always allow" {
            harness.get_by_label(button).click();
        } else {
            harness.get_by_label_contains(button).click();
        }
        harness.run_ok();
        match (button, harness.state().actions.as_slice()) {
            ("Run" | "Apply" | "Allow", [Action::ApproveTool(id)])
            | ("Deny", [Action::DenyTool(id)])
            | ("Always allow", [Action::AlwaysAllowTool(id)]) => assert_eq!(id, "call-1"),
            _ => panic!("Tool card did not emit the expected action for {button}"),
        }
    }
}

/// A reply that paused at the round limit offers Continue while it is the
/// chat's last message.
#[test]
fn a_paused_reply_offers_continue() {
    let paused = || {
        let mut conversation = Conversation::default();
        conversation.push_user("go".into());
        conversation.start_reply();
        conversation.finish_reply(Status::RoundLimit(50));
        conversation
    };
    for last in [true, false] {
        let mut harness = Harness::builder()
            .with_size(vec2(500.0, 300.0))
            .with_context_setup(theme::apply)
            .build_ui_state(
                move |ui, (conversation, actions): &mut (Conversation, Vec<Action>)| {
                    let ctx = MessageCtx {
                        chat_id: Some("chat"),
                        index: 1,
                        last,
                        busy: false,
                        query: None,
                        matched: false,
                        current: false,
                        reconnecting: None,
                        plan: None,
                    };
                    let mut cache = CommonMarkCache::default();
                    let message = &conversation.messages()[1];
                    actions.extend(assistant::parts(
                        ui,
                        message,
                        &ctx,
                        &mut cache,
                        &Default::default(),
                    ));
                },
                (paused(), Vec::new()),
            );
        harness.run_ok();
        assert!(
            harness
                .query_by_label_contains("Paused after 50 rounds")
                .is_some()
        );
        let button = harness.query_by_label("Continue");
        assert_eq!(button.is_some(), last);
        if let Some(button) = button {
            button.click();
            harness.run_ok();
            assert!(matches!(
                harness.state().1.as_slice(),
                [Action::ContinueTurn]
            ));
        }
    }
}

/// A started sub-agent shows as a link to its page in the background tasks
/// pane, and the plan as a checklist under the latest message.
#[test]
fn sub_agents_link_to_the_tasks_pane_and_the_plan_follows_the_reply() {
    let mut fixture = Fixture::default();
    fixture.conversation.push_user("Check the rules".into());
    fixture.conversation.start_reply();
    fixture
        .conversation
        .streaming_reply()
        .unwrap()
        .parts
        .push(Part::Tool(ToolRun {
            call_id: "call-1".into(),
            name: "spawn_agent".into(),
            arguments: r#"{"description":"Adversarial check","prompt":"Break the rules"}"#.into(),
            kind: ToolKind::Agent,
            custom: false,
            command: "Adversarial check".into(),
            workdir: None,
            state: ToolState::Running,
            output: String::new(),
            exit_code: None,
            result: None,
            auto_approved: false,
            auto_check: Default::default(),
            task: Some("agent-1".into()),
            image: None,
        }));
    fixture.transcript.plan = Some(crate::app::views::plan::LivePlan {
        chat_id: "chat".into(),
        plan: crate::tools::plan::Plan {
            explanation: None,
            steps: vec![crate::tools::plan::PlanStep {
                step: "Review the fix".into(),
                status: crate::tools::plan::StepStatus::InProgress,
            }],
            dismissed: false,
        },
        agents: 1,
    });
    let mut harness = fixture.harness();
    let link = harness.get_by_label("Adversarial check").rect();
    let step = harness.get_by_label("Review the fix").rect();
    assert!(step.top() > link.bottom(), "the plan sits under the reply");
    harness.get_by_label("Adversarial check").click();
    harness.run_ok();
    assert!(matches!(
        harness.state().actions.as_slice(),
        [Action::OpenTasks(Some(id))] if id == "agent-1"
    ));
}

#[test]
fn the_plan_sits_between_the_reply_and_its_actions() {
    let mut fixture = Fixture::default();
    fixture.conversation.push_user("Fix it".into());
    fixture.conversation.start_reply();
    fixture
        .conversation
        .streaming_reply()
        .expect("a reply was started")
        .push_text("Working on it.");
    fixture.conversation.finish_reply(Status::Done);
    fixture.transcript.plan = Some(crate::app::views::plan::LivePlan {
        chat_id: "chat".into(),
        plan: crate::tools::plan::Plan {
            explanation: None,
            steps: vec![crate::tools::plan::PlanStep {
                step: "Write the fix".into(),
                status: crate::tools::plan::StepStatus::InProgress,
            }],
            dismissed: false,
        },
        agents: 0,
    });
    let harness = fixture.harness();
    let reply = harness.get_by_label("Working on it.").rect();
    let step = harness.get_by_label("Write the fix").rect();
    let copy = harness.get_by_label("Copy").rect();
    assert!(step.top() > reply.bottom(), "the plan follows the reply");
    assert!(
        copy.top() > step.bottom(),
        "the reply's actions follow the plan"
    );
}
