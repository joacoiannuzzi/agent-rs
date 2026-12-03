//! `ask_user`: the model asks the user a question with a few short answers
//! to pick from. The turn waits until the user picks one, types an answer,
//! or stops the reply.

use serde::Deserialize;
use serde_json::{Value, json};

pub const NAME: &str = "ask_user";

/// What the model is told when the turn ends before the user answers.
pub const NOT_ANSWERED: &str = "The user didn't answer the question: the reply was stopped.";

/// Options a question may offer.
pub const MAX_OPTIONS: usize = 4;
const MIN_OPTIONS: usize = 2;
const MAX_OPTION_CHARS: usize = 80;

/// A question waiting for the user.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Question {
    pub question: String,
    pub options: Vec<String>,
    /// The user may type an answer that isn't one of the options.
    #[serde(default)]
    pub allow_other: bool,
}

impl Question {
    /// Checks `ask_user` arguments.
    pub fn parse(arguments: &str) -> Result<Self, String> {
        let mut question: Question = serde_json::from_str(arguments)
            .map_err(|e| format!("Invalid {NAME} arguments: {e}"))?;
        question.question = question.question.trim().to_owned();
        if question.question.is_empty() {
            return Err("The question is empty.".into());
        }
        let count = question.options.len();
        if !(MIN_OPTIONS..=MAX_OPTIONS).contains(&count) {
            return Err(format!(
                "Give {MIN_OPTIONS} to {MAX_OPTIONS} options; this call has {count}."
            ));
        }
        for option in &mut question.options {
            *option = option.split_whitespace().collect::<Vec<_>>().join(" ");
            if option.is_empty() {
                return Err("Every option needs text.".into());
            }
            if option.chars().count() > MAX_OPTION_CHARS {
                return Err(format!(
                    "Keep each option short, under {MAX_OPTION_CHARS} characters."
                ));
            }
        }
        for (index, option) in question.options.iter().enumerate() {
            if question.options[..index].contains(option) {
                return Err(format!("The option `{option}` is listed twice."));
            }
        }
        Ok(question)
    }
}

/// What the model is told when the user answers with `answer`.
pub fn answer_result(answer: &str) -> String {
    format!("The user chose: {answer}")
}

pub fn spec() -> Value {
    json!({
        "type": "function",
        "name": NAME,
        "description": "Asks the user a question and waits for the answer. The user sees the \
    question with one button per option, and can also reply in their own words. Use it only when you \
    need a decision from the user that you can't reasonably make yourself, such as choosing between \
    approaches that trade off differently or confirming something ambiguous; don't use it for things \
    you can find out or decide on your own. Give 2 to 4 short options. The result says what the user \
    chose.",
        "strict": false,
        "parameters": {
            "type": "object",
            "properties": {
                "question": { "type": "string", "description": "The question, in one or two sentences." },
                "options": {
                    "type": "array",
                    "items": { "type": "string" },
                    "minItems": MIN_OPTIONS,
                    "maxItems": MAX_OPTIONS,
                    "description": "2 to 4 short answers to pick from, a few words each.",
                },
                "allow_other": { "type": "boolean", "description": "Also offer a field for a typed answer. Defaults to false." },
            },
            "required": ["question", "options"],
            "additionalProperties": false,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_question() {
        let q = Question::parse(
            r#"{"question":" Which database? ","options":["SQLite","  Postgres\n"],"allow_other":true}"#,
        )
        .unwrap();
        assert_eq!(q.question, "Which database?");
        assert_eq!(q.options, ["SQLite", "Postgres"]);
        assert!(q.allow_other);
        let q = Question::parse(r#"{"question":"Go?","options":["Yes","No"]}"#).unwrap();
        assert!(!q.allow_other);
        assert_eq!(answer_result("Yes"), "The user chose: Yes");
    }

    #[test]
    fn rejects_bad_questions() {
        let error = |args: &str| Question::parse(args).unwrap_err();
        assert!(error(r#"{"options":["a","b"]}"#).starts_with("Invalid ask_user arguments"));
        assert!(error(r#"{"question":" ","options":["a","b"]}"#).contains("empty"));
        assert!(error(r#"{"question":"q","options":["a"]}"#).contains("this call has 1"));
        assert!(error(r#"{"question":"q","options":["a","b","c","d","e"]}"#).contains("has 5"));
        assert!(error(r#"{"question":"q","options":["a"," "]}"#).contains("needs text"));
        assert!(error(r#"{"question":"q","options":["a","a "]}"#).contains("twice"));
        let long = json!({"question": "q", "options": ["a", "b".repeat(81)]}).to_string();
        assert!(error(&long).contains("short"));
    }
}
