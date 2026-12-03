//! The Auto mode settings: which model checks calls, and what that costs.

use eframe::egui::{self, RichText};

use super::{SettingsProps, heading, hint};
use crate::app::action::Action;
use crate::app::state::ModelsState;
use crate::app::theme;
use crate::permissions::classifier;

pub(super) fn show(ui: &mut egui::Ui, props: &SettingsProps<'_>, actions: &mut Vec<Action>) {
    heading(ui, "Auto mode");
    if let ModelsState::Ready(models) = props.models {
        let chosen = props.settings.classifier_model.as_deref();
        let picked = classifier::pick_model(models, chosen, &props.settings.model);
        let label = match (chosen.and_then(|slug| props.models.find(slug)), picked) {
            (Some(model), _) => model.display_name.clone(),
            (None, Some(model)) => format!("Automatic ({})", model.display_name),
            (None, None) => "Automatic".to_owned(),
        };
        let response = theme::dropdown_button(ui, RichText::new(label), 240.0);
        theme::popup_above(&response, egui::Popup::menu(&response), |ui| {
            egui::ScrollArea::vertical()
                .max_height(300.0)
                .show(ui, |ui| {
                    ui.set_min_width(200.0);
                    let automatic = chosen.is_none_or(|slug| props.models.find(slug).is_none());
                    if theme::menu_item(ui, None, "Automatic", automatic).clicked() && !automatic {
                        actions.push(Action::SetClassifierModel(None));
                    }
                    for model in models {
                        let selected = chosen == Some(model.slug.as_str());
                        if theme::menu_item(ui, None, &model.display_name, selected).clicked()
                            && !selected
                        {
                            actions.push(Action::SetClassifierModel(Some(model.slug.clone())));
                        }
                    }
                });
        });
    }
    hint(
        ui,
        "In Auto mode (pick it next to the message box), read-only commands run at once and \
         clearly risky ones always ask. This model checks the rest, at its lowest effort, and \
         runs what looks safe and fits your request. Automatic picks the smallest model offered.",
    );
    hint(
        ui,
        "Each check is a small request that counts against your ChatGPT plan's usage, like \
         chat messages do.",
    );
}
