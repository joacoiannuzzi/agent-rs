use std::collections::BTreeMap;
#[cfg(unix)]
use std::path::Path;
use std::path::PathBuf;
#[cfg(unix)]
use std::time::Duration;

use super::capture::{
    Parts, keep_var, option_names, owner_pid, parse_env, remove_own, render, snapshot_name,
};
#[cfg(unix)]
use super::capture::{capture, clean_stale, export_line};
use super::*;

/// Runs `script` with `sh` and returns what it prints.
#[cfg(unix)]
fn sh(script: &str) -> String {
    let output = std::process::Command::new("/bin/sh")
        .arg("-c")
        .arg(script)
        .output()
        .unwrap();
    String::from_utf8(output.stdout).unwrap()
}

#[cfg(unix)]
#[test]
fn exports_survive_any_value() {
    let values = [
        "plain",
        "it's 'quoted' \"twice\"",
        "two\nlines\n",
        "$HOME and ${PATH} and $(echo no) and `echo no`",
        "back\\slash \\' and * ? [a] ~ ! # ;",
        "",
    ];
    for value in values {
        let script = format!("{}printf '%s' \"$X\"", export_line("X", value));
        assert_eq!(sh(&script), value, "{script}");
    }
    assert_eq!(quote("a'b"), r"'a'\''b'");
}

#[test]
fn filters_variables_that_must_not_be_frozen() {
    for name in ["PATH", "NVM_DIR", "JAVA_HOME", "_private", "lower1"] {
        assert!(keep_var(name), "{name}");
    }
    for name in [
        "PWD",
        "OLDPWD",
        "SHLVL",
        "_",
        "TERM",
        "TERM_PROGRAM_VERSION",
        "ITERM_SESSION_ID",
        "PS1",
        "RPROMPT",
        "ZLE_RPROMPT_INDENT",
        "P9K_TTY",
        "POWERLEVEL9K_MODE",
        "_P9K_TTY",
        "AGENT_RS_SNAPSHOT_DIR",
        "BASH_FUNC_f%%",
        "1ABC",
        "A-B",
        "",
    ] {
        assert!(!keep_var(name), "{name}");
    }
}

#[test]
fn parses_nul_separated_environments() {
    let env = b"A=1\0B=x=y\0MULTI=one\ntwo\0BAD\xff=1\0NOEQUALS\0";
    assert_eq!(
        parse_env(env),
        vec![
            ("A".to_owned(), "1".to_owned()),
            ("B".to_owned(), "x=y".to_owned()),
            ("MULTI".to_owned(), "one\ntwo".to_owned()),
        ]
    );
}

#[test]
fn keeps_only_options_a_command_can_take() {
    let options = "autocd\nnointeractive\ninteractive\nlogin\nmonitor\nnotify\nzle\n\
                   shinstdin\nextended_glob\nsingle_command\nbad option\n";
    assert_eq!(option_names(options), ["autocd", "notify", "extended_glob"]);
}

#[test]
fn renders_sections_and_skips_read_only_variables() {
    let parts = Parts {
        env: b"PATH=/x/bin\0PPID=1\0PWD=/tmp\0".to_vec(),
        readonly: "PPID\nLINENO\n".to_owned(),
        functions: "greet () {\n\techo hi\n}\n".to_owned(),
        function_names: "greet\n".to_owned(),
        options: "autocd\ninteractive\n".to_owned(),
    };
    let rendered = render(ShellKind::Zsh, "/bin/zsh", &parts).unwrap();
    let text = &rendered.text;
    assert!(text.contains("export PATH='/x/bin'\n"), "{text}");
    assert!(!text.contains("PPID") && !text.contains("PWD"), "{text}");
    assert!(text.contains("setopt autocd 2>/dev/null\n"), "{text}");
    assert!(!text.contains("interactive"), "{text}");
    // Aliases go before anything that could expand them.
    let (unalias, functions) = (
        text.find("unalias -m '*'").unwrap(),
        text.find("greet ()").unwrap(),
    );
    assert!(unalias < functions, "{text}");
    assert_eq!(
        rendered.vars.get("PATH").map(String::as_str),
        Some("/x/bin")
    );
    assert_eq!((rendered.vars.len(), rendered.functions), (1, 1));

    let bash = render(ShellKind::Bash, "/bin/bash", &parts).unwrap();
    assert!(bash.text.contains("unalias -a"));
    assert!(!bash.text.contains("expand_aliases"));
    assert!(!bash.text.contains("setopt"));

    // Too big with functions: they go first.
    let huge = Parts {
        functions: "x".repeat(3 * 1024 * 1024),
        ..parts
    };
    let rendered = render(ShellKind::Zsh, "/bin/zsh", &huge).unwrap();
    assert!(rendered.dropped_functions);
    assert!(!rendered.text.contains("xxxx"));
    assert!(rendered.text.contains("setopt autocd"));

    assert!(render(ShellKind::Zsh, "/bin/zsh", &Parts::default()).is_err());
}

