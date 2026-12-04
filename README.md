# agent-rs

A desktop chat app for AI agents, written in Rust with [egui](https://github.com/emilk/egui).
It signs in with your ChatGPT account (the same OAuth login the Codex CLI uses) and chats
through the ChatGPT Codex backend. The model can run shell commands and edit files with
patches (Codex's `apply_patch` format), which you approve one by one, read files, look at
images, list directories, search file contents, and search the web. With computer use
turned on in Settings, it can also see your screen and use the mouse and keyboard. Type `/` in the
message box to invoke a skill, or `@` to mention a file in the chat's folder: mentioned
files are attached to the message, up to 20 files and 25 MB. Paths with spaces can't be
mentioned, and in an answer to a question the model asked, a mention stays plain text.

## Download

Each `v*` tag publishes a [GitHub Release](../../releases) with a macOS app
(`agent-rs-<version>-macos-universal.zip`, Apple silicon and Intel) and a Linux x86_64
binary (`agent-rs-<version>-linux-x86_64.tar.gz`). Unzip the app and move `agent-rs.app` to
Applications. Unless the release was signed and notarized, macOS blocks it the first time:
open it once, then click **Open Anyway** in System Settings → Privacy & Security. The Linux
binary needs an X11 or Wayland desktop; it loads those libraries when it starts.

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

### Running a second copy

Only one copy of the app can use a data folder at a time. The first one locks
`agent-rs.lock` in the data folder (`~/Library/Application Support/agent-rs/` on macOS)
until it quits; a second one started on the same folder shows **agent-rs is already
running** with the folder's path and closes without loading any chats, since two copies
would overwrite each other's chat files.

To run a development build next to your everyday copy, give it a folder of its own with
`AGENT_RS_DATA_DIR`:

```bash
AGENT_RS_DATA_DIR=/tmp/agent-rs-dev cargo run
```

With the variable set, everything the app keeps goes in that one folder instead of the OS
folders described below: chats, checkpoints, the session (`auth.json`), MCP settings and
sign-ins (`mcp.json`, `mcp-auth.json`), hooks, saved permission rules, logs, shell
snapshots and the window and settings state (`app.ron`). The build starts signed out and
with no MCP servers or hooks; copy files over from the usual folders to bring them along.
A relative path is taken from the folder the app starts in.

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

GitHub Actions runs the same script on pushes to `main` and on pull requests
(`.github/workflows/check.yml`) on macOS and Ubuntu, and `cargo clippy` and `cargo test`
on Windows. Ubuntu installs the few system packages eframe needs first.

`.github/workflows/release.yml` builds the release files when a `v*` tag is pushed (or
when run by hand, keeping them as workflow artifacts without making a release). It signs
and notarizes the macOS app when the `APPLE_CERTIFICATE` (a base64 `.p12` holding a
Developer ID Application certificate), `APPLE_CERTIFICATE_PASSWORD`, `APPLE_ID`,
`APPLE_TEAM_ID` and `APPLE_APP_PASSWORD` (an app-specific password) secrets are set, and
skips those steps otherwise. To build the app bundle locally:

```bash
scripts/bundle-macos.sh           # target/bundle/agent-rs.app, arm64 + x86_64
scripts/bundle-macos.sh --native  # this Mac's architecture only, quicker
```

The universal build needs both Rust targets:
`rustup target add aarch64-apple-darwin x86_64-apple-darwin`. The bundle gets an ad-hoc
signature, which changes with every build, so macOS forgets permissions such as
Accessibility and Screen Recording after a rebuild. To keep them, sign with an identity
from your keychain (`security find-identity -v -p codesigning` lists them):
`AGENT_RS_SIGN_IDENTITY="Apple Development: …" scripts/bundle-macos.sh --native`.

The app icon is drawn in `assets/icon.svg`. After changing it, run
`scripts/make-icon.sh` (it needs `rsvg-convert`, from `brew install librsvg`) to render
`assets/icon.icns`, which the bundle uses, and `assets/icon.png`, the window icon on Linux
and Windows; both are checked in so builds need no SVG renderer.

## Layout

```
assets/
  icon.svg           the app icon; icon.icns and icon.png are rendered from it
scripts/
  check.sh           fmt, clippy and tests, as the pre-commit hook and CI run them
  bundle-macos.sh    builds target/bundle/agent-rs.app
  make-icon.sh       renders assets/icon.svg to icon.icns and icon.png
src/
  main.rs            logging and the panic hook, the instance lock, window setup and icon
  app_dirs.rs        where files are kept: the OS folders, or AGENT_RS_DATA_DIR for all
  instance_lock.rs   locks the data folder so a second copy on it says so and quits
  backend.rs         tokio runtime; network tasks report to the UI over a channel
  backend/
    tool_events.rs   tool results paired with their original turn and call
    foreground.rs    foreground cancellation and patch effects that survive aborted waiters
    effects.rs       tracks file-effect producers until shutdown has drained their events
  turn.rs            UI-independent turn identities, rounds and terminal transitions
  persistence.rs     ordered disk workers, repaint notifications and draining shutdown
  conversation.rs    chat transcript model
  attachment.rs      files and images attached to messages
  fs_util.rs         private atomic file writes
  logging.rs         log file (0600, rotated at 5 MB), error!/warn!/info!, crash reports
  settings.rs        saved preferences (model, effort; never credentials)
  project_docs.rs    AGENTS.md / CLAUDE.md discovery, size limit, the prompt section
  mentions/
    mod.rs           @path mentions: the one being typed, resolving inside the folder, attaching
    rank.rs          fuzzy ranking of the folder's paths for the @ menu
  auth/
    oauth.rs         PKCE login, loopback callback (shared with MCP sign-in), token exchange and refresh
    storage.rs       session file (0600, atomic writes)
    tokens.rs        tokens, JWT claims, account info
    mod.rs           AuthStore: load, refresh, login, sign out
  chats/
    mod.rs           saved chats: titles, ordering, create/delete
    store.rs         one JSON file per chat
    worker.rs        ordered snapshots, startup loading and acknowledged deletion
    worker/tests.rs  slow/failing storage, ordering, shutdown and private-file regressions
    groups.rs        sidebar date groups (Today, Yesterday, …)
    export.rs        Markdown and JSON export, JSON import
  codex/
    input.rs         conversation to Responses API input items
    compact.rs       conversation summaries that replace older messages
    hint.rs          guessing the user's next message
    usage.rs         token usage per reply
    client.rs        /responses streaming and /models against chatgpt.com/backend-api/codex
    retry.rs         retrying failed requests: which failures, backoff, Retry-After
    sse.rs           server-sent events decoding
    models.rs        model list parsing
  mcp/
    mod.rs           events from the runtime, timeouts, what the rest of the app uses
    server.rs        one configured server: its status, tools and sign-in in progress
    connect.rs       starting a connection: spawn or reach the server, handshake, hooks
    manager/mod.rs   McpManager: the servers, reloading and syncing the config, quitting
    manager/events.rs  applying events: servers starting and closing, tool lists, sign-ins
    manager/sign_in.rs  signing in to and out of remote servers
    manager/tools.rs the connected tools: function names, specs, the model's note, calls
    config.rs        mcp.json: the "mcpServers" config file, ${VAR} expansion
    edit.rs          writing mcp.json from settings, keeping what it doesn't cover
    client.rs        JSON-RPC (stdio or HTTP): initialize, tools/list, tools/call
    http/mod.rs      HTTP transport: delivering messages, headers and tokens, retries
    http/streamable.rs  Streamable HTTP sessions: headers, restarts, the GET stream, ending
    http/sse.rs      the older HTTP+SSE transport: its event stream and message endpoint
    http/response.rs answers as JSON or event streams, error text
    oauth.rs         discovery (RFC 9728, 8414), client registration (7591), tokens
    signin.rs        signing in to a remote server in the browser
    auth.rs          mcp-auth.json: per-server clients and tokens, refreshing
    names.rs         mcp__<server>__<tool> function names
    output.rs        tool results as text for the model and the chat
    shared.rs        the connected tools, copied for a sub-agent to call
  tools/
    call.rs          shared decoding and normalization of main-agent and sub-agent tool calls
    call/tests.rs    wire formats, malformed calls and workdir normalization
    shell.rs         exec_command: runs a command in your shell
    shell_env/       shell snapshot: what ~/.zshrc or ~/.bashrc sets up, captured once
                     per run (mod.rs: sharing it, wrapping commands; capture.rs:
                     running the shell, turning its output into a script)
    patch.rs         apply_patch: parses and applies Codex-format patches
    files.rs         read_files, list_dir, grep_files: read-only, no approval
    image.rs         view_image: shows the model an image file, no approval
    plan.rs          update_plan: the model's task checklist
    ask.rs           ask_user: a question with options to pick from
    ui.rs            tools the app answers itself (plan, ask): no approval
    computer/        computer use (mod.rs: the computer tool, its actions and screenshot
                     scaling; screen.rs: capturing the main display; input.rs: mouse
                     and keyboard through enigo; focus.rs: giving the screen back to
                     the app in use after an approval, on macOS)
    terminal.rs      exec_command with tty: commands in a pseudo-terminal, plain-text output
    tasks.rs         spawn_agent, task_output, stop_task, write_stdin: background work
  checkpoints/
    mod.rs           files before and after each applied patch, per chat
    store.rs         checkpoints/<chat id>/: index.json and content blobs (0600)
    revert.rs        putting a turn's files back, conflict checks
    diff.rs          line diff (Myers), unified hunks, per-file diffs
  tasks/
    mod.rs           background tasks: status, unread output, news for the model
    agent.rs         sub-agents: their own model loop, rounds, the final report
    agent/calls.rs   running a sub-agent's tool calls, checked by the approval mode
    agent/extras.rs  MCP tools and load_skill for sub-agents
    agent/tests/approval.rs  mode changes while a classifier request is pending
  skills/
    mod.rs           finding skill folders (SKILL.md), project over user
    frontmatter.rs   forgiving SKILL.md frontmatter reader
    tool.rs          load_skill: a skill's instructions and files, no approval
    prompt.rs        skills list for the model, /name commands
  permissions/
    mod.rs           permission modes (Ask, Auto, Bypass), calls to check
    lex.rs           small shell lexer for the rules
    rules/mod.rs     Auto mode's local rules: checking a command or patch
    rules/read_only.rs  commands that only read: inspection tools, read-only git
    rules/danger.rs  risky patterns that always ask: sudo, broad rm, force-push, …
    rules/places.rs  where paths point: inside the chat folder, broad, credentials files
    rules/words.rs   a command's words: past wrappers, git subcommands, options
    saved.rs         saved "always allow" rules per project folder: exact, prefix, MCP tool
    classifier.rs    Auto mode's model check: prompt, model choice, answer parsing
  hooks/
    mod.rs           hook events, what the model is told of a block or a note
    config.rs        hooks.json: hooks by event, tool-name matchers, time limits
    run.rs           running hooks: the shell, JSON on stdin, time limits, exit codes
  app/
    mod.rs           AgentApp: state, events, actions
    agent.rs         agent loop: model rounds, tool approval, results
    agent/auto.rs    Auto mode in the loop: rules, classifier requests, results
    agent/tasks.rs   background commands and sub-agents in the loop, task news turns
    agent/saved.rs   saving project rules from approval cards, running calls they cover
    agent/hooks.rs   hooks in the loop: around tool calls, on sending, when a turn ends
    agent/steer.rs   messages sent while a turn runs: queued, joining it at its next step
    agent/events.rs  records effects for their original owner and rejects stale reply events
    persistence.rs   applies storage acknowledgements and drains final effects on exit
    hooks.rs         hooks.json as loaded, reading it again, opening it
    mcp.rs           MCP events, adding/editing/removing servers, sign-in, the config file
    mcp_form.rs      the add/edit server dialog's fields and checks
    settings_ui.rs   settings window, text size, export/import, notifications
    context.rs       token usage, context meter, compaction
    hint.rs          next-message hint in the empty composer
    context_analysis.rs  what fills the context window: estimates per category and item
    workspace.rs     each chat's folder, approval shortcuts
    inspector.rs     gathers what the conversation info panel shows
    git_info.rs      git branch, changes and last commit of the chat's folder, off the UI thread
    mentions.rs      the chat folder's files for the @ menu, listed off the UI thread; attaching on send
    composer_state.rs  prompt history, attachments, Esc to stop
    transcript.rs    edit, regenerate and branch
    checkpoints.rs   recording patches, reverting and rewinding turns, opening diffs
    checkpoints/rewind.rs  restores prompts and attachments without overwriting newer drafts
    checkpoints/background.rs  queues checkpoint jobs with request identities
    checkpoints/background/disk.rs  worker-owned history, blobs, diffs and safe reverts
    checkpoints/background/completion.rs  applies matching results and guards rewinds
    checkpoints/background/tests.rs  ordering, stale confirmations and corrupt history
    ui_tools.rs      the plan under the latest message, answering questions, 1–4 shortcuts
    skills.rs        skill scans off the UI thread, on/off, load_skill runs
    project_docs.rs  project instructions read off the UI thread, per folder
    action.rs        actions views emit
    state.rs         login, models, composer state
    theme.rs         colors, fonts, spacing
    views/           login, header, sidebar, chat/ (mod: state and scrolling;
                     messages, assistant, actions and editor; tool_card/: cards,
                     headers and patch diffs; find, buttons, time, changes),
                     diff (review and
                     revert dialogs),
                     composer (with submission tests in composer/tests.rs;
                     skill_picker: the / and @ menus,
                     file_picker: the @ menu's files), attachments,
                     context meter and panel, settings (+ skills_settings,
                     mcp_settings, mcp_dialog, settings/hooks),
                     plan (checklist under the latest message and transcript
                     note), question card, tasks/ (background tasks pane: mod
                     lists them, row: a task's card, detail: a task's page),
                     inspector/ (conversation info panel: overview, context,
                     activity, environment)
```

Tool operations capture their chat, turn generation and call id when they start.
Results from an older turn cannot modify the active reply, but file changes still
reach the original chat's undo history. Stopping or failing a turn cancels foreground
work without stopping deliberately backgrounded tasks. A patch worker that has
already begun may finish after cancellation; it reports its changes before shutdown
drains storage. File reverts wait until no such effects are pending.

## Shell tool

`exec_command` is shaped like the Codex CLI's tool of the same name. The model may call
several tools in one round when the model supports it (most do); each command still waits
for its own approval, and the next round starts once all of them have a result.
Each command shows up in the chat with **Run** and **Deny** buttons; nothing runs until you
click Run. ⌘Enter (Ctrl+Enter) runs, and Escape denies, the first command waiting.
**Always allow** runs a command and, for the rest of that chat, runs the exact same command
in the same folder without asking (patches always ask); the menu next to it saves a rule for
the project instead (see [Always allow in a project](#always-allow-in-a-project)). The approval menu next to the
message box (**Ask before commands**) switches to Auto or Bypass mode; Bypass asks for a
confirmation first. In Bypass mode, commands run as soon as the model asks, are marked
*auto-approved*, and the model is told approval is off. The mode lasts until you change it
or quit; it is never saved, so every launch starts by asking. See
[Auto mode](#auto-mode) for the middle ground. Commands run in your shell, set up the way
your terminal is (see [Shell environment](#shell-environment)), from the chat's folder unless
the model picks another `workdir`, with no stdin and a 120-second timeout (the model may ask
for up to 10 minutes). Their output shows in the chat as it arrives. The model sees up to 16 KB of output; longer output keeps its start
and end. After 50 rounds of tool calls in a row a turn pauses, so it never runs on without
you: **Continue** under the reply lets it go on for another 50 rounds (or just send a
message). **Stop** ends the turn and kills any running command.

## Shell environment

A login shell (`$SHELL -lc`) reads ~/.zprofile or ~/.bash_profile but not ~/.zshrc or
~/.bashrc, where nvm, pyenv, asdf, cargo, bun and the like usually add to PATH and set
variables, and an app opened from the Finder starts with almost no environment. So once per
launch, in the background, the app runs your shell as an interactive login shell
(`$SHELL -lic`, with no terminal or stdin, stopped after 10 seconds) and has it write its
environment variables, functions (not those starting with `_`) and zsh options to files;
startup files' own output can't get mixed in. Those become a snapshot script in
`<cache dir>/agent-rs/shell-snapshots/` (readable only by you, deleted when the app quits).
Commands, interactive commands and local MCP servers then run as `$SHELL -c` after sourcing it,
without reading startup files again, so they see the same PATH, variables and functions as
your terminal. Variables that belong to one terminal (`PWD`, `SHLVL`, `TERM`, prompts,
`TERM_PROGRAM`, Powerlevel10k's) are left out, and those the app sets for a command (an MCP
server's `env`, a terminal's `TERM`) keep the app's values. Aliases are not loaded, and any
the shell defines on its own (in ~/.zshenv) are removed: they are meant for typing, and
`rm='rm -i'`, `cat=bat` or `ls=eza` would quietly change what the model's commands do.
Functions that replace a shell builtin (zoxide's `cd`, for one) are left out for the same
reason. Each
reload writes a new snapshot file and deletes the one it replaces.

Only zsh and bash are snapshotted. With another shell, or if the snapshot fails (the startup
files take too long, exit, or replace the shell), commands run in a login shell as before.
**Settings → Chats → Shell** turns it off (**Load shell startup files**), shows what was
loaded, and reads the files again after you change them; the info panel's system row says
the same on hover.

## Undo and diffs

Before a patch is applied, the app keeps a copy of every file it touches (or notes that it
didn't exist) and of what the patch left there, saved per chat in
`<data dir>/agent-rs/checkpoints/<chat id>/` (readable only by you, deleted with the chat).
Files over 1 MB aren't copied, so changes to them can't be reverted or shown.

A message whose turn changed files gets two more buttons on hover:

- **Review changes** opens a diff of everything the turn's patches changed, file by file,
  with unchanged stretches folded away and **Copy diff** for a unified diff. Clicking a file
  in the info panel's **Files changed** list shows its changes over the whole chat, and an
  applied patch's card has **Review changes** for just that patch.
- **Revert changes** puts the files the turn changed back the way they were before it. That
  also undoes later turns' changes to those files (and follows a file a later patch moved),
  so reverting an older turn rewinds those files to that point. The confirmation lists the
  files, and warns about any that changed since the agent wrote them, by you or a command,
  since reverting overwrites those edits. **Also rewind the chat** reverts every file
  changed from that message on, removes the message and everything after it, and puts the
  message and its attachments back in the message box. Reverted turns are marked in the
  transcript. If you switch chats, type another draft or close the app while files are
  being reverted, the conversation is kept rather than losing the recovered prompt or
  overwriting your draft; the files are still reverted.

A sub-agent's patches count toward the turn whose `spawn_agent` call started it, even when it
runs in the background and finishes later: they show in that turn's review and revert with
it, and the sub-agent's card has **Review changes** for everything it changed.

Only `apply_patch` is tracked: files changed by shell commands are not recorded and stay as
they are when you revert. A branched chat starts without file history.

## Background tasks and sub-agents

Commands that keep running (dev servers, watchers, long builds) can run in the background:
the model calls `exec_command` with `run_in_background: true`. It still needs your approval
like any command (its card says *background*), then the call returns at once with a task id
such as `shell-3` while the command keeps running with no time limit, in its own process
group. The model reads what it printed since it last looked with `task_output` (optionally
waiting up to 10 minutes for it to end) and stops it with `stop_task`, which kills the
command and everything it started.

Programs the model needs to keep talking to (a REPL, an interactive shell, a debugger, a
CLI that prompts) run with `exec_command` and `tty: true`. The command runs as a background
task in a pseudo-terminal (`TERM=dumb`, no colors, `cat` as the pager), and the call returns
its task id with what it printed in its first second (`yield_time_ms`, up to 30 seconds).
The model then types into it with `write_stdin`: `\n` presses Enter and control characters
such as `\u0003` send Ctrl-C. Each call returns what the command printed next, or how it
ended if it exits first. Output reaches the model as plain text, with terminal escapes and
carriage returns cleaned up, so full-screen programs are of little use. The model can run
several at once and drive them side by side. Starting one needs approval like any command;
typing into one needs approval too (the card shows the keys, Enter as ⏎ and Ctrl-C as ^C),
except in Bypass mode, and in Auto mode the safety check sees the keys and the command they
go to. **Always allow** on such a card lets the model type into that command without asking
while it runs. Reading with an empty `write_stdin` needs no approval. You can type into a
running one yourself: open it in the background tasks pane for a line that sends text and
Enter, and **^C** and **^D** buttons.

`spawn_agent` hands a self-contained task to a sub-agent: a model loop of its own, with a
fresh context and the chat's folder. The model can start several in one round to work side
by side. It runs on the chat's model and effort unless the call picks another `model` (one of
those in the model menu, listed in the tool's definition) and `effort` (one that model takes);
an unknown one gets an error back listing the valid ones. The tool's description steers the
model toward a smaller, faster model for simple lookups and summaries, and the chat's model
for work that needs careful reasoning. A sub-agent reads files, searches the web and loads
skills (`load_skill`) freely. It can run commands, apply patches and call MCP tools only when
they would run without asking, since it can't ask you: never in Ask mode, what the rules or
the safety check allow in Auto mode, anything in Bypass mode, plus commands and MCP tools the
chat always allows or a saved project rule covers, and MCP tools their server marks as read-only. Anything else is refused,
and the sub-agent is told why. The mode is checked at each call, so switching modes reaches
running sub-agents; the MCP tools are those connected when it started. A sub-agent gets 40
rounds of tool calls (`max_rounds` raises that, up to 100); when they run out it is asked for
a report of what it got done, which comes back marked as possibly unfinished. By default the
call waits for the sub-agent's report; with `run_in_background: true` it returns at once.
Either way the transcript shows the sub-agent as a quiet link with its description (a spinner
while the reply waits for it), which opens its page in the background tasks pane.

The open chat's tasks are listed in the **background tasks pane**, which takes the place of
the conversation info panel on the right. Open it from the header's tasks button (shown while
the chat has tasks), from a task in the info panel, from a sub-agent's link in the transcript,
or from the plan's "1 sub-agent working" chip; × or the info panel button goes back. Running
tasks come first, each a card with its time (and a sub-agent's current step) and a stop
button; then the finished ones, newest first and ten at a time (**Show more**), under a
header that folds them, with how they ended when it wasn't well. A finished command's card
opens in place to show the command and its output. A sub-agent, or a command still running,
opens its own page: a sub-agent's prompt (cut to a few lines until **Show more**), model,
current step or how it ended, its log (what it wrote, files it read, commands in boxes, files
its patches changed) and report, both rendered as Markdown; a command's folder and output as it grows. The trash button
hides every finished task; right-click one card to hide just it. When a background task ends, the model is
told in a `<task-notification>` message (shown in the chat as a folded *Background task
update* line). If no reply is in progress it gets a turn right away to act on it, even in a
chat that isn't open; otherwise the news waits for the reply in progress to end, or goes
before your next message in that chat. A chat starts at most 10 such turns in a row before
you write again. Tasks you stop yourself are reported but start no turn. With notifications
on, a task ending while the window is in the background shows one. Stopping a reply stops
the sub-agents it was waiting for but leaves background tasks running; deleting a chat stops
its tasks, and quitting stops them all. Tasks aren't saved: their ids don't carry over
to the next launch.

## Plans and questions

For tasks with several steps the model keeps a plan with `update_plan` (the Codex CLI's
tool): a checklist card under the latest message, above its copy and retry buttons, a check in a filled circle for each step
done, a ring with dots for the one in progress and an empty ring for the rest. While
sub-agents work, a "2 sub-agents working" chip under the step in progress opens the
background tasks pane. The × that shows on hover hides the plan until the model changes it;
it also goes away once every step is done and the reply has ended. The transcript shows a one-line note at each update.
The plan is saved with the chat.

When the model needs a decision it calls `ask_user`: the reply pauses on a card with one
button per option (and an *Other…* field if the model allows it). Click an option, press
1–4 while the message box is empty, or send a message to answer in your own words. Stopping
the reply leaves the question unanswered.

## MCP servers

Connect [MCP](https://modelcontextprotocol.io) servers in **Settings → MCP servers**, or
in `<config dir>/agent-rs/mcp.json` (`~/Library/Application Support/agent-rs/mcp.json` on
macOS). It uses the `mcpServers` format other apps use, so entries can be pasted from them:

```json
{
  "mcpServers": {
    "filesystem": {
      "command": "npx",
      "args": ["-y", "@modelcontextprotocol/server-filesystem", "/path/to/folder"],
      "env": { "SOME_TOKEN": "..." }
    },
    "docs": { "type": "http", "url": "https://mcp.example.com/mcp" },
    "tickets": {
      "url": "https://tickets.example.com/mcp",
      "headers": { "Authorization": "Bearer ${TICKETS_API_KEY}" }
    },
    "wiki": {
      "url": "https://wiki.example.com/mcp",
      "oauth": { "clientId": "abc123", "scopes": ["read"] }
    },
    "old": { "command": "old-server", "disabled": true }
  }
}
```

**Local servers** (`command`) start through your shell with the
[shell snapshot](#shell-environment) (or a login shell without one) so PATH matches your
terminal, from your home directory (or `cwd`). **Remote servers** (`url`) are reached over Streamable
HTTP; `"type": "sse"` (or a server that turns the first POST down) uses the older HTTP+SSE
transport. `${VAR}` (and `${VAR:-default}`) in a URL or header value is read from the
environment a server would get: the shell snapshot's once it is ready (so a variable exported
only in ~/.zshrc counts), else the app's own or your login shell's, so API keys needn't sit
in the file. Each server
gets 60 seconds to start; one that fails shows its error and blocks nothing. Unknown keys are
ignored and kept when the app writes the file. Servers stop when the app quits, and remote
sessions are ended.

**Signing in.** A remote server without an `Authorization` header that answers 401 shows
**Needs sign-in** (and a pill in the header). **Sign in** finds its authorization server
(the `WWW-Authenticate` challenge, then RFC 9728 resource metadata, then RFC 8414 or OpenID
metadata), registers agent-rs as a client (RFC 7591) unless `oauth.clientId` is given (with
`clientSecret` and `callbackPort` if the app you registered needs them), and
opens the browser for an authorization-code + PKCE sign-in that comes back to
`http://127.0.0.1:<random port>/callback`. Tokens are asked for that server only (RFC 8707
`resource`), refreshed when they expire or are turned down, and kept per server in
`mcp-auth.json` next to `mcp.json` (readable only by you, never in `mcp.json`). **Sign out**
deletes them. A server whose refresh fails goes back to **Needs sign-in**; until then it
offers no tools, and the model is told it's waiting for you.

The settings page shows each server's status and tools and lets you add one (remote by URL,
signing in, with an API key header or neither; local by command, arguments and environment
variables), edit, turn off, reconnect, sign in or out, or remove it. It also opens or reveals
the config file and reloads it (stopping every server first).

Their tools reach the model as functions named `mcp__<server>__<tool>`. A call shows the
server, tool and arguments, and waits for **Run** like a command; **Always allow** runs that
tool with any arguments for the rest of the chat. Tools the server marks read-only
(`readOnlyHint`) run without asking, and in bypass mode every call runs at once. The model
sees the text the tool returns (other content is described in a note), up to 32 KB; a call
may take up to 5 minutes.

## Auto mode

In Auto mode (**Auto-approve safe commands** in the approval menu), each command or patch
that would wait for you is checked first:

1. **Read-only commands run at once**, with no model call: `ls`, `cat`, `head`, `grep`,
   `rg`, `find`, `wc`, `diff`, `pwd` and other inspection tools (without options that
   write files or run commands, like `find -exec` or `sort -o`), and read-only git
   (`status`, `diff`, `log`, `show`, `blame`, listing branches…). Every part of the line
   must read and say what it does in plain words: no `$VAR`, `${…}`, `$((…))` or `$(…)`
   (any of them could hide an option or a command), no brace expansion such as `{a,b}`, no
   `VAR=value`, no redirects except to `/dev/null`. `--version` runs at once only for
   well-known tools (`git`, `node`, `python`, `cargo`…). Build and test commands
   (`cargo test`, `npm test`, `make`) run project code, so they are not on this list.
2. **Clearly risky calls always ask**: `sudo`; disk, system and account tools; recursive
   `rm` of a broad path (home, `/`, the chat folder itself, `*`) or of a path it can't work
   out; deleting or writing outside the chat folder (temporary folders aside); recursive
   `chmod`/`chown`; `curl … | sh`; `git push --force`, `reset --hard`, `clean -f`,
   `branch -D` and the like; anything naming credentials (`~/.ssh`, `.env`, `.aws`,
   `~/.config/gh`, `~/.docker`, keys, session files), however the name is spelled or
   globbed; and searching a folder that holds them (`grep -r … ~`, `rg … ~`).
3. **Everything else goes to a fast model** (Settings → Chats → Auto mode; by default the
   first "mini" model offered, else the current one) at its lowest effort, with the call,
   its folder and your last two messages. It answers allow or ask with a short reason.
   Errors, unclear answers and checks that take over 10 seconds ask.

Allowed calls run marked *auto-approved*, with the reason on the card; the rest wait for
you with the reason shown. Checks count against your ChatGPT plan's usage like chat
messages. The model is told that some calls run without you seeing them first.

Changing to Ask while a sub-agent is waiting for the classifier invalidates that
pending authorization. It does not stop commands that have already started.

## Always allow in a project

**Always allow** lasts for one chat. To keep a rule, open the small menu next to it on a
command or MCP tool card: the call runs now and, from then on, without asking in that
project folder, in every chat and after relaunching. For a command you can pick **this exact
command** or **commands starting with** its first word or two (`cargo test`, `cargo`); for
an MCP tool, **this tool** here or **in every folder**. Patches and typing into commands are
never saved. A prefix rule matches whole words of a single simple command, so `cargo test`
covers `cargo test --lib` but not `cargo testing`, and never a line with `;`, `&&`, `||`,
`&`, pipes, redirects, subshells, `$(…)`, backticks or `$VAR`. Prefixes aren't offered for
shells, interpreters and wrappers (`bash`, `python`, `env`, `xargs`, `sudo`, `npx`…), which
would run anything. The risky patterns of [Auto mode](#auto-mode) win over a prefix: a `git`
rule never runs `git push --force`. An exact command is what you approved word for word, so
it runs as saved.

Saved rules apply in Ask and Auto mode before any Auto-mode check, to commands run in the
folder or a folder inside it (symlinks resolved), and their cards say which rule ran them.
Sub-agents may run commands they cover. Settings → Chats lists them by folder, with
**Remove** buttons; the conversation info panel lists the ones that apply to the open chat,
marked *saved*. They live in `<config dir>/agent-rs/permissions.json`
(`~/Library/Application Support/agent-rs/permissions.json` on macOS), never in your project:

```json
{
  "everywhere": [{ "kind": "tool", "function": "mcp__docs__search" }],
  "folders": {
    "/Users/me/dev/app": [
      { "kind": "command", "command": "make check" },
      { "kind": "prefix", "prefix": "cargo test" }
    ]
  }
}
```

## Hooks

Hooks are shell commands you set up to run at points in the agent loop, modeled on Claude
Code's hooks. They live in `<config dir>/agent-rs/hooks.json`
(`~/Library/Application Support/agent-rs/hooks.json` on macOS) and nowhere else: a project
can't add any, so a cloned repository never gets to run commands this way.

```json
{
  "hooks": {
    "PreToolUse": [
      { "matcher": "exec_command|apply_patch", "command": "~/bin/check-call.sh", "timeout_ms": 10000 }
    ],
    "PostToolUse": [{ "matcher": "apply_patch", "command": "cargo fmt --check 2>&1 | head -20" }],
    "UserPromptSubmit": [{ "command": "git branch --show-current" }],
    "Stop": [{ "command": "osascript -e 'display notification \"Reply finished\"'" }]
  }
}
```

Each `command` runs in your shell, set up like commands are (the [shell snapshot](#shell-environment),
or `$SHELL -lc` without one; `cmd /C` on Windows), in the chat's
folder, with the event as JSON on stdin: `hook_event_name`, `chat_id` and `cwd`; for tool
events `tool_name`, `tool_input` (the call's arguments, or a freeform patch as text) and,
once the call ran, `tool_response` (the result the model sees); `prompt` for
UserPromptSubmit; `stop_reason` (`done`, `incomplete`, `failed` or `round_limit`) for Stop;
and `agent_id` for a sub-agent's calls. A hook is stopped, with whatever it started, after
`timeout_ms` (30 seconds by default, at most 10 minutes). Hooks for the same event run side
by side. `matcher` picks tools by the function name the model calls (`exec_command`,
`apply_patch`, `read_files`, `spawn_agent`, `mcp__<server>__<tool>`…): `|` separates
names and `*` (or `.*`) matches any run of characters; without one a hook runs for every
tool. `update_plan` and `ask_user` don't run hooks.

- **PreToolUse** runs when a call arrives, before Auto mode, saved rules or the approval
  card see it. Exit code 2 blocks the call: it never runs or asks, the model gets
  `Blocked by hook: <stderr>` as its result, and its card shows the reason. Any other
  ending lets it go on to approval as usual; exit 0 doesn't approve anything. It fails
  open: a hook that times out, can't be started, is killed by a signal or exits with any
  code other than 2 lets the call through to normal approval, so don't rely on one alone
  to keep a command from running (in Auto mode or with a saved rule it then runs without
  asking). A hook counts as done when it exits, even if something it started in the
  background keeps running.
- **PostToolUse** runs after a call ran, and the next round waits for it. What it prints
  (with exit 0), or its stderr (with exit 2), is added to the result the model sees after a
  `[PostToolUse hook]` line, up to 4 KB, and shows in the card's output.
- **UserPromptSubmit** runs when you send a message (editing or regenerating one counts,
  as does a message queued while the agent works, when it joins the turn), before the model
  sees it. What it prints is added to the message for the model in a
  `<user-prompt-submit-hook>` block, saved with the chat but not shown. Exit code 2 blocks
  the message and the hook's stderr is shown. A blocked message goes back in the message
  box with the files you attached (a new chat it started goes away); if you opened another
  chat meanwhile or typed something new, its text is shown with the reason instead. A
  blocked edit or regenerate leaves the chat as it was before, and an edit's new text is
  shown with the reason. A blocked queued message goes back the same way while the turn
  goes on without it.
- **Stop** runs when a reply ends, unless you stopped it. Nothing waits for it and its
  output is ignored.

Sub-agents run the PreToolUse and PostToolUse hooks for their own calls. A hook that fails
to start, times out or exits with another code is logged to the app's log file (by event,
place in the file and matcher; never its command or output, which may hold a token) and
otherwise ignored, so a broken hook never stops a turn. A hook ends when its output closes,
not only when its process exits: one that leaves a background process holding its stdout or
stderr (`some-server &`) runs until its timeout, and what waits on it waits that long.
Redirect a background process's output (`some-server >/dev/null 2>&1 &`) to avoid this. **Settings → Hooks** lists the hooks by event, opens the file (creating one with empty
lists) and reloads it. The file is also read again before each message you send if it
changed. Unknown events, unknown keys in an entry and empty commands are errors, shown on
that page, and the hooks read before stay in use until the file is fixed. Hooks run as you,
without approval, so only add commands you trust.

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

`view_image` lets the model look at an image file (a screenshot it took, an image it
generated, a rendered page), like the Codex CLI's tool of the same name. It reads PNG,
JPEG, GIF and WebP files up to 20 MB, also without asking, and sub-agents have it too.
Images over 2048 pixels on a side are scaled down; GIFs are sent as still PNGs, and
images still over 6 MB as JPEG. The image goes to the model inside the call's
`function_call_output` (whose `output` the Responses API takes as text and image parts),
and its card in the chat shows a thumbnail (click it for the full size). The image is
saved with the chat and sent again with each round, like an attached one, until
compacting replaces the message that holds it; the summary keeps only the call's text.

## Computer use

Off by default. Turn on **Computer use** in Settings to offer the model a `computer` tool
for desktop apps no other tool reaches. Its actions are `screenshot`, `click`,
`double_click`, `move`, `drag`, `scroll`, `type`, `key` (a shortcut such as `cmd`+`c`)
and `wait`. Every call ends with a fresh screenshot of the main display, scaled to fit
1280 pixels on its longer side and sent as a JPEG; the coordinates the model sends are
pixels in that screenshot, mapped back to the display before the mouse moves. A move
waits until the system reports the pointer at its target and rests there briefly, so
clicks land where aimed and hover-only targets (the Dock, Stage Manager) react; drags
move in steps. Approving an action clicks agent-rs, which brings it to the front, so on
macOS the app that was in front after the previous action is brought back before the
action runs, and typing is refused while agent-rs itself is in front. Passing panels
such as Spotlight still close when you approve.

Taking a screenshot or waiting runs without asking, since turning computer use on is
what allows the screen to be sent to the model. Clicks, typing and the rest are asked
about once per chat: in Ask mode the first one waits for **Allow**, which lets the chat
use the mouse and keyboard without asking from then on (Stop ends a reply at any time);
Auto mode sends them to the classifier, and Bypass runs them. Only the latest 3 screenshots are kept in a
chat: older ones are dropped from the context and from the saved chat, keeping the
call's text. Sub-agents don't get the tool.

Screenshots use [xcap](https://github.com/nashaofu/xcap) on macOS and Windows, and the
X11 root window (through x11rb) on Linux, which needs an X11 session; under Wayland only
XWayland apps show up. Input goes through [enigo](https://github.com/enigo-rs/enigo). On
macOS, agent-rs needs **Screen Recording** and **Accessibility** access in System Settings
→ Privacy & Security: the first screenshot asks for Screen Recording (agent-rs has to be
opened again after granting it), and the first click or key press asks for
Accessibility; screenshots alone don't need it. Only the main display is used, and the
agent-rs window shows up in screenshots like any other.

## Skills

Skills are folders with a `SKILL.md` (YAML frontmatter with a `name` and `description`,
then Markdown instructions) and optional reference files, as used by Claude Code and Codex.
agent-rs looks one level deep in `~/.agents/skills`, `~/.claude/skills` and
`~/.codex/skills`, and in the chat folder's `.agents/skills` and `.claude/skills`; a project
skill replaces a user skill with the same name. The model sees a short list of the skills
that are on and loads one with `load_skill` (read-only, no approval), which returns the
instructions and the absolute paths of the skill's files for `read_files`. Type `/` at the
start of a message to pick a skill: `/name rest of message` sends the skill's instructions
with the message, shown as a **Skill** chip. **Settings → Skills** lists what was found,
turns skills on or off, shows folders that couldn't be read, and looks again with
**Refresh**; skills are also looked for again when the chat's folder changes.

## Project instructions

Like the Codex CLI and Claude Code, agent-rs sends `AGENTS.md` and `CLAUDE.md` files to the
model with the system prompt, in a section that names each file. Your own come first
(`~/.codex/AGENTS.md`, then `~/.claude/CLAUDE.md`), then the project's: from the git root
(the nearest folder above the chat's folder holding `.git`; outside a repository, the
chat's folder alone) down to the chat's folder, taking `AGENTS.override.md`, else
`AGENTS.md`, else `CLAUDE.md` in each. Your home folder never counts as a project, so
chats working there don't pick up files that happen to sit in it. They are read off the UI thread, again every few
seconds while a chat in that folder is open, and sub-agents get them too. All of them
together are capped at 32 KiB; a file that doesn't fit is cut or left out, and the model
is told. The **Environment** section of the info panel lists them (click to open one), the
context panel counts them as **Project instructions**, and **Use AGENTS.md / CLAUDE.md** in
Settings → Chats turns them off.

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

Chat saves are queued in order on a storage worker, rather than writing and syncing
files from the UI thread. Pending saves are drained when the app closes. A failed
delete leaves the chat and its undo history available; undo history is removed only
after the chat file was successfully deleted.

Editing or regenerating a message keeps its manually attached files and images,
including messages with no text. Branching copies the conversation and its working
folder, but does not copy its approval shortcuts. Branches copy messages directly in
memory; reading older saved formats is a separate operation.
Regenerating also reuses saved skill instructions, even if that skill was deleted,
disabled or changed. An edit that keeps `/name` keeps its saved instructions; removing
or replacing the command removes or replaces that skill. Slash-prefixed text in the
original prompt is preserved rather than interpreted as another new skill invocation.

After a reply finishes, the model (again at its lightest effort) guesses your likely next
message and shows it dimmed in the empty message box. Tab (or → in the empty box) puts it in
the box, so Tab then Enter sends it; typing anything hides it. Turn it off with **Suggest next
message** in Settings → Chats.

## Settings

**Settings** (⌘, / Ctrl+, or the account menu) has the theme, text size (80% to 150%; also
⌘= / ⌘- / ⌘0), the model and reasoning effort, next-message suggestions, computer use, the Auto mode model, notifications, a list of keyboard shortcuts,
and where chats are saved. With notifications on, a reply that finishes or a command that
needs approval while the window is in the background shows a system notification and asks
for attention in the Dock or taskbar.

## Conversation info

The panel button at the right of the header shows the **Conversation info** panel beside
the chat, in flat sections of icon rows:

- **Session**: the chat, how its turn is going, and the model, reasoning effort and
  approval mode, each a menu to change it; tiles for the input, output and requests used.
  Once a reply has come back, **5-hour limit** and **Weekly limit** rows show how much of
  the ChatGPT plan's usage windows is used, with a bar and when each resets (amber at 75%,
  red at 90%). The backend reports them in `x-codex-primary-*` / `x-codex-secondary-*`
  response headers, as the Codex CLI reads them; they are kept for this run only. At 90%
  a warning also shows in the header, and running out gives a plain message with the
  reset time.
- **Context**: how full the window is, as a bar split by what fills it with a color legend
  (system prompt, tool definitions, your messages, replies, tool calls and results…), with
  **Compact** and **Details**.
- **Background tasks**: the running ones with their time and **Stop**, and a count of the
  finished ones; any of them opens the background tasks pane. Then the **Plan**, when there
  are any.
- **Environment**: the folder (a menu to reveal it, copy its path, change it or use it for
  new chats), its git branch, uncommitted changes and last commit, the system, and the
  project instructions files sent to the model.
- **Activity**: tool calls by kind, the files patches changed (click one for its diff) and
  the latest calls (click one to scroll to it).
- **MCP servers** (click one to reconnect, turn it off or edit it), **Skills** and
  always-allowed commands.

Each section folds when you click its heading; the panel's width and whether it is shown
are remembered.

## Context

Each finished reply shows the tokens it used (hover for cached and reasoning tokens). The
ring beside the model picker shows how full the model's context window was at the latest
reply; it turns amber at 75% and red at 90%. The window comes from the model list
(`context_window` scaled by `effective_context_window_percent`, as the Codex CLI does), or a
per-model fallback in `codex/models.rs`.

Click the ring for the **Context** panel: what fills the window, measured on the request the
next round would send (system prompt and environment, project instructions, tool definitions, your messages,
attachments, replies, reasoning sent back, tool calls and results, the summary). Counts are
estimates from text length (images at a fixed 765 tokens), scaled to match the tokens the
last reply reported. It lists the largest items (**Show** scrolls the chat to one) and
suggests what to do when the window is filling up. **Compact now** compacts: the model
writes a handoff summary that replaces the older messages in what it is sent next (the
transcript keeps them, with an *Earlier messages summarized* divider). Sending compacts
automatically first once the latest reply passed 85% of the window. The summary is saved
with the chat.

A pending summary is applied only if the messages it summarized still match. Editing,
regenerating or rewinding that part of the chat invalidates the old result; a turn
waiting for it continues without using a stale summary.
Continuing a paused reply invalidates a summary that already covered that reply, so
its new tool calls and results remain visible to the model. Earlier unaffected
summaries are kept.

## Composer

Enter sends, Shift+Enter starts a new line. Up and Down walk through the prompts sent in
the open chat (Up from the first line, Down from the last; going past the newest brings
back what you were typing). Esc stops a streaming reply, like the Stop button.

While the agent works you can keep sending: each message waits above the message box,
marked *Queued*, and joins the turn at its next step, once the round streaming now and its
tool calls are done (a call waiting for your approval holds it until you answer). The model
reads it after the latest tool results and keeps going, and a turn that was about to end
carries on with it instead; several queued messages go together as one. A message that
joins a turn gives it a fresh budget of rounds and shows in the transcript as your message,
with the agent's reply continuing below it. **Edit** takes a queued message back into the
message box. If the turn stops, fails or pauses at the round limit first, its queued
messages go back into the message box unsent (or wait until you open that chat again).
Queued messages are not saved.
Sending is temporarily disabled during a pending chat deletion or file restoration.
A send or inline edit rejected by that guard keeps its draft and attachments.

Attach files with the **+** button, by dropping them on the window, or by pasting an image.
PNG, JPEG, GIF and WebP images (up to 20 MB) go to the model as images; other files are
inlined into the message as text, up to 200 KB each. Binary files are refused. Attachments
are saved with the chat, images included.

## Caveat

This uses Codex's OAuth client and the ChatGPT Codex backend, which are not a public API.
They can change without notice, and using them from a third-party app may not be allowed
by OpenAI's terms. Use at your own risk.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option. Unless you say otherwise, any contribution you
submit for inclusion in this project is dual licensed the same way, without any
additional terms or conditions.
