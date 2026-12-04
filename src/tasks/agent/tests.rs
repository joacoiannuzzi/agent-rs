//! Tests for sub-agents: their loop, tool calls and approval checks.

mod approval;

use std::path::Path;

use super::calls::allowed;
use super::*;
use crate::permissions::CallKind;
use crate::skills;

#[test]
fn reads_calls_and_message_text() {
    let call = Call::from_item(&json!({"type": "function_call", "call_id": "c1",
        "name": "read_files", "arguments": "{\"path\":\"a\"}"}))
    .unwrap();
    assert_eq!((call.name.as_str(), call.custom), ("read_files", false));
    let custom = Call::from_item(&json!({"type": "custom_tool_call", "call_id": "c2",
        "name": "apply_patch", "input": "*** Begin Patch"}))
    .unwrap();
    assert_eq!(
        (custom.arguments.as_str(), custom.custom),
        ("*** Begin Patch", true)
    );
    assert!(Call::from_item(&json!({"type": "reasoning"})).is_none());

    let message = json!({"type": "message", "role": "assistant",
        "content": [{"type": "output_text", "text": "Found "}, {"type": "output_text", "text": "it."}]});
    assert_eq!(message_text(&message).as_deref(), Some("Found it."));
    assert!(message_text(&json!({"type": "message", "content": []})).is_none());
}

/// A server answering one request per scripted SSE body, in order; the
/// receiver gets each request's JSON body.
async fn serve(replies: Vec<String>) -> (String, tokio::sync::mpsc::UnboundedReceiver<Value>) {
    serve_gated(replies, None).await
}

/// Optionally pauses after receiving each request, until the test changes mode.
async fn serve_gated(
    replies: Vec<String>,
    gate: Option<Arc<tokio::sync::Barrier>>,
) -> (String, tokio::sync::mpsc::UnboundedReceiver<Value>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        for reply in replies {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut buf = vec![0u8; 65536];
            let body = loop {
                let n = sock.read(&mut buf).await.unwrap();
                request.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&request).to_string();
                if let Some(split) = text.find("\r\n\r\n") {
                    let len = text
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .map(|v| v.trim().parse::<usize>().unwrap())
                        })
                        .unwrap_or(0);
                    if request.len() >= split + 4 + len {
                        break text[split + 4..].to_owned();
                    }
                }
            };
            let _ = tx.send(serde_json::from_str(&body).unwrap());
            if let Some(gate) = &gate {
                gate.wait().await;
                gate.wait().await;
            }
            let head =
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
            sock.write_all(head.as_bytes()).await.unwrap();
            sock.write_all(reply.as_bytes()).await.unwrap();
        }
    });
    (format!("http://{addr}"), rx)
}

fn sse(items: &[Value]) -> String {
    let mut body: String = items
        .iter()
        .map(|item| {
            let event = json!({"type": "response.output_item.done", "item": item});
            format!("data: {event}\n\n")
        })
        .collect();
    body.push_str("data: {\"type\":\"response.completed\",\"response\":{}}\n\n");
    body
}

