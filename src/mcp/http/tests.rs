//! Tests for both HTTP transports against a mock server.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use super::super::auth::{AuthStore, ServerAuth};
use super::super::client::{Connection, Hooks};
use super::super::config::{self, Transport};
use super::super::mock::{MockServer, Request, Response};
use super::super::oauth::{TokenSet, now};
use super::*;

const WAIT: Duration = Duration::from_secs(5);

fn http_config(entry: Value, env: &dyn Fn(&str) -> Option<String>) -> HttpConfig {
    let text = json!({"mcpServers": {"s": entry}}).to_string();
    match config::parse_with(&text, env).unwrap().remove(0).transport {
        Transport::Http(http) => http,
        other => panic!("{other:?}"),
    }
}

fn answer(request: &Request, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": request.json()["id"], "result": result})
}

fn init_result() -> Value {
    json!({
        "protocolVersion": "2025-06-18",
        "capabilities": {"tools": {}},
        "serverInfo": {"name": "mock", "version": "1"},
    })
}

fn tools_result() -> Value {
    json!({"tools": [{"name": "echo", "inputSchema": {"type": "object"}}]})
}

/// Waits for a request matching `found` to reach the mock.
async fn wait_for(mock: &MockServer, found: impl Fn(&Request) -> bool) -> Request {
    for _ in 0..500 {
        if let Some(request) = mock.requests().into_iter().find(|r| found(r)) {
            return request;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("no such request; got {:#?}", mock.requests());
}

fn connect(mock: &MockServer, path: &str, auth: Option<RemoteAuth>) -> Connection {
    let config = http_config(json!({"url": mock.url(path)}), &|_| None);
    Connection::http(&config, reqwest::Client::new(), auth, Hooks::default()).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn keeps_the_session_and_ends_it() {
    let mock = MockServer::start(|request| match (request.method.as_str(), request.rpc()) {
        ("POST", Some(method)) if method == "initialize" => {
            Response::json(&answer(request, init_result())).header("Mcp-Session-Id", "s-1")
        }
        ("POST", Some(method)) if method == "tools/list" => {
            Response::json(&answer(request, tools_result()))
        }
        ("POST", _) => Response::status(202),
        ("GET", _) => Response::status(405),
        _ => Response::status(200),
    })
    .await;
    let connection = connect(&mock, "/mcp", None);
    connection.initialize(WAIT).await.unwrap();
    let tools = connection.list_tools(WAIT).await.unwrap();
    assert_eq!(tools[0].name, "echo");

    let requests = mock.requests();
    let init = requests
        .iter()
        .find(|r| r.rpc().as_deref() == Some("initialize"))
        .unwrap();
    assert_eq!(
        init.header("accept"),
        Some("application/json, text/event-stream")
    );
    assert_eq!(init.header("mcp-session-id"), None);
    let list = requests
        .iter()
        .find(|r| r.rpc().as_deref() == Some("tools/list"))
        .unwrap();
    assert_eq!(list.header("mcp-session-id"), Some("s-1"));
    assert_eq!(list.header("mcp-protocol-version"), Some("2025-06-18"));
    // The GET stream was tried once and turned down.
    wait_for(&mock, |r| r.method == "GET").await;

    connection.shutdown().unwrap().await;
    let delete = wait_for(&mock, |r| r.method == "DELETE").await;
    assert_eq!(delete.header("mcp-session-id"), Some("s-1"));
    assert_eq!(
        mock.requests().iter().filter(|r| r.method == "GET").count(),
        1
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn reads_answers_from_event_streams() {
    let mock = MockServer::start(|request| match request.rpc().as_deref() {
        Some("initialize") => Response::sse(&[answer(request, init_result())]),
        Some("tools/call") => Response::sse(&[
            json!({"jsonrpc": "2.0", "method": "notifications/progress", "params": {}}),
            json!({"jsonrpc": "2.0", "id": 99, "method": "ping"}),
            answer(
                request,
                json!({"content": [{"type": "text", "text": "hi"}]}),
            ),
            json!({"jsonrpc": "2.0", "method": "notifications/ignored-after"}),
        ]),
        _ => Response::status(202),
    })
    .await;
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let log = seen.clone();
    let hooks = Hooks {
        on_notification: Box::new(move |method, _| {
            log.lock().unwrap().push(method.to_owned());
        }),
        ..Hooks::default()
    };
    let config = http_config(json!({"url": mock.url("/mcp"), "type": "http"}), &|_| None);
    let connection = Connection::http(&config, reqwest::Client::new(), None, hooks).unwrap();
    connection.initialize(WAIT).await.unwrap();
    let result = connection.call_tool("echo", json!({}), WAIT).await.unwrap();
    assert_eq!(result["content"][0]["text"], "hi");
    assert_eq!(*seen.lock().unwrap(), ["notifications/progress"]);
    // The server's ping got an answer.
    let pong = wait_for(&mock, |r| r.json()["id"] == 99).await;
    assert_eq!(pong.json()["result"], json!({}));
}

#[tokio::test(flavor = "multi_thread")]
async fn starts_a_new_session_when_the_server_ends_one() {
    let sessions = Arc::new(Mutex::new(0));
    let ended = Arc::new(AtomicBool::new(false));
    let (count, gone) = (sessions.clone(), ended.clone());
    let mock = MockServer::start(move |request| match request.rpc().as_deref() {
        Some("initialize") => {
            let mut count = count.lock().unwrap();
            *count += 1;
            Response::json(&answer(request, init_result()))
                .header("Mcp-Session-Id", &format!("s-{count}"))
        }
        _ if gone.load(Ordering::SeqCst) && request.header("mcp-session-id") == Some("s-1") => {
            Response::status(404)
        }
        Some("tools/list") => Response::json(&answer(request, tools_result())),
        _ => Response::status(202),
    })
    .await;
    let connection = connect(&mock, "/mcp", None);
    connection.initialize(WAIT).await.unwrap();
    ended.store(true, Ordering::SeqCst);
    connection.list_tools(WAIT).await.unwrap();
    assert_eq!(*sessions.lock().unwrap(), 2);
    let retried = mock
        .requests()
        .into_iter()
        .rfind(|r| r.rpc().as_deref() == Some("tools/list"))
        .unwrap();
    assert_eq!(retried.header("mcp-session-id"), Some("s-2"));
    assert!(mock.requests().iter().any(|r| {
        r.rpc().as_deref() == Some("notifications/initialized")
            && r.header("mcp-session-id") == Some("s-2")
    }));
}

#[tokio::test(flavor = "multi_thread")]
async fn asks_for_sign_in_when_turned_away() {
    let mock = MockServer::start(|request| {
        let base = &request.base;
        Response::status(401).header(
            "WWW-Authenticate",
            &format!("Bearer resource_metadata=\"{base}/prm\", scope=\"files:read\""),
        )
    })
    .await;
    let auth = RemoteAuth {
        store: Arc::new(AuthStore::in_memory()),
        server: "s".into(),
        url: mock.url("/mcp"),
        http: reqwest::Client::new(),
    };
    let connection = connect(&mock, "/mcp", Some(auth));
    assert!(connection.initialize(WAIT).await.is_err());
    let challenge = connection.sign_in_challenge().unwrap();
    assert_eq!(challenge.resource_metadata, Some(mock.url("/prm")));
    assert_eq!(challenge.scope.as_deref(), Some("files:read"));
    assert!(connection.closed().is_some());
    // Not signed in: no token went out.
    assert!(
        mock.requests()
            .iter()
            .all(|r| r.header("authorization").is_none())
    );
}

fn signed_in(mock: &MockServer, tokens: TokenSet) -> RemoteAuth {
    let store = Arc::new(AuthStore::in_memory());
    store
        .put(
            "s",
            ServerAuth {
                server_url: mock.url("/mcp"),
                resource: mock.url("/mcp"),
                issuer: mock.base.clone(),
                authorization_endpoint: mock.url("/authorize"),
                token_endpoint: mock.url("/token"),
                client_id: "client-1".into(),
                client_secret: None,
                basic_auth: false,
                redirect_uri: None,
                registered: true,
                tokens: Some(tokens),
            },
        )
        .unwrap();
    RemoteAuth {
        store,
        server: "s".into(),
        url: mock.url("/mcp"),
        http: reqwest::Client::new(),
    }
}

/// Accepts only the token `fresh`, which `/token` gives for refresh token
/// `rt-1` (when `refresh_works`).
fn refreshing_server(refresh_works: bool) -> impl Fn(&Request) -> Response {
    move |request| match request.path() {
        "/token" => {
            let ok = refresh_works
                && request.form("grant_type").as_deref() == Some("refresh_token")
                && request.form("refresh_token").as_deref() == Some("rt-1")
                && request.form("client_id").as_deref() == Some("client-1")
                && request.form("resource") == Some(format!("{}/mcp", request.base));
            if ok {
                Response::json(&json!({
                    "access_token": "fresh",
                    "token_type": "bearer",
                    "expires_in": 3600,
                }))
            } else {
                Response::json(&json!({"error": "invalid_grant"})).status_code(400)
            }
        }
        _ if request.header("authorization") != Some("Bearer fresh") => {
            Response::status(401).header("WWW-Authenticate", "Bearer error=\"invalid_token\"")
        }
        _ => match request.rpc().as_deref() {
            Some("initialize") => Response::json(&answer(request, init_result())),
            _ => Response::status(202),
        },
    }
}

fn tokens(access: &str, expires_at: Option<u64>) -> TokenSet {
    TokenSet {
        access_token: access.into(),
        refresh_token: Some("rt-1".into()),
        expires_at,
        scope: None,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn refreshes_a_turned_down_token_and_retries() {
    let mock = MockServer::start(refreshing_server(true)).await;
    let auth = signed_in(&mock, tokens("stale", None));
    let store = auth.store.clone();
    let connection = connect(&mock, "/mcp", Some(auth));
    connection.initialize(WAIT).await.unwrap();
    let saved = store.get("s").unwrap().tokens.unwrap();
    assert_eq!(saved.access_token, "fresh");
    assert_eq!(saved.refresh_token.as_deref(), Some("rt-1"), "kept");
    let tried: Vec<String> = mock
        .requests()
        .into_iter()
        .filter(|r| r.rpc().as_deref() == Some("initialize"))
        .map(|r| r.header("authorization").unwrap().to_owned())
        .collect();
    assert_eq!(tried, ["Bearer stale", "Bearer fresh"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn refreshes_an_expiring_token_before_sending() {
    let mock = MockServer::start(refreshing_server(true)).await;
    let auth = signed_in(&mock, tokens("stale", Some(now() + 5)));
    let connection = connect(&mock, "/mcp", Some(auth));
    connection.initialize(WAIT).await.unwrap();
    let first = mock
        .requests()
        .into_iter()
        .find(|r| r.path() == "/mcp")
        .unwrap();
    assert_eq!(first.header("authorization"), Some("Bearer fresh"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_refresh_means_signing_in_again() {
    let mock = MockServer::start(refreshing_server(false)).await;
    let auth = signed_in(&mock, tokens("stale", None));
    let store = auth.store.clone();
    let connection = connect(&mock, "/mcp", Some(auth));
    assert!(connection.initialize(WAIT).await.is_err());
    assert!(connection.sign_in_challenge().is_some());
    assert!(store.get("s").unwrap().tokens.is_none(), "tokens dropped");
    assert!(!store.signed_in("s", &mock.url("/mcp")));
}

#[tokio::test(flavor = "multi_thread")]
async fn sends_configured_headers_with_variables() {
    let mock = MockServer::start(|request| {
        if request.header("authorization") != Some("Bearer key-1")
            || request.header("x-team") != Some("blue")
        {
            return Response::status(401);
        }
        match request.rpc().as_deref() {
            Some("initialize") => Response::json(&answer(request, init_result())),
            _ => Response::status(202),
        }
    })
    .await;
    let env = |name: &str| match name {
        "MOCK_KEY" => Some("key-1".to_owned()),
        _ => None,
    };
    let entry = json!({
        "url": mock.url("/mcp"),
        "headers": {"Authorization": "Bearer ${MOCK_KEY}", "X-Team": "${TEAM:-blue}"},
    });
    let config = http_config(entry, &env);
    // OAuth stays out of the way when the config brings its own key.
    let auth = signed_in(&mock, tokens("oauth-token", None));
    let connection = Connection::http(
        &config,
        reqwest::Client::new(),
        Some(auth),
        Hooks::default(),
    )
    .unwrap();
    connection.initialize(WAIT).await.unwrap();

    // A wrong key fails plainly rather than asking for sign-in.
    let wrong = json!({"url": mock.url("/mcp"), "headers": {"Authorization": "Bearer nope"}});
    let config = http_config(wrong, &|_| None);
    let connection =
        Connection::http(&config, reqwest::Client::new(), None, Hooks::default()).unwrap();
    let error = connection.initialize(WAIT).await.unwrap_err();
    assert!(error.contains("API key"), "{error}");
    assert!(connection.sign_in_challenge().is_none());
}

/// A server on the old HTTP+SSE transport: GET opens the stream, which
/// names where to POST; answers come back on the stream.
fn legacy_server() -> impl Fn(&Request) -> Response {
    let stream: Arc<Mutex<Option<mpsc::UnboundedSender<String>>>> = Arc::default();
    move |request| match (request.method.as_str(), request.path()) {
        ("GET", "/sse") => {
            let (tx, rx) = mpsc::unbounded_channel();
            tx.send("event: endpoint\ndata: /messages?session=7\n\n".into())
                .unwrap();
            *stream.lock().unwrap() = Some(tx);
            Response::stream(rx)
        }
        ("POST", "/messages") => {
            let reply = match request.rpc().as_deref() {
                Some("initialize") => Some(answer(request, init_result())),
                Some("tools/list") => Some(answer(request, tools_result())),
                _ => None,
            };
            if let Some(reply) = reply
                && let Some(tx) = &*stream.lock().unwrap()
            {
                let _ = tx.send(format!("event: message\ndata: {reply}\n\n"));
            }
            Response::status(202)
        }
        _ => Response::status(405),
    }
}

/// Talks to a public server that needs no sign-in:
/// `cargo test live_public_server -- --ignored`.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "uses the network"]
async fn live_public_server() {
    let config = http_config(json!({"url": "https://mcp.deepwiki.com/mcp"}), &|_| None);
    let connection =
        Connection::http(&config, reqwest::Client::new(), None, Hooks::default()).unwrap();
    connection
        .initialize(Duration::from_secs(30))
        .await
        .unwrap();
    let tools = connection
        .list_tools(Duration::from_secs(30))
        .await
        .unwrap();
    assert!(!tools.is_empty());
    eprintln!(
        "tools: {:?}",
        tools.iter().map(|t| t.name.as_str()).collect::<Vec<_>>()
    );
    connection.shutdown().unwrap().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn speaks_the_old_sse_transport() {
    for entry_type in [Some("sse"), None] {
        let mock = MockServer::start(legacy_server()).await;
        let mut entry = json!({"url": mock.url("/sse")});
        if let Some(kind) = entry_type {
            entry["type"] = json!(kind);
        }
        let config = http_config(entry, &|_| None);
        let connection =
            Connection::http(&config, reqwest::Client::new(), None, Hooks::default()).unwrap();
        connection.initialize(WAIT).await.unwrap();
        let tools = connection.list_tools(WAIT).await.unwrap();
        assert_eq!(tools[0].name, "echo", "{entry_type:?}");
        let post = wait_for(&mock, |r| r.path() == "/messages").await;
        assert_eq!(post.target, "/messages?session=7");
        connection.close();
    }
}
