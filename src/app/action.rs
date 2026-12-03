/// Something the user asked for. Views return these; `AgentApp` applies them.
pub enum Action {
    SignIn,
    CancelSignIn,
    OpenUrl(String),
    SignOut,
    NewChat,
    SelectChat(String),
    /// Open the dialog that confirms deleting a chat.
    AskDeleteChat(String),
    DeleteChat(String),
    /// Open the dialog that renames a chat.
    AskRenameChat(String),
    RenameChat(String),
    SetPinned(String, bool),
    /// Close the rename or delete dialog.
    CloseChatDialog,
    /// Focus the chat search, opening the sidebar if needed.
    FocusSearch,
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
    // Workspace & tools
    /// Pick the open chat's folder with the system folder picker.
    ChooseWorkdir,
    /// Work in this folder in the open chat.
    SetWorkdir(std::path::PathBuf),
    /// Start new chats in this folder.
    SetDefaultWorkdir(std::path::PathBuf),
    /// Show this folder in Finder or Explorer.
    RevealWorkdir(std::path::PathBuf),
    /// Run a shell command now, and its exact repeats in the same folder
    /// without asking for the rest of the chat.
    AlwaysAllowTool(String),
    /// Forget the commands always allowed in the open chat.
    ClearAllowedCommands,
}
