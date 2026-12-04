//! Interactive commands: `exec_command` with `tty` runs a command in a
//! pseudo-terminal as a background task, and `write_stdin` types into it.
//! The command sees a terminal, so prompts, REPLs and shells work; its
//! output reaches the model as plain text, without terminal escapes.

use std::io::{Read, Write};
use std::path::Path;
use std::time::{Duration, Instant};

use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use tokio::sync::mpsc::UnboundedReceiver;

use super::shell::{ProcessGroup, ShellCall, ShellOutput, Utf8Decoder};

/// The terminal's size. Wide, so lines rarely wrap.
const ROWS: u16 = 50;
const COLS: u16 = 200;
/// Set for every interactive command: a simple terminal, no colors, and no
/// pagers waiting for a key.
const ENV: [(&str, &str); 4] = [
    ("TERM", "dumb"),
    ("NO_COLOR", "1"),
    ("PAGER", "cat"),
    ("GIT_PAGER", "cat"),
];
/// How long output may still arrive after the command exits.
const DRAIN: Duration = Duration::from_millis(150);
const READ_CHUNK: usize = 8 * 1024;

/// Runs `call` in a pseudo-terminal until it ends or the future is dropped,
/// which kills it and every process it started. `input` brings bytes to type
/// into it. Its output, as plain text, only goes to `on_output`.
pub async fn run(
    call: &ShellCall,
    default_dir: &Path,
    mut input: UnboundedReceiver<Vec<u8>>,
    mut on_output: impl FnMut(&str) + Send,
) -> ShellOutput {
    let started = Instant::now();
    let dir = call.resolve_workdir(default_dir);
    let fail = |error: String| ShellOutput {
        wall_time: started.elapsed(),
        ..ShellOutput::error(error)
    };
    let pair = match native_pty_system().openpty(PtySize {
        rows: ROWS,
        cols: COLS,
        pixel_width: 0,
        pixel_height: 0,
    }) {
        Ok(pair) => pair,
        Err(e) => return fail(format!("Could not open a terminal: {e}")),
    };
    let snapshot = super::shell_env::ensure().await;
    let mut command = shell_command(&call.cmd, snapshot.as_deref());
    command.cwd(&dir);
    for (key, value) in ENV {
        command.env(key, value);
    }
    let mut child = match pair.slave.spawn_command(command) {
        Ok(child) => child,
        Err(e) => {
            return fail(format!(
                "Could not start the command in {}: {e}",
                dir.display()
            ));
        }
    };
    // Only the command holds the terminal now, so reading ends when it does.
    drop(pair.slave);
    // The command leads its own session and process group.
    let mut group = ProcessGroup::new(child.process_id());
    let mut killer = child.clone_killer();
    let io = pair
        .master
        .try_clone_reader()
        .and_then(|reader| Ok((reader, pair.master.take_writer()?)));
    let (reader, writer) = match io {
        Ok(io) => io,
        Err(e) => {
            let _ = killer.kill();
            return fail(format!("Could not connect to the terminal: {e}"));
        }
    };

    // Blocking reads, writes and the wait each get a thread; the loop below
    // hands bytes between them and the caller.
    let (output_tx, mut output_rx) = tokio::sync::mpsc::unbounded_channel();
    std::thread::spawn(move || read_all(reader, output_tx));
    let (input_tx, input_rx) = std::sync::mpsc::channel::<Vec<u8>>();
    std::thread::spawn(move || write_all(writer, input_rx));
    let (exit_tx, mut exit_rx) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let _ = exit_tx.send(child.wait());
    });

    let mut text = TextFilter::default();
    let mut emit = |bytes: &[u8]| {
        let chunk = text.push(bytes);
        if !chunk.is_empty() {
            on_output(&chunk);
        }
    };
    let status = loop {
        tokio::select! {
            Some(bytes) = output_rx.recv() => emit(&bytes),
            Some(bytes) = input.recv() => {
                let _ = input_tx.send(bytes);
            }
            status = &mut exit_rx => break status,
        }
    };
    // What it printed just before it exited.
    while let Ok(Some(bytes)) = tokio::time::timeout(DRAIN, output_rx.recv()).await {
        emit(&bytes);
    }
    let rest = text.finish();
    if !rest.is_empty() {
        on_output(&rest);
    }
    // It ended by itself: closing the terminal hangs up on what it left.
    group.disarm();
    drop(pair.master);
    match status {
        Ok(Ok(status)) => ShellOutput {
            exit_code: match status.signal() {
                Some(_) => None,
                None => i32::try_from(status.exit_code()).ok(),
            },
            output: String::new(),
            timed_out: false,
            wall_time: started.elapsed(),
            error: None,
        },
        Ok(Err(e)) => fail(format!("The command failed to run: {e}")),
        Err(_) => fail("Lost track of the command.".to_owned()),
    }
}

