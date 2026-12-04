//! Regression tests for mode changes while a classifier HTTP request is pending.

use super::*;
use crate::tools::{patch, shell};

async fn classify_while_changing_mode(
    job: &mut AgentJob,
    call: &Call,
    mode_after: PermissionMode,
) -> (Value, Vec<String>) {
    job.classifier = Some(ModelInfo {
        slug: "checker".into(),
        display_name: "Checker".into(),
        efforts: Vec::new(),
        default_effort: None,
        freeform_apply_patch: false,
        parallel_tool_calls: false,
        context_window: None,
    });
    let gate = Arc::new(tokio::sync::Barrier::new(2));
    let decision = json!({"decision":"allow", "reason":"Within the requested task."}).to_string();
    let delta = json!({"type":"response.output_text.delta", "delta":decision});
    let response = format!("data: {delta}\n\n{}", sse(&[]));
    let (base, mut requests) = serve_gated(vec![response], Some(gate.clone())).await;
    let http = reqwest::Client::new();
    let auth =
        crate::auth::AuthStore::in_memory(http.clone(), crate::auth::tokens_for_tests("acct"));
    let client = CodexClient::with_base_url(http, auth, &base);
    let activities = Arc::new(std::sync::Mutex::new(Vec::new()));
    let recorded = activities.clone();
    let on_update = move |update| {
        if let Update::Activity(line) = update {
            recorded.lock().unwrap().push(line);
        }
    };
    let change_mode = async {
        // The server received the classifier request, but cannot answer yet.
        gate.wait().await;
        *job.mode.write().unwrap() = mode_after;
        gate.wait().await;
    };
    let (output, ()) = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        tokio::join!(call.run(&client, job, &on_update), change_mode)
    })
    .await
    .expect("the call must reach the classifier and finish after its response");
    let request = requests.recv().await.unwrap();
    assert_eq!(request["model"], "checker");
    (output, activities.lock().unwrap().clone())
}

fn assert_stale(output: &Value, activities: &[String]) {
    assert!(
        output.as_str().unwrap().contains("approval mode changed"),
        "{output}"
    );
    assert!(activities.is_empty(), "{activities:?}");
}

#[cfg(unix)]
#[tokio::test]
async fn switching_to_ask_while_classifying_does_not_run_shell() {
    let dir = crate::checkpoints::tests::temp_dir("stale-shell");
    let mut job = job(PermissionMode::Auto);
    job.workdir = dir.clone();
    let call = Call {
        call_id: "shell".into(),
        name: shell::NAME.into(),
        arguments: json!({"cmd":"touch made.txt"}).to_string(),
        custom: false,
    };
    let (output, activities) =
        classify_while_changing_mode(&mut job, &call, PermissionMode::Ask).await;
    assert_stale(&output, &activities);
    assert!(!dir.join("made.txt").exists());
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn switching_to_ask_while_classifying_does_not_apply_patch() {
    // Exercise all patch encodings through the real sub-agent dispatcher.
    for encoding in ["custom", "json", "shell"] {
        let dir = crate::checkpoints::tests::temp_dir("stale-patch");
        std::fs::write(dir.join("keep.txt"), "keep me").unwrap();
        let mut job = job(PermissionMode::Auto);
        job.workdir = dir.clone();
        let patch = "*** Begin Patch\n*** Delete File: keep.txt\n*** End Patch";
        let call = Call {
            call_id: "patch".into(),
            name: if encoding == "shell" {
                shell::NAME
            } else {
                patch::NAME
            }
            .into(),
            arguments: match encoding {
                "custom" => patch.into(),
                "json" => json!({"input":patch}).to_string(),
                _ => json!({"cmd":format!("apply_patch <<'EOF'\n{patch}\nEOF")}).to_string(),
            },
            custom: encoding == "custom",
        };
        let (output, activities) =
            classify_while_changing_mode(&mut job, &call, PermissionMode::Ask).await;
        assert_stale(&output, &activities);
        assert_eq!(
            std::fs::read_to_string(dir.join("keep.txt")).unwrap(),
            "keep me"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[tokio::test]
async fn switching_to_ask_while_classifying_does_not_dispatch_mcp() {
    let mut job = mcp_job(PermissionMode::Auto);
    let call = Call {
        call_id: "mcp".into(),
        name: "mcp__docs__delete".into(),
        arguments: "{}".into(),
        custom: false,
    };
    let (output, activities) =
        classify_while_changing_mode(&mut job, &call, PermissionMode::Ask).await;
    // Dispatch would report "Calling ..." and fail with "isn't connected".
    assert_stale(&output, &activities);
}

#[tokio::test]
async fn classifier_approval_runs_when_mode_still_allows_it() {
    for mode_after in [PermissionMode::Auto, PermissionMode::Bypass] {
        let mut job = mcp_job(PermissionMode::Auto);
        let call = Call {
            call_id: "mcp".into(),
            name: "mcp__docs__delete".into(),
            arguments: "{}".into(),
            custom: false,
        };
        let (output, activities) = classify_while_changing_mode(&mut job, &call, mode_after).await;
        assert!(
            output.as_str().unwrap().contains("isn't connected"),
            "{output}"
        );
        assert_eq!(activities, ["Calling docs › delete"]);
    }
}
