//! Client for the ChatGPT Codex backend (`chatgpt.com/backend-api/codex`),
//! which speaks the OpenAI Responses API and authenticates with a ChatGPT session.

mod client;
mod compact;
mod hint;
mod input;
pub mod limits;
mod models;
mod retry;
mod sse;
mod title;
mod usage;

pub use client::{ApiError, ChatRequest, CodexClient, SideRequest};
pub use compact::{CompactRequest, transcript};
pub use hint::{HintRequest, hint_transcript};
pub use input::{conversation_input, message_input, message_item, replay_item};
pub use limits::RateLimits;
pub use models::ModelInfo;
pub use sse::{SseDecoder, SseEvent, StreamEvent};
pub use title::TitleRequest;
pub use usage::Usage;
