//! The connected tools: their function names and definitions, the note for
//! the model about them, and calling them.

use std::collections::HashSet;

use serde_json::{Value, json};
use tokio::task::JoinHandle;

use super::McpManager;
use crate::mcp::client::ToolDef;
use crate::mcp::server::{McpTool, ServerStatus};
use crate::mcp::{CALL_TIMEOUT, McpEvent, McpOutput, PREFIX, names};

impl McpManager {
    /// Gives every tool a unique function name, in server order.
    pub(super) fn name_tools(&mut self) {
        let mut taken = HashSet::new();
        for server in &mut self.servers {
            for tool in &mut server.tools {
                tool.function = names::function_name(&server.name, &tool.def.name, &mut taken);
            }
        }
    }

    pub(in crate::mcp) fn tools(&self) -> impl Iterator<Item = &McpTool> {
        self.servers
            .iter()
            .filter(|s| s.status == ServerStatus::Connected)
            .flat_map(|s| &s.tools)
    }

    /// The connected tool the model calls `function`.
    pub fn tool(&self, function: &str) -> Option<&McpTool> {
        self.tools().find(|tool| tool.function == function)
    }

    /// The server says the tool only reads, so it may run without asking.
    pub fn is_read_only(&self, function: &str) -> bool {
        self.tool(function).is_some_and(|tool| tool.def.read_only)
    }

    /// Function definitions for every connected tool, sent with each request.
    pub fn specs(&self) -> Vec<Value> {
        self.tools().map(McpTool::spec).collect()
    }

    /// Lines for the model's environment text about the servers: the
    /// connected ones, and those that need the user to sign in.
    pub fn environment_note(&self) -> Option<String> {
        let connected: Vec<String> = self
            .servers
            .iter()
            .filter(|s| s.status == ServerStatus::Connected && !s.tools.is_empty())
            .map(|s| match s.tools.len() {
                1 => format!("{} (1 tool)", s.name),
                n => format!("{} ({n} tools)", s.name),
            })
            .collect();
        let signed_out: Vec<&str> = self
            .servers
            .iter()
            .filter(|s| {
                matches!(
                    s.status,
                    ServerStatus::NeedsSignIn | ServerStatus::SigningIn
                )
            })
            .map(|s| s.name.as_str())
            .collect();
        let mut lines = Vec::new();
        if !connected.is_empty() {
            lines.push(format!(
                "- MCP servers the user connected: {}. Their tools are the functions named \
`{PREFIX}<server>__<tool>`. They act through those servers, so like commands they wait for the \
user's approval unless approval is off or the tool only reads.",
                connected.join(", ")
            ));
        }
        if !signed_out.is_empty() {
            lines.push(format!(
                "- MCP servers waiting for the user to sign in, so their tools aren't available: \
{}. If the user wants them, tell them to sign in under Settings → MCP servers.",
                signed_out.join(", ")
            ));
        }
        (!lines.is_empty()).then(|| lines.join("\n"))
    }

    /// Calls a tool in the background; `CallFinished` brings the result.
    /// Fails right away if the tool is gone or the arguments are malformed.
    pub fn call(
        &self,
        call_id: String,
        function: &str,
        arguments: &str,
        notify: impl FnOnce(McpEvent) + Send + 'static,
    ) -> Result<JoinHandle<()>, String> {
        let arguments = parse_arguments(arguments)?;
        let tool = self.tool(function).ok_or_else(|| {
            format!(
                "The tool `{function}` is no longer available: its MCP server stopped or was reloaded."
            )
        })?;
        let connection = self
            .server(&tool.server)
            .and_then(|s| s.connection.clone())
            .ok_or_else(|| format!("The MCP server `{}` isn't connected.", tool.server))?;
        let name = tool.def.name.clone();
        Ok(self.rt.spawn(async move {
            let output = match connection.call_tool(&name, arguments, CALL_TIMEOUT).await {
                Ok(result) => McpOutput::from_result(&result),
                Err(error) => McpOutput::error(error),
            };
            notify(McpEvent::CallFinished { call_id, output });
        }))
    }
}

/// The arguments the model sent: a JSON object (empty text counts as `{}`).
pub fn parse_arguments(arguments: &str) -> Result<Value, String> {
    if arguments.trim().is_empty() {
        return Ok(json!({}));
    }
    match serde_json::from_str::<Value>(arguments) {
        Ok(value @ Value::Object(_)) => Ok(value),
        Ok(_) => Err("The arguments must be a JSON object.".into()),
        Err(e) => Err(format!("Invalid arguments: {e}")),
    }
}

pub(super) fn tools_of(server: &str, defs: Vec<ToolDef>) -> Vec<McpTool> {
    defs.into_iter()
        .map(|def| McpTool {
            function: String::new(), // Named by `name_tools`.
            server: server.to_owned(),
            def,
        })
        .collect()
}
