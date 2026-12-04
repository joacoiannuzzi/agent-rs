#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod attachment;
mod auth;
mod backend;
mod chats;
mod checkpoints;
mod codex;
mod conversation;
mod fs_util;
mod hooks;
mod logging;
mod mcp;
mod mentions;
mod permissions;
mod project_docs;
mod settings;
mod skills;
mod tasks;
mod tools;

use eframe::egui;

fn main() -> eframe::Result {
    logging::init();
    logging::install_panic_hook();
    logging::info!("agent-rs {} starting", env!("CARGO_PKG_VERSION"));

    let viewport = egui::ViewportBuilder::default()
        .with_title("agent-rs")
        .with_inner_size([1000.0, 720.0])
        .with_min_inner_size([520.0, 400.0]);
    // Content runs under a transparent title bar, with the window buttons over the sidebar.
    #[cfg(target_os = "macos")]
    let viewport = viewport
        .with_fullsize_content_view(true)
        .with_titlebar_shown(false)
        .with_title_shown(false);
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    let result = eframe::run_native(
        "agent-rs",
        options,
        Box::new(|cc| Ok(Box::new(app::AgentApp::new(cc)))),
    );
    if let Err(e) = &result {
        logging::error!("The window could not run: {e}");
    }
    result
}
