/// Something the user asked for. Views return these; `AgentApp` applies them.
pub enum Action {
    SignIn,
    CancelSignIn,
    OpenUrl(String),
    SignOut,
    NewChat,
    SelectChat(String),
    DeleteChat(String),
    ToggleSidebar,
    Send(String),
    Stop,
    ApproveTool(String),
    DenyTool(String),
    /// Open the dialog that confirms bypass mode.
    AskBypassPermissions,
    SetBypassPermissions(bool),
    CancelBypassPermissions,
    /// Put text in the composer without sending it.
    Prefill(String),
    SelectModel(String),
    SelectEffort(String),
    ReloadModels,
    /// Light or dark; `None` follows the system.
    SetTheme(Option<eframe::egui::Theme>),
}
