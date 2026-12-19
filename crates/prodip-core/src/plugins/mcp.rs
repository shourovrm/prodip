//! MCP servers as tools, through rmcp's child-process (stdio) client. Each
//! server tool becomes `mcp__<server>__<tool>`. A server that fails to start
//! is reported and the others still connect.
//!
//! A plugin's `mcp.toml` holds one table per server, the same shape as the
//! config's `[mcp.<name>]`; `${PLUGIN_DIR}` in its command, arguments or
//! environment values stands for the plugin's folder.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use rmcp::model::{CallToolRequestParams, CallToolResult, ContentBlock};
use rmcp::service::RunningService;
use rmcp::transport::TokioChildProcess;
use rmcp::{RoleClient, ServiceExt};
use serde_json::Value;
use tokio::process::Command;
use tokio::task::JoinSet;

use super::Plugin;
use crate::config::McpServerConfig;
use crate::message::Part;
use crate::tool::{BoxFuture, Effect, Request, Tool, ToolContext, ToolOutput};
use crate::{Context, Error, Result};

/// How long a server may take to answer `initialize`.
const START_TIMEOUT: Duration = Duration::from_secs(30);

type Connection = RunningService<RoleClient, ()>;

/// Starts every server at once and lists its tools.
pub async fn connect(
    servers: &BTreeMap<String, McpServerConfig>,
) -> (Vec<Arc<dyn Tool>>, Vec<String>) {
    let mut tasks = JoinSet::new();
    for (name, server) in servers {
        let (name, server) = (name.clone(), server.clone());
        tasks.spawn(async move {
            let result = connect_server(&name, &server).await;
            (name, result)
        });
    }
    let mut tools = Vec::new();
    let mut errors = Vec::new();
    while let Some(joined) = tasks.join_next().await {
        match joined {
            Ok((_, Ok(server_tools))) => tools.extend(server_tools),
            Ok((name, Err(error))) => errors.push(format!("MCP server {name}: {error}")),
            Err(error) => errors.push(format!("an MCP server task failed: {error}")),
        }
    }
    // Servers finish in any order; a fixed order keeps the prompt, and so
    // the model's prompt cache, the same between runs.
    tools.sort_by(|a, b| a.name().cmp(b.name()));
    errors.sort();
    (tools, errors)
}

/// The servers of every enabled plugin, named `<plugin>-<server>`.
///
/// # Errors
/// Fails when a plugin's `mcp.toml` cannot be read or parsed.
pub fn plugin_servers(plugins: &[Plugin]) -> Result<BTreeMap<String, McpServerConfig>> {
    let mut servers = BTreeMap::new();
    for plugin in plugins.iter().filter(|plugin| plugin.enabled) {
        for (name, server) in read_mcp_file(&plugin.dir)? {
            servers.insert(
                format!("{}-{name}", plugin.name),
                with_plugin_dir(server, &plugin.dir),
            );
        }
    }
    Ok(servers)
}

/// A plugin's `mcp.toml`; empty when the plugin has none.
///
/// # Errors
/// Fails when the file exists but cannot be read or parsed.
pub(crate) fn read_mcp_file(plugin_dir: &Path) -> Result<BTreeMap<String, McpServerConfig>> {
    let path = plugin_dir.join("mcp.toml");
    if !path.exists() {
        return Ok(BTreeMap::new());
    }
    let text = fs::read_to_string(&path).context(format!("reading {}", path.display()))?;
    toml::from_str(&text).context(format!("parsing {}", path.display()))
}

fn with_plugin_dir(mut server: McpServerConfig, plugin_dir: &Path) -> McpServerConfig {
    let dir = plugin_dir.to_string_lossy();
    let expand = |text: &mut String| *text = text.replace("${PLUGIN_DIR}", &dir);
    expand(&mut server.command);
    server.args.iter_mut().for_each(expand);
    server.env.values_mut().for_each(expand);
    server
}

