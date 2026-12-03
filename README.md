# agent-rs

A desktop chat app for AI agents, written in Rust with [egui](https://github.com/emilk/egui).
It signs in with your ChatGPT account (the same OAuth login the Codex CLI uses) and chats
through the ChatGPT Codex backend. Tools and the agent loop come later.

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

## Tests

```bash
cargo test
```

## Layout

```
src/
  main.rs            window setup
  backend.rs         tokio runtime; network tasks report to the UI over a channel
  conversation.rs    chat transcript model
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
  codex/
    client.rs        /responses streaming and /models against chatgpt.com/backend-api/codex
    sse.rs           server-sent events decoding
    models.rs        model list parsing
  app/
    mod.rs           AgentApp: state, events, actions
    action.rs        actions views emit
    state.rs         login, models, composer state
    theme.rs         colors, fonts, spacing
    views/           login, header, sidebar, chat, composer
```

## Session

The session is stored at `<config dir>/agent-rs/auth.json`
(`~/Library/Application Support/agent-rs/auth.json` on macOS), readable only by you.
It is separate from `~/.codex/auth.json`, so signing in here doesn't sign the Codex CLI out.
**Sign out** in the account menu deletes it.

## Chats

Each chat is saved as `<data dir>/agent-rs/chats/<id>.json`
(`~/Library/Application Support/agent-rs/chats/` on macOS), readable only by you.
After the first reply, the model names the chat (using the model's lightest reasoning
effort). Right-click a chat in the sidebar to delete it. Chats stay on disk after signing out.

## Caveat

This uses Codex's OAuth client and the ChatGPT Codex backend, which are not a public API.
They can change without notice, and using them from a third-party app may not be allowed
by OpenAI's terms. Use at your own risk.
