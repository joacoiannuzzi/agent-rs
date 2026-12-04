# Working on agent-rs

agent-rs is a desktop chat app for AI agents, in Rust with egui (edition 2024).
README.md describes what it does; keep it in step with behaviour you change.

## Before you finish

- Run `scripts/check.sh` and make it pass: `cargo fmt --check`, `cargo clippy
  --all-targets --locked -- -D warnings` and `cargo test --all-targets --locked`.
  The pre-commit hook and CI (macOS, Linux, Windows) run the same checks.
- `Cargo.lock` is checked in and the checks use `--locked`, so commit it
  with any dependency change.

## Layout

- The module layout lives in README.md under "Layout", a short line per
  file (`app/views/` is summarized). Adding, moving or splitting a file means
  updating that list.
- Keep modules small and focused. When a file grows past a few hundred lines
  of logic, split it into a folder (`foo/mod.rs` plus parts), as `mcp/manager/`,
  `permissions/rules/` and `tasks/agent/` do.
- Network work runs on the tokio runtime in `backend.rs` and reports to the
  UI over a channel; slow work (git, file scans) runs off the UI thread.

## Code conventions

- Files open with a `//!` comment saying what it is for. Doc comments
  are plain sentences that describe behaviour ("Reads the config file at
  `path`; a missing file means no servers."), not restatements of the name.
- No `unwrap()` outside tests. Errors are usually `Result<T, String>` with a
  message a person can read: `format!("Could not read {}: {e}", path.display())`.
  `expect("…")` is kept for startup failures and invariants that cannot fail.
- Files holding sessions, tokens, chats or other private data are written with
  `fs_util::write_private` (0600 on Unix, temp file plus rename).
- Report errors nobody waits for with `crate::logging::{error, warn, info}!`
  (written to the log file), never `eprintln!`, which is lost when the app is
  opened from Finder.
- Never log, print or show credentials. Settings never hold them; types with
  secrets implement `Debug` by hand to hide values (see `mcp/config.rs`).
- Platform code sits behind `#[cfg(unix)]`, `#[cfg(windows)]` or
  `#[cfg(target_os = "macos")]`; the app must build and pass clippy on all three.
  Tests that run shell commands or check Unix permissions are `#[cfg(unix)]`.

## Tests

- Unit tests sit in a `#[cfg(test)] mod tests` at the bottom of the file, or a
  sibling `tests.rs` when they are long.
- UI is tested with `egui_kittest` (`Harness`, `get_by_label`, `click`); see
  `app/views/inspector/ui_tests.rs` and `app/views/diff.rs`.
- Tests needing files use a fresh folder under `std::env::temp_dir()` and
  remove it. HTTP tests talk to a local server (the mock in `mcp/mock.rs`, or
  a `TcpListener` on 127.0.0.1); no test reaches the internet.