async fn connect_server(name: &str, config: &McpServerConfig) -> Result<Vec<Arc<dyn Tool>>> {
    let mut command = Command::new(&config.command);
    command.args(&config.args).envs(&config.env);
    // The server's stderr would write over the terminal interface.
    let (transport, _) = TokioChildProcess::builder(command)
        .stderr(Stdio::null())
        .spawn()
        .context(format!("starting {}", config.command))?;
    let connection = tokio::time::timeout(START_TIMEOUT, ().serve(transport))
        .await
        .map_err(|_| Error::new(format!("no answer within {} s", START_TIMEOUT.as_secs())))?
        .map_err(|error| Error::new(format!("starting the session: {error}")))?;
    let listed = connection
        .list_all_tools()
        .await
        .map_err(|error| Error::new(format!("listing tools: {error}")))?;
    let connection = Arc::new(connection);
    let mut tools: Vec<Arc<dyn Tool>> = Vec::new();
    for tool in listed {
        tools.push(Arc::new(McpTool::new(name, tool, Arc::clone(&connection))));
    }
    Ok(tools)
}

struct McpTool {
    /// `mcp__<server>__<tool>`, what the model and permission rules see.
    full_name: String,
    /// The name the server knows.
    tool_name: String,
    description: String,
    parameters: Value,
    read_only: bool,
    connection: Arc<Connection>,
}

impl McpTool {
    fn new(server: &str, tool: rmcp::model::Tool, connection: Arc<Connection>) -> Self {
        let read_only = tool
            .annotations
            .as_ref()
            .and_then(|annotations| annotations.read_only_hint)
            .unwrap_or(false);
        Self {
            full_name: format!("mcp__{server}__{}", tool.name),
            tool_name: tool.name.to_string(),
            description: tool
                .description
                .map(|text| text.to_string())
                .unwrap_or_default(),
            parameters: Value::Object((*tool.input_schema).clone()),
            read_only,
            connection,
        }
    }

    async fn call(&self, arguments: Value) -> ToolOutput {
        let Value::Object(arguments) = arguments else {
            return ToolOutput::error(format!(
                "{}: the arguments must be a JSON object",
                self.full_name
            ));
        };
        let params = CallToolRequestParams::new(self.tool_name.clone()).with_arguments(arguments);
        match self.connection.call_tool(params).await {
            Ok(result) => output_from(result),
            Err(error) => ToolOutput::error(format!("{}: {error}", self.full_name)),
        }
    }
}

impl Tool for McpTool {
    fn name(&self) -> &str {
        &self.full_name
    }

    fn description(&self) -> &str {
        &self.description
    }

    fn parameters(&self) -> Value {
        self.parameters.clone()
    }

    fn request(&self, arguments: &Value) -> Request {
        let effect = if self.read_only {
            Effect::ReadOnly
        } else {
            Effect::Execute
        };
        Request {
            tool: self.full_name.clone(),
            subject: arguments.to_string(),
            effect,
        }
    }

    fn run<'a>(&'a self, arguments: Value, _context: &'a ToolContext) -> BoxFuture<'a, ToolOutput> {
        Box::pin(self.call(arguments))
    }
}