#[test]
fn scripts_keep_variables_the_caller_sets() {
    let snapshot = Snapshot {
        path: PathBuf::from("/tmp/it's/snap.sh"),
        shell: "/bin/zsh".to_owned(),
        kind: ShellKind::Zsh,
        vars: BTreeMap::from([("TOKEN".to_owned(), "secret-value".to_owned())]),
        functions: 0,
        dropped_functions: false,
    };
    // Values may be secrets: `Debug` shows names only.
    let debug = format!("{snapshot:?}");
    assert!(
        debug.contains("TOKEN") && !debug.contains("secret-value"),
        "{debug}"
    );
    assert_eq!(snapshot.var("TOKEN"), Some("secret-value"));
    assert_eq!(snapshot.var("OTHER"), None);
    let script = snapshot.script(&["PAGER", "not valid"], "echo hi");
    assert_eq!(
        script,
        "__agent_rs_keep_0=\"$PAGER\"\n\
         . '/tmp/it'\\''s/snap.sh' 2>/dev/null\n\
         export PAGER=\"$__agent_rs_keep_0\"\n\
         unset __agent_rs_keep_0\n\
         echo hi"
    );
    assert_eq!(eval_line("echo 'a'"), r"eval 'echo '\''a'\'''");
}

#[test]
fn knows_which_shells_it_supports() {
    assert_eq!(ShellKind::of("/bin/zsh"), Some(ShellKind::Zsh));
    assert_eq!(
        ShellKind::of("/opt/homebrew/bin/bash"),
        Some(ShellKind::Bash)
    );
    assert_eq!(ShellKind::of("/usr/bin/fish"), None);
    assert_eq!(ShellKind::of("/bin/sh"), None);
}

#[test]
fn names_snapshots_by_process_and_generation() {
    assert_eq!(snapshot_name(42, 3), "snapshot-42-3.sh");
    assert_eq!(owner_pid("snapshot-42-3.sh"), Some(42));
    // Named by an older version, with no generation.
    assert_eq!(owner_pid("snapshot-42.sh"), Some(42));
    assert_eq!(owner_pid(".capture-42-ab12"), Some(42));
    for name in [
        "snapshot-x.sh",
        "snapshot-42-x.sh",
        "snapshot-42-3.txt",
        "notes.txt",
    ] {
        assert_eq!(owner_pid(name), None, "{name}");
    }
}

