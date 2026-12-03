//! Decoding of the Responses API server-sent event stream.

use serde_json::Value;

/// What the app cares about from one streamed reply.
#[derive(Debug, Clone, PartialEq)]
pub enum StreamEvent {
    Text(String),
    Reasoning(String),
    /// An output item the server started on; only sent for web searches, which
    /// take a while and have nothing else to show until they finish.
    ItemStarted(Value),
    /// A finished output item (message, reasoning, tool call), kept to replay as context.
    Item(Value),
    /// The reply finished normally.
    Completed,
    /// The reply stopped early; carries the server's reason (e.g. `max_output_tokens`).
    Incomplete(String),
}

impl StreamEvent {
    pub fn is_terminal(&self) -> bool {
        matches!(self, StreamEvent::Completed | StreamEvent::Incomplete(_))
    }
}

/// Splits a byte stream into SSE `data` payloads (one per event).
#[derive(Default)]
pub struct SseDecoder {
    buf: Vec<u8>,
    data: String,
}

impl SseDecoder {
    pub fn push(&mut self, bytes: &[u8]) -> Vec<String> {
        self.buf.extend_from_slice(bytes);
        let mut payloads = Vec::new();
        while let Some(pos) = self.buf.iter().position(|&b| b == b'\n') {
            let raw: Vec<u8> = self.buf.drain(..=pos).collect();
            let line = String::from_utf8_lossy(&raw);
            let line = line.trim_end_matches(['\n', '\r']);
            if line.is_empty() {
                if !self.data.is_empty() {
                    payloads.push(std::mem::take(&mut self.data));
                }
            } else if let Some(rest) = line.strip_prefix("data:") {
                if !self.data.is_empty() {
                    self.data.push('\n');
                }
                self.data.push_str(rest.strip_prefix(' ').unwrap_or(rest));
            }
            // `event:` lines are redundant: every payload carries its own `type`.
        }
        payloads
    }

    /// A last payload the server sent without a closing blank line.
    pub fn finish(&mut self) -> Option<String> {
        (!self.data.is_empty()).then(|| std::mem::take(&mut self.data))
    }
}

/// Interprets one payload. `Ok(None)` means it carries nothing to show.
pub fn parse_payload(data: &str) -> Result<Option<StreamEvent>, String> {
    let Ok(v) = serde_json::from_str::<Value>(data) else {
        return Ok(None);
    };
    let delta = || {
        v["delta"]
            .as_str()
            .filter(|d| !d.is_empty())
            .map(str::to_owned)
    };
    let event = match v["type"].as_str().unwrap_or_default() {
        "response.output_text.delta" | "response.refusal.delta" => delta().map(StreamEvent::Text),
        "response.reasoning_summary_text.delta" => delta().map(StreamEvent::Reasoning),
        // Separate reasoning summary paragraphs.
        "response.reasoning_summary_part.added" if v["summary_index"].as_u64().unwrap_or(0) > 0 => {
            Some(StreamEvent::Reasoning("\n\n".into()))
        }
        "response.output_item.added" => v
            .get("item")
            .filter(|i| i["type"] == "web_search_call")
            .cloned()
            .map(StreamEvent::ItemStarted),
        "response.output_item.done" => v
            .get("item")
            .filter(|i| i.is_object())
            .cloned()
            .map(StreamEvent::Item),
        "response.completed" => Some(StreamEvent::Completed),
        "response.incomplete" => Some(StreamEvent::Incomplete(
            v["response"]["incomplete_details"]["reason"]
                .as_str()
                .unwrap_or("unknown reason")
                .replace('_', " "),
        )),
        "response.failed" => {
            return Err(
                message(&v["response"]["error"]).unwrap_or_else(|| "The response failed.".into())
            );
        }
        "error" => {
            return Err(message(&v)
                .or_else(|| message(&v["error"]))
                .unwrap_or_else(|| "The server reported an error.".into()));
        }
        _ => None,
    };
    Ok(event)
}

pub fn message(v: &Value) -> Option<String> {
    v["message"].as_str().map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_events_split_across_chunks() {
        let mut d = SseDecoder::default();
        assert!(
            d.push(b"event: response.output_text.delta\ndata: {\"a\"")
                .is_empty()
        );
        let out = d.push(b":1}\r\n\r\ndata: {\"b\":2}\n\n");
        assert_eq!(out, vec!["{\"a\":1}", "{\"b\":2}"]);
    }

    #[test]
    fn keeps_unterminated_last_event() {
        let mut d = SseDecoder::default();
        assert!(d.push(b"data: {\"x\":1}\n").is_empty());
        assert_eq!(d.finish().as_deref(), Some("{\"x\":1}"));
    }

    #[test]
    fn maps_response_events() {
        let p = |s: &str| parse_payload(s).unwrap();
        assert_eq!(
            p(r#"{"type":"response.output_text.delta","delta":"Hi"}"#),
            Some(StreamEvent::Text("Hi".into()))
        );
        assert_eq!(
            p(r#"{"type":"response.reasoning_summary_text.delta","delta":"hmm"}"#),
            Some(StreamEvent::Reasoning("hmm".into()))
        );
        assert_eq!(
            p(r#"{"type":"response.output_text.delta","delta":""}"#),
            None
        );
        assert_eq!(p(r#"{"type":"response.created"}"#), None);
        assert_eq!(
            p(
                r#"{"type":"response.output_item.added","item":{"type":"web_search_call","id":"ws_1"}}"#
            ),
            Some(StreamEvent::ItemStarted(
                serde_json::json!({"type":"web_search_call","id":"ws_1"})
            ))
        );
        assert_eq!(
            p(r#"{"type":"response.output_item.added","item":{"type":"message"}}"#),
            None
        );
        assert_eq!(
            p(r#"{"type":"response.completed","response":{}}"#),
            Some(StreamEvent::Completed)
        );
        assert_eq!(
            p(
                r#"{"type":"response.incomplete","response":{"incomplete_details":{"reason":"max_output_tokens"}}}"#
            ),
            Some(StreamEvent::Incomplete("max output tokens".into()))
        );
    }

    #[test]
    fn surfaces_failures() {
        let err = parse_payload(
            r#"{"type":"response.failed","response":{"error":{"message":"Rate limited"}}}"#,
        );
        assert_eq!(err, Err("Rate limited".into()));
        let err = parse_payload(r#"{"type":"error","message":"bad request"}"#);
        assert_eq!(err, Err("bad request".into()));
    }
}
