//! Model Context Protocol (MCP) tool definitions, calls, and results for `kde35-rs`.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Behavioral hints for an MCP tool, including mandatory AI safety confirmation.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolAnnotations {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default)]
    pub read_only_hint: bool,
    #[serde(default)]
    pub destructive_hint: bool,
    #[serde(default)]
    pub idempotent_hint: bool,
    /// When `true`, `ai-hub` / `app-files` must present a visual diff modal before execution.
    #[serde(default)]
    pub requires_confirmation: bool,
}

/// MCP tool schema descriptor advertised by `tools/list`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolDefinition {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub annotations: Option<ToolAnnotations>,
}

impl ToolDefinition {
    /// Creates a new [`ToolDefinition`] with the given name, description, and JSON Schema.
    pub fn new(
        name: impl Into<String>,
        description: impl Into<String>,
        input_schema: Value,
    ) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
            input_schema,
            annotations: None,
        }
    }

    /// Attaches [`ToolAnnotations`] to this tool definition.
    #[must_use]
    pub fn with_annotations(mut self, annotations: ToolAnnotations) -> Self {
        self.annotations = Some(annotations);
        self
    }

    /// Returns `true` if this tool requires explicit user confirmation before execution.
    #[must_use]
    pub fn requires_confirmation(&self) -> bool {
        self.annotations
            .as_ref()
            .is_some_and(|a| a.requires_confirmation)
    }
}

/// Response payload for MCP `tools/list`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolsListResponse {
    pub tools: Vec<ToolDefinition>,
}

/// MCP `tools/call` invocation request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub arguments: Value,
}

impl ToolCall {
    /// Creates a new [`ToolCall`].
    pub fn new(id: impl Into<String>, name: impl Into<String>, arguments: Value) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            arguments,
        }
    }
}

/// Content item returned inside an MCP [`ToolResult`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToolResultContent {
    Text {
        text: String,
    },
    Json {
        data: Value,
    },
    Image {
        #[serde(rename = "data")]
        data_base64: String,
        #[serde(rename = "mimeType")]
        mime_type: String,
    },
}

/// MCP `tools/call` response payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolResult {
    pub call_id: String,
    #[serde(alias = "is_error", default)]
    pub is_error: bool,
    pub content: Vec<ToolResultContent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub structured_content: Option<Value>,
}

impl ToolResult {
    /// Builds a successful text [`ToolResult`].
    pub fn text(call_id: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            call_id: call_id.into(),
            is_error: false,
            content: vec![ToolResultContent::Text { text: text.into() }],
            structured_content: None,
        }
    }

    /// Builds a successful structured JSON [`ToolResult`].
    pub fn json(call_id: impl Into<String>, data: Value) -> Self {
        Self {
            call_id: call_id.into(),
            is_error: false,
            content: vec![ToolResultContent::Json { data: data.clone() }],
            structured_content: Some(data),
        }
    }

    /// Builds an error [`ToolResult`].
    pub fn error(call_id: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            call_id: call_id.into(),
            is_error: true,
            content: vec![ToolResultContent::Text {
                text: message.into(),
            }],
            structured_content: None,
        }
    }
}
