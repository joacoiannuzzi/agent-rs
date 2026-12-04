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
mod persistence;
mod project_docs;
mod settings;
mod skills;
mod tasks;
mod tools;
mod turn;

use eframe::egui;

fn main() -> eframe::Result {
    logging::init();
    logging::install_panic_hook();
    logging::info!("agent-rs {} starting", env!("CARGO_PKG_VERSION"));

    let viewport = egui::ViewportBuilder::default()
        .with_title("agent-rs")
        .with_inner_size([1000.0, 720.0])
        .with_min_inner_size([520.0, 400.0]);
    let viewport = viewport.with_icon(window_icon());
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

/// The window and taskbar icon, from `assets/icon.png`. Inside a macOS app
/// bundle it is empty, which keeps eframe from putting its own egui icon in
/// the Dock, so the Dock shows the bundle's `.icns`; a bare binary
/// (`cargo run`) uses the PNG there too. An icon that fails to load is empty
/// as well.
fn window_icon() -> egui::IconData {
    #[cfg(target_os = "macos")]
    if std::env::current_exe().is_ok_and(|exe| {
        exe.components()
            .any(|part| part.as_os_str().to_string_lossy().ends_with(".app"))
    }) {
        return egui::IconData::default();
    }
    eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png")).unwrap_or_else(|e| {
        logging::warn!("Could not load the window icon: {e}");
        egui::IconData::default()
    })
}
