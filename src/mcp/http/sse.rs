//! The older HTTP+SSE transport (2024-11-05): a GET opens an event stream
//! whose `endpoint` event says where to POST; answers come on the stream.

use std::sync::Arc;
use std::time::Duration;

use reqwest::Url;
use reqwest::header::ACCEPT;
use serde_json::Value;
use tokio::sync::mpsc;

use super::response::{EventStream, error_text, is_event_stream, is_message};
use super::{HttpTransport, SendError};
use crate::mcp::client::{Outgoing, Shared};

/// How long the old transport has to name its message endpoint.
const ENDPOINT_TIMEOUT: Duration = Duration::from_secs(30);

impl HttpTransport {
    /// Opens the old transport's event stream and waits for its `endpoint` event.
    pub(super) async fn open_legacy(
        self: &Arc<Self>,
        shared: &Arc<Shared>,
        out: &mpsc::UnboundedSender<Outgoing>,
    ) -> Result<(), SendError> {
        let response = self
            .execute(|| {
                self.http
                    .get(self.url.clone())
                    .header(ACCEPT, "text/event-stream")
            })
            .await?;
        if !response.status().is_success() || !is_event_stream(&response) {
            return Err(SendError::Failed(format!(
                "{} doesn't offer an event stream (HTTP {}).",
                self.host(),
                response.status().as_u16()
            )));
        }
        let mut events = EventStream::new(response);
        let endpoint = tokio::time::timeout(ENDPOINT_TIMEOUT, async {
            while let Some(event) = events.next().await {
                let event = event?;
                if event.event.as_deref() == Some("endpoint") {
                    return Ok(event.data);
                }
            }
            Err("The server closed its event stream.".to_owned())
        })
        .await
        .map_err(|_| "The server didn't say where to send messages.".to_owned())
        .and_then(|found| found)
        .map_err(SendError::Failed)?;
        let endpoint = self
            .url
            .join(endpoint.trim())
            .map_err(|e| SendError::Failed(format!("The server's message URL is invalid: {e}")))?;
        // Tokens and headers only ever go to the configured server.
        if endpoint.origin() != self.url.origin() {
            return Err(SendError::Failed(
                "The server's message URL is on another site.".into(),
            ));
        }
        self.lock().legacy = Some(endpoint);
        let (shared, out) = (shared.clone(), out.clone());
        let task = self.rt.spawn(async move {
            while let Some(Ok(event)) = events.next().await {
                if is_message(&event)
                    && let Ok(message) = serde_json::from_str(&event.data)
                {
                    shared.dispatch(message, &out);
                }
            }
            shared.fail("The server closed its event stream.");
        });
        self.keep_task(task);
        Ok(())
    }

    /// POSTs a message on the old transport; its answer comes on the stream.
    pub(super) async fn post_legacy(&self, endpoint: &Url, body: &Value) -> Result<(), SendError> {
        let response = self
            .execute(|| self.http.post(endpoint.clone()).json(body))
            .await?;
        if response.status().is_success() {
            Ok(())
        } else {
            Err(SendError::Failed(error_text(response).await))
        }
    }
}
