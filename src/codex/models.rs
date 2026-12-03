use serde_json::Value;

/// A model the ChatGPT Codex backend offers to this account.
#[derive(Clone, Debug, PartialEq)]
pub struct ModelInfo {
    pub slug: String,
    pub display_name: String,
    /// Reasoning effort levels the model accepts; empty if it has no reasoning control.
    pub efforts: Vec<String>,
    pub default_effort: Option<String>,
    /// Takes `apply_patch` as a freeform tool; otherwise as a function tool.
    pub freeform_apply_patch: bool,
    /// Can call several tools in one round. Assumed when the server doesn't say.
    pub parallel_tool_calls: bool,
    /// Usable context window in tokens, when the server reports one.
    pub context_window: Option<u64>,
}

/// Context windows assumed when the model list doesn't report one. The Codex
/// backend's models (the GPT-5 family and later) take 272k tokens; older
/// slugs are matched by prefix, first match wins. Unknown models get the
/// smallest common window.
const FALLBACK_CONTEXT_WINDOWS: [(&str, u64); 6] = [
    ("gpt-4.1", 1_047_576),
    ("gpt-4o", 128_000),
    ("o3", 200_000),
    ("o4", 200_000),
    ("codex-mini", 200_000),
    ("gpt-", 272_000),
];
const DEFAULT_CONTEXT_WINDOW: u64 = 128_000;

/// Share of the window that is usable when the server doesn't say. The Codex
/// CLI keeps the rest free for its own instructions and tool definitions.
const DEFAULT_EFFECTIVE_PERCENT: u64 = 95;

impl ModelInfo {
    /// Tokens the model can take in one request (prompt, history and reply).
    pub fn context_window(&self) -> u64 {
        self.context_window
            .unwrap_or_else(|| fallback_context_window(&self.slug))
    }

    /// The effort for summarizing a conversation: some reasoning, but not much.
    pub fn compact_effort(&self) -> Option<String> {
        ["low", "medium", "minimal", "none"]
            .iter()
            .find(|level| self.efforts.iter().any(|e| e == *level))
            .map(|level| (*level).to_owned())
            .or_else(|| self.effort_or_default(None))
    }

    /// The effort to use given a saved preference.
    pub fn effort_or_default(&self, preferred: Option<&str>) -> Option<String> {
        match preferred {
            Some(p) if self.efforts.iter().any(|e| e == p) => Some(p.to_owned()),
            _ => self
                .default_effort
                .clone()
                .or_else(|| self.efforts.first().cloned()),
        }
    }
}

impl ModelInfo {
    /// The cheapest effort the model accepts, for small side tasks like titles.
    pub fn lightest_effort(&self) -> Option<String> {
        ["none", "minimal", "low"]
            .iter()
            .find(|level| self.efforts.iter().any(|e| e == *level))
            .map(|level| (*level).to_owned())
            .or_else(|| self.effort_or_default(None))
    }
}

/// Parses the `/models` response (`{"models": [...]}`), skipping hidden models
/// and keeping the server's priority order.
pub fn parse_models(body: &Value) -> Vec<ModelInfo> {
    let mut entries: Vec<(i64, ModelInfo)> = body["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| m["visibility"].as_str() != Some("hide"))
        .filter_map(|m| {
            let slug = m["slug"].as_str()?.to_owned();
            let efforts = m["supported_reasoning_levels"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|level| level["effort"].as_str().or_else(|| level.as_str()))
                .map(str::to_owned)
                .collect();
            let info = ModelInfo {
                display_name: m["display_name"].as_str().unwrap_or(&slug).to_owned(),
                default_effort: m["default_reasoning_level"].as_str().map(str::to_owned),
                efforts,
                freeform_apply_patch: m["apply_patch_tool_type"].as_str() != Some("function"),
                parallel_tool_calls: m["supports_parallel_tool_calls"].as_bool().unwrap_or(true),
                context_window: effective_window(m),
                slug,
            };
            Some((m["priority"].as_i64().unwrap_or(i64::MAX), info))
        })
        .collect();
    entries.sort_by_key(|(priority, _)| *priority);
    entries.into_iter().map(|(_, info)| info).collect()
}

/// `context_window` scaled by `effective_context_window_percent`, as the Codex CLI does.
fn effective_window(model: &Value) -> Option<u64> {
    let window = model["context_window"].as_u64().filter(|w| *w > 0)?;
    let percent = model["effective_context_window_percent"]
        .as_u64()
        .filter(|p| (1..=100).contains(p))
        .unwrap_or(DEFAULT_EFFECTIVE_PERCENT);
    Some(window * percent / 100)
}

fn fallback_context_window(slug: &str) -> u64 {
    let window = FALLBACK_CONTEXT_WINDOWS
        .iter()
        .find(|(prefix, _)| slug.starts_with(prefix))
        .map_or(DEFAULT_CONTEXT_WINDOW, |(_, window)| *window);
    window * DEFAULT_EFFECTIVE_PERCENT / 100
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_and_orders_models() {
        let body = json!({"models": [
            {"slug": "b", "display_name": "Model B", "priority": 2,
             "supported_reasoning_levels": [{"effort": "low"}, {"effort": "high"}],
             "default_reasoning_level": "high", "apply_patch_tool_type": "function",
             "supports_parallel_tool_calls": false},
            {"slug": "hidden", "visibility": "hide", "priority": 0},
            {"slug": "a", "priority": 1},
        ]});
        let models = parse_models(&body);
        assert_eq!(
            models.iter().map(|m| m.slug.as_str()).collect::<Vec<_>>(),
            ["a", "b"]
        );
        assert_eq!(models[0].display_name, "a");
        assert_eq!(models[1].efforts, ["low", "high"]);
        assert_eq!(
            models[1].effort_or_default(Some("low")).as_deref(),
            Some("low")
        );
        assert_eq!(
            models[1].effort_or_default(Some("max")).as_deref(),
            Some("high")
        );
        assert_eq!(models[0].effort_or_default(Some("low")), None);
        assert!(models[0].freeform_apply_patch && !models[1].freeform_apply_patch);
        assert!(models[0].parallel_tool_calls && !models[1].parallel_tool_calls);
    }

    #[test]
    fn reads_or_guesses_context_windows() {
        let body = json!({"models": [
            {"slug": "gpt-9", "context_window": 272000, "effective_context_window_percent": 95},
            {"slug": "gpt-8", "context_window": 400000},
            {"slug": "gpt-5.5"},
            {"slug": "gpt-4o-mini"},
            {"slug": "mystery"},
        ]});
        let windows: Vec<u64> = parse_models(&body)
            .iter()
            .map(ModelInfo::context_window)
            .collect();
        assert_eq!(windows, [258_400, 380_000, 258_400, 121_600, 121_600]);
    }
}
