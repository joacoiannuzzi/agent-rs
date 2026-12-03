//! `update_plan`: the model keeps a short checklist of the steps in a task,
//! shaped like the Codex CLI tool. The app shows the latest plan above the
//! composer; the call itself only records it.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub const NAME: &str = "update_plan";

/// What the model is told after each update.
pub const UPDATED: &str = "Plan updated";

/// Steps one plan may have.
const MAX_STEPS: usize = 30;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepStatus {
    Pending,
    InProgress,
    Completed,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlanStep {
    pub step: String,
    pub status: StepStatus,
}

/// The model's latest plan for a chat.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Plan {
    /// Why the plan changed, if the model said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub explanation: Option<String>,
    pub steps: Vec<PlanStep>,
    /// The user closed it; the next update shows it again.
    #[serde(default)]
    pub dismissed: bool,
}

/// The tool's arguments, as the model sends them.
#[derive(Deserialize)]
struct Args {
    #[serde(default)]
    explanation: Option<String>,
    plan: Vec<PlanStep>,
}

impl Plan {
    /// Checks `update_plan` arguments.
    pub fn parse(arguments: &str) -> Result<Self, String> {
        let args: Args = serde_json::from_str(arguments)
            .map_err(|e| format!("Invalid {NAME} arguments: {e}"))?;
        if args.plan.is_empty() {
            return Err("The plan needs at least one step.".into());
        }
        if args.plan.len() > MAX_STEPS {
            return Err(format!(
                "The plan has too many steps; keep it to {MAX_STEPS} or fewer."
            ));
        }
        let mut steps = Vec::with_capacity(args.plan.len());
        for PlanStep { step, status } in args.plan {
            let step = step.split_whitespace().collect::<Vec<_>>().join(" ");
            if step.is_empty() {
                return Err("Every step needs a description.".into());
            }
            steps.push(PlanStep { step, status });
        }
        let in_progress = steps
            .iter()
            .filter(|s| s.status == StepStatus::InProgress)
            .count();
        if in_progress > 1 {
            return Err("At most one step can be in_progress at a time.".into());
        }
        let explanation = args
            .explanation
            .map(|e| e.trim().to_owned())
            .filter(|e| !e.is_empty());
        Ok(Self {
            explanation,
            steps,
            dismissed: false,
        })
    }

    pub fn done(&self) -> usize {
        self.steps
            .iter()
            .filter(|s| s.status == StepStatus::Completed)
            .count()
    }

    /// Every step is completed.
    pub fn is_complete(&self) -> bool {
        self.done() == self.steps.len()
    }

    /// Whether the plan shows above the composer: not after the user closed
    /// it, nor once every step is done and the turn (`running`) has ended.
    pub fn is_pinned(&self, running: bool) -> bool {
        !self.dismissed && (running || !self.is_complete())
    }

    /// The step in progress, if any.
    pub fn current(&self) -> Option<&PlanStep> {
        self.steps
            .iter()
            .find(|s| s.status == StepStatus::InProgress)
    }

    /// Progress in words, like "3 of 5 done".
    pub fn progress(&self) -> String {
        format!("{} of {} done", self.done(), self.steps.len())
    }

    /// One line for the transcript and exports.
    pub fn describe(&self) -> String {
        format!("Updated plan: {}", self.progress())
    }
}

pub fn spec() -> Value {
    json!({
        "type": "function",
        "name": NAME,
        "description": "Updates the task plan shown to the user: a short checklist of the steps \
    in a multi-step task. Send the whole plan each time, with each step `pending`, `in_progress` or \
    `completed`; at most one step can be `in_progress`. Use it for tasks with several distinct steps, \
    not for simple questions. Keep it current: mark a step completed as soon as it is done and the \
    next one in_progress. Runs at once, without asking the user.",
        "strict": false,
        "parameters": {
            "type": "object",
            "properties": {
                "explanation": { "type": "string", "description": "Optional: why the plan changed." },
                "plan": {
                    "type": "array",
                    "description": "The steps, in order.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "step": { "type": "string", "description": "What the step does, in a few words." },
                            "status": { "type": "string", "enum": ["pending", "in_progress", "completed"] },
                        },
                        "required": ["step", "status"],
                        "additionalProperties": false,
                    },
                },
            },
            "required": ["plan"],
            "additionalProperties": false,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_plan() {
        let plan = Plan::parse(
            r#"{"explanation":"  Found the bug ","plan":[
                {"step":"Read the code","status":"completed"},
                {"step":"  Fix\nthe   bug ","status":"in_progress"},
                {"step":"Run tests","status":"pending"}]}"#,
        )
        .unwrap();
        assert_eq!(plan.explanation.as_deref(), Some("Found the bug"));
        assert_eq!(plan.steps[1].step, "Fix the bug");
        assert_eq!(plan.current().unwrap().step, "Fix the bug");
        assert_eq!(plan.progress(), "1 of 3 done");
        assert_eq!(plan.describe(), "Updated plan: 1 of 3 done");
        assert!(!plan.is_complete() && !plan.dismissed);

        let blank =
            Plan::parse(r#"{"explanation":" ","plan":[{"step":"a","status":"completed"}]}"#)
                .unwrap();
        assert_eq!(blank.explanation, None);
        assert!(blank.is_complete());
    }

    #[test]
    fn rejects_bad_plans() {
        let error = |args: &str| Plan::parse(args).unwrap_err();
        assert!(error("{}").starts_with("Invalid update_plan arguments"));
        assert!(error(r#"{"plan":[{"step":"a","status":"done"}]}"#).starts_with("Invalid"));
        assert!(error(r#"{"plan":[]}"#).contains("at least one step"));
        assert!(error(r#"{"plan":[{"step":"  ","status":"pending"}]}"#).contains("description"));
        let two =
            r#"{"plan":[{"step":"a","status":"in_progress"},{"step":"b","status":"in_progress"}]}"#;
        assert!(error(two).contains("At most one"));
        let steps: Vec<Value> = (0..=MAX_STEPS)
            .map(|i| json!({"step": format!("s{i}"), "status": "pending"}))
            .collect();
        assert!(error(&json!({ "plan": steps }).to_string()).contains("too many"));
    }

    #[test]
    fn pinned_until_done_and_the_turn_ends_or_dismissed() {
        let mut plan = Plan::parse(
            r#"{"plan":[{"step":"a","status":"completed"},{"step":"b","status":"in_progress"}]}"#,
        )
        .unwrap();
        assert!(plan.is_pinned(true) && plan.is_pinned(false));
        plan.steps[1].status = StepStatus::Completed;
        assert!(plan.is_pinned(true), "still there while the turn runs");
        assert!(!plan.is_pinned(false));
        plan.steps[1].status = StepStatus::Pending;
        plan.dismissed = true;
        assert!(!plan.is_pinned(true) && !plan.is_pinned(false));
    }

    #[test]
    fn saved_plans_round_trip() {
        let mut plan = Plan::parse(r#"{"plan":[{"step":"a","status":"in_progress"}]}"#).unwrap();
        plan.dismissed = true;
        let saved = serde_json::to_string(&plan).unwrap();
        assert!(saved.contains("\"in_progress\""));
        assert_eq!(serde_json::from_str::<Plan>(&saved).unwrap(), plan);
    }
}
