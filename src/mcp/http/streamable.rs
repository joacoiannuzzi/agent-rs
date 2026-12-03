//! The Streamable HTTP transport's sessions: the session and protocol
//! headers, starting a new session when the server ends one, the GET stream
//! for the server's notifications, and ending the session.

use std::sync::Arc;
use std::time::{Duration, Instant};

use reqwest::header::ACCEPT;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::response::{EventStream, error_text, is_event_stream, is_message, read_messages};
use super::{HttpTransport, SendError};
use crate::mcp::client::{Outgoing, Shared};

const SESSION_HEADER: &str = "mcp-session-id";
const VERSION_HEADER: &str = "mcp-protocol-version";
/// How long ending a session may take.
const DELETE_TIMEOUT: Duration = Duration::from_secs(3);

impl HttpTransport {
    /// A POST of `body`, with the session and protocol headers after `initialize`.
    pub(super) fn post(&self, body: &Value, initialize: bool) -> reqwest::RequestBuilder {
        let request = self
            .http
            .post(self.url.clone())
            .header(ACCEPT, "application/json, text/event-stream")
            .json(body);
        if initialize {
            request
        } else {
            self.session_headers(request)
        }
    }

    fn session_headers(&self, mut request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        let state = self.lock();
        if let Some(session) = &state.session {
            request = request.header(SESSION_HEADER, session);
        }
        if let Some(protocol) = &state.protocol {
            request = request.header(VERSION_HEADER, protocol);
        }
        request
    }

    pub(super) fn keep_session(&self, response: &reqwest::Response) {
        let session = response
            .headers()
            .get(SESSION_HEADER)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        self.lock().session = session;
    }

    pub(super) fn keep_protocol(&self, reply: &Value) {
        if let Some(version) = reply["result"]["protocolVersion"].as_str() {
            self.lock().protocol = Some(version.to_owned());
        }
    }

    /// Starts a new session after the server ended `ended`: `initialize`
    /// again, then `notifications/initialized`.
    pub(super) async fn restart_session(&self, ended: Option<String>) -> Result<(), SendError> {
        let _restarting = self.restarting.lock().await;
        if self.lock().session != ended {
            return Ok(()); // Another request already started a new one.
        }
        self.lock().session = None;
        let Some(mut init) = self.lock().init.clone() else {
            return Err(SendError::Failed("The server ended the session.".into()));
        };
        let id = json!("agent-rs-restart");
        init["id"] = id.clone();
        let response = self.execute(|| self.post(&init, true)).await?;
        if !response.status().is_success() {
            return Err(SendError::Failed(error_text(response).await));
        }
        self.keep_session(&response);
        let mut answered = false;
        read_messages(response, Some(&id), &mut |reply| {
            if reply["id"] == id && reply.get("result").is_some() {
                answered = true;
                self.keep_protocol(&reply);
            }
        })
        .await?;
        if !answered {
            return Err(SendError::Failed(
                "The server didn't accept a new session.".into(),
            ));
        }
        let initialized = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
        let response = self.execute(|| self.post(&initialized, false)).await?;
        if !response.status().is_success() {
            return Err(SendError::Failed(error_text(response).await));
        }
        Ok(())
    }

    /// Opens the GET stream for the server's notifications, once.
    pub(super) fn start_listening(
        self: &Arc<Self>,
        shared: &Arc<Shared>,
        out: &mpsc::UnboundedSender<Outgoing>,
    ) {
        {
            let mut state = self.lock();
            if state.listening || state.legacy.is_some() {
                return;
            }
            state.listening = true;
        }
        let task = self
            .rt
            .spawn(listen(self.clone(), shared.clone(), out.clone()));
        self.keep_task(task);
    }

    /// Tells the server the session is over (HTTP DELETE), if there is one.
    pub(in crate::mcp) async fn end_session(&self) {
        let session = self.lock().session.take();
        let Some(session) = session else {
            return;
        };
        let protocol = self.lock().protocol.clone();
        let mut request = self
            .http
            .delete(self.url.clone())
            .headers(self.headers.clone())
            .header(SESSION_HEADER, session);
        if let Some(protocol) = protocol {
            request = request.header(VERSION_HEADER, protocol);
        }
        if let Some(auth) = &self.auth
            && let Ok(Some(token)) = auth.token(false).await
        {
            request = request.bearer_auth(token);
        }
        let _ = tokio::time::timeout(DELETE_TIMEOUT, request.send()).await;
    }

    pub(in crate::mcp) fn end_session_in_background(self: &Arc<Self>) {
        let transport = self.clone();
        self.rt.spawn(async move { transport.end_session().await });
    }
}

/// Listens on the GET stream, reconnecting when it ends, until the server
/// says it has none (or turns the request down) or the connection closes.
async fn listen(
    transport: Arc<HttpTransport>,
    shared: Arc<Shared>,
    out: mpsc::UnboundedSender<Outgoing>,
) {
    let mut delay = Duration::from_secs(1);
    while shared.closed().is_none() {
        let response = transport
            .execute(|| {
                transport.session_headers(
                    transport
                        .http
                        .get(transport.url.clone())
                        .header(ACCEPT, "text/event-stream"),
                )
            })
            .await;
        let Ok(response) = response else {
            return;
        };
        if !response.status().is_success() || !is_event_stream(&response) {
            return; // 405: the server has no stream to offer.
        }
        let opened = Instant::now();
        let mut events = EventStream::new(response);
        while let Some(Ok(event)) = events.next().await {
            if is_message(&event)
                && let Ok(message) = serde_json::from_str(&event.data)
            {
                shared.dispatch(message, &out);
            }
        }
        delay = if opened.elapsed() > Duration::from_secs(30) {
            Duration::from_secs(1)
        } else {
            (delay * 2).min(Duration::from_secs(60))
        };
        tokio::time::sleep(delay).await;
    }
}
