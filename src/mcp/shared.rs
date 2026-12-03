//! The connected MCP tools as a sub-agent gets them: a copy taken when it
//! starts, with each server's connection, so it can call them from the
//! runtime without going through the manager on the UI thread. A server that
//! stops or reloads meanwhile makes its calls fail; the copy isn't updated.

use std::sync::Arc;

use serde_json::Value;

use super::client::Connection;
use super::{CALL_TIMEOUT, McpManager, McpOutput, McpTool, parse_arguments};

/// The MCP tools connected when a sub-agent started.
#[derive(Clone, Default)]
pub struct SharedTools {
    tools: Vec<(McpTool, Option<Arc<Connection>>)>,
}

impl McpManager {
    /// The connected tools, for a sub-agent.
    pub fn share(&self) -> SharedTools {
        let tools = self
            .tools()
            .map(|tool| {
                let connection = self
                    .server(&tool.server)
                    .and_then(|server| server.connection.clone());
                (tool.clone(), connection)
            })
            .collect();
        SharedTools { tools }
    }
}

impl SharedTools {
    /// Tools without connections, which fail when called.
    #[cfg(test)]
    pub fn for_test(tools: Vec<McpTool>) -> Self {
        Self {
            tools: tools.into_iter().map(|tool| (tool, None)).collect(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.tools.is_empty()
    }

    /// The tool the model calls `function`.
    pub fn get(&self, function: &str) -> Option<&McpTool> {
        self.tools
            .iter()
            .map(|(tool, _)| tool)
            .find(|tool| tool.function == function)
    }

    /// Function definitions for the tools `offer` keeps.
    pub fn specs(&self, offer: impl Fn(&McpTool) -> bool) -> Vec<Value> {
        self.tools
            .iter()
            .map(|(tool, _)| tool)
            .filter(|tool| offer(tool))
            .map(McpTool::spec)
            .collect()
    }

    /// Calls `function` with the model's JSON `arguments` and waits for the result.
    pub async fn call(&self, function: &str, arguments: &str) -> McpOutput {
        let arguments = match parse_arguments(arguments) {
            Ok(arguments) => arguments,
            Err(error) => return McpOutput::error(error),
        };
        let Some((tool, connection)) = self.tools.iter().find(|(t, _)| t.function == function)
        else {
            return McpOutput::error(format!("There is no MCP tool `{function}`."));
        };
        let Some(connection) = connection else {
            return McpOutput::error(format!("The MCP server `{}` isn't connected.", tool.server));
        };
        match connection
            .call_tool(&tool.def.name, arguments, CALL_TIMEOUT)
            .await
        {
            Ok(result) => McpOutput::from_result(&result),
            Err(error) => McpOutput::error(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::client::ToolDef;

    fn tool(name: &str, read_only: bool) -> McpTool {
        McpTool {
            function: format!("mcp__docs__{name}"),
            server: "docs".into(),
            def: ToolDef {
                name: name.into(),
                description: String::new(),
                input_schema: serde_json::json!({"type": "object"}),
                read_only,
            },
        }
    }

    #[tokio::test]
    async fn offers_and_calls_tools() {
        let tools = SharedTools::for_test(vec![tool("search", true), tool("delete", false)]);
        assert!(!tools.is_empty());
        let names: Vec<Value> = tools
            .specs(|t| t.def.read_only)
            .iter()
            .map(|spec| spec["name"].clone())
            .collect();
        assert_eq!(names, ["mcp__docs__search"]);
        assert_eq!(tools.get("mcp__docs__delete").unwrap().def.name, "delete");
        assert!(tools.get("mcp__docs__nope").is_none());

        let output = tools.call("mcp__docs__search", "[1]").await;
        assert!(
            !output.ok && output.text.contains("JSON object"),
            "{output:?}"
        );
        let output = tools.call("mcp__docs__nope", "{}").await;
        assert!(output.text.contains("no MCP tool"), "{output:?}");
        let output = tools.call("mcp__docs__search", "{}").await;
        assert!(output.text.contains("isn't connected"), "{output:?}");
    }
}
