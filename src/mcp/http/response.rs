//! Reading the server's answers: JSON or server-sent event streams, and
//! errors as sentences.

use std::collections::VecDeque;

use futures_util::StreamExt;
use futures_util::stream::BoxStream;
use reqwest::StatusCode;
use reqwest::header::CONTENT_TYPE;
use serde_json::Value;

use super::SendError;
use crate::codex::{SseDecoder, SseEvent};

/// Reads a POST's answer, JSON or an event stream, passing each message to
/// `on_message`. With `awaited`, an event stream is read until the answer
/// with that id arrives, and ending without it is an error.
pub(super) async fn read_messages(
    response: reqwest::Response,
    awaited: Option<&Value>,
    on_message: &mut (dyn FnMut(Value) + Send),
) -> Result<(), SendError> {
    if response.status() == StatusCode::ACCEPTED {
        return Ok(());
    }
    if is_event_stream(&response) {
        let mut events = EventStream::new(response);
        while let Some(event) = events.next().await {
            let event = event.map_err(SendError::Failed)?;
            if !is_message(&event) {
                continue;
            }
            let Ok(message) = serde_json::from_str::<Value>(&event.data) else {
                continue;
            };
            let answered = awaited.is_some_and(|id| answers(&message, id));
            on_message(message);
            if answered {
                return Ok(());
            }
        }
        return match awaited {
            Some(_) => Err(SendError::Failed(
                "The server ended its event stream without answering.".into(),
            )),
            None => Ok(()),
        };
    }
    let bytes = response.bytes().await.map_err(|e| {
        SendError::Failed(format!(
            "Could not read the server's answer: {}",
            describe(&e)
        ))
    })?;
    if bytes.iter().all(u8::is_ascii_whitespace) {
        return Ok(());
    }
    let message: Value = serde_json::from_slice(&bytes)
        .map_err(|_| SendError::Failed("The server's answer isn't JSON.".into()))?;
    on_message(message);
    Ok(())
}

/// `message` (or a batch) holds the response to request `id`.
fn answers(message: &Value, id: &Value) -> bool {
    match message {
        Value::Array(batch) => batch.iter().any(|m| answers(m, id)),
        _ => message.get("method").is_none() && message.get("id") == Some(id),
    }
}

pub(super) fn is_event_stream(response: &reqwest::Response) -> bool {
    response
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            v.trim_start()
                .to_ascii_lowercase()
                .starts_with("text/event-stream")
        })
}

/// Events named `message` (or not named) carry JSON-RPC messages.
pub(super) fn is_message(event: &SseEvent) -> bool {
    matches!(event.event.as_deref(), None | Some("message"))
}

/// An error answer as a sentence: the status, with the server's message if it gave one.
pub(super) async fn error_text(response: reqwest::Response) -> String {
    let status = response.status().as_u16();
    let body = response.text().await.unwrap_or_default();
    let detail = serde_json::from_str::<Value>(&body)
        .ok()
        .and_then(|v| {
            v["error"]["message"]
                .as_str()
                .or(v["error_description"].as_str())
                .or(v["error"].as_str())
                .or(v["message"].as_str())
                .map(str::to_owned)
        })
        .unwrap_or_else(|| body.trim().chars().take(200).collect());
    if detail.is_empty() {
        format!("The server answered HTTP {status}.")
    } else {
        format!("The server answered HTTP {status}: {detail}")
    }
}

/// An HTTP client error with its causes, without the URL (which may hold secrets).
pub(super) fn describe(error: &reqwest::Error) -> String {
    let mut text = if error.is_timeout() {
        "timed out".to_owned()
    } else if error.is_connect() {
        "could not connect".to_owned()
    } else {
        "the request failed".to_owned()
    };
    let mut source = std::error::Error::source(error);
    while let Some(cause) = source {
        let cause_text = cause.to_string();
        if !text.contains(&cause_text) {
            text.push_str(": ");
            text.push_str(&cause_text);
        }
        source = cause.source();
    }
    text
}

/// A response body as server-sent events.
pub(super) struct EventStream {
    body: BoxStream<'static, Result<Vec<u8>, String>>,
    decoder: SseDecoder,
    ready: VecDeque<SseEvent>,
    done: bool,
}

impl EventStream {
    pub(super) fn new(response: reqwest::Response) -> Self {
        Self {
            body: response
                .bytes_stream()
                .map(|chunk| chunk.map(|b| b.to_vec()).map_err(|e| describe(&e)))
                .boxed(),
            decoder: SseDecoder::default(),
            ready: VecDeque::new(),
            done: false,
        }
    }

    pub(super) async fn next(&mut self) -> Option<Result<SseEvent, String>> {
        loop {
            if let Some(event) = self.ready.pop_front() {
                return Some(Ok(event));
            }
            if self.done {
                return None;
            }
            match self.body.next().await {
                Some(Ok(bytes)) => self.ready.extend(self.decoder.push_events(&bytes)),
                Some(Err(error)) => {
                    self.done = true;
                    return Some(Err(format!("The server's event stream broke: {error}")));
                }
                None => {
                    self.done = true;
                    self.ready.extend(self.decoder.finish_event());
                }
            }
        }
    }
}
