//! Turns a `tools/call` result into text for the model and the chat.

use serde_json::Value;

/// Text the model sees from one call; longer results keep their start.
const MODEL_OUTPUT_LIMIT: usize = 32 * 1024;
/// Text kept for the chat and saved with it.
const DISPLAY_OUTPUT_LIMIT: usize = 16 * 1024;

/// What a finished MCP tool call produced.
#[derive(Clone, Debug, PartialEq)]
pub struct McpOutput {
    /// The call worked (no `isError`, no protocol error).
    pub ok: bool,
    pub text: String,
}

impl McpOutput {
    /// A call that never reached the tool, or failed in transit.
    pub fn error(text: impl Into<String>) -> Self {
        Self {
            ok: false,
            text: text.into(),
        }
    }

    /// Reads a `CallToolResult`: its text content joined, with a short note
    /// for anything that isn't text.
    pub fn from_result(result: &Value) -> Self {
        let mut pieces: Vec<String> = result["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(content_text)
            .collect();
        if pieces.is_empty()
            && let Some(structured) = result.get("structuredContent").filter(|v| !v.is_null())
        {
            pieces.push(structured.to_string());
        }
        Self {
            ok: result["isError"].as_bool() != Some(true),
            text: pieces.join("\n"),
        }
    }

    /// What the model is told.
    pub fn for_model(&self) -> String {
        let text = if self.text.trim().is_empty() {
            "(The tool returned no content.)"
        } else {
            &self.text
        };
        let text = truncate(text, MODEL_OUTPUT_LIMIT);
        if self.ok {
            text
        } else {
            format!("The tool failed:\n{text}")
        }
    }

    /// What the chat shows.
    pub fn for_display(&self) -> String {
        truncate(&self.text, DISPLAY_OUTPUT_LIMIT)
    }
}

/// One content block as text; `None` for blocks with nothing to say.
fn content_text(block: &Value) -> Option<String> {
    let text = |key: &str| block[key].as_str().unwrap_or_default();
    match block["type"].as_str().unwrap_or_default() {
        "text" => Some(text("text").to_owned()),
        kind @ ("image" | "audio") => {
            let size = base64_size(text("data"));
            Some(format!(
                "[{kind} content, {}, {} — not shown]",
                block["mimeType"].as_str().unwrap_or("unknown type"),
                human_size(size)
            ))
        }
        "resource_link" => Some(format!(
            "[Resource: {} ({})]",
            block["name"].as_str().unwrap_or("unnamed"),
            text("uri")
        )),
        "resource" => {
            let resource = &block["resource"];
            let uri = resource["uri"].as_str().unwrap_or_default();
            match resource["text"].as_str() {
                Some(body) => Some(format!("[Resource {uri}]\n{body}")),
                None => Some(format!(
                    "[Resource {uri}, {}, binary — not shown]",
                    resource["mimeType"].as_str().unwrap_or("unknown type")
                )),
            }
        }
        "" => None,
        other => Some(format!("[{other} content — not shown]")),
    }
}

/// Bytes encoded by a base64 string.
fn base64_size(data: &str) -> usize {
    data.trim_end_matches('=').len() * 3 / 4
}

fn human_size(bytes: usize) -> String {
    if bytes < 1024 {
        format!("{bytes} bytes")
    } else if bytes < 1024 * 1024 {
        format!("{} KB", bytes / 1024)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

/// `text` cut to `max` bytes, noting how much was left out.
fn truncate(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let mut cut = max;
    while !text.is_char_boundary(cut) {
        cut -= 1;
    }
    format!(
        "{}\n[… {} more bytes not shown …]",
        &text[..cut],
        text.len() - cut
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn joins_text_and_notes_other_content() {
        let result = json!({"content": [
            {"type": "text", "text": "first"},
            {"type": "image", "data": "aGVsbG8gd29ybGQ=", "mimeType": "image/png"},
            {"type": "resource_link", "uri": "file:///a.txt", "name": "a.txt"},
            {"type": "resource", "resource": {"uri": "file:///b.txt", "text": "body"}},
            {"type": "resource", "resource": {"uri": "file:///c.bin", "blob": "AAAA", "mimeType": "application/zip"}},
            {"type": "text", "text": "last"}
        ]});
        let output = McpOutput::from_result(&result);
        assert!(output.ok);
        assert_eq!(
            output.text,
            "first\n[image content, image/png, 11 bytes — not shown]\n\
             [Resource: a.txt (file:///a.txt)]\n[Resource file:///b.txt]\nbody\n\
             [Resource file:///c.bin, application/zip, binary — not shown]\nlast"
        );
        assert_eq!(output.for_model(), output.text);
    }

    #[test]
    fn marks_errors_and_empty_results() {
        let failed = McpOutput::from_result(
            &json!({"isError": true, "content": [{"type": "text", "text": "no such repo"}]}),
        );
        assert!(!failed.ok);
        assert_eq!(failed.for_model(), "The tool failed:\nno such repo");

        let empty = McpOutput::from_result(&json!({"content": []}));
        assert!(empty.ok);
        assert_eq!(empty.for_model(), "(The tool returned no content.)");

        let structured = McpOutput::from_result(&json!({"structuredContent": {"n": 1}}));
        assert_eq!(structured.text, "{\"n\":1}");
    }

    #[test]
    fn truncates_long_results() {
        let long = McpOutput {
            ok: true,
            text: "é".repeat(MODEL_OUTPUT_LIMIT),
        };
        let model = long.for_model();
        assert!(model.len() < MODEL_OUTPUT_LIMIT + 100);
        assert!(model.ends_with("more bytes not shown …]"));
        assert!(long.for_display().len() < DISPLAY_OUTPUT_LIMIT + 100);
    }
}
