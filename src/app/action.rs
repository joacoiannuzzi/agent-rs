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
    /// Shows or hides the conversation info panel on the right.
    ToggleInspector,
    Send(String),
    Stop,
    /// Take the open chat's `n`th queued message back into the message box.
    Unqueue(usize),
    ApproveTool(String),
    /// Stop a background command or sub-agent, by task id.
    StopTask(String),
    /// Hide an ended task from the task list.
    DismissTask(String),
    /// Hide every ended task of a chat from the task list, by chat id.
    ClearEndedTasks(String),
    /// Show the background tasks pane on the right; with a task id, that
    /// task's details.
    OpenTasks(Option<String>),
    /// Back from the background tasks pane to the conversation info panel.
    CloseTasks,
    /// Show the background tasks pane, or close it if it shows.
    ToggleTasks,
    /// Type text into an interactive command: task id, then the text.
    SendTaskInput(String, String),
    DenyTool(String),
    /// Open the dialog that confirms bypass mode.
    AskBypassPermissions,
    /// Switch to Ask, Auto or (once confirmed) Bypass.
    SetPermissionMode(crate::permissions::PermissionMode),
    CancelBypassPermissions,
    /// The model Auto mode checks calls with; `None` picks one.
    SetClassifierModel(Option<String>),
    /// Put text in the composer without sending it.
    Prefill(String),
    SelectModel(String),
    SelectEffort(String),
    ReloadModels,
    /// Light or dark; `None` follows the system.
    SetTheme(Option<eframe::egui::Theme>),

    // Sidebar & settings
    OpenSettings,
    CloseSettings,
    /// Text size as a zoom factor; clamped to the allowed range.
    SetZoom(f32),
    SetNotifications(bool),
    /// Turn next-message hints in the message box on or off.
    SetSuggestNext(bool),
    /// Save a chat to a file the user picks.
    ExportChat(String, crate::chats::ExportFormat),
    /// Pick a JSON export and add it as a new chat.
    ImportChat,
    /// Show the folder chats are saved in.
    RevealChatsFolder,
    /// Show the folder logs and crash reports are saved in.
    RevealLogsFolder,
    /// Close the error dialog.
    CloseAlert,
    /// Read the hooks file again.
    ReloadHooks,
    /// Open the hooks file, creating it if needed.
    OpenHooksFile,
    /// Stop the MCP servers and start the ones in the config file again.
    ReloadMcp,
    /// Open the MCP config file, creating it if needed.
    OpenMcpConfig,
    /// Show the MCP config file in Finder or Explorer.
    RevealMcpConfig,
    /// Open the settings window at the MCP servers page.
    OpenMcpSettings,
    /// Open the dialog that adds an MCP server.
    AddMcpServer,
    /// Open the dialog that edits an MCP server, by name.
    EditMcpServer(String),
    /// Save the add or edit dialog to the config file and connect.
    SaveMcpServer,
    /// Close the MCP dialog, cancelling a sign-in it waits on.
    CloseMcpDialog,
    /// Open the dialog that confirms removing an MCP server.
    AskRemoveMcpServer(String),
    RemoveMcpServer(String),
    /// Turn an MCP server on or off in the config file.
    SetMcpServerEnabled(String, bool),
    /// Stop an MCP server and start it again.
    ReconnectMcpServer(String),
    /// Sign in to a remote MCP server in the browser.
    SignInMcpServer(String),
    CancelMcpSignIn(String),
    /// Forget a remote MCP server's sign-in.
    SignOutMcpServer(String),

    // Context
    /// Summarize the open chat so far, so the summary replaces it in the model's context.
    CompactConversation,
    /// Open or close the panel showing what fills the context.
    ToggleContextPanel,
    /// Scroll the open chat to the message at this index.
    ShowMessage(usize),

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
    /// Save or forget an "always allow" rule for a project folder.
    SavedRule(super::agent::saved::RuleAction),

    // Composer
    /// Send a message with files attached; `Send` is text only.
    SendWithAttachments(String, Vec<crate::attachment::Attachment>),
    /// Open the file picker to attach files to the composer.
    PickAttachments,
    /// Show an attachment at full size, from the composer or a message.
    OpenPreview(Box<crate::attachment::Attachment>),
    ClosePreview,

    // Transcript
    /// Replace the user message at `index` with `text` and send it again,
    /// dropping every message after it.
    EditMessage {
        index: usize,
        text: String,
    },
    /// Drop the reply at this index (the last message) and send its prompt again.
    Regenerate(usize),
    /// Let the open chat's reply that paused at the round limit go on.
    ContinueTurn,
    /// Open a new chat holding a copy of the messages up to and including this index.
    BranchFrom(usize),
    /// Review or revert the files the agent's patches changed.
    Checkpoint(super::checkpoints::CheckpointAction),

    // Plan & questions
    /// Answer the question the model waits on (`ask_user`).
    AnswerQuestion {
        call_id: String,
        answer: String,
    },
    /// Hide a chat's pinned plan until the model updates it.
    DismissPlan(String),
    // Skills
    /// Look for skills again.
    RefreshSkills,
    /// Turn a skill on or off, by name.
    SetSkillEnabled(String, bool),
    /// Send AGENTS.md and CLAUDE.md files to the model, or not.
    SetProjectInstructions(bool),
    // Shell
    /// Run commands with what the shell's startup files set up, or in a
    /// plain login shell.
    SetShellStartup(bool),
    /// Read the shell's startup files again.
    RefreshShellSnapshot,
    // Computer use
    /// Offer the model the `computer` tool, or not.
    SetComputerUse(bool),
}
