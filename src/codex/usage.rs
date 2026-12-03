//! Token usage the server reports when a reply finishes.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Tokens one reply used. A reply that called tools spans several requests;
/// the counts are summed over them, and `context_tokens` is the latest one's.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Usage {
    pub input_tokens: u64,
    /// Input tokens served from the prompt cache (part of `input_tokens`).
    pub cached_input_tokens: u64,
    pub output_tokens: u64,
    /// Output tokens spent on reasoning (part of `output_tokens`).
    pub reasoning_tokens: u64,
    pub total_tokens: u64,
    /// Requests the counts cover.
    pub requests: u32,
    /// Input plus output of the latest request: how full the context window was.
    pub context_tokens: u64,
}

impl Usage {
    /// Reads the `usage` object of a `response.completed` (or `incomplete`) event's response.
    pub fn from_response(response: &Value) -> Option<Self> {
        let usage = response.get("usage").filter(|u| u.is_object())?;
        let count = |v: &Value| v.as_u64().unwrap_or(0);
        let input_tokens = count(&usage["input_tokens"]);
        let output_tokens = count(&usage["output_tokens"]);
        let total_tokens = usage["total_tokens"]
            .as_u64()
            .unwrap_or(input_tokens + output_tokens);
        Some(Self {
            input_tokens,
            cached_input_tokens: count(&usage["input_tokens_details"]["cached_tokens"]),
            output_tokens,
            reasoning_tokens: count(&usage["output_tokens_details"]["reasoning_tokens"]),
            total_tokens,
            requests: 1,
            context_tokens: total_tokens,
        })
    }

    /// Adds one more request of the same reply.
    pub fn add(&mut self, request: &Usage) {
        self.input_tokens += request.input_tokens;
        self.cached_input_tokens += request.cached_input_tokens;
        self.output_tokens += request.output_tokens;
        self.reasoning_tokens += request.reasoning_tokens;
        self.total_tokens += request.total_tokens;
        self.requests += request.requests;
        self.context_tokens = request.context_tokens;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_usage_with_details() {
        let response = json!({"usage": {
            "input_tokens": 1200,
            "input_tokens_details": {"cached_tokens": 1000},
            "output_tokens": 300,
            "output_tokens_details": {"reasoning_tokens": 120},
            "total_tokens": 1500,
        }});
        let usage = Usage::from_response(&response).unwrap();
        assert_eq!(
            usage,
            Usage {
                input_tokens: 1200,
                cached_input_tokens: 1000,
                output_tokens: 300,
                reasoning_tokens: 120,
                total_tokens: 1500,
                requests: 1,
                context_tokens: 1500,
            }
        );
    }

    #[test]
    fn reads_usage_without_details() {
        let usage =
            Usage::from_response(&json!({"usage": {"input_tokens": 10, "output_tokens": 5}}))
                .unwrap();
        assert_eq!((usage.total_tokens, usage.cached_input_tokens), (15, 0));
        assert_eq!(Usage::from_response(&json!({})), None);
        assert_eq!(Usage::from_response(&json!({"usage": null})), None);
    }

    #[test]
    fn sums_requests_and_keeps_latest_context() {
        let mut total = Usage::default();
        let first =
            Usage::from_response(&json!({"usage": {"input_tokens": 100, "output_tokens": 20}}));
        let second =
            Usage::from_response(&json!({"usage": {"input_tokens": 150, "output_tokens": 10}}));
        total.add(&first.unwrap());
        total.add(&second.unwrap());
        assert_eq!((total.input_tokens, total.output_tokens), (250, 30));
        assert_eq!((total.requests, total.context_tokens), (2, 160));
    }
}
