//! Client for the ChatGPT Codex backend (`chatgpt.com/backend-api/codex`),
//! which speaks the OpenAI Responses API and authenticates with a ChatGPT session.

mod client;
mod models;
mod sse;
mod title;

pub use client::{ApiError, ChatRequest, CodexClient};
pub use models::ModelInfo;
pub use sse::StreamEvent;
pub use title::TitleRequest;