/// Text blocks joined by newlines; images kept for the model.
fn output_from(result: CallToolResult) -> ToolOutput {
    let mut output = ToolOutput::default();
    let mut texts = Vec::new();
    for block in result.content {
        match block {
            ContentBlock::Text(text) => texts.push(text.text),
            ContentBlock::Image(image) => output.images.push(Part::Image {
                media_type: image.mime_type,
                data: image.data,
            }),
            _ => texts.push("[a block that is not text or an image was left out]".to_string()),
        }
    }
    output.text = texts.join("\n");
    output.is_error = result.is_error == Some(true);
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::SandboxConfig;
    use crate::plugins::{Manifest, temp_dir};

    /// A tiny MCP server: answers initialize, tools/list and tools/call.
    const FIXTURE_SERVER: &str = r#"
import json, sys
for line in sys.stdin:
    message = json.loads(line)
    if "id" not in message:
        continue
    method = message.get("method")
    if method == "initialize":
        result = {"protocolVersion": "2025-06-18", "capabilities": {"tools": {}},
                  "serverInfo": {"name": "fixture", "version": "1"}}
    elif method == "tools/list":
        result = {"tools": [
            {"name": "echo", "description": "Echoes text",
             "inputSchema": {"type": "object", "properties": {"text": {"type": "string"}}},
             "annotations": {"readOnlyHint": True}},
            {"name": "fail", "description": "Always fails", "inputSchema": {"type": "object"}}]}
    elif method == "tools/call" and message["params"]["name"] == "echo":
        result = {"content": [{"type": "text", "text": message["params"]["arguments"]["text"]},
                              {"type": "image", "data": "aGk=", "mimeType": "image/png"}]}
    elif method == "tools/call":
        result = {"content": [{"type": "text", "text": "it broke"}], "isError": True}
    else:
        reply = {"jsonrpc": "2.0", "id": message["id"], "error": {"code": -32601, "message": "unknown"}}
        print(json.dumps(reply), flush=True)
        continue
    print(json.dumps({"jsonrpc": "2.0", "id": message["id"], "result": result}), flush=True)
"#;

    fn context() -> ToolContext {
        ToolContext {
            project_dir: std::env::temp_dir(),
            session_dir: std::env::temp_dir(),
            sandbox: SandboxConfig::default(),
            events: None,
        }
    }

    fn fixture_servers() -> BTreeMap<String, McpServerConfig> {
        let mut servers = BTreeMap::new();
        servers.insert(
            "fixture".to_string(),
            McpServerConfig {
                command: "python3".to_string(),
                args: vec!["-c".to_string(), FIXTURE_SERVER.to_string()],
                env: BTreeMap::new(),
            },
        );
        servers.insert(
            "broken".to_string(),
            McpServerConfig {
                command: "/nonexistent/mcp-server".to_string(),
                ..McpServerConfig::default()
            },
        );
        servers
    }

    #[tokio::test]
    async fn a_broken_server_is_reported_and_the_others_connect() {
        let (tools, errors) = connect(&fixture_servers()).await;
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(
            errors[0].starts_with("MCP server broken: starting /nonexistent/mcp-server"),
            "{errors:?}"
        );
        let names: Vec<&str> = tools.iter().map(|tool| tool.name()).collect();
        assert_eq!(names, ["mcp__fixture__echo", "mcp__fixture__fail"]);
    }

    #[tokio::test]
    async fn server_tools_run_with_text_images_and_errors() {
        let (tools, _) = connect(&fixture_servers()).await;
        let echo = &tools[0];
        let arguments = serde_json::json!({"text": "hello"});
        assert_eq!(echo.description(), "Echoes text");
        assert_eq!(
            echo.request(&arguments),
            Request {
                tool: "mcp__fixture__echo".to_string(),
                subject: r#"{"text":"hello"}"#.to_string(),
                effect: Effect::ReadOnly,
            }
        );
        let output = echo.run(arguments, &context()).await;
        assert_eq!(output.text, "hello");
        assert_eq!(
            output.images,
            [Part::Image {
                media_type: "image/png".into(),
                data: "aGk=".into()
            }]
        );
        assert!(!output.is_error);
        let fail = &tools[1];
        assert_eq!(fail.request(&Value::Null).effect, Effect::Execute);
        let output = fail.run(serde_json::json!({}), &context()).await;
        assert_eq!((output.text.as_str(), output.is_error), ("it broke", true));
    }

    #[test]
    fn plugin_servers_are_prefixed_and_find_their_folder() {
        let dir = temp_dir("mcp");
        fs::write(dir.join("mcp.toml"), "[search]\ncommand = \"${PLUGIN_DIR}/server\"\nargs = [\"--root\", \"${PLUGIN_DIR}\"]\n").unwrap();
        let plugin = Plugin {
            name: "web".into(),
            dir: dir.clone(),
            manifest: Manifest::default(),
            enabled: true,
        };
        let disabled = Plugin {
            name: "off".into(),
            enabled: false,
            ..plugin.clone()
        };
        let servers = plugin_servers(&[plugin, disabled]).unwrap();
        let shown = dir.to_string_lossy();
        assert_eq!(servers.keys().collect::<Vec<_>>(), ["web-search"]);
        assert_eq!(servers["web-search"].command, format!("{shown}/server"));
        assert_eq!(servers["web-search"].args, ["--root", &*shown]);
        fs::remove_dir_all(&dir).unwrap();
    }
}