fn read_all(mut reader: Box<dyn Read + Send>, output: tokio::sync::mpsc::UnboundedSender<Vec<u8>>) {
    let mut buf = vec![0; READ_CHUNK];
    while let Ok(n @ 1..) = reader.read(&mut buf) {
        if output.send(buf[..n].to_vec()).is_err() {
            break;
        }
    }
}

fn write_all(mut writer: Box<dyn Write + Send>, input: std::sync::mpsc::Receiver<Vec<u8>>) {
    for bytes in input {
        if writer
            .write_all(&bytes)
            .and_then(|()| writer.flush())
            .is_err()
        {
            break;
        }
    }
}

/// The user's shell running `cmd` after loading `snapshot`, keeping the
/// variables `ENV` sets; or as a login shell without one.
#[cfg(unix)]
fn shell_command(cmd: &str, snapshot: Option<&super::shell_env::Snapshot>) -> CommandBuilder {
    match snapshot {
        Some(snapshot) => {
            let mut command = CommandBuilder::new(&snapshot.shell);
            let keep = ENV.map(|(name, _)| name);
            command.arg("-c");
            command.arg(snapshot.script(&keep, &super::shell_env::eval_line(cmd)));
            command
        }
        None => {
            let mut command = CommandBuilder::new(super::shell::user_shell());
            command.arg("-lc");
            command.arg(cmd);
            command
        }
    }
}

#[cfg(windows)]
fn shell_command(cmd: &str, _snapshot: Option<&super::shell_env::Snapshot>) -> CommandBuilder {
    let mut command = CommandBuilder::new("cmd");
    command.arg("/C");
    command.arg(cmd);
    command
}

/// The bytes to type for `chars`: a newline presses Enter, which a terminal
/// sends as a carriage return.
pub fn encode_input(chars: &str) -> Vec<u8> {
    chars.replace("\r\n", "\r").replace('\n', "\r").into_bytes()
}

/// `chars` as shown to the user: Enter as ⏎, control keys as ^C, Escape as ⎋.
pub fn visible_input(chars: &str) -> String {
    let mut text = String::new();
    let mut chars = chars.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' if chars.peek() == Some(&'\n') => {}
            '\r' | '\n' => text.push('⏎'),
            '\t' => text.push('⇥'),
            '\u{1b}' => text.push('⎋'),
            '\u{7f}' => text.push('⌫'),
            c @ '\u{1}'..='\u{1a}' => {
                text.push('^');
                text.push((b'A' + c as u8 - 1) as char);
            }
            c if c.is_control() => text.push_str(&format!("\\u{{{:04x}}}", c as u32)),
            c => text.push(c),
        }
    }
    text
}

/// Turns terminal output into plain text: decodes UTF-8 across chunks, drops
/// escape sequences (colors, cursor moves, titles) and control characters,
/// and makes line endings `\n`.
#[derive(Default)]
pub struct TextFilter {
    decoder: Utf8Decoder,
    state: Escape,
    /// A carriage return that may be the start of `\r\n`.
    pending_cr: bool,
}

#[derive(Default, Clone, Copy, PartialEq)]
enum Escape {
    #[default]
    None,
    /// After ESC.
    Start,
    /// In `ESC [ …`, until a final byte.
    Csi,
    /// In `ESC ] …` and the like, until BEL or `ESC \`.
    String,
    /// ESC inside a string: maybe its end.
    StringEsc,
    /// In `ESC ( B` and the like, until a final byte.
    Intermediate,
}

impl TextFilter {
    pub fn push(&mut self, bytes: &[u8]) -> String {
        let text = self.decoder.push(bytes);
        self.filter(&text)
    }

    /// The rest, once no more output will come.
    pub fn finish(&mut self) -> String {
        let text = self.decoder.finish();
        let mut out = self.filter(&text);
        if std::mem::take(&mut self.pending_cr) {
            out.push('\n');
        }
        out
    }

    fn filter(&mut self, text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        for c in text.chars() {
            self.state = match (self.state, c) {
                (Escape::None, '\u{1b}') => Escape::Start,
                (Escape::None, c) => {
                    self.plain(c, &mut out);
                    Escape::None
                }
                (Escape::Start, '[') => Escape::Csi,
                (Escape::Start, ']' | 'P' | 'X' | '^' | '_') => Escape::String,
                (Escape::Start, '\u{20}'..='\u{2f}') => Escape::Intermediate,
                (Escape::Start, _) => Escape::None,
                (Escape::Csi, '\u{40}'..='\u{7e}') => Escape::None,
                (Escape::Csi, _) => Escape::Csi,
                (Escape::String, '\u{7}') => Escape::None,
                (Escape::String, '\u{1b}') => Escape::StringEsc,
                (Escape::String, _) => Escape::String,
                (Escape::StringEsc, '\\') => Escape::None,
                (Escape::StringEsc, _) => Escape::String,
                (Escape::Intermediate, '\u{30}'..='\u{7e}') => Escape::None,
                (Escape::Intermediate, _) => Escape::Intermediate,
            };
        }
        out
    }

