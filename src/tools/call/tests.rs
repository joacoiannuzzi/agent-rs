//! Table tests for the shared wire decoder and argument normalization.

use super::*;
use serde_json::json;
use std::path::Path;

#[test]
fn decodes_wire_calls_without_losing_identity() {
    for (item, expected) in [
        (
            json!({"type":"function_call", "call_id":"f", "name":"exec_command",
                "arguments":"{\"cmd\":\"pwd\"}"}),
            Some(("f", "exec_command", "{\"cmd\":\"pwd\"}", false)),
        ),
        (
            json!({"type":"custom_tool_call", "call_id":"c", "name":"apply_patch", "input":"raw"}),
            Some(("c", "apply_patch", "raw", true)),
        ),
        (
            json!({"type":"function_call", "call_id":"f"}),
            Some(("f", "", "{}", false)),
        ),
        (
            json!({"type":"custom_tool_call", "call_id":"c"}),
            Some(("c", "", "", true)),
        ),
        (json!({"type":"function_call", "name":"exec_command"}), None),
        (json!({"type":"message", "call_id":"m"}), None),
    ] {
        let call = ParsedCall::from_item(&item);
        assert_eq!(
            call.as_ref().map(|c| (
                c.call_id.as_str(),
                c.name.as_str(),
                c.arguments.as_str(),
                c.custom
            )),
            expected,
            "{item}"
        );
    }
}

#[test]
fn normalizes_shared_tools_and_leaves_loop_specific_tools_alone() {
    let patch = "*** Begin Patch\n*** Delete File: a.txt\n*** End Patch";
    let json_patch = json!({"input":patch}).to_string();
    let heredoc =
        json!({"cmd":format!("apply_patch <<'EOF'\n{patch}\nEOF"), "workdir":"src"}).to_string();
    for (name, arguments, custom, expected, workdir) in [
        (
            "exec_command",
            r#"{"cmd":"pwd","workdir":"src"}"#,
            false,
            "shell",
            Some("src"),
        ),
        ("apply_patch", patch, true, "patch", None),
        ("apply_patch", json_patch.as_str(), false, "patch", None),
        (
            "exec_command",
            heredoc.as_str(),
            false,
            "patch",
            Some("src"),
        ),
        ("read_files", r#"{"path":"a"}"#, false, "file", None),
        ("list_dir", r#"{"path":"."}"#, false, "file", None),
        ("grep_files", r#"{"pattern":"a"}"#, false, "file", None),
        ("view_image", r#"{"path":"a.png"}"#, false, "file", None),
        ("load_skill", r#"{"name":"pdf"}"#, false, "skill", None),
        ("mcp__s__tool", "{}", false, "mcp", None),
        ("update_plan", "{}", false, "other", None),
        ("spawn_agent", "{}", false, "other", None),
        ("unknown", "{}", false, "other", None),
        ("exec_command", r#"{"cmd":"pwd"}"#, true, "other", None),
        ("read_files", r#"{"path":"a"}"#, true, "other", None),
        ("load_skill", r#"{"name":"pdf"}"#, true, "other", None),
        ("mcp__s__tool", "{}", true, "other", None),
    ] {
        let (kind, dir) = match normalize(name, arguments, custom).unwrap() {
            NormalizedCall::Shell(call) => {
                assert_eq!(call.cmd, "pwd");
                ("shell", call.workdir)
            }
            NormalizedCall::Patch { text, workdir } => {
                assert_eq!(text, patch);
                ("patch", workdir)
            }
            NormalizedCall::File(_) => ("file", None),
            NormalizedCall::Skill(name) => {
                assert_eq!(name, "pdf");
                ("skill", None)
            }
            NormalizedCall::Mcp => ("mcp", None),
            NormalizedCall::Other => ("other", None),
        };
        assert_eq!(
            (kind, dir.as_deref()),
            (expected, workdir),
            "{name}: {arguments}"
        );
    }
}

#[test]
fn rejects_invalid_shared_arguments_consistently() {
    let invalid_heredoc =
        json!({"cmd":"apply_patch <<'EOF'\n*** Begin Patch\nbad\n*** End Patch\nEOF"}).to_string();
    for (name, arguments, custom, prefix) in [
        ("exec_command", "{", false, "Invalid arguments"),
        ("exec_command", "{}", false, "Invalid arguments"),
        (
            "exec_command",
            r#"{"cmd":" "}"#,
            false,
            "The command is empty",
        ),
        ("apply_patch", "{}", false, "Invalid arguments"),
        ("apply_patch", "raw", false, "Invalid arguments"),
        ("apply_patch", "raw", true, "Invalid patch"),
        ("apply_patch", r#"{"input":"raw"}"#, false, "Invalid patch"),
        (
            "exec_command",
            invalid_heredoc.as_str(),
            false,
            "Invalid patch",
        ),
        ("read_files", "{}", false, "Give a file"),
        ("view_image", "{}", false, "Invalid arguments"),
        ("load_skill", "{}", false, "Invalid arguments"),
        (
            "mcp__s__tool",
            "[]",
            false,
            "The arguments must be a JSON object",
        ),
        ("mcp__s__tool", "{", false, "Invalid"),
    ] {
        let error = normalize(name, arguments, custom).err().unwrap();
        assert!(error.starts_with(prefix), "{name}: {error}");
    }
}

#[test]
fn preserves_shell_options_and_resolves_patch_workdirs_like_shell() {
    let folder = std::env::temp_dir();
    let absolute = folder.join("elsewhere");
    for workdir in [None, Some(Path::new("src")), Some(absolute.as_path())] {
        let patch = "*** Begin Patch\n*** Delete File: a\n*** End Patch";
        let arguments = json!({
            "cmd":format!("apply_patch <<'EOF'\n{patch}\nEOF"), "workdir":workdir
        })
        .to_string();
        let NormalizedCall::Patch { workdir, .. } =
            normalize(shell::NAME, &arguments, false).unwrap()
        else {
            panic!("shell patch was not normalized");
        };
        let shell = shell::ShellCall::parse(&arguments).unwrap();
        assert_eq!(
            shell::resolve_dir(workdir.as_deref(), &folder),
            shell.resolve_workdir(&folder)
        );
    }
    let arguments =
        r#"{"cmd":"pwd","timeout_ms":123,"tty":true,"yield_time_ms":456,"run_in_background":true}"#;
    let NormalizedCall::Shell(call) = normalize(shell::NAME, arguments, false).unwrap() else {
        panic!("expected shell");
    };
    assert_eq!(call, shell::ShellCall::parse(arguments).unwrap());
}