#[tokio::test]
async fn incomplete_round_does_not_launch_its_foreground_patch() {
    let dir = crate::checkpoints::tests::temp_dir("subagent-incomplete");
    let reply = sse(&[json!({
        "type": "custom_tool_call",
        "call_id": "must-not-run",
        "name": "apply_patch",
        "input": "*** Begin Patch\n*** Add File: unexpected\n+data\n*** End Patch"
    })])
    .replace("response.completed", "response.incomplete");
    let (base, _requests) = serve(vec![reply]).await;
    let http = reqwest::Client::new();
    let auth =
        crate::auth::AuthStore::in_memory(http.clone(), crate::auth::tokens_for_tests("acct"));
    let client = CodexClient::with_base_url(http, auth, &base);
    let mut job = job(PermissionMode::Bypass);
    job.workdir = dir.clone();
    let report = run(&client, job, |_| {}).await;
    assert!(report.unwrap_err().contains("cut short"));
    assert!(!dir.join("unexpected").exists());
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn works_through_tool_calls_to_a_report() {
    let dir = std::env::temp_dir().join(format!("agent-rs-subagent-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("notes.txt"), "hello").unwrap();
    let (base, mut requests) = serve(vec![
        sse(&[
            json!({"type": "function_call", "call_id": "c1", "name": "list_dir",
                   "arguments": "{\"path\":\".\"}"}),
            json!({"type": "function_call", "call_id": "c2", "name": "exec_command",
                   "arguments": "{\"cmd\":\"touch made.txt\"}"}),
        ]),
        sse(&[json!({"type": "message", "role": "assistant",
                     "content": [{"type": "output_text", "text": "There is notes.txt."}]})]),
    ])
    .await;
    let http = reqwest::Client::new();
    let auth =
        crate::auth::AuthStore::in_memory(http.clone(), crate::auth::tokens_for_tests("acct"));
    let client = CodexClient::with_base_url(http, auth, &base);
    let mut job = job(PermissionMode::Ask);
    job.workdir = dir.clone();
    let log = Arc::new(std::sync::Mutex::new(Vec::new()));
    let updates = log.clone();
    let report = run(&client, job, move |update| {
        if let Update::Log(line) = update {
            updates.lock().unwrap().push(line);
        }
    })
    .await;
    assert_eq!(report.as_deref(), Ok("There is notes.txt."));

    let first = requests.recv().await.unwrap();
    let tools: Vec<&str> = first["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    // In Ask mode it can only read.
    assert_eq!(
        tools,
        ["read_files", "list_dir", "grep_files", "view_image"]
    );
    assert_eq!(first["input"][1]["content"][0]["text"], "p");

    let second = requests.recv().await.unwrap();
    let outputs: Vec<&Value> = second["input"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| item["type"] == "function_call_output")
        .collect();
    assert_eq!(outputs.len(), 2);
    assert!(outputs[0]["output"].as_str().unwrap().contains("notes.txt"));
    assert!(
        outputs[1]["output"]
            .as_str()
            .unwrap()
            .starts_with("The command was not run"),
        "{}",
        outputs[1]
    );
    assert!(!dir.join("made.txt").exists());
    let log = log.lock().unwrap();
    assert!(log.iter().any(|line| line == "$ touch made.txt"), "{log:?}");
    std::fs::remove_dir_all(&dir).unwrap();
}

fn job(mode: PermissionMode) -> AgentJob {
    AgentJob {
        model: "m".into(),
        effort: None,
        freeform_apply_patch: false,
        parallel_tool_calls: true,
        description: "Look".into(),
        prompt: "p".into(),
        workdir: PathBuf::from("/p"),
        environment: String::new(),
        mode: Arc::new(RwLock::new(mode)),
        allowed: vec![AllowedCommand {
            command: "make deploy".into(),
            dir: PathBuf::from("/p"),
        }],
        saved: SavedRules::default(),
        allowed_tools: Vec::new(),
        mcp: SharedTools::default(),
        skills: Vec::new(),
        max_rounds: DEFAULT_ROUNDS,
        classifier: None,
        user_messages: Vec::new(),
        hooks: Default::default(),
        hook_context: Default::default(),
    }
}

#[tokio::test]
async fn runs_commands_a_saved_rule_covers() {
    use crate::permissions::saved::{Rule, Scope, canonical_folder};
    let http = reqwest::Client::new();
    let auth =
        crate::auth::AuthStore::in_memory(http.clone(), crate::auth::tokens_for_tests("acct"));
    let client = CodexClient::with_base_url(http, auth, "http://127.0.0.1:9");
    let dir = std::env::temp_dir().join(format!(
        "agent-rs-subagent-rules-{}",
        crate::fs_util::random_hex(6)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let dir = canonical_folder(&dir).unwrap();
    let mut auto = job(PermissionMode::Auto);
    auto.workdir = dir.clone();
    let prefix = Rule::Prefix {
        prefix: "cargo test".into(),
    };
    auto.saved.add(Scope::Folder(dir.clone()), prefix).unwrap();
    // No classifier model: only the saved rule lets it run.
    assert!(
        allowed(&client, &auto, CallKind::Shell, "cargo test --lib", &dir)
            .await
            .is_ok()
    );
    assert!(
        allowed(&client, &auto, CallKind::Shell, "cargo test; rm x", &dir)
            .await
            .is_err()
    );
    assert!(
        allowed(&client, &auto, CallKind::Shell, "cargo build", &dir)
            .await
            .is_err()
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn gates_calls_by_the_mode_at_call_time() {
    let http = reqwest::Client::new();
    let auth =
        crate::auth::AuthStore::in_memory(http.clone(), crate::auth::tokens_for_tests("acct"));
    let client = CodexClient::with_base_url(http, auth, "http://127.0.0.1:9");
    let dir = Path::new("/p");
    let ask = job(PermissionMode::Ask);
    assert!(
        allowed(&client, &ask, CallKind::Shell, "ls", dir)
            .await
            .is_err()
    );
    // Commands the chat always allows run in any mode.
    assert!(
        allowed(&client, &ask, CallKind::Shell, "make deploy", dir)
            .await
            .is_ok()
    );

    let auto = job(PermissionMode::Auto);
    assert!(
        allowed(&client, &auto, CallKind::Shell, "git status", dir)
            .await
            .is_ok()
    );
    assert!(
        allowed(&client, &auto, CallKind::Shell, "sudo rm -rf /", dir)
            .await
            .is_err()
    );
    // Without a classifier model, what the rules leave open is refused.
    let patch = "*** Begin Patch\n*** Delete File: a\n*** End Patch";
    assert!(
        allowed(&client, &auto, CallKind::Patch, patch, dir)
            .await
            .is_err()
    );

    *auto.mode.write().unwrap() = PermissionMode::Bypass;
    assert!(
        allowed(&client, &auto, CallKind::Patch, patch, dir)
            .await
            .is_ok()
    );
    assert!(environment(&auto).contains("without the user seeing them first"));
}

fn mcp_tool(name: &str, read_only: bool) -> crate::mcp::McpTool {
    crate::mcp::McpTool {
        function: format!("mcp__docs__{name}"),
        server: "docs".into(),
        def: crate::mcp::client::ToolDef {
            name: name.into(),
            description: String::new(),
            input_schema: json!({"type": "object"}),
            read_only,
        },
    }
}

/// A job with MCP tools `search` (read-only), `pin` (always allowed in the
/// chat) and `delete`.
fn mcp_job(mode: PermissionMode) -> AgentJob {
    let mut job = job(mode);
    job.mcp = SharedTools::for_test(vec![
        mcp_tool("search", true),
        mcp_tool("pin", false),
        mcp_tool("delete", false),
    ]);
    job.allowed_tools = vec!["mcp__docs__pin".into()];
    job
}

fn offered(job: &AgentJob) -> Vec<String> {
    extras::specs(job, read_mode(&job.mode))
        .iter()
        .filter_map(|spec| spec["name"].as_str().map(str::to_owned))
        .collect()
}

/// Runs `function` through the sub-agent's dispatch; the servers aren't
/// connected, so a call that is let through fails with that.
async fn call_mcp(job: &AgentJob, function: &str) -> String {
    let http = reqwest::Client::new();
    let auth =
        crate::auth::AuthStore::in_memory(http.clone(), crate::auth::tokens_for_tests("acct"));
    let client = CodexClient::with_base_url(http, auth, "http://127.0.0.1:9");
    let call = Call {
        call_id: "c".into(),
        name: function.into(),
        arguments: "{}".into(),
        custom: false,
    };
    match call.run(&client, job, &|_| {}).await {
        Value::String(text) => text,
        other => other.to_string(),
    }
}

#[tokio::test]
async fn runs_mcp_tools_a_saved_rule_covers() {
    use crate::permissions::saved::{Rule, Scope};
    let mut ask = mcp_job(PermissionMode::Ask);
    let delete = Rule::Tool {
        function: "mcp__docs__delete".into(),
    };
    ask.saved.add(Scope::Everywhere, delete).unwrap();
    assert_eq!(offered(&ask).len(), 3);
    assert!(
        call_mcp(&ask, "mcp__docs__delete")
            .await
            .contains("isn't connected")
    );
}

#[tokio::test]
async fn gates_mcp_calls_like_commands() {
    let not_connected = "isn't connected";
    let ask = mcp_job(PermissionMode::Ask);
    // Ask mode offers only the tools that run without asking.
    assert_eq!(offered(&ask), ["mcp__docs__search", "mcp__docs__pin"]);
    assert!(
        call_mcp(&ask, "mcp__docs__search")
            .await
            .contains(not_connected)
    );
    assert!(
        call_mcp(&ask, "mcp__docs__pin")
            .await
            .contains(not_connected)
    );
    let refused = call_mcp(&ask, "mcp__docs__delete").await;
    assert!(
        refused.starts_with("The tool was not run: the user approves each call"),
        "{refused}"
    );
    assert!(environment(&ask).contains("only those that only read"));

    // Auto mode offers them all; without a model for the safety check,
    // what needs one is refused.
    let auto = mcp_job(PermissionMode::Auto);
    assert_eq!(offered(&auto).len(), 3);
    let refused = call_mcp(&auto, "mcp__docs__delete").await;
    assert!(refused.contains("no model is available"), "{refused}");
    assert!(
        call_mcp(&auto, "mcp__docs__pin")
            .await
            .contains(not_connected)
    );

    // The mode is read at each call.
    *auto.mode.write().unwrap() = PermissionMode::Bypass;
    assert!(
        call_mcp(&auto, "mcp__docs__delete")
            .await
            .contains(not_connected)
    );

    // Without MCP tools or skills, nothing extra is offered.
    let plain = job(PermissionMode::Bypass);
    assert!(offered(&plain).is_empty());
    assert!(
        call_mcp(&plain, "mcp__docs__search")
            .await
            .starts_with("Unknown tool")
    );
}

#[tokio::test]
async fn loads_skills() {
    let base = std::env::temp_dir().join(format!("agent-rs-subagent-skill-{}", std::process::id()));
    let dir = base.join("pdf");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("SKILL.md"),
        "---\nname: pdf\ndescription: d\n---\nUse pdftotext.\n",
    )
    .unwrap();
    let mut job = job(PermissionMode::Ask);
    job.skills = vec![Skill {
        name: "pdf".into(),
        description: "Reads PDFs".into(),
        source: skills::Source::User,
        dir: dir.clone(),
    }];
    assert_eq!(offered(&job), [skills::tool::NAME]);
    assert!(environment(&job).contains("- pdf: Reads PDFs"));
    let http = reqwest::Client::new();
    let auth =
        crate::auth::AuthStore::in_memory(http.clone(), crate::auth::tokens_for_tests("acct"));
    let client = CodexClient::with_base_url(http, auth, "http://127.0.0.1:9");
    let call = |name: &str| Call {
        call_id: "c".into(),
        name: skills::tool::NAME.into(),
        arguments: json!({ "name": name }).to_string(),
        custom: false,
    };
    let loaded = call("pdf").run(&client, &job, &|_| {}).await.to_string();
    assert!(loaded.contains("Use pdftotext."), "{loaded}");
    let unknown = call("docx").run(&client, &job, &|_| {}).await.to_string();
    assert!(unknown.contains("Available skills: pdf."), "{unknown}");
    std::fs::remove_dir_all(&base).unwrap();
}

#[tokio::test]
async fn reports_what_it_got_done_at_the_round_limit() {
    let (base, mut requests) = serve(vec![
        sse(&[
            json!({"type": "function_call", "call_id": "c1", "name": "list_dir",
                     "arguments": "{\"path\":\".\"}"}),
        ]),
        sse(&[json!({"type": "message", "role": "assistant",
                     "content": [{"type": "output_text", "text": "Half done."}]})]),
    ])
    .await;
    let http = reqwest::Client::new();
    let auth =
        crate::auth::AuthStore::in_memory(http.clone(), crate::auth::tokens_for_tests("acct"));
    let client = CodexClient::with_base_url(http, auth, &base);
    let mut job = job(PermissionMode::Ask);
    job.workdir = std::env::temp_dir();
    job.max_rounds = 1;
    let report = run(&client, job, |_| {}).await.unwrap();
    assert!(
        report.starts_with("[The sub-agent stopped at its limit of 1 rounds"),
        "{report}"
    );
    assert!(
        report.contains("up to 100 rounds with `max_rounds`"),
        "{report}"
    );
    assert!(report.ends_with("\n\nHalf done."), "{report}");

    requests.recv().await.unwrap();
    let last = requests.recv().await.unwrap();
    let input = last["input"].as_array().unwrap();
    // The call's result goes along with the request for a report.
    assert!(
        input
            .iter()
            .any(|item| item["type"] == "function_call_output")
    );
    let ask = input.last().unwrap()["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(ask.starts_with("You have used all 1 rounds"), "{ask}");
}

#[tokio::test]
async fn an_incomplete_wrap_up_is_not_a_successful_report() {
    let dir = crate::checkpoints::tests::temp_dir("incomplete-wrap-up");
    let partial = sse(&[json!({"type": "message", "role": "assistant",
        "content": [{"type": "output_text", "text": "Partial report."}]})])
        .replace(
            r#"{"type":"response.completed","response":{}}"#,
            r#"{"type":"response.incomplete","response":{"incomplete_details":{"reason":"max_output_tokens"}}}"#,
        );
    let (base, mut requests) = serve(vec![
        sse(&[
            json!({"type": "function_call", "call_id": "c1", "name": "list_dir",
            "arguments": "{\"path\":\".\"}"}),
        ]),
        partial,
    ])
    .await;
    let http = reqwest::Client::new();
    let auth =
        crate::auth::AuthStore::in_memory(http.clone(), crate::auth::tokens_for_tests("acct"));
    let client = CodexClient::with_base_url(http, auth, &base);
    let mut job = job(PermissionMode::Ask);
    job.workdir = dir.clone();
    job.max_rounds = 1;
    let error = run(&client, job, |_| {}).await.unwrap_err();
    assert!(error.contains("report was cut short"), "{error}");
    assert!(error.contains("max output tokens"), "{error}");
    requests.recv().await.unwrap();
    requests.recv().await.unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn reports_the_files_its_patches_change() {
    let dir = crate::checkpoints::tests::temp_dir("subagent-patch");
    std::fs::write(dir.join("a.txt"), "one\n").unwrap();
    let mut job = job(PermissionMode::Bypass);
    job.workdir = dir.clone();
    let http = reqwest::Client::new();
    let auth =
        crate::auth::AuthStore::in_memory(http.clone(), crate::auth::tokens_for_tests("acct"));
    let client = CodexClient::with_base_url(http, auth, "http://127.0.0.1:9");
    let call = Call {
        call_id: "s1".into(),
        name: crate::tools::patch::NAME.into(),
        arguments: "*** Begin Patch\n*** Update File: a.txt\n@@\n-one\n+two\n*** End Patch".into(),
        custom: true,
    };
    let patches = Arc::new(std::sync::Mutex::new(Vec::new()));
    let updates = patches.clone();
    call.run(&client, &job, &move |update| {
        if let Update::Patch { call_id, changes } = update {
            updates.lock().unwrap().push((call_id, changes));
        }
    })
    .await;
    let patches = patches.lock().unwrap();
    assert_eq!(patches.len(), 1);
    let (call_id, changes) = &patches[0];
    assert_eq!(call_id, "s1");
    assert_eq!(changes.len(), 1);
    assert_eq!(
        changes[0].before,
        crate::checkpoints::FileState::Contents(b"one\n".to_vec())
    );
    assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "two\n");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn stopped_subagent_still_delivers_its_blocking_patch_effects() {
    use std::sync::{Mutex, mpsc};
    use std::time::Duration;

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let dir = crate::checkpoints::tests::temp_dir("subagent-stopped-patch");
    std::fs::write(dir.join("file"), "before\n").unwrap();
    let mut job = job(PermissionMode::Bypass);
    job.workdir = dir.clone();
    let http = reqwest::Client::new();
    let auth =
        crate::auth::AuthStore::in_memory(http.clone(), crate::auth::tokens_for_tests("acct"));
    let client = CodexClient::with_base_url(http, auth, "http://127.0.0.1:9");
    let call = Call {
        call_id: "patch-in-stopped-agent".into(),
        name: crate::tools::patch::NAME.into(),
        arguments: "*** Begin Patch\n*** Update File: file\n@@\n-before\n+after\n*** End Patch"
            .into(),
        custom: true,
    };
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let release_rx = Arc::new(Mutex::new(release_rx));
    let (effects_tx, effects_rx) = mpsc::channel();
    let task = runtime.spawn(async move {
        call.run(&client, &job, &move |update| {
            if let Update::Patch { call_id, changes } = update {
                started_tx.send(()).unwrap();
                release_rx
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(5))
                    .unwrap();
                effects_tx.send((call_id, changes)).unwrap();
            }
        })
        .await
    });
    started_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    task.abort();
    let stopped = runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .unwrap()
    });
    assert!(stopped.unwrap_err().is_cancelled());
    release_tx.send(()).unwrap();
    let (call_id, changes) = effects_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(call_id, "patch-in-stopped-agent");
    assert_eq!(changes.len(), 1);
    assert_eq!(
        changes[0].before,
        crate::checkpoints::FileState::Contents(b"before\n".to_vec())
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("file")).unwrap(),
        "after\n"
    );
    drop(runtime);
    std::fs::remove_dir_all(dir).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn hooks_see_sub_agent_calls() {
    let http = reqwest::Client::new();
    let auth =
        crate::auth::AuthStore::in_memory(http.clone(), crate::auth::tokens_for_tests("acct"));
    let client = CodexClient::with_base_url(http, auth, "http://127.0.0.1:9");
    let mut job = job(PermissionMode::Bypass);
    job.workdir = std::env::temp_dir();
    job.hook_context.folder = std::env::temp_dir();
    job.hook_context.agent = Some("agent-1".into());
    job.hooks = Arc::new(
        crate::hooks::config::parse(
            r#"{"hooks": {
                "PreToolUse": [{"matcher": "exec_command",
                    "command": "grep -q forbidden && { echo 'not that' >&2; exit 2; }; exit 0"}],
                "PostToolUse": [{"matcher": "exec_*",
                    "command": "grep -q '\"agent_id\":\"agent-1\"' && echo 'checked by hook'"}]
            }}"#,
        )
        .unwrap(),
    );
    let call = |cmd: &str| Call {
        call_id: "c1".into(),
        name: "exec_command".into(),
        arguments: json!({ "cmd": cmd }).to_string(),
        custom: false,
    };
    let blocked = call("echo forbidden").run(&client, &job, &|_| {}).await;
    assert_eq!(blocked, json!("Blocked by hook: not that"));
    let ran = call("echo fine").run(&client, &job, &|_| {}).await;
    let ran = ran.as_str().unwrap();
    assert!(ran.contains("fine"), "{ran}");
    assert!(
        ran.ends_with("\n\n[PostToolUse hook]\nchecked by hook"),
        "{ran}"
    );
}
