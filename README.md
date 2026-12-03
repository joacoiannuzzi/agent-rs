# agent-rs

A desktop chat app for AI agents, written in Rust with [egui](https://github.com/emilk/egui).
It signs in with your ChatGPT account (the same OAuth login the Codex CLI uses) and chats
through the ChatGPT Codex backend. The model can run shell commands and edit files with
patches (Codex's `apply_patch` format), which you approve one by one, read files, list
directories, search file contents, and search the web.

## Run

```bash
cargo run --release
```

Click **Sign in with ChatGPT**, finish the login in your browser, then pick a model and
reasoning effort in the header.

On macOS, if linking fails with `cc` exit status 69, accept the Xcode license once:

```bash
sudo xcodebuild -license accept
```

or build with the Command Line Tools instead:

```bash
DEVELOPER_DIR=/Library/Developer/CommandLineTools cargo run --release
```

## Checks

`scripts/check.sh` runs everything a commit must pass: `cargo fmt --check`,
`cargo clippy` with warnings as errors, and `cargo test`.

```bash
scripts/check.sh
```

A pre-commit hook runs the same script. Turn it on once per clone:

```bash
git config core.hooksPath .githooks
```

Skip it for a single commit with `git commit --no-verify`.

## Layout

```
src/
  main.rs            window setup
  backend.rs         tokio runtime; network tasks report to the UI over a channel
  conversation.rs    chat transcript model
  attachment.rs      files and images attached to messages
  fs_util.rs         private atomic file writes
  settings.rs        saved preferences (model, effort; never credentials)
  auth/
    oauth.rs         PKCE login, localhost:1455 callback, token exchange and refresh
    storage.rs       session file (0600, atomic writes)
    tokens.rs        tokens, JWT claims, account info
    mod.rs           AuthStore: load, refresh, login, sign out
  chats/
    mod.rs           saved chats: titles, ordering, create/delete
    store.rs         one JSON file per chat
    groups.rs        sidebar date groups (Today, Yesterday, …)
    export.rs        Markdown and JSON export, JSON import
  codex/
    input.rs         conversation to Responses API input items
    compact.rs       conversation summaries that replace older messages
    usage.rs         token usage per reply
    client.rs        /responses streaming and /models against chatgpt.com/backend-api/codex
    sse.rs           server-sent events decoding
    models.rs        model list parsing
  tools/
    shell.rs         exec_command: runs a command in your login shell
    patch.rs         apply_patch: parses and applies Codex-format patches
    files.rs         read_files, list_dir, grep_files: read-only, no approval
  permissions/
    mod.rs           permission modes (Ask, Auto, Bypass), calls to check
    lex.rs           small shell lexer for the rules
    rules.rs         Auto mode's local rules: read-only commands, risky patterns
    classifier.rs    Auto mode's model check: prompt, model choice, answer parsing
  app/
    mod.rs           AgentApp: state, events, actions
    agent.rs         agent loop: model rounds, tool approval, results
    agent/auto.rs    Auto mode in the loop: rules, classifier requests, results
    settings_ui.rs   settings window, text size, export/import, notifications
    context.rs       token usage, context meter, compaction
    workspace.rs     each chat's folder, approval shortcuts
    composer_state.rs  prompt history, attachments, Esc to stop
    transcript.rs    edit, regenerate and branch
    action.rs        actions views emit
    state.rs         login, models, composer state
    theme.rs         colors, fonts, spacing
    views/           login, header, sidebar, chat (+ chat/: find, buttons, time),
                     composer, attachments, context meter, settings
```

## Shell tool

`exec_command` is shaped like the Codex CLI's tool of the same name. The model may call
several tools in one round when the model supports it (most do); each command still waits
for its own approval, and the next round starts once all of them have a result.
Each command shows up in the chat with **Run** and **Deny** buttons; nothing runs until you
click Run. ⌘Enter (Ctrl+Enter) runs, and Escape denies, the first command waiting.
**Always allow** runs a command and, for the rest of that chat, runs the exact same command
in the same folder without asking (patches always ask). The approval menu next to the
message box (**Ask before commands**) switches to Auto or Bypass mode; Bypass asks for a
confirmation first. In Bypass mode, commands run as soon as the model asks, are marked
*auto-approved*, and the model is told approval is off. The mode lasts until you change it
or quit; it is never saved, so every launch starts by asking. See
[Auto mode](#auto-mode) for the middle ground. Commands run in your login shell (`$SHELL -lc`), from the chat's folder unless
the model picks another `workdir`, with no stdin and a 120-second timeout (the model may ask
for up to 10 minutes). Their output shows in the chat as it arrives. The model sees up to 16 KB of output; longer output keeps its start
and end. A turn stops after 50 rounds of tool calls. **Stop** ends the turn and kills any
running command.

## Auto mode

In Auto mode (**Auto-approve safe commands** in the approval menu), each command or patch
that would wait for you is checked first:

1. **Read-only commands run at once**, with no model call: `ls`, `cat`, `head`, `grep`,
   `rg`, `find`, `wc`, `diff`, `pwd` and other inspection tools (without options that
   write files or run commands, like `find -exec` or `sort -o`), and read-only git
   (`status`, `diff`, `log`, `show`, `blame`, listing branches…). Every part of the line
   must read: no `$(…)`, no `VAR=value`, no redirects except to `/dev/null`. Build and test
   commands (`cargo test`, `npm test`, `make`) run project code, so they are not on this list.
2. **Clearly risky calls always ask**: `sudo`; disk, system and account tools; recursive
   `rm` of a broad path (home, `/`, the chat folder itself, `*`) or of a path it can't work
   out; deleting or writing outside the chat folder (temporary folders aside); recursive
   `chmod`/`chown`; `curl … | sh`; `git push --force`, `reset --hard`, `clean -f`,
   `branch -D` and the like; and anything naming credentials (`~/.ssh`, `.env`, `.aws`,
   keys, session files).
3. **Everything else goes to a fast model** (Settings → Chats → Auto mode; by default the
   first "mini" model offered, else the current one) at its lowest effort, with the call,
   its folder and your last two messages. It answers allow or ask with a short reason.
   Errors, unclear answers and checks that take over 10 seconds ask.

Allowed calls run marked *auto-approved*, with the reason on the card; the rest wait for
you with the reason shown. Checks count against your ChatGPT plan's usage like chat
messages. The model is told that some calls run without you seeing them first.

## Folders

Each chat works in a folder, shown at the top right. Click it to choose another folder,
pick a recent one, make it the default for new chats, or reveal it in Finder or Explorer.
Changing it mid-chat applies from the next command. Chats without a folder of their own use
the default, and without a default, your home directory.

## File tools

`read_files` (numbered lines, one file or up to 20 at once, read in pieces with `offset`
and `limit`), `list_dir` (up to
4 levels) and `grep_files` (literal text, optional `*.rs`-style filter) only read, so they
run without asking, even with approval on. They skip binary files, and the walking tools
skip hidden directories, `.git`, `node_modules` and `target`. Relative paths start at the
chat's folder. Note that the model can read any file your user account can,
and what it reads is sent to the model.

## Session

The session is stored at `<config dir>/agent-rs/auth.json`
(`~/Library/Application Support/agent-rs/auth.json` on macOS), readable only by you.
It is separate from `~/.codex/auth.json`, so signing in here doesn't sign the Codex CLI out.
**Sign out** in the account menu deletes it.

## Chats

Each chat is saved as `<data dir>/agent-rs/chats/<id>.json`
(`~/Library/Application Support/agent-rs/chats/` on macOS), readable only by you.
After the first reply, the model names the chat (using the model's lightest reasoning
effort). Right-click a chat in the sidebar, or click its `…` button or the title in the
header, to pin, rename, copy it as Markdown, export it as Markdown or JSON, or delete it
(deleting asks first). Pinned chats stay at the top; the rest are grouped by when they were
last used (Today, Yesterday, Previous 7 days, Previous 30 days, then by month and year).
The search box above the list (⌘K / Ctrl+K) filters chats by title and message text;
Escape clears it. **Import chat…** in the account menu or Settings adds a JSON export as a
new chat. Chats stay on disk after signing out.

## Settings

**Settings** (⌘, / Ctrl+, or the account menu) has the theme, text size (80% to 150%; also
⌘= / ⌘- / ⌘0), the model and reasoning effort, the Auto mode model, notifications, a list of keyboard shortcuts,
and where chats are saved. With notifications on, a reply that finishes or a command that
needs approval while the window is in the background shows a system notification and asks
for attention in the Dock or taskbar.

## Context

Each finished reply shows the tokens it used (hover for cached and reasoning tokens). The
ring beside the model picker shows how full the model's context window was at the latest
reply; it turns amber at 75% and red at 90%. The window comes from the model list
(`context_window` scaled by `effective_context_window_percent`, as the Codex CLI does), or a
per-model fallback in `codex/models.rs`. Click the ring to **Compact conversation**: the model
writes a handoff summary that replaces the older messages in what it is sent next (the
transcript keeps them, with an *Earlier messages summarized* divider). Sending compacts
automatically first once the latest reply passed 85% of the window. The summary is saved
with the chat.

## Composer

Enter sends, Shift+Enter starts a new line. Up and Down walk through the prompts sent in
the open chat (Up from the first line, Down from the last; going past the newest brings
back what you were typing). Esc stops a streaming reply, like the Stop button.

Attach files with the **+** button, by dropping them on the window, or by pasting an image.
PNG, JPEG, GIF and WebP images (up to 20 MB) go to the model as images; other files are
inlined into the message as text, up to 200 KB each. Binary files are refused. Attachments
are saved with the chat, images included.

## Caveat

This uses Codex's OAuth client and the ChatGPT Codex backend, which are not a public API.
They can change without notice, and using them from a third-party app may not be allowed
by OpenAI's terms. Use at your own risk.
