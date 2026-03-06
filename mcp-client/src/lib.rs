use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use thiserror::Error;

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum McpConfigError {
    #[error("mcp server name cannot be empty")]
    EmptyName,
    #[error("mcp endpoint must be https or localhost http")]
    InsecureEndpoint,
    #[error("{field} must be greater than zero")]
    NonPositiveBoundary { field: &'static str },
    #[error("{field} exceeds allowed limit of {max}")]
    BoundaryTooLarge { field: &'static str, max: u64 },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum McpTrustState {
    Unknown,
    Trusted,
    Blocked,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum McpTransport {
    StreamableHttp { url: String },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct McpServerConfig {
    pub name: String,
    pub transport: McpTransport,
    pub trust_state: McpTrustState,
    pub allowed_tool_names: BTreeSet<String>,
    pub connect_timeout_ms: u32,
    pub request_timeout_ms: u32,
    pub max_schema_bytes: u32,
    pub max_message_bytes: u32,
}

impl McpServerConfig {
    pub fn new(name: impl Into<String>, transport: McpTransport) -> Self {
        Self {
            name: name.into(),
            transport,
            trust_state: McpTrustState::Unknown,
            allowed_tool_names: BTreeSet::new(),
            connect_timeout_ms: 10_000,
            request_timeout_ms: 60_000,
            max_schema_bytes: 256 * 1024,
            max_message_bytes: 512 * 1024,
        }
    }

    pub fn validate(&self) -> Result<(), McpConfigError> {
        if self.name.trim().is_empty() {
            return Err(McpConfigError::EmptyName);
        }
        if self.connect_timeout_ms == 0 {
            return Err(McpConfigError::NonPositiveBoundary {
                field: "connect_timeout_ms",
            });
        }
        if self.request_timeout_ms == 0 {
            return Err(McpConfigError::NonPositiveBoundary {
                field: "request_timeout_ms",
            });
        }
        if self.max_schema_bytes == 0 {
            return Err(McpConfigError::NonPositiveBoundary {
                field: "max_schema_bytes",
            });
        }
        if self.max_message_bytes == 0 {
            return Err(McpConfigError::NonPositiveBoundary {
                field: "max_message_bytes",
            });
        }
        if self.connect_timeout_ms > 120_000 {
            return Err(McpConfigError::BoundaryTooLarge {
                field: "connect_timeout_ms",
                max: 120_000,
            });
        }
        if self.request_timeout_ms > 30 * 60 * 1000 {
            return Err(McpConfigError::BoundaryTooLarge {
                field: "request_timeout_ms",
                max: 30 * 60 * 1000,
            });
        }
        if self.max_schema_bytes > 1024 * 1024 {
            return Err(McpConfigError::BoundaryTooLarge {
                field: "max_schema_bytes",
                max: 1024 * 1024,
            });
        }
        if self.max_message_bytes > 4 * 1024 * 1024 {
            return Err(McpConfigError::BoundaryTooLarge {
                field: "max_message_bytes",
                max: 4 * 1024 * 1024,
            });
        }
        match &self.transport {
            McpTransport::StreamableHttp { url } if !is_allowed_endpoint(url) => {
                Err(McpConfigError::InsecureEndpoint)
            }
            McpTransport::StreamableHttp { .. } => Ok(()),
        }
    }

    pub fn is_tool_allowed(&self, tool_name: &str) -> bool {
        self.allowed_tool_names.is_empty() || self.allowed_tool_names.contains(tool_name)
    }

    pub fn is_usable(&self) -> bool {
        self.trust_state == McpTrustState::Trusted
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct McpSessionPolicy {
    pub auto_enabled_servers: BTreeSet<String>,
    pub explicitly_enabled_servers: BTreeSet<String>,
}

impl McpSessionPolicy {
    pub fn allow_auto_activation(&mut self, server_name: impl Into<String>) {
        self.auto_enabled_servers.insert(server_name.into());
    }

    pub fn enable_server_for_session(&mut self, server_name: impl Into<String>) {
        self.explicitly_enabled_servers.insert(server_name.into());
    }

    pub fn can_auto_activate(&self, server: &McpServerConfig) -> bool {
        server.is_usable() && self.auto_enabled_servers.contains(&server.name)
    }

    pub fn can_use_tool(&self, server: &McpServerConfig, tool_name: &str) -> bool {
        if !server.is_usable() || !server.is_tool_allowed(tool_name) {
            return false;
        }
        self.auto_enabled_servers.contains(&server.name)
            || self.explicitly_enabled_servers.contains(&server.name)
    }
}

pub fn is_allowed_endpoint(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    if lower.starts_with("https://") {
        return true;
    }
    lower.starts_with("http://127.0.0.1") || lower.starts_with("http://localhost")
}

#[cfg(test)]
mod tests {
    use super::{
        McpServerConfig, McpSessionPolicy, McpTransport, McpTrustState, is_allowed_endpoint,
    };

    #[test]
    fn allows_https_and_localhost_only() {
        assert!(is_allowed_endpoint("https://docs.x.ai/api/mcp"));
        assert!(is_allowed_endpoint("http://localhost:8080/mcp"));
        assert!(!is_allowed_endpoint("http://example.com/mcp"));
    }

    #[test]
    fn server_is_not_usable_until_trusted() {
        let mut config = McpServerConfig::new(
            "xai_docs",
            McpTransport::StreamableHttp {
                url: "https://docs.x.ai/api/mcp".to_string(),
            },
        );
        assert!(!config.is_usable());
        config.trust_state = McpTrustState::Trusted;
        assert!(config.is_usable());
    }

    #[test]
    fn trusted_allowlisted_server_can_auto_activate() {
        let mut config = McpServerConfig::new(
            "xai_docs",
            McpTransport::StreamableHttp {
                url: "https://docs.x.ai/api/mcp".to_string(),
            },
        );
        config.trust_state = McpTrustState::Trusted;
        let mut policy = McpSessionPolicy::default();
        policy.allow_auto_activation("xai_docs");

        assert!(policy.can_auto_activate(&config));
    }
}
