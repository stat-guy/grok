use anyhow::{Context, Result};
use reqwest::blocking::{Client, Response, multipart};
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::time::Duration;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct InputMessage {
    pub role: String,
    pub content: String,
}

impl InputMessage {
    pub fn developer(content: impl Into<String>) -> Self {
        Self {
            role: "developer".to_string(),
            content: content.into(),
        }
    }

    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: "system".to_string(),
            content: content.into(),
        }
    }

    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: "user".to_string(),
            content: content.into(),
        }
    }

    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            role: "assistant".to_string(),
            content: content.into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum ResponseInputItem {
    Message(InputMessage),
    FunctionCallOutput(FunctionCallOutput),
    Raw(Value),
}

impl ResponseInputItem {
    pub fn message(message: InputMessage) -> Self {
        Self::Message(message)
    }

    pub fn function_call_output(call_id: impl Into<String>, output: impl Into<String>) -> Self {
        Self::FunctionCallOutput(FunctionCallOutput {
            item_type: "function_call_output".to_string(),
            call_id: call_id.into(),
            output: output.into(),
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FunctionCallOutput {
    #[serde(rename = "type")]
    pub item_type: String,
    pub call_id: String,
    pub output: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CreateResponseRequest {
    pub model: String,
    pub input: Vec<ResponseInputItem>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub previous_response_id: Option<String>,
    #[serde(default = "default_store")]
    pub store: bool,
    #[serde(default)]
    pub stream: bool,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub include: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub tools: Vec<ToolDefinition>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub tool_choice: Option<ToolChoice>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub parallel_tool_calls: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub agent_count: Option<u8>,
}

fn default_store() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UploadedFile {
    pub id: String,
    pub filename: String,
    pub bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToolDefinition {
    Function(FunctionToolDefinition),
    WebSearch(BuiltinToolDefinition),
    XSearch(BuiltinToolDefinition),
    CodeInterpreter(BuiltinToolDefinition),
    Mcp(McpToolDefinition),
}

impl ToolDefinition {
    pub fn function(
        name: impl Into<String>,
        description: impl Into<String>,
        parameters: Value,
    ) -> Self {
        Self::Function(FunctionToolDefinition {
            name: name.into(),
            description: description.into(),
            parameters,
        })
    }

    pub fn web_search() -> Self {
        Self::WebSearch(BuiltinToolDefinition {})
    }

    pub fn x_search() -> Self {
        Self::XSearch(BuiltinToolDefinition {})
    }

    pub fn code_interpreter() -> Self {
        Self::CodeInterpreter(BuiltinToolDefinition {})
    }

    pub fn mcp(server_url: impl Into<String>) -> McpToolBuilder {
        McpToolBuilder::new(server_url)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BuiltinToolDefinition {}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FunctionToolDefinition {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct McpToolDefinition {
    pub server_url: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub server_label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub server_description: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub allowed_tool_names: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub authorization: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub extra_headers: Option<Value>,
}

#[derive(Debug, Clone)]
pub struct McpToolBuilder {
    inner: McpToolDefinition,
}

impl McpToolBuilder {
    pub fn new(server_url: impl Into<String>) -> Self {
        Self {
            inner: McpToolDefinition {
                server_url: server_url.into(),
                server_label: None,
                server_description: None,
                allowed_tool_names: Vec::new(),
                authorization: None,
                extra_headers: None,
            },
        }
    }

    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.inner.server_label = Some(label.into());
        self
    }

    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.inner.server_description = Some(description.into());
        self
    }

    pub fn allow_tools(mut self, names: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.inner.allowed_tool_names = names.into_iter().map(Into::into).collect();
        self
    }

    pub fn authorization(mut self, token: impl Into<String>) -> Self {
        self.inner.authorization = Some(token.into());
        self
    }

    pub fn extra_headers(mut self, headers: Value) -> Self {
        self.inner.extra_headers = Some(headers);
        self
    }

    pub fn build(self) -> ToolDefinition {
        ToolDefinition::Mcp(self.inner)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum ToolChoice {
    Mode(String),
    Function(ToolChoiceFunction),
}

impl ToolChoice {
    pub fn auto() -> Self {
        Self::Mode("auto".to_string())
    }

    pub fn required() -> Self {
        Self::Mode("required".to_string())
    }

    pub fn none() -> Self {
        Self::Mode("none".to_string())
    }

    pub fn function(name: impl Into<String>) -> Self {
        Self::Function(ToolChoiceFunction {
            item_type: "function".to_string(),
            function: ToolChoiceFunctionName { name: name.into() },
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ToolChoiceFunction {
    #[serde(rename = "type")]
    pub item_type: String,
    pub function: ToolChoiceFunctionName,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ToolChoiceFunctionName {
    pub name: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ResponsesEnvelope {
    pub id: Option<String>,
    pub output_text: String,
    pub output_items: Vec<ResponseOutputItem>,
    pub raw: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ResponseOutputItem {
    Message(MessageItem),
    FunctionCall(FunctionCallItem),
    WebSearchCall(ServerToolCallItem),
    XSearchCall(ServerToolCallItem),
    CodeInterpreterCall(CodeInterpreterCallItem),
    McpCall(McpCallItem),
    Reasoning(ReasoningItem),
    Unknown(UnknownItem),
}

impl ResponseOutputItem {
    pub fn parse(raw: Value) -> Self {
        match raw.get("type").and_then(Value::as_str) {
            Some("message") => {
                let original = raw.clone();
                MessageItem::from_value(raw)
                    .map(Self::Message)
                    .unwrap_or_else(|| Self::unknown_from_raw(original))
            }
            Some("function_call") => {
                let original = raw.clone();
                FunctionCallItem::from_value(raw)
                    .map(Self::FunctionCall)
                    .unwrap_or_else(|| Self::unknown_from_raw(original))
            }
            Some("web_search_call") => {
                let original = raw.clone();
                ServerToolCallItem::from_value(raw, "web_search_call")
                    .map(Self::WebSearchCall)
                    .unwrap_or_else(|| Self::unknown_from_raw(original))
            }
            Some("x_search_call") => {
                let original = raw.clone();
                ServerToolCallItem::from_value(raw, "x_search_call")
                    .map(Self::XSearchCall)
                    .unwrap_or_else(|| Self::unknown_from_raw(original))
            }
            Some("code_interpreter_call") => {
                let original = raw.clone();
                CodeInterpreterCallItem::from_value(raw)
                    .map(Self::CodeInterpreterCall)
                    .unwrap_or_else(|| Self::unknown_from_raw(original))
            }
            Some("mcp_call") => {
                let original = raw.clone();
                McpCallItem::from_value(raw)
                    .map(Self::McpCall)
                    .unwrap_or_else(|| Self::unknown_from_raw(original))
            }
            Some("reasoning") => {
                let original = raw.clone();
                ReasoningItem::from_value(raw)
                    .map(Self::Reasoning)
                    .unwrap_or_else(|| Self::unknown_from_raw(original))
            }
            _ => Self::Unknown(UnknownItem { raw }),
        }
    }

    fn unknown_from_raw(raw: Value) -> Self {
        Self::Unknown(UnknownItem { raw })
    }

    pub fn raw(&self) -> &Value {
        match self {
            Self::Message(item) => &item.raw,
            Self::FunctionCall(item) => &item.raw,
            Self::WebSearchCall(item) => &item.raw,
            Self::XSearchCall(item) => &item.raw,
            Self::CodeInterpreterCall(item) => &item.raw,
            Self::McpCall(item) => &item.raw,
            Self::Reasoning(item) => &item.raw,
            Self::Unknown(item) => &item.raw,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct MessageItem {
    pub id: Option<String>,
    pub role: Option<String>,
    pub status: Option<String>,
    pub parts: Vec<MessageContentPart>,
    pub raw: Value,
}

impl MessageItem {
    fn from_value(raw: Value) -> Option<Self> {
        let parts = raw
            .get("content")
            .and_then(Value::as_array)
            .map(|parts| {
                parts
                    .iter()
                    .cloned()
                    .map(MessageContentPart::from_value)
                    .collect()
            })
            .unwrap_or_default();

        Some(Self {
            id: raw.get("id").and_then(Value::as_str).map(str::to_string),
            role: raw.get("role").and_then(Value::as_str).map(str::to_string),
            status: raw
                .get("status")
                .and_then(Value::as_str)
                .map(str::to_string),
            parts,
            raw,
        })
    }

    pub fn text(&self) -> String {
        self.parts
            .iter()
            .filter_map(|part| part.text())
            .collect::<String>()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum MessageContentPart {
    OutputText { text: String, raw: Value },
    Refusal { text: String, raw: Value },
    Unknown { raw: Value },
}

impl MessageContentPart {
    fn from_value(raw: Value) -> Self {
        match raw.get("type").and_then(Value::as_str) {
            Some("output_text") => Self::OutputText {
                text: raw
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                raw,
            },
            Some("refusal") => Self::Refusal {
                text: raw
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                raw,
            },
            _ => Self::Unknown { raw },
        }
    }

    pub fn text(&self) -> Option<&str> {
        match self {
            Self::OutputText { text, .. } | Self::Refusal { text, .. } => Some(text),
            Self::Unknown { .. } => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct FunctionCallItem {
    pub id: Option<String>,
    pub call_id: String,
    pub name: String,
    pub arguments: String,
    pub status: Option<String>,
    pub raw: Value,
}

impl FunctionCallItem {
    fn from_value(raw: Value) -> Option<Self> {
        Some(Self {
            id: raw.get("id").and_then(Value::as_str).map(str::to_string),
            call_id: raw.get("call_id")?.as_str()?.to_string(),
            name: raw.get("name")?.as_str()?.to_string(),
            arguments: raw.get("arguments")?.as_str()?.to_string(),
            status: raw
                .get("status")
                .and_then(Value::as_str)
                .map(str::to_string),
            raw,
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ServerToolCallItem {
    pub id: Option<String>,
    pub status: Option<String>,
    pub action: Option<Value>,
    pub raw: Value,
}

impl ServerToolCallItem {
    fn from_value(raw: Value, expected_type: &str) -> Option<Self> {
        if raw.get("type").and_then(Value::as_str) != Some(expected_type) {
            return None;
        }

        Some(Self {
            id: raw.get("id").and_then(Value::as_str).map(str::to_string),
            status: raw
                .get("status")
                .and_then(Value::as_str)
                .map(str::to_string),
            action: raw.get("action").cloned(),
            raw,
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CodeInterpreterCallItem {
    pub id: Option<String>,
    pub status: Option<String>,
    pub code: Option<String>,
    pub outputs: Vec<Value>,
    pub raw: Value,
}

impl CodeInterpreterCallItem {
    fn from_value(raw: Value) -> Option<Self> {
        Some(Self {
            id: raw.get("id").and_then(Value::as_str).map(str::to_string),
            status: raw
                .get("status")
                .and_then(Value::as_str)
                .map(str::to_string),
            code: raw.get("code").and_then(Value::as_str).map(str::to_string),
            outputs: raw
                .get("outputs")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default(),
            raw,
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct McpCallItem {
    pub id: Option<String>,
    pub status: Option<String>,
    pub name: Option<String>,
    pub server_label: Option<String>,
    pub arguments: Option<Value>,
    pub output: Option<Value>,
    pub raw: Value,
}

impl McpCallItem {
    fn from_value(raw: Value) -> Option<Self> {
        Some(Self {
            id: raw.get("id").and_then(Value::as_str).map(str::to_string),
            status: raw
                .get("status")
                .and_then(Value::as_str)
                .map(str::to_string),
            name: raw.get("name").and_then(Value::as_str).map(str::to_string),
            server_label: raw
                .get("server_label")
                .and_then(Value::as_str)
                .map(str::to_string),
            arguments: raw.get("arguments").cloned(),
            output: raw.get("output").cloned(),
            raw,
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ReasoningItem {
    pub id: Option<String>,
    pub status: Option<String>,
    pub encrypted_content: Option<String>,
    pub raw: Value,
}

impl ReasoningItem {
    fn from_value(raw: Value) -> Option<Self> {
        Some(Self {
            id: raw.get("id").and_then(Value::as_str).map(str::to_string),
            status: raw
                .get("status")
                .and_then(Value::as_str)
                .map(str::to_string),
            encrypted_content: raw
                .get("encrypted_content")
                .and_then(Value::as_str)
                .map(str::to_string),
            raw,
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct UnknownItem {
    pub raw: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StreamEvent {
    pub event_type: Option<String>,
    pub response_id: Option<String>,
    pub text_delta: Option<String>,
    pub output_item: Option<ResponseOutputItem>,
    pub raw: Value,
}

impl StreamEvent {
    pub fn parse_sse_data(data: &str) -> Result<Option<Self>> {
        let trimmed = data.trim();
        if trimmed.is_empty() || trimmed == "[DONE]" {
            return Ok(None);
        }

        let raw: Value = serde_json::from_str(trimmed)
            .with_context(|| format!("failed to parse xAI SSE payload: {trimmed}"))?;
        Ok(Some(Self::from_raw(raw)))
    }

    pub fn from_raw(raw: Value) -> Self {
        let output_item = extract_output_item_from_event(&raw);
        Self {
            event_type: raw.get("type").and_then(Value::as_str).map(str::to_string),
            response_id: extract_response_id(&raw),
            text_delta: extract_text_delta(&raw),
            output_item,
            raw,
        }
    }
}

#[derive(Debug, Clone)]
pub struct XaiClient {
    client: Client,
    base_url: String,
    api_key: String,
}

impl XaiClient {
    pub fn new(api_key: impl Into<String>, base_url: impl Into<String>) -> Result<Self> {
        let client = Client::builder()
            .timeout(Duration::from_secs(3600))
            .build()
            .context("failed to build reqwest client")?;

        Ok(Self {
            client,
            base_url: base_url.into().trim_end_matches('/').to_string(),
            api_key: api_key.into(),
        })
    }

    pub fn upload_file(&self, path: &Path, purpose: &str) -> Result<UploadedFile> {
        let filename = path
            .file_name()
            .and_then(|segment| segment.to_str())
            .context("attachment file name is missing")?
            .to_string();
        let bytes = std::fs::read(path)
            .with_context(|| format!("failed to read attachment {}", path.display()))?;

        let form = multipart::Form::new()
            .part(
                "file",
                multipart::Part::bytes(bytes).file_name(filename.clone()),
            )
            .text("purpose", purpose.to_string());

        let response = self
            .client
            .post(format!("{}/files", self.base_url))
            .header(AUTHORIZATION, self.auth_header())
            .multipart(form)
            .send()
            .with_context(|| format!("failed to upload attachment {}", path.display()))?
            .error_for_status()
            .with_context(|| format!("xAI file upload failed for {}", path.display()))?;

        let raw: Value = response
            .json()
            .context("failed to parse xAI file upload response")?;
        Ok(UploadedFile {
            id: raw
                .get("id")
                .and_then(Value::as_str)
                .context("xAI file upload response missing id")?
                .to_string(),
            filename: raw
                .get("filename")
                .and_then(Value::as_str)
                .unwrap_or(&filename)
                .to_string(),
            bytes: raw
                .get("bytes")
                .or_else(|| raw.get("size"))
                .and_then(Value::as_u64)
                .unwrap_or(0),
        })
    }

    pub fn create_response(&self, request: &CreateResponseRequest) -> Result<ResponsesEnvelope> {
        let response = self.send_create_request(request)?;

        self.parse_response(response)
    }

    pub fn retrieve_response(&self, response_id: &str) -> Result<ResponsesEnvelope> {
        let response = self
            .client
            .get(format!("{}/responses/{}", self.base_url, response_id))
            .header(AUTHORIZATION, self.auth_header())
            .send()
            .with_context(|| format!("failed to retrieve xAI response {response_id}"))?
            .error_for_status()
            .with_context(|| format!("xAI retrieve response failed for {response_id}"))?;

        self.parse_response(response)
    }

    pub fn stream_response<F>(
        &self,
        request: &CreateResponseRequest,
        mut on_event: F,
    ) -> Result<ResponsesEnvelope>
    where
        F: FnMut(&StreamEvent),
    {
        let mut payload = serde_json::to_value(request).context("failed to serialize request")?;
        payload["stream"] = Value::Bool(true);

        let response = self.send_stream_request(request, &payload)?;

        let reader = BufReader::new(response);
        let mut response_id = None;
        let mut text = String::new();
        let mut output_items = Vec::new();

        for line in reader.lines() {
            let line = line.context("failed to read xAI SSE line")?;
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with(':') || trimmed.starts_with("event:") {
                continue;
            }
            let Some(data) = trimmed.strip_prefix("data:") else {
                continue;
            };
            let Some(event) = StreamEvent::parse_sse_data(data)? else {
                break;
            };
            if let Some(id) = &event.response_id {
                response_id = Some(id.clone());
            }
            if let Some(delta) = &event.text_delta {
                text.push_str(delta);
            }
            if let Some(item) = &event.output_item {
                output_items.push(item.clone());
            }
            on_event(&event);
        }

        Ok(ResponsesEnvelope {
            id: response_id,
            output_text: text,
            output_items,
            raw: json!({}),
        })
    }

    fn parse_response(&self, response: Response) -> Result<ResponsesEnvelope> {
        let raw: Value = response
            .json()
            .context("failed to parse xAI response JSON")?;
        Ok(parse_responses_envelope(raw))
    }

    fn send_create_request(&self, request: &CreateResponseRequest) -> Result<Response> {
        let response = self
            .client
            .post(format!("{}/responses", self.base_url))
            .header(AUTHORIZATION, self.auth_header())
            .header(CONTENT_TYPE, "application/json")
            .json(request)
            .send()
            .context("failed to create xAI response")?;
        self.handle_create_retry(request, response, false)
    }

    fn send_stream_request(
        &self,
        request: &CreateResponseRequest,
        payload: &Value,
    ) -> Result<Response> {
        let response = self
            .client
            .post(format!("{}/responses", self.base_url))
            .header(AUTHORIZATION, self.auth_header())
            .header(CONTENT_TYPE, "application/json")
            .json(payload)
            .send()
            .context("failed to open xAI SSE stream")?;
        self.handle_create_retry(request, response, true)
    }

    fn handle_create_retry(
        &self,
        request: &CreateResponseRequest,
        response: Response,
        force_stream: bool,
    ) -> Result<Response> {
        if response.status().is_success() {
            return Ok(response);
        }

        if response.status().as_u16() == 404
            && request.previous_response_id.is_some()
            && !request.store
        {
            let mut fallback = request.clone();
            fallback.previous_response_id = None;
            let mut payload =
                serde_json::to_value(&fallback).context("failed to serialize fallback request")?;
            if force_stream {
                payload["stream"] = Value::Bool(true);
            }
            return self
                .client
                .post(format!("{}/responses", self.base_url))
                .header(AUTHORIZATION, self.auth_header())
                .header(CONTENT_TYPE, "application/json")
                .json(&payload)
                .send()
                .context("failed to retry xAI response without previous_response_id")?
                .error_for_status()
                .context("xAI retry without previous_response_id returned an error status");
        }

        response
            .error_for_status()
            .context("xAI create response returned an error status")
    }

    fn auth_header(&self) -> String {
        format!("Bearer {}", self.api_key)
    }
}

pub fn parse_responses_envelope(raw: Value) -> ResponsesEnvelope {
    let output_items = raw
        .get("output")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .map(ResponseOutputItem::parse)
        .collect::<Vec<_>>();

    let output_text = output_items
        .iter()
        .filter_map(|item| match item {
            ResponseOutputItem::Message(message) => Some(message.text()),
            _ => None,
        })
        .collect::<String>();

    ResponsesEnvelope {
        id: extract_response_id(&raw),
        output_text,
        output_items,
        raw,
    }
}

fn extract_response_id(raw: &Value) -> Option<String> {
    if let Some(id) = raw.get("id").and_then(Value::as_str) {
        return Some(id.to_string());
    }
    raw.get("response")
        .and_then(|value| value.get("id"))
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn extract_text_delta(raw: &Value) -> Option<String> {
    if let Some(text) = raw
        .pointer("/choices/0/delta/content")
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
    {
        return Some(text.to_string());
    }

    if let Some(event_type) = raw.get("type").and_then(Value::as_str) {
        if event_type == "response.output_text.delta" {
            return raw.get("delta").and_then(Value::as_str).map(str::to_string);
        }
        if event_type == "response.output_text.added" {
            return raw.get("text").and_then(Value::as_str).map(str::to_string);
        }
    }

    None
}

fn extract_output_item_from_event(raw: &Value) -> Option<ResponseOutputItem> {
    match raw.get("type").and_then(Value::as_str) {
        Some("response.output_item.added") => {
            raw.get("item").cloned().map(ResponseOutputItem::parse)
        }
        Some("response.output_item.done") => {
            raw.get("item").cloned().map(ResponseOutputItem::parse)
        }
        Some(event_type) if event_type.ends_with("_call") => {
            Some(ResponseOutputItem::parse(raw.clone()))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serializes_mixed_tool_request() {
        let request = CreateResponseRequest {
            model: "grok-4-fast-reasoning".to_string(),
            input: vec![ResponseInputItem::message(InputMessage::user(
                "search and save",
            ))],
            previous_response_id: Some("resp_123".to_string()),
            store: true,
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
                    "save_to_db",
                    "Save a record",
                    json!({
                        "type": "object",
                        "properties": {
                            "id": { "type": "string" }
                        },
                        "required": ["id"]
                    }),
                ),
                ToolDefinition::mcp("https://mcp.deepwiki.com/mcp")
                    .label("deepwiki")
                    .allow_tools(["read_wiki"])
                    .build(),
            ],
            tool_choice: Some(ToolChoice::auto()),
            parallel_tool_calls: Some(true),
            agent_count: Some(4),
        };

        let value = serde_json::to_value(&request).unwrap();
        assert_eq!(value["tools"].as_array().unwrap().len(), 5);
        assert_eq!(value["tools"][0]["type"], "web_search");
        assert_eq!(value["tools"][3]["type"], "function");
        assert_eq!(value["tools"][4]["type"], "mcp");
        assert_eq!(value["tool_choice"], "auto");
        assert_eq!(value["parallel_tool_calls"], true);
        assert_eq!(value["agent_count"], 4);
    }

    #[test]
    fn serializes_function_tool_choice() {
        let value = serde_json::to_value(ToolChoice::function("save_to_db")).unwrap();
        assert_eq!(value["type"], "function");
        assert_eq!(value["function"]["name"], "save_to_db");
    }

    #[test]
    fn parses_mixed_output_items() {
        let envelope = parse_responses_envelope(json!({
            "id": "resp_123",
            "output": [
                {
                    "id": "ws_1",
                    "type": "web_search_call",
                    "status": "completed",
                    "action": {"sources": [{"url": "https://x.ai"}]}
                },
                {
                    "id": "fc_1",
                    "type": "function_call",
                    "call_id": "call_1",
                    "name": "save_to_db",
                    "arguments": "{\"id\":\"42\"}",
                    "status": "completed"
                },
                {
                    "id": "mcp_1",
                    "type": "mcp_call",
                    "name": "deepwiki_read",
                    "server_label": "deepwiki",
                    "arguments": {"repo": "xai-org/xai-sdk-python"},
                    "output": {"summary": "ok"},
                    "status": "completed"
                },
                {
                    "id": "msg_1",
                    "type": "message",
                    "role": "assistant",
                    "status": "completed",
                    "content": [
                        {"type": "output_text", "text": "done"}
                    ]
                }
            ]
        }));

        assert_eq!(envelope.id.as_deref(), Some("resp_123"));
        assert_eq!(envelope.output_text, "done");
        assert!(matches!(
            &envelope.output_items[0],
            ResponseOutputItem::WebSearchCall(item)
                if item.status.as_deref() == Some("completed")
        ));
        assert!(matches!(
            &envelope.output_items[1],
            ResponseOutputItem::FunctionCall(item)
                if item.call_id == "call_1" && item.name == "save_to_db"
        ));
        assert!(matches!(
            &envelope.output_items[2],
            ResponseOutputItem::McpCall(item)
                if item.server_label.as_deref() == Some("deepwiki")
        ));
        assert!(matches!(
            &envelope.output_items[3],
            ResponseOutputItem::Message(item) if item.text() == "done"
        ));
    }

    #[test]
    fn parses_code_interpreter_and_reasoning_items() {
        let envelope = parse_responses_envelope(json!({
            "output": [
                {
                    "id": "ci_1",
                    "type": "code_interpreter_call",
                    "status": "completed",
                    "code": "print(2 + 2)",
                    "outputs": [{"type": "logs", "text": "4"}]
                },
                {
                    "id": "rs_1",
                    "type": "reasoning",
                    "status": "completed",
                    "encrypted_content": "cipher"
                }
            ]
        }));

        assert!(matches!(
            &envelope.output_items[0],
            ResponseOutputItem::CodeInterpreterCall(item)
                if item.code.as_deref() == Some("print(2 + 2)") && item.outputs.len() == 1
        ));
        assert!(matches!(
            &envelope.output_items[1],
            ResponseOutputItem::Reasoning(item)
                if item.encrypted_content.as_deref() == Some("cipher")
        ));
    }

    #[test]
    fn parses_stream_events_for_text_and_function_calls() {
        let text_event = StreamEvent::parse_sse_data(
            r#"{"type":"response.output_text.delta","delta":"hel","response":{"id":"resp_123"}}"#,
        )
        .unwrap()
        .unwrap();
        assert_eq!(text_event.response_id.as_deref(), Some("resp_123"));
        assert_eq!(text_event.text_delta.as_deref(), Some("hel"));
        assert!(text_event.output_item.is_none());

        let tool_event = StreamEvent::parse_sse_data(
            r#"{"type":"response.output_item.done","item":{"type":"function_call","call_id":"call_1","name":"save_to_db","arguments":"{\"id\":\"42\"}"}}"#,
        )
        .unwrap()
        .unwrap();
        assert!(matches!(
            tool_event.output_item,
            Some(ResponseOutputItem::FunctionCall(FunctionCallItem { ref call_id, ref name, .. }))
                if call_id == "call_1" && name == "save_to_db"
        ));
    }

    #[test]
    fn done_frame_is_ignored() {
        assert!(StreamEvent::parse_sse_data("[DONE]").unwrap().is_none());
    }

    #[test]
    fn function_call_output_input_serializes_correctly() {
        let item = ResponseInputItem::function_call_output("call_1", "{\"ok\":true}");
        let value = serde_json::to_value(item).unwrap();
        assert_eq!(value["type"], "function_call_output");
        assert_eq!(value["call_id"], "call_1");
        assert_eq!(value["output"], "{\"ok\":true}");
    }
}
