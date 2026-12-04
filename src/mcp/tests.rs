//! Tests for the manager: server status, tools, sign-in and config sync.

use super::*;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::mpsc;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::json;
use sha2::{Digest, Sha256};

use super::auth::AuthStore;
use super::client::Hooks;
use super::config::{ServerConfig, StdioConfig, Transport};
use super::mock::{MockServer, Request, Response, finish_authorization};

type Events = mpsc::Receiver<McpEvent>;

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
}

fn manager_with(
    rt: &tokio::runtime::Runtime,
    config_path: Option<PathBuf>,
    open_url: OpenUrl,
) -> (McpManager, Events) {
    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(tx);
    let notify: Notify = Arc::new(move |event| {
        let _ = tx.lock().unwrap().send(event);
    });
    let manager = McpManager::with(
        rt.handle().clone(),
        notify,
        reqwest::Client::new(),
        Arc::new(AuthStore::in_memory()),
        config_path,
        open_url,
    );
    (manager, rx)
}

fn manager() -> (McpManager, Events, tokio::runtime::Runtime) {
    let rt = runtime();
    let (manager, rx) = manager_with(&rt, None, Arc::new(|_| {}));
    (manager, rx, rt)
}

fn def(name: &str, read_only: bool) -> ToolDef {
    ToolDef {
        name: name.into(),
        description: String::new(),
        input_schema: json!({"type": "object", "properties": {}}),
        read_only,
    }
}

/// Adds a local server as if it had just been started in `generation`.
fn add_server(manager: &mut McpManager, name: &str, generation: u64) {
    manager.servers.push(Server {
        name: name.into(),
        status: ServerStatus::Starting,
        tools: Vec::new(),
        config: ServerConfig {
            name: name.into(),
            transport: Transport::Stdio(StdioConfig {
                command: "true".into(),
                ..StdioConfig::default()
            }),
            disabled: false,
            remote: false,
            location: "true".into(),
        },
        signed_in: false,
        sign_in_error: None,
        sign_in_url: None,
        connection: None,
        generation,
        challenge: Challenge::default(),
        sign_in: None,
    });
}

/// An in-process connection and the server's end of it; dropping that
/// end closes the connection.
fn connection(rt: &tokio::runtime::Runtime) -> (Arc<Connection>, tokio::io::DuplexStream) {
    let _guard = rt.enter();
    let (client, server) = tokio::io::duplex(64);
    let (read, write) = tokio::io::split(client);
    let connection = Arc::new(Connection::new(read, write, Hooks::default()));
    (connection, server)
}

/// Applies events until `done` holds; panics after ten seconds.
fn pump(manager: &mut McpManager, rx: &Events, done: impl Fn(&McpManager) -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !done(manager) {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        match rx.recv_timeout(left) {
            Ok(event) => {
                manager.apply(event);
            }
            Err(_) => panic!(
                "timed out; statuses: {:?}",
                manager
                    .servers
                    .iter()
                    .map(|s| (&s.name, &s.status, &s.sign_in_error))
                    .collect::<Vec<_>>()
            ),
        }
    }
}