#[cfg(unix)]
#[test]
fn cleans_up_after_runs_that_ended() {
    let dir = temp_dir("stale");
    let me = std::process::id();
    // No process has a pid this high.
    let dead = dir.join(snapshot_name(999_999_999, 0));
    let dead_old_style = dir.join("snapshot-999999999.sh");
    let mine = dir.join(snapshot_name(me, 0));
    let dead_capture = dir.join(".capture-999999999-ab12");
    let other = dir.join("notes.txt");
    for file in [&dead, &dead_old_style, &mine, &other] {
        std::fs::write(file, "x").unwrap();
    }
    std::fs::create_dir(&dead_capture).unwrap();
    clean_stale(&dir);
    assert!(!dead.exists() && !dead_old_style.exists() && !dead_capture.exists());
    assert!(mine.exists() && other.exists());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn removes_this_runs_superseded_snapshots() {
    let dir = temp_dir("own");
    let me = std::process::id();
    let (old, older, current) = (
        dir.join(snapshot_name(me, 1)),
        dir.join(format!("snapshot-{me}.sh")),
        dir.join(snapshot_name(me, 2)),
    );
    let (other_run, capture_dir) = (
        dir.join(snapshot_name(me + 1, 0)),
        dir.join(format!(".capture-{me}-ab12")),
    );
    for file in [&old, &older, &current, &other_run] {
        std::fs::write(file, "x").unwrap();
    }
    std::fs::create_dir(&capture_dir).unwrap();

    // Refreshed to generation 2: older generations of this run go.
    remove_own(&dir, Some(2));
    assert!(!old.exists() && !older.exists());
    assert!(current.exists() && other_run.exists() && capture_dir.exists());

    // Quitting: every snapshot of this run goes, and nothing else.
    remove_own(&dir, None);
    assert!(!current.exists());
    assert!(other_run.exists() && capture_dir.exists());
    let _ = std::fs::remove_dir_all(dir);
}

/// A fresh folder for one test.
fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "agent-rs-shell-env-{name}-{}-{}",
        std::process::id(),
        crate::fs_util::random_hex(4)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The first of `paths` that exists.
#[cfg(unix)]
fn find_shell(paths: &[&str]) -> Option<String> {
    paths
        .iter()
        .find(|path| Path::new(path).is_file())
        .map(|path| (*path).to_owned())
}

/// Takes a snapshot of `shell` with `home` as its home (and ZDOTDIR), then
/// runs `cmd` with it the way exec_command does, with `FROM_CALLER` set by
/// the caller.
#[cfg(unix)]
async fn snapshot_and_run(shell: &str, home: &Path, cmd: &str) -> (Snapshot, String) {
    let env = [("HOME", home.as_os_str()), ("ZDOTDIR", home.as_os_str())];
    let output = home.join("snapshot.sh");
    let snapshot = capture(shell, &output, &env, Duration::from_secs(20))
        .await
        .unwrap();
    let script = snapshot.script(&["FROM_CALLER"], &format!("exec 2>&1\n{}", eval_line(cmd)));
    let out = tokio::process::Command::new(shell)
        .arg("-c")
        .arg(script)
        .env("HOME", home)
        .env("ZDOTDIR", home)
        .env("FROM_CALLER", "caller")
        .output()
        .await
        .unwrap();
    (snapshot, String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Startup files that set a variable, PATH, aliases and a function, and
/// print noise the way prompts and banners do. One alias turns `rm` into
/// `rm -i`, which keeps the file when no one answers, and a function
/// replaces the `cd` builtin the way zoxide does.
#[cfg(unix)]
fn write_rc(home: &Path, rc: &str) {
    let bin = home.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let tool = bin.join("rc-tool");
    std::fs::write(&tool, "#!/bin/sh\necho tool-ran\n").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(
        home.join(rc),
        "echo 'banner noise'\necho 'err noise' >&2\n\
         export RC_VAR=\"it's from rc\"\n\
         export FROM_CALLER=rc\n\
         export PATH=\"$HOME/bin:$PATH\"\n\
         alias rc_alias='echo alias-ran'\n\
         alias rm='rm -i'\n\
         rc_func() { echo \"func-ran:$1\"; }\n\
         cd() { echo hijacked; }\n",
    )
    .unwrap();
    std::fs::write(home.join("victim"), "x").unwrap();
}

#[cfg(unix)]
fn assert_rc_applied(snapshot: &Snapshot, out: &str) {
    let text = std::fs::read_to_string(&snapshot.path).unwrap();
    assert!(!text.contains("noise"), "{text}");
    assert!(
        !text.contains("rm -i") && !text.contains("alias-ran"),
        "{text}"
    );
    assert!(snapshot.functions >= 1, "{snapshot:?}");
    // What an MCP config's `${RC_VAR}` expands to.
    assert_eq!(snapshot.var("RC_VAR"), Some("it's from rc"));
    assert_eq!(
        out, "it's from rc\nno-alias\nfunc-ran:x\ntool-ran\ncaller\nremoved\nreal-cd\n",
        "{text}"
    );
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(&snapshot.path)
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
}

/// Prints what the startup files set up; aliases and functions that replace
/// builtins must not apply.
#[cfg(unix)]
const CHECK: &str = "echo \"$RC_VAR\"\n\
                     rc_alias 2>/dev/null || echo no-alias\n\
                     rc_func x\n\
                     rc-tool\n\
                     echo \"$FROM_CALLER\"\n\
                     rm \"$HOME/victim\"\n\
                     if test -e \"$HOME/victim\"; then echo kept; else echo removed; fi\n\
                     cd / && test \"$PWD\" = / && echo real-cd";

#[cfg(unix)]
#[tokio::test]
async fn zsh_commands_see_what_zshrc_sets_up() {
    let Some(zsh) = find_shell(&["/bin/zsh", "/usr/bin/zsh", "/usr/local/bin/zsh"]) else {
        eprintln!("zsh not found; skipping");
        return;
    };
    let home = temp_dir("zsh");
    write_rc(&home, ".zshrc");
    // zsh reads ~/.zshenv even for `-c`; its aliases are removed too.
    std::fs::write(home.join(".zshenv"), "alias rc_alias='echo zshenv-alias'\n").unwrap();
    let (snapshot, out) = snapshot_and_run(&zsh, &home, CHECK).await;
    assert_rc_applied(&snapshot, &out);

    // The way MCP servers start: the program and its arguments follow the
    // script, found on the snapshot's PATH, with the server's own env kept.
    let out = tokio::process::Command::new(&zsh)
        .arg("-c")
        .arg(snapshot.script(&["FROM_CALLER"], "exec \"$0\" \"$@\""))
        .args([
            "sh",
            "-c",
            "rc-tool; echo \"$RC_VAR|$FROM_CALLER|$1\"",
            "x",
            "a b",
        ])
        .env("ZDOTDIR", &home)
        .env("FROM_CALLER", "server env")
        .output()
        .await
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "tool-ran\nit's from rc|server env|a b\n"
    );
    let _ = std::fs::remove_dir_all(home);
}

#[cfg(unix)]
#[tokio::test]
async fn bash_commands_see_what_bashrc_sets_up() {
    let Some(bash) = find_shell(&["/bin/bash", "/usr/bin/bash", "/usr/local/bin/bash"]) else {
        eprintln!("bash not found; skipping");
        return;
    };
    let home = temp_dir("bash");
    // No ~/.bash_profile sources it, so the capture does.
    write_rc(&home, ".bashrc");
    let (snapshot, out) = snapshot_and_run(&bash, &home, CHECK).await;
    assert_rc_applied(&snapshot, &out);
    let _ = std::fs::remove_dir_all(home);
}

#[cfg(unix)]
#[tokio::test]
async fn slow_startup_files_time_out() {
    let Some(zsh) = find_shell(&["/bin/zsh", "/usr/bin/zsh", "/usr/local/bin/zsh"]) else {
        return;
    };
    let home = temp_dir("slow");
    std::fs::write(home.join(".zshrc"), "sleep 30\n").unwrap();
    let env = [("HOME", home.as_os_str()), ("ZDOTDIR", home.as_os_str())];
    let started = std::time::Instant::now();
    let result = capture(&zsh, &home.join("s.sh"), &env, Duration::from_millis(500)).await;
    assert!(result.unwrap_err().contains("took over"));
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(!home.join("s.sh").exists());
    let _ = std::fs::remove_dir_all(home);
}

#[cfg(unix)]
#[tokio::test]
async fn startup_files_that_exit_early_fail() {
    let Some(zsh) = find_shell(&["/bin/zsh", "/usr/bin/zsh", "/usr/local/bin/zsh"]) else {
        return;
    };
    let home = temp_dir("exits");
    std::fs::write(home.join(".zshrc"), "exit 0\n").unwrap();
    let env = [("HOME", home.as_os_str()), ("ZDOTDIR", home.as_os_str())];
    let result = capture(&zsh, &home.join("s.sh"), &env, Duration::from_secs(10)).await;
    assert!(result.unwrap_err().contains("exited"));
    let _ = std::fs::remove_dir_all(home);
}

#[test]
fn turned_off_means_no_snapshot() {
    // Nothing in the tests turns snapshots on.
    assert!(!is_enabled());
    assert!(current().is_none());
    assert!(matches!(status(), Status::Off));
}
