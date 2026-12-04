//! MCP over HTTP. The Streamable HTTP transport (2025-06-18): every message
//! is a POST to the server's URL, and a request's answer comes back as JSON
//! or as a server-sent event stream (which may carry the server's own
//! notifications and requests first). The server may give a session id at
//! `initialize`, sent back on every request; when it ends the session (404)
//! the transport starts a new one and sends again. A GET stream, when the
//! server offers one, brings notifications like `tools/list_changed`.
//!
//! The older HTTP+SSE transport (2024-11-05) is spoken with `"type": "sse"`,
//! or when a server turns down the first POST: a GET opens an event stream
//! whose first `endpoint` event says where to POST, and answers come back on
//! the stream.
//!
//! Requests carry the config's headers and, once the user signed in, a bearer
//! token, refreshed when it's about to expire or when the server turns it
//! down. A 401 that a refresh can't fix closes the connection as needing
//! sign-in.

mod response;
mod sse;
mod streamable;
#[cfg(test)]
mod tests;

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use reqwest::{StatusCode, Url};
use serde_json::{Value, json};
use tokio::runtime::Handle;
use tokio::sync::mpsc;
use tokio::task::{JoinHandle, JoinSet};

use self::response::{describe, error_text, read_messages};
use super::auth::{RemoteAuth, TokenUnavailable};
use super::client::{Outgoing, Shared};
use super::config::{HttpConfig, HttpKind, check_url};
use super::oauth::Challenge;
use crate::logging;

/// Why a message couldn't be delivered.
enum SendError {
    /// The server wants the user to sign in.
    SignIn(Challenge),
    Failed(String),
}

#[derive(Default)]
struct State {
    /// `Mcp-Session-Id` from the `initialize` answer.
    session: Option<String>,
    /// The protocol version `initialize` settled on, sent on later requests.
    protocol: Option<String>,
    /// The `initialize` request, sent again when the server ends the session.
    init: Option<Value>,
    /// Where to POST on the old HTTP+SSE transport, once it's in use.
    legacy: Option<Url>,
    /// The GET stream was started.
    listening: bool,
}

pub(super) struct HttpTransport {
    http: reqwest::Client,
    url: Url,
    headers: HeaderMap,
    /// The config sets `Authorization` itself; OAuth stays out of the way.
    static_auth: bool,
    auth: Option<RemoteAuth>,
    kind: HttpKind,
    state: Mutex<State>,
    /// Held while starting a new session, so concurrent 404s start only one.
    restarting: tokio::sync::Mutex<()>,
    rt: Handle,
    /// The GET stream or the old transport's event stream.
    background: Mutex<Vec<JoinHandle<()>>>,
}