#[test]
fn offers_tools_of_connected_servers() {
    let (mut manager, _rx, rt) = manager();
    add_server(&mut manager, "fs", 1);
    add_server(&mut manager, "web", 2);
    let (connection, peer) = connection(&rt);
    manager.apply(McpEvent::Started {
        generation: 1,
        server: "fs".into(),
        result: Ok((connection, vec![def("read", true), def("write", false)])),
    });
    manager.apply(McpEvent::Started {
        generation: 2,
        server: "web".into(),
        result: Err(StartError::Failed("Could not start `web`".into())),
    });
    assert_eq!(manager.servers[0].status, ServerStatus::Connected);
    assert_eq!(
        manager.servers[1].status,
        ServerStatus::Failed("Could not start `web`".into())
    );

    let names: Vec<String> = manager
        .specs()
        .iter()
        .map(|s| s["name"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(names, ["mcp__fs__read", "mcp__fs__write"]);
    assert!(manager.is_read_only("mcp__fs__read"));
    assert!(!manager.is_read_only("mcp__fs__write"));
    assert!(!manager.is_read_only("mcp__fs__nope"));
    let note = manager.environment_note().unwrap();
    assert!(note.contains("fs (2 tools)"), "{note}");
    assert!(!note.contains("sign in"), "{note}");

    // Unknown tools and bad arguments fail before anything is sent.
    assert!(
        manager
            .call("c1".into(), "mcp__web__x", "{}", |_| {})
            .is_err()
    );
    assert!(
        manager
            .call("c2".into(), "mcp__fs__read", "[1]", |_| {})
            .is_err()
    );

    // A stale event from an earlier start is ignored.
    manager.apply(McpEvent::Closed {
        generation: 0,
        server: "fs".into(),
        reason: "old".into(),
    });
    assert_eq!(manager.servers[0].status, ServerStatus::Connected);
    manager.apply(McpEvent::Closed {
        generation: 1,
        server: "fs".into(),
        reason: "The server exited.".into(),
    });
    assert_eq!(
        manager.servers[0].status,
        ServerStatus::Failed("The server exited.".into())
    );
    assert!(manager.specs().is_empty());
    assert!(manager.environment_note().is_none());
    drop(peer);
}

#[test]
fn closed_before_reporting_counts_as_failed() {
    let (mut manager, _rx, rt) = manager();
    add_server(&mut manager, "s", 1);
    let (connection, peer) = connection(&rt);
    drop(peer); // The server goes away; the reader closes the connection shortly.
    for _ in 0..100 {
        if connection.closed().is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    manager.apply(McpEvent::Started {
        generation: 1,
        server: "s".into(),
        result: Ok((connection, vec![def("t", false)])),
    });
    assert!(matches!(manager.servers[0].status, ServerStatus::Failed(_)));
    assert!(manager.specs().is_empty());
}

#[test]
fn mentions_servers_that_need_sign_in() {
    let (mut manager, _rx, _rt) = manager();
    add_server(&mut manager, "docs", 1);
    manager.apply(McpEvent::Started {
        generation: 1,
        server: "docs".into(),
        result: Err(StartError::SignIn(Challenge::default())),
    });
    assert_eq!(manager.servers[0].status, ServerStatus::NeedsSignIn);
    assert_eq!(manager.needing_sign_in(), ["docs"]);
    let note = manager.environment_note().unwrap();
    assert!(note.contains("available: docs."), "{note}");
    assert!(manager.specs().is_empty());
}

#[test]
fn passes_finished_calls_through() {
    let (mut manager, _rx, _rt) = manager();
    let output = McpOutput::error("x");
    let finished = manager.apply(McpEvent::CallFinished {
        call_id: "c".into(),
        output: output.clone(),
    });
    assert_eq!(finished, Some(("c".into(), output)));
}

#[test]
fn parses_arguments() {
    assert_eq!(parse_arguments("").unwrap(), json!({}));
    assert_eq!(parse_arguments("{\"a\":1}").unwrap(), json!({"a": 1}));
    assert!(parse_arguments("1").is_err());
    assert!(parse_arguments("{").is_err());
}

/// A remote MCP server that is its own authorization server, as many are.
/// It wants the token `at-1`, issued for code `code-1` after the client
/// registers itself and proves the PKCE verifier.
fn protected_server(challenge: Arc<Mutex<Option<String>>>) -> impl Fn(&Request) -> Response {
    move |request: &Request| {
        let base = &request.base;
        match (request.method.as_str(), request.path()) {
            ("GET", "/.well-known/oauth-protected-resource/mcp") => Response::json(&json!({
                "resource": format!("{base}/mcp"),
                "authorization_servers": [base],
                "scopes_supported": ["read"],
            })),
            ("GET", "/.well-known/oauth-authorization-server") => Response::json(&json!({
                "issuer": base,
                "authorization_endpoint": format!("{base}/authorize"),
                "token_endpoint": format!("{base}/token"),
                "registration_endpoint": format!("{base}/register"),
                "code_challenge_methods_supported": ["S256"],
                "token_endpoint_auth_methods_supported": ["none"],
            })),
            ("POST", "/register") => {
                let body = request.json();
                assert_eq!(body["client_name"], "agent-rs");
                assert_eq!(body["token_endpoint_auth_method"], "none");
                let uri = body["redirect_uris"][0].as_str().unwrap();
                assert!(uri.starts_with("http://127.0.0.1:"), "{uri}");
                Response::json(&json!({"client_id": "client-1"})).status_code(201)
            }
            ("POST", "/token") => {
                let expected = challenge.lock().unwrap().clone().unwrap();
                let verifier = request.form("code_verifier").unwrap_or_default();
                let proved = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
                if request.form("grant_type").as_deref() != Some("authorization_code")
                    || request.form("code").as_deref() != Some("code-1")
                    || request.form("client_id").as_deref() != Some("client-1")
                    || request.form("resource") != Some(format!("{base}/mcp"))
                    || proved != expected
                {
                    return Response::json(&json!({"error": "invalid_grant"})).status_code(400);
                }
                Response::json(&json!({
                    "access_token": "at-1",
                    "token_type": "Bearer",
                    "expires_in": 3600,
                    "refresh_token": "rt-1",
                }))
            }
            ("POST", "/mcp") => {
                if request.header("authorization") != Some("Bearer at-1") {
                    return Response::status(401).header(
                        "WWW-Authenticate",
                        &format!(
                            "Bearer resource_metadata=\"{base}/.well-known/oauth-protected-resource/mcp\""
                        ),
                    );
                }
                let id = request.json()["id"].clone();
                match request.rpc().as_deref() {
                    Some("initialize") => Response::json(&json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "protocolVersion": "2025-06-18",
                            "capabilities": {"tools": {}},
                            "serverInfo": {"name": "mock", "version": "1"},
                        },
                    }))
                    .header("Mcp-Session-Id", "session-1"),
                    Some("tools/list") => Response::json(&json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {"tools": [{
                            "name": "search",
                            "inputSchema": {"type": "object"},
                            "annotations": {"readOnlyHint": true},
                        }]},
                    })),
                    _ => Response::status(202),
                }
            }
            ("GET", "/mcp") => Response::status(405),
            ("DELETE", "/mcp") => Response::status(200),
            _ => Response::status(404),
        }
    }
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("target")
        .join(format!("test-{name}-{}", crate::fs_util::random_hex(6)));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn signs_in_to_a_remote_server() {
    let rt = runtime();
    let challenge = Arc::new(Mutex::new(None));
    let mock = rt.block_on(MockServer::start(protected_server(challenge.clone())));
    let dir = temp_dir("mcp-sign-in");
    let config = dir.join("mcp.json");
    std::fs::write(
        &config,
        json!({"mcpServers": {"docs": {"url": mock.url("/mcp")}}}).to_string(),
    )
    .unwrap();

    // The "browser": approves at once by calling the redirect URI.
    let opened = Arc::new(Mutex::new(Vec::<String>::new()));
    let (seen, pkce) = (opened.clone(), challenge.clone());
    let open_url: OpenUrl = Arc::new(move |url: &str| {
        seen.lock().unwrap().push(url.to_owned());
        let parsed = reqwest::Url::parse(url).unwrap();
        let param = |name: &str| {
            parsed
                .query_pairs()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.into_owned())
        };
        assert_eq!(param("code_challenge_method").as_deref(), Some("S256"));
        assert_eq!(param("client_id").as_deref(), Some("client-1"));
        assert_eq!(param("scope").as_deref(), Some("read"));
        assert!(param("resource").unwrap().ends_with("/mcp"));
        *pkce.lock().unwrap() = param("code_challenge");
        let url = url.to_owned();
        std::thread::spawn(move || finish_authorization(&url, "code-1"));
    });
    let (mut manager, rx) = manager_with(&rt, Some(config), open_url);

    manager.reload();
    pump(&mut manager, &rx, |m| {
        m.servers[0].status == ServerStatus::NeedsSignIn
    });
    assert!(!manager.servers[0].signed_in);
    assert!(manager.specs().is_empty());

    manager.sign_in("docs");
    assert_eq!(manager.servers[0].status, ServerStatus::SigningIn);
    pump(&mut manager, &rx, |m| {
        m.servers[0].status == ServerStatus::Connected
    });
    assert!(manager.servers[0].signed_in);
    assert_eq!(opened.lock().unwrap().len(), 1);
    assert!(manager.is_read_only("mcp__docs__search"));
    let auth = manager.auth().get("docs").unwrap();
    assert_eq!(auth.client_id, "client-1");
    assert!(auth.registered);
    assert_eq!(auth.tokens.unwrap().refresh_token.as_deref(), Some("rt-1"));

    // Signing out drops the tokens; the server asks again.
    manager.sign_out("docs").unwrap();
    pump(&mut manager, &rx, |m| {
        m.servers[0].status == ServerStatus::NeedsSignIn
    });
    assert!(!manager.servers[0].signed_in);
    assert!(manager.specs().is_empty());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn signs_in_right_away_when_added() {
    let rt = runtime();
    let challenge = Arc::new(Mutex::new(None));
    let mock = rt.block_on(MockServer::start(protected_server(challenge.clone())));
    let dir = temp_dir("mcp-auto-sign-in");
    let config = dir.join("mcp.json");
    std::fs::write(&config, "{\"mcpServers\": {}}").unwrap();
    let pkce = challenge.clone();
    let open_url: OpenUrl = Arc::new(move |url: &str| {
        let parsed = reqwest::Url::parse(url).unwrap();
        *pkce.lock().unwrap() = parsed
            .query_pairs()
            .find(|(k, _)| k == "code_challenge")
            .map(|(_, v)| v.into_owned());
        let url = url.to_owned();
        std::thread::spawn(move || finish_authorization(&url, "code-1"));
    });
    let (mut manager, rx) = manager_with(&rt, Some(config.clone()), open_url);
    manager.reload();
    assert!(manager.servers.is_empty());

    // What the settings page does when the user adds a server.
    edit::update(&config, |root| {
        edit::upsert(
            root,
            None,
            "docs",
            &edit::ServerEntry::Remote(edit::RemoteEntry {
                url: mock.url("/mcp"),
                ..edit::RemoteEntry::default()
            }),
        )
    })
    .unwrap();
    manager.sign_in_when_asked("docs");
    manager.sync();
    pump(&mut manager, &rx, |m| {
        m.servers[0].status == ServerStatus::Connected
    });
    assert_eq!(manager.tool("mcp__docs__search").unwrap().server, "docs");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn sync_keeps_unchanged_servers() {
    let (mut manager, _rx, _rt) = manager();
    let dir = temp_dir("mcp-sync");
    let config = dir.join("mcp.json");
    manager.config_path = Some(config.clone());
    std::fs::write(
        &config,
        r#"{"mcpServers": {"a": {"command": "true", "disabled": true}, "b": {"command": "true", "disabled": true}}}"#,
    )
    .unwrap();
    manager.sync();
    let generations: Vec<u64> = manager.servers.iter().map(|s| s.generation).collect();
    assert_eq!(manager.servers.len(), 2);

    std::fs::write(
        &config,
        r#"{"mcpServers": {"a": {"command": "true", "disabled": true}, "b": {"command": "other", "disabled": true}, "c": {"url": "ftp://x"}}}"#,
    )
    .unwrap();
    manager.sync();
    assert_eq!(
        manager.servers[0].generation, generations[0],
        "a is untouched"
    );
    assert_ne!(manager.servers[1].generation, generations[1], "b changed");
    assert!(matches!(manager.servers[2].status, ServerStatus::Failed(_)));

    // A broken file leaves things as they were.
    std::fs::write(&config, "{").unwrap();
    manager.sync();
    assert_eq!(manager.servers.len(), 3);
    assert!(manager.config_error().is_some());

    let _ = std::fs::remove_dir_all(dir);
}
