//! The Skills page of the settings window: the skills found, where each one
//! comes from, a switch for each, and the folders that couldn't be read.

use std::path::Path;

use eframe::egui::{self, Align, Layout, RichText};

use crate::app::action::Action;
use crate::app::theme;
use crate::app::workspace::reveal_label;
use crate::skills::{Catalog, Skill, cut_chars};

/// Descriptions are cut to this many characters.
const DESCRIPTION_CHARS: usize = 200;

pub struct SkillsProps<'a> {
    pub catalog: &'a Catalog,
    /// A scan is running.
    pub scanning: bool,
    /// The chat folder project skills come from.
    pub workdir: Option<&'a Path>,
    /// Names of skills turned off.
    pub disabled: &'a [String],
}

pub fn show(ui: &mut egui::Ui, props: &SkillsProps<'_>, actions: &mut Vec<Action>) {
    ui.horizontal(|ui| {
        ui.label(RichText::new("Skills").size(15.0).strong());
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui
                .add_enabled(!props.scanning, egui::Button::new("Refresh"))
                .on_hover_text("Look for skills again")
                .clicked()
            {
                actions.push(Action::RefreshSkills);
            }
            if props.scanning {
                ui.spinner();
            }
        });
    });
    hint(
        ui,
        "Skills are folders with a SKILL.md file of instructions. The model loads one when a \
         task matches its description, or type / at the start of a message to use one.",
    );
    hint(
        ui,
        "Found in ~/.agents/skills, ~/.claude/skills and ~/.codex/skills, and in the chat \
         folder's .agents/skills and .claude/skills. A project skill replaces a user skill \
         with the same name.",
    );
    if let Some(dir) = props.workdir {
        hint(ui, &format!("Chat folder: {}", dir.display()));
    }
    ui.add_space(8.0);

    if props.catalog.skills.is_empty() {
        let text = if props.scanning {
            "Looking for skills…"
        } else {
            "No skills found."
        };
        hint(ui, text);
    }
    for skill in &props.catalog.skills {
        skill_row(ui, skill, props.disabled, actions);
    }

    if !props.catalog.shadowed.is_empty() {
        ui.add_space(10.0);
        ui.label(RichText::new("Not used").strong());
        hint(
            ui,
            "Another skill with the same name takes priority over these.",
        );
        for skill in &props.catalog.shadowed {
            ui.horizontal(|ui| {
                ui.label(RichText::new(&skill.name).color(theme::muted(ui.visuals())));
                path_label(ui, &skill.dir);
            });
        }
    }

    if !props.catalog.errors.is_empty() {
        ui.add_space(10.0);
        ui.label(RichText::new("Couldn't read").strong());
        for error in &props.catalog.errors {
            ui.label(RichText::new(&error.error).color(ui.visuals().error_fg_color));
            path_label(ui, &error.path);
        }
    }
}

/// One skill: a switch with its name, where it comes from, its description and folder.
fn skill_row(ui: &mut egui::Ui, skill: &Skill, disabled: &[String], actions: &mut Vec<Action>) {
    let mut on = !disabled.contains(&skill.name);
    ui.horizontal(|ui| {
        if ui
            .checkbox(&mut on, RichText::new(&skill.name).strong())
            .changed()
        {
            actions.push(Action::SetSkillEnabled(skill.name.clone(), on));
        }
        ui.label(
            RichText::new(skill.source.label())
                .small()
                .color(theme::muted(ui.visuals())),
        );
    });
    ui.indent(("skill", &skill.dir), |ui| {
        if !skill.description.is_empty() {
            let description = skill.description.split_whitespace().collect::<Vec<_>>();
            ui.label(RichText::new(cut_chars(&description.join(" "), DESCRIPTION_CHARS)).small());
        }
        ui.horizontal(|ui| {
            if ui
                .small_button(reveal_label())
                .on_hover_text("Open the skill's folder")
                .clicked()
            {
                actions.push(Action::RevealWorkdir(skill.dir.clone()));
            }
            path_label(ui, &skill.dir);
        });
    });
    ui.add_space(4.0);
}

fn path_label(ui: &mut egui::Ui, path: &Path) {
    let text = path.display().to_string();
    ui.add(
        egui::Label::new(
            RichText::new(&text)
                .small()
                .monospace()
                .color(theme::muted(ui.visuals())),
        )
        .truncate(),
    )
    .on_hover_text(text);
}

fn hint(ui: &mut egui::Ui, text: &str) {
    ui.label(
        RichText::new(text)
            .small()
            .color(theme::muted(ui.visuals())),
    );
}