    fn plain(&mut self, c: char, out: &mut String) {
        if std::mem::take(&mut self.pending_cr) && c != '\n' {
            out.push('\n');
        }
        match c {
            '\r' => self.pending_cr = true,
            '\n' | '\t' => out.push(c),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filtered(chunks: &[&str]) -> String {
        let mut filter = TextFilter::default();
        let mut text: String = chunks.iter().map(|c| filter.push(c.as_bytes())).collect();
        text.push_str(&filter.finish());
        text
    }

    #[test]
    fn strips_terminal_escapes() {
        assert_eq!(filtered(&["\u{1b}[1;32mok\u{1b}[0m done\r\n"]), "ok done\n");
        // A window title, a charset switch, a bell and a backspace.
        assert_eq!(
            filtered(&["\u{1b}]0;title\u{7}a\u{1b}(Bb\u{7}c\u{8}\r\n"]),
            "abc\n"
        );
        assert_eq!(filtered(&["\u{1b}]8;;http://x\u{1b}\\link"]), "link");
        // Escapes and line endings split between chunks.
        assert_eq!(
            filtered(&["one\r", "\ntwo\u{1b}[", "31m!\u{1b}", "[0m\r"]),
            "one\ntwo!\n"
        );
        // A carriage return alone starts a new line.
        assert_eq!(filtered(&["10%\r50%\r100%\n"]), "10%\n50%\n100%\n");
    }

    #[test]
    fn encodes_and_shows_input() {
        assert_eq!(encode_input("ls -la\n"), b"ls -la\r");
        assert_eq!(encode_input("a\r\nb"), b"a\rb");
        assert_eq!(encode_input("\u{3}"), [3]);
        assert_eq!(visible_input("print(1)\n"), "print(1)⏎");
        assert_eq!(visible_input("\u{3}\u{4}\u{1b}[A\t"), "^C^D⎋[A⇥");
        assert_eq!(visible_input("y\r\n"), "y⏎");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn talks_to_a_command_in_a_terminal() {
        let call = ShellCall::parse(
            r#"{"cmd":"test -t 0 && echo tty; read name; echo \"hi $name\"; exit 3","tty":true}"#,
        )
        .unwrap();
        let (input, input_rx) = tokio::sync::mpsc::unbounded_channel();
        let (output_tx, mut output) = tokio::sync::mpsc::unbounded_channel::<String>();
        let task = tokio::spawn(async move {
            run(&call, &std::env::temp_dir(), input_rx, move |chunk| {
                let _ = output_tx.send(chunk.to_owned());
            })
            .await
        });
        let mut seen = String::new();
        while !seen.contains("tty") {
            seen.push_str(&output.recv().await.unwrap());
        }
        input.send(encode_input("Ada\n")).unwrap();
        let result = tokio::time::timeout(Duration::from_secs(10), task)
            .await
            .unwrap()
            .unwrap();
        while let Ok(chunk) = output.try_recv() {
            seen.push_str(&chunk);
        }
        assert_eq!(result.exit_code, Some(3), "{seen}");
        // The terminal echoes what was typed.
        assert!(seen.contains("Ada\nhi Ada\n"), "{seen:?}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stopping_kills_the_command() {
        let call = ShellCall::parse(r#"{"cmd":"echo $$; sleep 30","tty":true}"#).unwrap();
        let (_input, input_rx) = tokio::sync::mpsc::unbounded_channel();
        let (output_tx, mut output) = tokio::sync::mpsc::unbounded_channel::<String>();
        let task = tokio::spawn(async move {
            run(&call, &std::env::temp_dir(), input_rx, move |chunk| {
                let _ = output_tx.send(chunk.to_owned());
            })
            .await
        });
        let mut seen = String::new();
        while !seen.contains('\n') {
            seen.push_str(&output.recv().await.unwrap());
        }
        let pid: i32 = seen.trim().parse().unwrap();
        let alive = || unsafe { libc::kill(pid, 0) } == 0;
        assert!(alive());
        task.abort();
        let _ = task.await;
        for _ in 0..50 {
            if !alive() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
        panic!("the command {pid} outlived its task");
    }
}
