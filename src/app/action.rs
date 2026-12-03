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
    /// Put text in the composer without sending it.
    Prefill(String),
    SelectModel(String),
    SelectEffort(String),
    ReloadModels,
}
