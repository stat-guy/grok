use grok_xai_client::{
    CreateResponseRequest, InputMessage, ResponseInputItem, ResponseOutputItem, StreamEvent,
    ToolChoice, ToolDefinition, parse_responses_envelope,
};
use serde_json::json;

#[test]
fn continuation_request_serializes_function_call_output_with_tool_config() {
    let request = CreateResponseRequest {
        model: "grok-4.20-multi-agent-experimental-beta-0304".to_string(),
        input: vec![ResponseInputItem::function_call_output(
            "call_write_1",
            r#"{"ok":true,"path":"notes.txt","bytes":12}"#,
        )],
        previous_response_id: Some("resp_prev_123".to_string()),
        store: false,
        stream: false,
        include: vec![
            "web_search_call.action.sources".to_string(),
            "code_interpreter_call.outputs".to_string(),
        ],
        tools: vec![
            ToolDefinition::web_search(),
            ToolDefinition::x_search(),
            ToolDefinition::code_interpreter(),
            ToolDefinition::function(
                "file_write",
                "Write a file in the workspace",
                json!({
                    "type": "object",
                    "properties": {
                        "path": { "type": "string" },
                        "content": { "type": "string" }
                    },
                    "required": ["path", "content"],
                    "additionalProperties": false
                }),
            ),
            ToolDefinition::mcp("https://example.com/mcp")
                .label("docs")
                .description("Documentation MCP")
                .allow_tools(["search_docs", "open_page"])
                .authorization("Bearer test-token")
                .extra_headers(json!({"x-test-header": "1"}))
                .build(),
        ],
        tool_choice: Some(ToolChoice::required()),
        parallel_tool_calls: Some(true),
        agent_count: Some(8),
    };

    let value = serde_json::to_value(&request).expect("serialize request");
    assert_eq!(value["previous_response_id"], "resp_prev_123");
    assert_eq!(value["store"], false);
    assert_eq!(value["input"][0]["type"], "function_call_output");
    assert_eq!(value["input"][0]["call_id"], "call_write_1");
    assert_eq!(
        value["input"][0]["output"],
        r#"{"ok":true,"path":"notes.txt","bytes":12}"#
    );
    assert_eq!(value["tool_choice"], "required");
    assert_eq!(value["parallel_tool_calls"], true);
    assert_eq!(value["agent_count"], 8);
    assert_eq!(value["tools"][0]["type"], "web_search");
    assert_eq!(value["tools"][1]["type"], "x_search");
    assert_eq!(value["tools"][2]["type"], "code_interpreter");
    assert_eq!(value["tools"][3]["type"], "function");
    assert_eq!(value["tools"][3]["name"], "file_write");
    assert_eq!(value["tools"][4]["type"], "mcp");
    assert_eq!(value["tools"][4]["server_label"], "docs");
    assert_eq!(value["tools"][4]["allowed_tool_names"][0], "search_docs");
    assert_eq!(value["tools"][4]["authorization"], "Bearer test-token");
    assert_eq!(value["tools"][4]["extra_headers"]["x-test-header"], "1");
}

#[test]
fn parses_x_search_and_mcp_output_items_from_response_envelope() {
    let envelope = parse_responses_envelope(json!({
        "id": "resp_tools_123",
        "output": [
            {
                "id": "xs_1",
                "type": "x_search_call",
                "status": "completed",
                "action": {
                    "query": "latest grok cli news",
                    "sources": [{"url": "https://x.com"}]
                }
            },
            {
                "id": "mcp_1",
                "type": "mcp_call",
                "name": "search_docs",
                "server_label": "docs",
                "arguments": {"query": "previous_response_id"},
                "output": {"matches": 1},
                "status": "completed"
            },
            {
                "id": "msg_1",
                "type": "message",
                "role": "assistant",
                "status": "completed",
                "content": [
                    {"type": "output_text", "text": "previous_response_id"}
                ]
            }
        ]
    }));

    assert_eq!(envelope.id.as_deref(), Some("resp_tools_123"));
    assert_eq!(envelope.output_text, "previous_response_id");
    assert!(matches!(
        &envelope.output_items[0],
        ResponseOutputItem::XSearchCall(item)
            if item.status.as_deref() == Some("completed")
                && item.action.as_ref().and_then(|value| value["query"].as_str()) == Some("latest grok cli news")
    ));
    assert!(matches!(
        &envelope.output_items[1],
        ResponseOutputItem::McpCall(item)
            if item.name.as_deref() == Some("search_docs")
                && item.server_label.as_deref() == Some("docs")
                && item.arguments.as_ref().and_then(|value| value["query"].as_str()) == Some("previous_response_id")
                && item.output.as_ref().and_then(|value| value["matches"].as_i64()) == Some(1)
    ));
}

#[test]
fn parses_stream_frames_for_server_tool_calls_and_text_added() {
    let tool_event = StreamEvent::parse_sse_data(
        r#"{"type":"x_search_call","id":"xs_1","status":"completed","action":{"query":"latest grok cli news"}}"#,
    )
    .expect("parse x_search event")
    .expect("event present");
    assert!(matches!(
        tool_event.output_item,
        Some(ResponseOutputItem::XSearchCall(ref item))
            if item.id.as_deref() == Some("xs_1")
                && item.action.as_ref().and_then(|value| value["query"].as_str()) == Some("latest grok cli news")
    ));

    let text_event = StreamEvent::parse_sse_data(
        r#"{"type":"response.output_text.added","text":"hello","response":{"id":"resp_456"}}"#,
    )
    .expect("parse text event")
    .expect("event present");
    assert_eq!(text_event.response_id.as_deref(), Some("resp_456"));
    assert_eq!(text_event.text_delta.as_deref(), Some("hello"));
}

#[test]
fn input_message_constructors_preserve_roles() {
    let items = vec![
        ResponseInputItem::message(InputMessage::developer("rules")),
        ResponseInputItem::message(InputMessage::system("system")),
        ResponseInputItem::message(InputMessage::user("user")),
        ResponseInputItem::message(InputMessage::assistant("assistant")),
    ];

    let value = serde_json::to_value(items).expect("serialize messages");
    assert_eq!(value[0]["role"], "developer");
    assert_eq!(value[1]["role"], "system");
    assert_eq!(value[2]["role"], "user");
    assert_eq!(value[3]["role"], "assistant");
}
