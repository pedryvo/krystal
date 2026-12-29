//! Typed JSON-RPC 2.0 IPC envelopes and error types for `kde35-rs`.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

/// JSON-RPC protocol version string required on all envelopes.
pub const JSONRPC_VERSION: &str = "2.0";

/// Standard JSON-RPC 2.0 and `kde35-rs` domain error codes.
pub mod error_codes {
    pub const PARSE_ERROR: i32 = -32700;
    pub const INVALID_REQUEST: i32 = -32600;
    pub const METHOD_NOT_FOUND: i32 = -32601;
    pub const INVALID_PARAMS: i32 = -32602;
    pub const INTERNAL_ERROR: i32 = -32603;

    /// Destructive or batch operation requires explicit user diff confirmation.
    pub const CONFIRMATION_REQUIRED: i32 = -32001;
    /// Requested resource (window, theme, track, plugin, path) was not found.
    pub const NOT_FOUND: i32 = -32002;
    /// Caller lacks permission or confirmation token is invalid/expired.
    pub const PERMISSION_DENIED: i32 = -32003;
    /// Out-of-process plugin crashed, timed out, or failed sandbox validation.
    pub const PLUGIN_ISOLATION_ERROR: i32 = -32004;
    /// Theme manifest validation or external sync failed.
    pub const THEME_ERROR: i32 = -32005;
}

/// Errors produced when parsing, validating, or encoding protocol messages.
#[derive(Debug, Error)]
pub enum ProtocolError {
    #[error("unsupported jsonrpc version '{0}', expected '2.0'")]
    InvalidVersion(String),

    #[error("IPC response must contain either 'result' or 'error', not both or neither")]
    MalformedResponse,

    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),
}

/// JSON-RPC 2.0 request correlation identifier.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RequestId {
    Number(i64),
    String(String),
}

impl From<i64> for RequestId {
    fn from(value: i64) -> Self {
        Self::Number(value)
    }
}

impl From<String> for RequestId {
    fn from(value: String) -> Self {
        Self::String(value)
    }
}

impl From<&str> for RequestId {
    fn from(value: &str) -> Self {
        Self::String(value.to_owned())
    }
}

/// JSON-RPC 2.0 request envelope expecting a matching [`IpcResponse`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IpcRequest {
    pub jsonrpc: String,
    pub id: RequestId,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

impl IpcRequest {
    /// Creates a new JSON-RPC 2.0 request envelope.
    pub fn new(id: impl Into<RequestId>, method: impl Into<String>, params: Value) -> Self {
        Self {
            jsonrpc: JSONRPC_VERSION.to_owned(),
            id: id.into(),
            method: method.into(),
            params,
        }
    }

    /// Validates that the envelope uses JSON-RPC `"2.0"`.
    pub fn validate(&self) -> Result<(), ProtocolError> {
        if self.jsonrpc != JSONRPC_VERSION {
            return Err(ProtocolError::InvalidVersion(self.jsonrpc.clone()));
        }
        Ok(())
    }
}

/// JSON-RPC 2.0 one-way notification envelope (no `id`, no response expected).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IpcNotification {
    pub jsonrpc: String,
    pub method: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<Value>,
}

impl IpcNotification {
    /// Creates a new JSON-RPC 2.0 notification envelope.
    pub fn new(method: impl Into<String>, params: Option<Value>) -> Self {
        Self {
            jsonrpc: JSONRPC_VERSION.to_owned(),
            method: method.into(),
            params,
        }
    }

    /// Validates that the envelope uses JSON-RPC `"2.0"`.
    pub fn validate(&self) -> Result<(), ProtocolError> {
        if self.jsonrpc != JSONRPC_VERSION {
            return Err(ProtocolError::InvalidVersion(self.jsonrpc.clone()));
        }
        Ok(())
    }
}

/// Structured JSON-RPC 2.0 error object.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IpcError {
    pub code: i32,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

impl IpcError {
    /// Creates a new [`IpcError`] without extra data.
    pub fn new(code: i32, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }

    /// Attaches structured diagnostic context to the error.
    #[must_use]
    pub fn with_data(mut self, data: Value) -> Self {
        self.data = Some(data);
        self
    }
}

/// JSON-RPC 2.0 response envelope.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IpcResponse {
    pub jsonrpc: String,
    pub id: Option<RequestId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<IpcError>,
}

impl IpcResponse {
    /// Constructs a success response for the given request ID.
    pub fn ok(id: impl Into<RequestId>, result: Value) -> Self {
        Self {
            jsonrpc: JSONRPC_VERSION.to_owned(),
            id: Some(id.into()),
            result: Some(result),
            error: None,
        }
    }

    /// Constructs an error response for the given optional request ID.
    pub fn err(id: Option<RequestId>, error: IpcError) -> Self {
        Self {
            jsonrpc: JSONRPC_VERSION.to_owned(),
            id,
            result: None,
            error: Some(error),
        }
    }

    /// Validates JSON-RPC `"2.0"` version and mutual exclusion of `result` and `error`.
    pub fn validate(&self) -> Result<(), ProtocolError> {
        if self.jsonrpc != JSONRPC_VERSION {
            return Err(ProtocolError::InvalidVersion(self.jsonrpc.clone()));
        }
        match (&self.result, &self.error) {
            (Some(_), None) | (None, Some(_)) => Ok(()),
            _ => Err(ProtocolError::MalformedResponse),
        }
    }
}