impl HttpTransport {
    /// Must be called on a tokio runtime.
    pub(super) fn new(
        config: &HttpConfig,
        http: reqwest::Client,
        auth: Option<RemoteAuth>,
    ) -> Result<Self, String> {
        let url = check_url(&config.url)?;
        let mut headers = HeaderMap::new();
        for (name, value) in &config.headers {
            let name = HeaderName::from_bytes(name.trim().as_bytes())
                .map_err(|_| format!("`{name}` isn't a valid header name."))?;
            let mut value = HeaderValue::from_str(value.trim())
                .map_err(|_| format!("The value of the header `{name}` isn't valid."))?;
            value.set_sensitive(true);
            headers.insert(name, value);
        }
        let static_auth = config.has_static_auth();
        Ok(Self {
            http,
            url,
            headers,
            static_auth,
            auth: auth.filter(|_| !static_auth),
            kind: config.kind,
            state: Mutex::new(State::default()),
            restarting: tokio::sync::Mutex::new(()),
            rt: Handle::try_current().map_err(|e| e.to_string())?,
            background: Mutex::new(Vec::new()),
        })
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn host(&self) -> &str {
        self.url.host_str().unwrap_or("the server")
    }

    /// Delivers one message, failing the request or the connection if it can't.
    async fn deliver(
        self: &Arc<Self>,
        message: Outgoing,
        shared: &Arc<Shared>,
        out: &mpsc::UnboundedSender<Outgoing>,
    ) {
        match self.send(&message, shared, out).await {
            Ok(()) => {
                if message.body["method"] == "notifications/initialized" {
                    self.start_listening(shared, out);
                }
            }
            Err(SendError::SignIn(challenge)) => shared.needs_sign_in(challenge),
            Err(SendError::Failed(error)) => match message.id {
                Some(id) => shared.resolve(id, Err(error)),
                None => logging::warn!("MCP server at {}: {error}", self.host()),
            },
        }
    }

    async fn send(
        self: &Arc<Self>,
        message: &Outgoing,
        shared: &Arc<Shared>,
        out: &mpsc::UnboundedSender<Outgoing>,
    ) -> Result<(), SendError> {
        let body = &message.body;
        let initialize = body["method"] == "initialize";
        if initialize {
            self.lock().init = Some(body.clone());
        }
        if self.kind == HttpKind::Sse && self.lock().legacy.is_none() {
            self.open_legacy(shared, out).await?;
        }
        let legacy = self.lock().legacy.clone();
        if let Some(endpoint) = legacy {
            return self.post_legacy(&endpoint, body).await;
        }

        let mut restarted = false;
        loop {
            let session = self.lock().session.clone();
            let response = self.execute(|| self.post(body, initialize)).await?;
            let status = response.status();
            if status == StatusCode::NOT_FOUND && session.is_some() && !initialize && !restarted {
                // The server ended the session: start a new one and send again.
                restarted = true;
                self.restart_session(session).await?;
                continue;
            }
            if initialize
                && self.kind == HttpKind::Auto
                && matches!(
                    status,
                    StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED
                )
            {
                // Perhaps a server on the old HTTP+SSE transport.
                let error = error_text(response).await;
                return match self.open_legacy(shared, out).await {
                    Ok(()) => {
                        let endpoint = self.lock().legacy.clone();
                        match endpoint {
                            Some(endpoint) => self.post_legacy(&endpoint, body).await,
                            None => Err(SendError::Failed(error)),
                        }
                    }
                    Err(SendError::Failed(_)) => Err(SendError::Failed(error)),
                    Err(sign_in) => Err(sign_in),
                };
            }
            if !status.is_success() {
                return Err(SendError::Failed(error_text(response).await));
            }
            if initialize {
                self.keep_session(&response);
            }
            let awaited = message.id.map(|id| json!(id));
            return read_messages(response, awaited.as_ref(), &mut |reply| {
                if initialize {
                    self.keep_protocol(&reply);
                }
                shared.dispatch(reply, out);
            })
            .await;
        }
    }

    /// Sends a request built by `build` with the config's headers and the
    /// access token. When the server turns the token down, refreshes it and
    /// tries once more; when that can't help, asks for sign-in.
    async fn execute(
        &self,
        build: impl Fn() -> reqwest::RequestBuilder,
    ) -> Result<reqwest::Response, SendError> {
        let mut force_refresh = false;
        let mut challenge = Challenge::default();
        loop {
            let token = match &self.auth {
                None => None,
                Some(auth) => match auth.token(force_refresh).await {
                    Ok(token) => token,
                    Err(TokenUnavailable::SignInNeeded) => None,
                    Err(TokenUnavailable::Failed(error)) => return Err(SendError::Failed(error)),
                },
            };
            if force_refresh && token.is_none() {
                return Err(SendError::SignIn(challenge));
            }
            let mut request = build().headers(self.headers.clone());
            if let Some(token) = &token {
                request = request.bearer_auth(token);
            }
            let response = request.send().await.map_err(|e| {
                SendError::Failed(format!("Could not reach {}: {}", self.host(), describe(&e)))
            })?;
            let status = response.status();
            let found = Challenge::from_headers(response.headers());
            let wants_auth = status == StatusCode::UNAUTHORIZED
                || (status == StatusCode::FORBIDDEN
                    && found.error.as_deref() == Some("insufficient_scope"));
            if !wants_auth {
                return Ok(response);
            }
            challenge = found;
            if self.static_auth {
                return Err(SendError::Failed(format!(
                    "The server turned down the credentials in this server's headers \
                     (HTTP {}). Check the API key in mcp.json.",
                    status.as_u16()
                )));
            }
            if token.is_some() && status == StatusCode::UNAUTHORIZED && !force_refresh {
                force_refresh = true;
                continue;
            }
            return Err(SendError::SignIn(challenge));
        }
    }

    fn keep_task(&self, task: JoinHandle<()>) {
        let mut tasks = self
            .background
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        tasks.retain(|task| !task.is_finished());
        tasks.push(task);
    }

    /// Stops the streams.
    pub(super) fn stop(&self) {
        let tasks = std::mem::take(
            &mut *self
                .background
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        );
        for task in tasks {
            task.abort();
        }
    }
}

/// Moves messages from the connection to the server. Requests go out side by
/// side; notifications and replies go in order, each accepted before the next.
pub(super) async fn run(
    transport: Arc<HttpTransport>,
    mut rx: mpsc::UnboundedReceiver<Outgoing>,
    shared: Arc<Shared>,
    out: mpsc::UnboundedSender<Outgoing>,
) {
    // Dropped when the connection stops, which aborts requests in flight.
    let mut requests = JoinSet::new();
    while let Some(message) = rx.recv().await {
        while requests.try_join_next().is_some() {}
        if message.id.is_some() {
            let (transport, shared, out) = (transport.clone(), shared.clone(), out.clone());
            requests.spawn(async move { transport.deliver(message, &shared, &out).await });
        } else {
            transport.deliver(message, &shared, &out).await;
        }
    }
}
