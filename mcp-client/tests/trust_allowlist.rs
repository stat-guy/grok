use grok_mcp_client::{McpServerConfig, McpSessionPolicy, McpTransport, McpTrustState};

#[test]
fn untrusted_mcp_server_is_not_auto_activated() {
    let config = McpServerConfig::new(
        "xai_docs",
        McpTransport::StreamableHttp {
            url: "https://docs.x.ai/api/mcp".to_string(),
        },
    );
    let mut policy = McpSessionPolicy::default();
    policy.allow_auto_activation("xai_docs");

    assert!(!policy.can_auto_activate(&config));
}

#[test]
fn non_allowlisted_mcp_server_requires_explicit_user_enablement() {
    let mut config = McpServerConfig::new(
        "xai_docs",
        McpTransport::StreamableHttp {
            url: "https://docs.x.ai/api/mcp".to_string(),
        },
    );
    config.trust_state = McpTrustState::Trusted;
    config.allowed_tool_names.insert("search_docs".to_string());

    let mut policy = McpSessionPolicy::default();
    assert!(!policy.can_use_tool(&config, "search_docs"));

    policy.enable_server_for_session("xai_docs");
    assert!(policy.can_use_tool(&config, "search_docs"));
    assert!(!policy.can_use_tool(&config, "delete_server"));
}
