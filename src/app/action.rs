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
    // Transcript
    /// Replace the user message at `index` with `text` and send it again,
    /// dropping every message after it.
    EditMessage {
        index: usize,
        text: String,
    },
    /// Drop the reply at this index (the last message) and send its prompt again.
    Regenerate(usize),
    /// Open a new chat holding a copy of the messages up to and including this index.
    BranchFrom(usize),
}
