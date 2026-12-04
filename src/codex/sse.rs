//! Decoding of the Responses API server-sent event stream.

use serde_json::Value;

use super::usage::Usage;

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
    /// Tokens the request used; sent just before `Completed` or `Incomplete`.
    Usage(Usage),
    /// The reply finished normally.
    Completed,
    /// The reply stopped early; carries the server's reason (e.g. `max_output_tokens`).
    Incomplete(String),
    /// The request failed before any output and is about to be tried again:
    /// `attempt` of `of` tries, after failing because of `reason`.
    Retrying {
        attempt: u32,
        of: u32,
        reason: String,
    },
}

impl StreamEvent {
    pub fn is_terminal(&self) -> bool {
        matches!(self, StreamEvent::Completed | StreamEvent::Incomplete(_))
    }

    /// Part of the reply itself, which a retry would send again.
    pub fn is_output(&self) -> bool {
        matches!(
            self,
            StreamEvent::Text(_)
                | StreamEvent::Reasoning(_)
                | StreamEvent::ItemStarted(_)
                | StreamEvent::Item(_)
        )
    }
}

/// One server-sent event: its `event` name and `id` if it had them, and its data.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SseEvent {
    pub event: Option<String>,
    pub id: Option<String>,
    pub data: String,
}

/// Splits a byte stream into server-sent events.
#[derive(Default)]
pub struct SseDecoder {
    buf: Vec<u8>,
    current: SseEvent,
}

impl SseDecoder {
    /// The `data` payloads of the events completed by `bytes`.
    pub fn push(&mut self, bytes: &[u8]) -> Vec<String> {
        // `event:` lines are redundant here: every payload carries its own `type`.
        self.push_events(bytes)
            .into_iter()
            .map(|event| event.data)
            .collect()
    }

    /// The events completed by `bytes`. Events without data are dropped, as
    /// the SSE standard says.
    pub fn push_events(&mut self, bytes: &[u8]) -> Vec<SseEvent> {
        self.buf.extend_from_slice(bytes);
        let mut events = Vec::new();
        while let Some(pos) = self.buf.iter().position(|&b| b == b'\n') {
            let raw: Vec<u8> = self.buf.drain(..=pos).collect();
            let line = String::from_utf8_lossy(&raw);
            let line = line.trim_end_matches(['\n', '\r']);
            if line.is_empty() {
                let event = std::mem::take(&mut self.current);
                if !event.data.is_empty() {
                    events.push(event);
                }
                continue;
            }
            let (field, value) = line.split_once(':').unwrap_or((line, ""));
            let value = value.strip_prefix(' ').unwrap_or(value);
            match field {
                "data" => {
                    if !self.current.data.is_empty() {
                        self.current.data.push('\n');
                    }
                    self.current.data.push_str(value);
                }
                "event" => self.current.event = Some(value.to_owned()),
                "id" => self.current.id = Some(value.to_owned()),
                // Comments (`: keep-alive`) and `retry`.
                _ => {}
            }
        }
        events
    }

    /// A last payload the server sent without a closing blank line.
    pub fn finish(&mut self) -> Option<String> {
        self.finish_event().map(|event| event.data)
    }

    /// A last event the server sent without a closing blank line.
    pub fn finish_event(&mut self) -> Option<SseEvent> {
        let event = std::mem::take(&mut self.current);
        (!event.data.is_empty()).then_some(event)
    }
}

/// Interprets one payload: no events when it carries nothing to show, and a
/// `Usage` event ahead of the terminal one when the server reports usage.
pub fn parse_payload(data: &str) -> Result<Vec<StreamEvent>, String> {
    let Ok(v) = serde_json::from_str::<Value>(data) else {
        return Ok(Vec::new());
    };
    let event = parse_event(&v)?;
    let usage = event
        .as_ref()
        .filter(|e| e.is_terminal())
        .and_then(|_| Usage::from_response(&v["response"]))
        .map(StreamEvent::Usage);
    Ok(usage.into_iter().chain(event).collect())
}

/// The one event a payload stands for, if any.
fn parse_event(v: &Value) -> Result<Option<StreamEvent>, String> {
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
            return Err(message(v)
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
    fn keeps_event_names_and_ids() {
        let mut d = SseDecoder::default();
        let events =
            d.push_events(b": ping\nevent: endpoint\ndata: /messages?s=1\n\nid: 7\ndata: {}\n\n");
        assert_eq!(
            events,
            vec![
                SseEvent {
                    event: Some("endpoint".into()),
                    id: None,
                    data: "/messages?s=1".into(),
                },
                SseEvent {
                    event: None,
                    id: Some("7".into()),
                    data: "{}".into(),
                },
            ]
        );
    }

    #[test]
    fn keeps_unterminated_last_event() {
        let mut d = SseDecoder::default();
        assert!(d.push(b"data: {\"x\":1}\n").is_empty());
        assert_eq!(d.finish().as_deref(), Some("{\"x\":1}"));
    }

    #[test]
    fn maps_response_events() {
        let p = |s: &str| parse_payload(s).unwrap().pop();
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
    fn reports_usage_before_finishing() {
        let events = parse_payload(
            r#"{"type":"response.completed","response":{"usage":{"input_tokens":90,
            "input_tokens_details":{"cached_tokens":64},"output_tokens":10,
            "output_tokens_details":{"reasoning_tokens":4},"total_tokens":100}}}"#,
        )
        .unwrap();
        let StreamEvent::Usage(usage) = &events[0] else {
            panic!("expected usage first, got {events:?}");
        };
        assert_eq!(
            (
                usage.input_tokens,
                usage.cached_input_tokens,
                usage.reasoning_tokens
            ),
            (90, 64, 4)
        );
        assert_eq!(usage.context_tokens, 100);
        assert_eq!(events[1], StreamEvent::Completed);

        let events = parse_payload(
            r#"{"type":"response.incomplete","response":{"usage":{"input_tokens":5,"output_tokens":1},
            "incomplete_details":{"reason":"max_output_tokens"}}}"#,
        )
        .unwrap();
        assert!(matches!(events[0], StreamEvent::Usage(_)));
        assert!(events[1].is_terminal());
        // Usage only matters at the end of a reply.
        let events =
            parse_payload(r#"{"type":"response.created","response":{"usage":{"input_tokens":5}}}"#)
                .unwrap();
        assert!(events.is_empty());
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
