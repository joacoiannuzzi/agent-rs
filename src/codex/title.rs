//! Asking the model for a short chat title.

/// Developer prompt for title requests.
pub const TITLE_PROMPT: &str = "You name chats in a chat app. Given the start of a \
conversation, reply with a short title of 2 to 6 words that says what it is about, in the \
language of the user's message. Reply with the title only: no quotes, no Markdown, no \
trailing period.";

/// How much of each message the title request sees.
pub const TITLE_CONTEXT_CHARS: usize = 2000;

const TITLE_MAX_CHARS: usize = 60;

/// What a title is generated from: the first exchange of a chat.
pub struct TitleRequest {
    pub model: String,
    pub effort: Option<String>,
    pub user_message: String,
    pub reply: String,
}

/// Turns the model's answer into a title, or `None` if nothing usable is left.
pub fn clean_title(raw: &str) -> Option<String> {
    let line = raw.lines().map(str::trim).find(|l| !l.is_empty())?;
    let line = line
        .trim_start_matches(['#', '*', '-', ' '])
        .strip_prefix("Title:")
        .map_or(line.trim_start_matches(['#', '*', '-', ' ']), str::trim);
    let title = line
        .trim_matches(|c: char| matches!(c, '"' | '\'' | '`' | '*' | '“' | '”' | '«' | '»'))
        .trim_end_matches(['.', '。'])
        .trim();
    if title.is_empty() {
        return None;
    }
    if title.chars().count() <= TITLE_MAX_CHARS {
        return Some(title.to_owned());
    }
    let cut: String = title.chars().take(TITLE_MAX_CHARS - 1).collect();
    Some(format!("{}…", cut.trim_end()))
}

/// The first `max` characters of `text`.
pub fn clip(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_model_titles() {
        assert_eq!(
            clean_title("\"Rust async basics\"").as_deref(),
            Some("Rust async basics")
        );
        assert_eq!(
            clean_title("Title: Trip to Rome.\n").as_deref(),
            Some("Trip to Rome")
        );
        assert_eq!(
            clean_title("## **Recetas de pasta**").as_deref(),
            Some("Recetas de pasta")
        );
        assert_eq!(clean_title("  \n \"\" "), None);
        let long = clean_title(&"word ".repeat(30)).unwrap();
        assert!(long.chars().count() <= TITLE_MAX_CHARS && long.ends_with('…'));
    }
}
