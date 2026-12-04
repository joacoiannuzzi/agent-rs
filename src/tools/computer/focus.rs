//! Keeps agent-rs from getting the mouse and keyboard meant for another app.
//! Approving a computer action clicks agent-rs, which brings it to the front;
//! before the action runs, the app that was in front after the previous
//! action is brought back. macOS only; elsewhere the window manager decides.

/// Notes which app is in front after an action, unless it is agent-rs.
#[cfg(target_os = "macos")]
pub fn remember_front() {
    if let Some(pid) = front_pid().filter(|pid| *pid != own_pid()) {
        set_remembered(Some(pid));
    }
}

/// Brings back the app remembered by `remember_front` when agent-rs is in
/// front. Returns whether agent-rs is still in front afterwards.
#[cfg(target_os = "macos")]
pub fn give_back_focus() -> bool {
    use objc2_app_kit::{NSApplicationActivationOptions, NSRunningApplication};
    use std::time::{Duration, Instant};

    let own = own_pid();
    if front_pid() != Some(own) {
        return false;
    }
    let Some(app) = remembered()
        .and_then(NSRunningApplication::runningApplicationWithProcessIdentifier)
        .filter(|app| !app.isTerminated())
    else {
        return true;
    };
    if !app.activateWithOptions(NSApplicationActivationOptions::empty()) {
        return true;
    }
    let start = Instant::now();
    while front_pid() == Some(own) && start.elapsed() < Duration::from_millis(ACTIVATE_WAIT_MS) {
        std::thread::sleep(Duration::from_millis(20));
    }
    // The app's windows take a moment to be ready for input once it is active;
    // Stage Manager animates them into place.
    std::thread::sleep(Duration::from_millis(SETTLE_AFTER_ACTIVATE_MS));
    front_pid() == Some(own)
}

/// How long to wait for the remembered app to come to the front.
#[cfg(target_os = "macos")]
const ACTIVATE_WAIT_MS: u64 = 1000;
/// How long its windows get to settle once it is in front.
#[cfg(target_os = "macos")]
const SETTLE_AFTER_ACTIVATE_MS: u64 = 700;

#[cfg(target_os = "macos")]
static REMEMBERED: std::sync::Mutex<Option<i32>> = std::sync::Mutex::new(None);

#[cfg(target_os = "macos")]
fn remembered() -> Option<i32> {
    REMEMBERED.lock().map(|pid| *pid).unwrap_or(None)
}

#[cfg(target_os = "macos")]
fn set_remembered(pid: Option<i32>) {
    if let Ok(mut remembered) = REMEMBERED.lock() {
        *remembered = pid;
    }
}

#[cfg(target_os = "macos")]
fn front_pid() -> Option<i32> {
    objc2_app_kit::NSWorkspace::sharedWorkspace()
        .frontmostApplication()
        .map(|app| app.processIdentifier())
}

#[cfg(target_os = "macos")]
fn own_pid() -> i32 {
    objc2_app_kit::NSRunningApplication::currentApplication().processIdentifier()
}

#[cfg(not(target_os = "macos"))]
pub fn remember_front() {}

/// Elsewhere agent-rs can't tell which app is in front, so it never claims to be.
#[cfg(not(target_os = "macos"))]
pub fn give_back_focus() -> bool {
    false
}
