//! The files menu in the composer: what `@` offers. Picking a file puts
//! `@path ` in the message; picking a folder puts `@folder/`, so the menu
//! goes on to list what is inside it.

use eframe::egui::Suggestion;

use crate::mentions::rank;

/// Most paths shown in the menu at once.
const MAX_SHOWN: usize = 50;

/// The folder's paths that match what was typed after `@`, best first.
pub fn suggestions(typed: &str, paths: &[String]) -> Vec<Suggestion> {
    rank::matching(paths, typed, MAX_SHOWN + 1)
        .into_iter()
        // The folder just picked isn't offered again.
        .filter(|path| *path != typed)
        .take(MAX_SHOWN)
        .map(|path| {
            let insert = if path.ends_with('/') {
                format!("@{path}")
            } else {
                format!("@{path} ")
            };
            let suggestion = Suggestion::new(insert).content(path.to_owned());
            if path.ends_with('/') {
                suggestion.description("folder")
            } else {
                suggestion
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use eframe::egui::{self, vec2};
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    use super::*;
    use crate::app::theme;
    use crate::app::views::skill_picker;

    fn inserts(typed: &str, paths: &[&str]) -> Vec<String> {
        let paths: Vec<String> = paths.iter().map(|p| (*p).to_owned()).collect();
        suggestions(typed, &paths)
            .into_iter()
            .map(|s| s.insert)
            .collect()
    }

    #[test]
    fn files_end_with_a_space_and_folders_with_a_slash() {
        assert_eq!(
            inserts("ma", &["src/main.rs", "src/", "math/"]),
            ["@math/", "@src/main.rs "]
        );
        // After picking a folder, its contents follow, not the folder again.
        assert_eq!(inserts("src/", &["src/", "src/main.rs"]), ["@src/main.rs "]);
    }

    /// Typing `@` and part of a name opens the menu; Enter puts the path in
    /// the message.
    #[test]
    fn at_opens_the_files_menu() {
        let files: Vec<String> = ["README.md", "src/", "src/main.rs", "src/app.rs"]
            .iter()
            .map(|p| (*p).to_owned())
            .collect();
        let mut harness = Harness::builder()
            .with_size(vec2(500.0, 400.0))
            .with_context_setup(theme::apply)
            .build_ui_state(
                move |ui, text: &mut String| {
                    ui.add_space(300.0);
                    let edit = egui::TextEdit::multiline(text)
                        .hint_text("Message")
                        .desired_rows(1);
                    skill_picker::show(ui, edit, &[], &files);
                },
                String::new(),
            );
        harness.run_ok();
        harness
            .get_by_role(egui::accesskit::Role::MultilineTextInput)
            .focus();
        harness.run_ok();
        harness
            .get_by_role(egui::accesskit::Role::MultilineTextInput)
            .type_text("look at @mai");
        harness.run_ok();
        assert!(skill_picker::wants_files(&harness.ctx));
        assert!(skill_picker::is_open(&harness.ctx));
        assert!(harness.query_by_label("src/main.rs").is_some());
        assert!(harness.query_by_label("README.md").is_none());

        harness.key_press(egui::Key::Enter);
        harness.run_ok();
        assert_eq!(harness.state(), "look at @src/main.rs ");
        assert!(!skill_picker::is_open(&harness.ctx));

        // An email address opens nothing.
        harness
            .get_by_role(egui::accesskit::Role::MultilineTextInput)
            .type_text("or a@b");
        harness.run_ok();
        assert!(!skill_picker::wants_files(&harness.ctx));
        assert!(!skill_picker::is_open(&harness.ctx));
    }
}
