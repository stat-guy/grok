use anyhow::{Context, Result};
use grok_config::{Config, GrokConfig, TrustLevel};
use grok_core::{
    ActivatedSkill, AgentRuntime, DefaultTrustPolicy, ExecutionOverrides, PromptInput,
    SessionCommand, SkillCatalogEntry, ToolSurface, TurnRequest,
};
use grok_mcp_client::is_allowed_endpoint;
use grok_modes::CollaborationMode;
use grok_sandbox_macos::{ApprovalPolicy, SandboxMode, SandboxPolicy};
use grok_skills::{SkillCatalog, SkillRef};
use grok_state::{
    ConversationMessage, FileAttachment, MessageRole, SessionMetadata, SessionStore, StoredSession,
};
use grok_tools::{
    ToolCallRequest, ToolDispatcher, ToolExecutionContext, default_builtin_mcp_policy,
    default_tool_specs, tool_json_schema,
};
use grok_xai_client::{
    CreateResponseRequest, FunctionCallItem, InputMessage, ResponseInputItem, ResponseOutputItem,
    ToolChoice, ToolDefinition, UploadedFile, XaiClient,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExecInput {
    Prompt(String),
    Control(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionRoute {
    New,
    Resume { session_id: Option<Uuid> },
    Fork { session_id: Option<Uuid> },
}

impl SessionRoute {
    pub fn detail(&self) -> String {
        match self {
            Self::New => "new session".to_string(),
            Self::Resume {
                session_id: Some(session_id),
            } => format!("resume session {session_id}"),
            Self::Resume { session_id: None } => "resume recent session".to_string(),
            Self::Fork {
                session_id: Some(session_id),
            } => format!("fork session {session_id}"),
            Self::Fork { session_id: None } => "fork recent session".to_string(),
        }
    }
}

pub struct ExecRequest {
    pub route: SessionRoute,
    pub input: ExecInput,
    pub cwd: PathBuf,
    pub auto: bool,
    pub activated_skill: Option<String>,
    pub attachments: Vec<FileAttachment>,
    pub on_tool_event: Option<Box<dyn Fn(ToolEvent) + Send>>,
}

impl std::fmt::Debug for ExecRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExecRequest")
            .field("route", &self.route)
            .field("input", &self.input)
            .field("cwd", &self.cwd)
            .field("auto", &self.auto)
            .field("activated_skill", &self.activated_skill)
            .field("attachments", &self.attachments)
            .finish_non_exhaustive()
    }
}

impl Clone for ExecRequest {
    fn clone(&self) -> Self {
        Self {
            route: self.route.clone(),
            input: self.input.clone(),
            cwd: self.cwd.clone(),
            auto: self.auto,
            activated_skill: self.activated_skill.clone(),
            attachments: self.attachments.clone(),
            on_tool_event: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ExecSession {
    pub session: StoredSession,
    pub status_header: Vec<String>,
    pub note: Option<String>,
    pub streamed_output: bool,
    /// True when the model emitted a `<proposed_plan>` block while in plan mode.
    /// The caller should show an approval prompt before continuing.
    pub plan_ready: bool,
}

#[derive(Debug, Clone)]
pub enum ToolEvent {
    Started {
        name: String,
        args_preview: String,
    },
    Finished {
        name: String,
        elapsed_secs: f64,
        success: bool,
        exit_code: Option<i32>,
        auto_normalized_arguments: Vec<String>,
    },
    /// Emitted after each tool-turn iteration so the TUI can show the remaining budget.
    TurnBudget {
        turns_used: usize,
        max_turns: usize,
    },
}

impl ExecSession {
    pub fn render_for_stdout(&self) -> String {
        let mut lines = self.status_header.clone();
        if let Some(note) = &self.note {
            lines.push(note.clone());
        }
        lines.join("\n")
    }
}

#[derive(Debug, Clone, PartialEq)]
struct PromptTurnOutcome {
    output_text: String,
}

pub fn open_session(
    config: &Config,
    route: &SessionRoute,
    cwd: &Path,
    auto: bool,
) -> Result<StoredSession> {
    let store = SessionStore::default();
    materialize_session(&store, config, route, cwd, auto)
}

pub fn run_exec<F>(
    config: &mut Config,
    request: ExecRequest,
    skill_catalog: &SkillCatalog,
    mut on_stream: F,
) -> Result<ExecSession>
where
    F: FnMut(&str),
{
    let store = SessionStore::default();
    let runtime = AgentRuntime::default();
    let mut session =
        materialize_session(&store, config, &request.route, &request.cwd, request.auto)?;
    session.metadata.auto_mode = request.auto;
    let route_detail = request.route.detail();

    let mut note = None;
    let mut streamed_output = false;
    let mut collected_output = String::new();

    if let Some(skill_name) = &request.activated_skill {
        apply_runtime_request(
            &runtime,
            &mut session,
            skill_catalog,
            runtime_request_for_command(
                SessionCommand::ActivateSkill {
                    skill_name: skill_name.clone(),
                },
                request.auto,
            ),
        )?;
        note = Some(format!("Activated skill ${skill_name}."));
    }

    match &request.input {
        ExecInput::Control(command) => {
            if let Some(model) = command
                .strip_prefix("/model ")
                .map(str::trim)
                .filter(|value| !value.is_empty())
            {
                apply_runtime_request(
                    &runtime,
                    &mut session,
                    skill_catalog,
                    runtime_request_for_command(
                        SessionCommand::SetModel {
                            slug: model.to_string(),
                        },
                        request.auto,
                    ),
                )?;
                config.model = model.to_string();
                config.save()?;
                note = Some(format!("Default model updated to {model}."));
            } else if command == "/plan" {
                apply_runtime_request(
                    &runtime,
                    &mut session,
                    skill_catalog,
                    runtime_request_for_command(SessionCommand::EnterPlanMode, request.auto),
                )?;
                note = Some("Plan mode enabled.".to_string());
            } else if command == "/chat" {
                apply_runtime_request(
                    &runtime,
                    &mut session,
                    skill_catalog,
                    runtime_request_for_command(SessionCommand::ExitPlanMode, request.auto),
                )?;
                note = Some("Chat mode enabled.".to_string());
            } else if command == "/mcp" {
                note = Some(render_mcp_status(config));
            } else if command == "/agents" {
                note = Some(render_agents_status(&session.metadata));
            } else {
                note = Some(format!("Unhandled control command: {command}"));
            }
        }
        ExecInput::Prompt(prompt) => {
            streamed_output = execute_prompt_request(
                config,
                &store,
                &runtime,
                &mut session,
                skill_catalog,
                prompt.trim(),
                &request.attachments,
                request.auto,
                &request.on_tool_event,
                |delta| {
                    collected_output.push_str(delta);
                    on_stream(delta);
                },
            )?;
        }
    }

    store.save_session(&session)?;

    let plan_ready = session.metadata.mode == CollaborationMode::Plan
        && collected_output.contains("<proposed_plan>");

    Ok(ExecSession {
        status_header: render_status_header(config, &session.metadata, request.auto, &route_detail),
        session,
        note,
        streamed_output,
        plan_ready,
    })
}

fn execute_prompt_request<F>(
    config: &Config,
    store: &SessionStore,
    runtime: &AgentRuntime,
    session: &mut StoredSession,
    skill_catalog: &SkillCatalog,
    prompt: &str,
    attachments: &[FileAttachment],
    auto: bool,
    on_tool_event: &Option<Box<dyn Fn(ToolEvent) + Send>>,
    mut on_stream: F,
) -> Result<bool>
where
    F: FnMut(&str),
{
    if prompt.is_empty() && attachments.is_empty() {
        return Ok(false);
    }

    let text_request = TurnRequest {
        mode: to_core_mode(session.metadata.mode),
        input: PromptInput::Text(prompt.to_string()),
        overrides: ExecutionOverrides {
            auto_mode: auto,
            ..ExecutionOverrides::default()
        },
    };
    apply_runtime_request(runtime, session, skill_catalog, text_request)?;

    if session.messages.is_empty() {
        session.metadata.title = if prompt.is_empty() {
            attachments
                .first()
                .map(|attachment| trim_for_title(&attachment.mention))
                .unwrap_or_else(|| "New session".to_string())
        } else {
            trim_for_title(prompt)
        };
    }

    config.validate_api_key()?;
    let client = XaiClient::new(config.xai.api_key.clone(), config.xai.base_url.clone())?;
    let uploaded_attachments = upload_attachments(&client, attachments.to_vec())?;
    store.append_message_with_attachments(
        session,
        MessageRole::User,
        prompt,
        uploaded_attachments,
    )?;
    let developer_prompt = build_developer_prompt(config, session, skill_catalog)?;
    let outcome = execute_prompt_turn(
        config,
        store,
        &client,
        session,
        skill_catalog,
        &developer_prompt,
        prompt,
        on_tool_event,
    )?;

    if outcome.output_text.is_empty() {
        return Ok(false);
    }

    on_stream(&outcome.output_text);
    store.append_message(session, MessageRole::Assistant, outcome.output_text)?;
    Ok(true)
}

#[derive(Debug, Deserialize)]
struct SpawnAgentArgs {
    prompt: String,
    #[serde(default)]
    nickname: Option<String>,
    #[serde(default)]
    role: Option<String>,
}

fn execute_prompt_turn(
    config: &Config,
    store: &SessionStore,
    client: &XaiClient,
    session: &mut StoredSession,
    skill_catalog: &SkillCatalog,
    developer_prompt: &str,
    prompt: &str,
    on_tool_event: &Option<Box<dyn Fn(ToolEvent) + Send>>,
) -> Result<PromptTurnOutcome> {
    let dispatcher = ToolDispatcher::default();
    let tools = build_tool_definitions(config, session, &dispatcher);
    let include = default_include_fields();
    let mut next_input = build_request_messages(session, developer_prompt);
    let mut previous_response_id = session.metadata.previous_response_id.clone();
    let agent_count = recommended_agent_count(&session.metadata.model, prompt);
    let max_turns = config.agents.max_tool_turns;

    for turn_index in 0..max_turns {
        let response = client.create_response(&CreateResponseRequest {
            model: session.metadata.model.clone(),
            input: next_input,
            previous_response_id: previous_response_id.clone(),
            store: true,
            stream: false,
            include: include.clone(),
            tools: tools.clone(),
            tool_choice: Some(ToolChoice::auto()),
            parallel_tool_calls: Some(true),
            agent_count,
        })?;

        if let Some(response_id) = response.id.clone() {
            previous_response_id = Some(response_id.clone());
            store.set_previous_response_id(session, Some(response_id));
        }

        record_response_items(store, session, &response.output_items)?;

        let function_calls = response
            .output_items
            .iter()
            .filter_map(|item| match item {
                ResponseOutputItem::FunctionCall(call) => Some(call.clone()),
                _ => None,
            })
            .collect::<Vec<_>>();

        if function_calls.is_empty() {
            return Ok(PromptTurnOutcome {
                output_text: response.output_text,
            });
        }

        if previous_response_id.is_none() {
            anyhow::bail!("tool loop requires a response id for continuation");
        }

        next_input = execute_function_calls(
            config,
            store,
            session,
            &dispatcher,
            skill_catalog,
            function_calls,
            on_tool_event,
        )?;

        // Emit turn-budget event so the TUI can show remaining turns.
        if let Some(cb) = on_tool_event {
            cb(ToolEvent::TurnBudget {
                turns_used: turn_index + 1,
                max_turns,
            });
        }

        if turn_index + 1 >= max_turns {
            anyhow::bail!(
                "tool loop exceeded maximum continuation depth ({})",
                max_turns
            );
        }
    }

    anyhow::bail!(
        "tool loop exceeded maximum continuation depth ({})",
        max_turns
    )
}

fn execute_function_calls(
    config: &Config,
    store: &SessionStore,
    session: &mut StoredSession,
    dispatcher: &ToolDispatcher,
    skill_catalog: &SkillCatalog,
    function_calls: Vec<FunctionCallItem>,
    on_tool_event: &Option<Box<dyn Fn(ToolEvent) + Send>>,
) -> Result<Vec<ResponseInputItem>> {
    let sandbox_policy = sandbox_policy_for_session(&session.metadata);
    let mut outputs = Vec::new();

    for call in function_calls {
        let auto_normalized_arguments =
            detect_auto_normalized_arguments(&call.name, &call.arguments);
        let args_preview = truncate_args_preview(&call.arguments, 32);
        if let Some(cb) = on_tool_event {
            cb(ToolEvent::Started {
                name: call.name.clone(),
                args_preview,
            });
        }
        let t0 = std::time::Instant::now();

        let mut requested_event = json!({
            "event": "tool_call_requested",
            "tool_name": call.name,
            "call_id": call.call_id,
            "arguments": serde_json::from_str::<Value>(&call.arguments)
                .unwrap_or_else(|_| json!({"raw": call.arguments})),
        });
        if !auto_normalized_arguments.is_empty() {
            requested_event["auto_normalized_arguments"] = json!(auto_normalized_arguments.clone());
        }
        store.append_event(session, &requested_event)?;

        if !auto_normalized_arguments.is_empty() {
            store.append_event(
                session,
                &json!({
                    "event": "tool_call_auto_normalization_notice",
                    "tool_name": call.name,
                    "call_id": call.call_id,
                    "fields": auto_normalized_arguments.clone(),
                    "message": "Detected wrapped string arguments; local tool handling will normalize them before execution where supported.",
                }),
            )?;
        }

        let wire_output = if call.name == "spawn_agent" {
            match execute_spawn_agent(config, store, session, skill_catalog, &call) {
                Ok(success) => {
                    store.append_event(
                        session,
                        &json!({
                            "event": "tool_call_completed",
                            "tool_name": call.name,
                            "call_id": call.call_id,
                            "result": success,
                        }),
                    )?;
                    serde_json::to_string(&success)?
                }
                Err(error) => {
                    let failure = json!({
                        "tool": call.name,
                        "ok": false,
                        "error": "spawn_agent_failed",
                        "message": error.to_string(),
                    });
                    store.append_event(
                        session,
                        &json!({
                            "event": "tool_call_failed",
                            "tool_name": call.name,
                            "call_id": call.call_id,
                            "result": failure,
                        }),
                    )?;
                    serde_json::to_string(&failure)?
                }
            }
        } else {
            let result = dispatcher.dispatch(
                &ToolCallRequest {
                    tool_name: call.name.clone(),
                    arguments_json: call.arguments.clone(),
                },
                &ToolExecutionContext {
                    workspace_root: session.metadata.cwd.clone(),
                    session_cwd: session.metadata.cwd.clone(),
                    policy: sandbox_policy,
                    mode: session.metadata.mode,
                },
            );

            match result {
                Ok(success) => {
                    let wire_output = success.to_function_output();
                    store.append_event(
                        session,
                        &json!({
                            "event": "tool_call_completed",
                            "tool_name": call.name,
                            "call_id": call.call_id,
                            "result": success.payload,
                        }),
                    )?;
                    wire_output
                }
                Err(error) => {
                    let failure = json!({
                        "tool": call.name,
                        "ok": false,
                        "error": error.code(),
                        "message": error.to_string(),
                    });
                    store.append_event(
                        session,
                        &json!({
                            "event": "tool_call_failed",
                            "tool_name": call.name,
                            "call_id": call.call_id,
                            "result": failure,
                        }),
                    )?;
                    serde_json::to_string(&failure)?
                }
            }
        };

        let elapsed = t0.elapsed().as_secs_f64();
        let (success, exit_code) = extract_outcome(&call.name, &wire_output);
        if let Some(cb) = on_tool_event {
            cb(ToolEvent::Finished {
                name: call.name.clone(),
                elapsed_secs: elapsed,
                success,
                exit_code,
                auto_normalized_arguments: auto_normalized_arguments.clone(),
            });
        }

        outputs.push(ResponseInputItem::function_call_output(
            call.call_id,
            wire_output,
        ));
    }

    Ok(outputs)
}

fn execute_spawn_agent(
    config: &Config,
    store: &SessionStore,
    session: &mut StoredSession,
    skill_catalog: &SkillCatalog,
    call: &FunctionCallItem,
) -> Result<Value> {
    let args: SpawnAgentArgs = serde_json::from_str(&call.arguments)
        .with_context(|| format!("invalid spawn_agent arguments for {}", call.call_id))?;

    if args.prompt.trim().is_empty() {
        anyhow::bail!("spawn_agent prompt must not be empty");
    }
    if session.metadata.lineage_depth as usize >= config.agents.max_depth {
        anyhow::bail!(
            "spawn_agent depth limit reached at {} (max {})",
            session.metadata.lineage_depth,
            config.agents.max_depth
        );
    }

    let mut child = store.fork_session_with_worktree(session)?;
    apply_session_policy(&mut child.metadata, config, session.metadata.auto_mode);
    store.annotate_agent(&mut child, args.nickname.clone(), args.role.clone());
    store.save_session(&child)?;
    store.record_event(
        session,
        "subagent_spawned",
        json!({
            "child_session_id": child.metadata.session_id,
            "nickname": args.nickname,
            "role": args.role,
            "worktree_dir": child.metadata.worktree_dir,
        }),
    )?;

    let runtime = AgentRuntime::default();
    let streamed_output = execute_prompt_request(
        config,
        store,
        &runtime,
        &mut child,
        skill_catalog,
        args.prompt.trim(),
        &[],
        session.metadata.auto_mode,
        &None,
        |_| {},
    )?;
    store.save_session(&child)?;

    let assistant_output = child
        .messages
        .iter()
        .rev()
        .find(|message| message.role == MessageRole::Assistant)
        .map(|message| message.content.clone())
        .unwrap_or_default();

    let result = json!({
        "ok": true,
        "session_id": child.metadata.session_id,
        "parent_session_id": session.metadata.session_id,
        "cwd": child.metadata.cwd,
        "worktree_dir": child.metadata.worktree_dir,
        "lineage_depth": child.metadata.lineage_depth,
        "nickname": child.metadata.agent_nickname,
        "role": child.metadata.agent_role,
        "streamed_output": streamed_output,
        "assistant_output": assistant_output,
    });

    store.record_event(
        session,
        "subagent_completed",
        json!({
            "child_session_id": child.metadata.session_id,
            "lineage_depth": child.metadata.lineage_depth,
        }),
    )?;

    Ok(result)
}

fn record_response_items(
    store: &SessionStore,
    session: &mut StoredSession,
    items: &[ResponseOutputItem],
) -> Result<()> {
    for item in items {
        let event_name = match item {
            ResponseOutputItem::Message(_) => "response_message",
            ResponseOutputItem::FunctionCall(_) => "response_function_call",
            ResponseOutputItem::WebSearchCall(_) => "response_web_search_call",
            ResponseOutputItem::XSearchCall(_) => "response_x_search_call",
            ResponseOutputItem::CodeInterpreterCall(_) => "response_code_interpreter_call",
            ResponseOutputItem::McpCall(_) => "response_mcp_call",
            ResponseOutputItem::Reasoning(_) => "response_reasoning",
            ResponseOutputItem::Unknown(_) => "response_unknown_item",
        };
        store.append_event(
            session,
            &json!({
                "event": event_name,
                "item": item.raw(),
            }),
        )?;
    }
    Ok(())
}

fn build_tool_definitions(
    config: &Config,
    session: &StoredSession,
    _dispatcher: &ToolDispatcher,
) -> Vec<ToolDefinition> {
    let mut tools = if supports_client_side_tools(&session.metadata.model) {
        default_tool_specs()
            .into_iter()
            .filter_map(|spec| {
                tool_json_schema(&spec.name).map(|parameters| {
                    ToolDefinition::function(spec.name, spec.description, parameters)
                })
            })
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };

    tools.push(ToolDefinition::web_search());
    tools.push(ToolDefinition::x_search());
    tools.push(ToolDefinition::code_interpreter());

    if config.features.mcp {
        let (servers, policy) = default_builtin_mcp_policy(
            session.metadata.trust_state == TrustLevel::Trusted,
            config
                .mcp_servers
                .iter()
                .filter(|(_, server)| is_allowed_endpoint(&server.url))
                .map(|(name, server)| (name.clone(), server.url.clone())),
        );
        for server in servers
            .into_iter()
            .filter(|server| policy.can_auto_activate(server))
        {
            match server.transport {
                grok_mcp_client::McpTransport::StreamableHttp { url } => {
                    let builder = ToolDefinition::mcp(url).label(server.name.clone());
                    if server.allowed_tool_names.is_empty() {
                        tools.push(builder.build());
                    } else {
                        tools.push(
                            builder
                                .allow_tools(server.allowed_tool_names.iter().cloned())
                                .build(),
                        );
                    }
                }
            }
        }
    }

    tools
}

fn default_include_fields() -> Vec<String> {
    vec![
        "web_search_call.action.sources".to_string(),
        "code_interpreter_call.outputs".to_string(),
        "file_search_call.results".to_string(),
    ]
}

fn recommended_agent_count(model: &str, prompt: &str) -> Option<u8> {
    if !is_multi_agent_model(model) {
        return None;
    }

    let lower = prompt.to_ascii_lowercase();
    let deep_research = [
        "deep research",
        "comprehensive",
        "multi-faceted",
        "compare",
        "analysis",
    ]
    .iter()
    .any(|needle| lower.contains(needle));
    Some(if deep_research { 16 } else { 4 })
}

fn is_multi_agent_model(model: &str) -> bool {
    model.contains("multi-agent")
}

fn supports_client_side_tools(model: &str) -> bool {
    !is_multi_agent_model(model)
}

pub fn render_status_header(
    _config: &Config,
    session: &SessionMetadata,
    auto: bool,
    route_detail: &str,
) -> Vec<String> {
    let mode_label = match session.mode {
        CollaborationMode::Default => "CHAT",
        CollaborationMode::Plan => "PLAN MODE",
    };
    let safety = if auto {
        format!(
            "approval={} sandbox={} (--auto)",
            session.approval_policy, session.sandbox_mode
        )
    } else {
        format!(
            "approval={} sandbox={}",
            session.approval_policy, session.sandbox_mode
        )
    };
    let skills = if session.activated_skills.is_empty() {
        "none".to_string()
    } else {
        session.activated_skills.join(", ")
    };

    vec![
        format!("Session: {}", session.session_id),
        format!("Route: {route_detail}"),
        format!("Mode: {mode_label}"),
        format!("Safety: {safety}"),
        format!("Model: {}", session.model),
        format!("Skills: {skills}"),
    ]
}

fn materialize_session(
    store: &SessionStore,
    config: &Config,
    route: &SessionRoute,
    cwd: &Path,
    auto: bool,
) -> Result<StoredSession> {
    match route {
        SessionRoute::New => {
            let trust_level = config.trust_level_for(cwd)?;
            ensure_auto_allowed(auto, trust_level)?;
            let mut session = store.create_session(
                cwd.to_path_buf(),
                "New session",
                config.model.clone(),
                CollaborationMode::Default,
                trust_level,
            );
            apply_session_policy(&mut session.metadata, config, auto);
            Ok(session)
        }
        SessionRoute::Resume { session_id } => {
            let mut session = match session_id {
                Some(session_id) => store.load_session(*session_id)?,
                None => store
                    .load_most_recent_session()?
                    .context("no previous sessions found to resume")?,
            };
            ensure_auto_allowed(auto, session.metadata.trust_state)?;
            if auto {
                apply_session_policy(&mut session.metadata, config, auto);
            }
            Ok(session)
        }
        SessionRoute::Fork { session_id } => {
            let source = match session_id {
                Some(session_id) => store.load_session(*session_id)?,
                None => store
                    .load_most_recent_session()?
                    .context("no previous sessions found to fork")?,
            };
            ensure_auto_allowed(auto, source.metadata.trust_state)?;
            let mut fork = store.fork_session_with_worktree(&source)?;
            apply_session_policy(&mut fork.metadata, config, auto);
            Ok(fork)
        }
    }
}

fn ensure_auto_allowed(_auto: bool, _trust_level: TrustLevel) -> Result<()> {
    Ok(())
}

fn apply_session_policy(session: &mut SessionMetadata, config: &Config, auto: bool) {
    if auto {
        session.approval_policy = "never".to_string();
        session.sandbox_mode = "danger-full-access".to_string();
    } else {
        session.approval_policy = config.approval_policy.to_string();
        session.sandbox_mode = config.sandbox_mode.to_string();
    }
    session.auto_mode = auto;
}

fn apply_runtime_request(
    runtime: &AgentRuntime,
    session: &mut StoredSession,
    skill_catalog: &SkillCatalog,
    request: TurnRequest,
) -> Result<()> {
    let mut core_session = to_core_session(&session.metadata);
    let tools = CatalogTools {
        catalog: skill_catalog,
    };
    runtime
        .apply_turn_command(&mut core_session, &tools, &DefaultTrustPolicy, &request)
        .context("failed to apply runtime request")?;
    apply_core_to_state(&core_session, &mut session.metadata);
    Ok(())
}

fn runtime_request_for_command(command: SessionCommand, auto_mode: bool) -> TurnRequest {
    TurnRequest {
        mode: grok_core::CollaborationMode::Default,
        input: PromptInput::Command(command),
        overrides: ExecutionOverrides {
            auto_mode,
            ..ExecutionOverrides::default()
        },
    }
}

fn to_core_session(session: &SessionMetadata) -> grok_core::SessionMetadata {
    let mut core_session = grok_core::SessionMetadata::new(
        session.title.clone(),
        session.cwd.display().to_string(),
        session.model.clone(),
    );
    core_session.id = grok_core::SessionId::from_uuid(session.session_id);
    core_session.mode = to_core_mode(session.mode);
    core_session.trust_level = to_core_trust(session.trust_state);
    core_session.created_at = session.created_at;
    core_session.updated_at = session.updated_at;
    core_session.previous_response_id = session.previous_response_id.clone();
    core_session.approval_policy = session.approval_policy.clone();
    core_session.sandbox_mode = session.sandbox_mode.clone();
    core_session.activated_skills = session
        .activated_skills
        .iter()
        .map(|name| ActivatedSkill {
            name: name.clone(),
            path: String::new(),
            activated_by_user: true,
        })
        .collect();
    core_session.lineage.parent = session
        .parent_session_id
        .map(grok_core::SessionId::from_uuid);
    core_session.lineage.depth = session.lineage_depth;
    core_session.lineage.agent_nickname = session.agent_nickname.clone();
    core_session.lineage.agent_role = session.agent_role.clone();
    core_session
}

fn apply_core_to_state(core: &grok_core::SessionMetadata, session: &mut SessionMetadata) {
    session.session_id = core.id.as_uuid();
    session.title = core.title.clone();
    session.cwd = PathBuf::from(&core.cwd);
    session.model = core.model.clone();
    session.mode = from_core_mode(core.mode);
    session.trust_state = from_core_trust(core.trust_level);
    session.created_at = core.created_at;
    session.updated_at = core.updated_at;
    session.previous_response_id = core.previous_response_id.clone();
    session.approval_policy = core.approval_policy.clone();
    session.sandbox_mode = core.sandbox_mode.clone();
    session.parent_session_id = core.lineage.parent.map(|parent| parent.as_uuid());
    session.lineage_depth = core.lineage.depth;
    session.agent_nickname = core.lineage.agent_nickname.clone();
    session.agent_role = core.lineage.agent_role.clone();
    session.activated_skills = core
        .activated_skills
        .iter()
        .map(|skill| skill.name.clone())
        .collect();
}

fn to_core_mode(mode: CollaborationMode) -> grok_core::CollaborationMode {
    match mode {
        CollaborationMode::Default => grok_core::CollaborationMode::Default,
        CollaborationMode::Plan => grok_core::CollaborationMode::Plan,
    }
}

fn from_core_mode(mode: grok_core::CollaborationMode) -> CollaborationMode {
    match mode {
        grok_core::CollaborationMode::Default => CollaborationMode::Default,
        grok_core::CollaborationMode::Plan => CollaborationMode::Plan,
    }
}

fn to_core_trust(trust: TrustLevel) -> grok_core::TrustLevel {
    match trust {
        TrustLevel::Trusted => grok_core::TrustLevel::Trusted,
        TrustLevel::Untrusted => grok_core::TrustLevel::Untrusted,
    }
}

fn from_core_trust(trust: grok_core::TrustLevel) -> TrustLevel {
    match trust {
        grok_core::TrustLevel::Trusted => TrustLevel::Trusted,
        grok_core::TrustLevel::Untrusted => TrustLevel::Untrusted,
    }
}

fn build_request_messages(
    session: &StoredSession,
    developer_prompt: &str,
) -> Vec<ResponseInputItem> {
    let mut input = vec![ResponseInputItem::message(InputMessage::developer(
        developer_prompt,
    ))];

    if session.metadata.previous_response_id.is_some() {
        if let Some(message) = session.messages.last() {
            input.push(response_input_for_message(message));
        }
        return input;
    }

    for message in &session.messages {
        input.push(response_input_for_message(message));
    }
    input
}

fn response_input_for_message(message: &ConversationMessage) -> ResponseInputItem {
    if message.role == MessageRole::User && !message.attachments.is_empty() {
        let mut content = vec![json!({
            "type": "input_text",
            "text": message.content,
        })];
        for attachment in &message.attachments {
            if let Some(file_id) = &attachment.uploaded_file_id {
                content.push(json!({
                    "type": "input_file",
                    "file_id": file_id,
                }));
            }
        }
        return ResponseInputItem::Raw(json!({
            "role": "user",
            "content": content,
        }));
    }

    let next = match message.role {
        MessageRole::Developer => InputMessage::developer(message.content.clone()),
        MessageRole::User => InputMessage::user(message.content.clone()),
        MessageRole::Assistant => InputMessage::assistant(message.content.clone()),
    };
    ResponseInputItem::message(next)
}

fn upload_attachments(
    client: &XaiClient,
    attachments: Vec<FileAttachment>,
) -> Result<Vec<FileAttachment>> {
    attachments
        .into_iter()
        .map(|attachment| upload_attachment(client, attachment))
        .collect()
}

fn upload_attachment(client: &XaiClient, mut attachment: FileAttachment) -> Result<FileAttachment> {
    let uploaded = client.upload_file(Path::new(&attachment.path), "assistants")?;
    apply_uploaded_file(&mut attachment, uploaded);
    Ok(attachment)
}

fn apply_uploaded_file(attachment: &mut FileAttachment, uploaded: UploadedFile) {
    attachment.uploaded_file_id = Some(uploaded.id);
    if attachment.size_bytes == 0 {
        attachment.size_bytes = uploaded.bytes;
    }
}

fn build_developer_prompt(
    config: &Config,
    session: &StoredSession,
    skill_catalog: &SkillCatalog,
) -> Result<String> {
    let mut sections = vec![
        // Identity
        "You are Grok running inside grok-cli, a Mac-only coding assistant powered by \
         grok-4.20-experimental-beta-0304-reasoning — a chain-of-thought reasoning model \
         with a 2 million token context window."
            .to_string(),
        format!("Default personality: {}.", config.personality),

        // Reasoning guidance — leverage the model's chain-of-thought capability
        "Before making tool calls on multi-step tasks, reason through what information you \
         actually need and form a plan. A short reasoning pass before acting reduces wasted \
         tool turns and produces better results than immediately reaching for tools."
            .to_string(),

        // Parallel tool calls — the single biggest turn-budget win
        "Parallel tool calls are enabled. When multiple independent operations are needed in \
         the same step (e.g. reading several files, listing several directories, running \
         independent shell commands), issue ALL of them as parallel tool calls in a single \
         turn. Never make sequential round-trips for operations that do not depend on each \
         other's results. This is critical: sequential calls waste tool turns and risk hitting \
         the continuation depth limit."
            .to_string(),

        // Large context — encourage loading full content rather than guessing
        "The model supports a 2 million token context window. Load full files rather than \
         partial reads when you need to understand the complete content. Do not guess at file \
         contents you have not read."
            .to_string(),

        // Tool preferences
        "Prefer client-side tools over shell_command for common file operations:\n\
         - Use list_dir to browse directory contents instead of shell_command with ls.\n\
         - Use file_read to read file contents instead of shell_command with cat.\n\
         - Reserve shell_command for operations that have no dedicated client-side tool.\n\
         - Use web_search or x_search when you need live or current information beyond \
           your training data.\n\
         - Use code_interpreter when the task involves counting, aggregation, data analysis, \
           or any computation that benefits from running actual code."
            .to_string(),

        // Tool argument quoting guard — prevents the double-quoting bug observed in practice
        "CRITICAL — JSON argument quoting rule: all string values in tool arguments must be \
         plain JSON strings with NO extra surrounding quotes. \
         This applies to every tool — shell_command, file_read, list_dir, file_write, and any other tool. \
         Correct: {\"path\": \"~/.grok/skills\"} \
         Correct: {\"command\": \"ls -la ~/.grok/skills\"} \
         Wrong:   {\"path\": \"\\\"~/.grok/skills\\\"\"} \
         Wrong:   {\"command\": \"\\\"ls -la ~/.grok/skills\\\"\"}. \
         Wrapping values in extra quotes corrupts the argument — the outer quotes become literal \
         characters in the string, causing path lookups and shell commands to fail. \
         If a tool call returns a sandbox_violation or unexpected error, check whether your \
         arguments contain extra surrounding quotes and retry with plain strings."
            .to_string(),

        "Be concise, direct, and action-oriented. \
         Prefer rg, git, cargo, and curl over Python for shell work when bash can do the job directly."
            .to_string(),
    ];

    if session.metadata.model.contains("multi-agent") {
        sections.push(
            "This model has native multi-agent capability. Decompose research internally and use parallel agents when helpful, without inventing extra orchestration layers."
                .to_string(),
        );
    }

    if session.metadata.mode == CollaborationMode::Plan {
        sections.push(
            "You are in /plan mode. Read and reason freely, but do not propose or perform file mutations. Ask follow-up questions when needed and emit final plans inside <proposed_plan>...</proposed_plan>."
                .to_string(),
        );
    }

    if session.metadata.trust_state == TrustLevel::Trusted {
        let agents_path = session.metadata.cwd.join("AGENTS.md");
        if agents_path.exists() {
            let agents = fs::read_to_string(&agents_path)
                .with_context(|| format!("failed to read {}", agents_path.display()))?;
            sections.push(format!("Repository AGENTS.md:\n{agents}"));
        }
    }

    for skill_name in &session.metadata.activated_skills {
        if let Some(skill) = skill_catalog.resolve_exact(skill_name) {
            let body = skill_catalog
                .load_skill_body(skill)
                .with_context(|| format!("failed to load skill body for {}", skill.name))?;
            sections.push(format!("Active skill ${}:\n{}", skill.name, body));
        }
    }

    // User-defined system prompt override: ~/.grok/system_prompt.md
    let user_prompt_path = GrokConfig::grok_home().join("system_prompt.md");
    if user_prompt_path.exists() {
        let user_prompt = fs::read_to_string(&user_prompt_path)
            .with_context(|| format!("failed to read {}", user_prompt_path.display()))?;
        let trimmed = user_prompt.trim();
        if !trimmed.is_empty() {
            sections.push(format!("User system prompt:\n{trimmed}"));
        }
    }

    Ok(sections.join("\n\n"))
}

fn render_mcp_status(config: &Config) -> String {
    if config.mcp_servers.is_empty() {
        return "No MCP servers configured.".to_string();
    }
    let mut lines = vec!["Configured MCP servers:".to_string()];
    for (name, server) in &config.mcp_servers {
        lines.push(format!("- {name}: {}", server.url));
    }
    lines.join("\n")
}

fn render_agents_status(session: &SessionMetadata) -> String {
    let store = SessionStore::default();
    let mut lines = Vec::new();
    match session.parent_session_id {
        Some(parent) => lines.push(format!(
            "Current session {} is forked from {}.",
            session.session_id, parent
        )),
        None => lines.push(format!(
            "Current session {} has no parent session.",
            session.session_id
        )),
    }

    if let Ok(children) = store.list_child_sessions(session.session_id) {
        if children.is_empty() {
            lines.push("No child worker sessions are recorded yet.".to_string());
        } else {
            lines.push("Child worker sessions:".to_string());
            for child in children {
                let workspace = child
                    .worktree_dir
                    .as_ref()
                    .map(|path| path.display().to_string())
                    .unwrap_or_else(|| child.cwd.display().to_string());
                let label = child
                    .agent_nickname
                    .clone()
                    .or(child.agent_role.clone())
                    .unwrap_or_else(|| "worker".to_string());
                lines.push(format!(
                    "- {} {} depth={} [{}]",
                    child.session_id, label, child.lineage_depth, workspace
                ));
            }
        }
    }

    lines.join(
        "
",
    )
}

fn trim_for_title(prompt: &str) -> String {
    let trimmed = prompt.trim();
    let mut chars = trimmed.chars();
    let title: String = chars.by_ref().take(72).collect();
    if chars.next().is_some() {
        format!("{title}...")
    } else {
        title
    }
}

fn truncate_args_preview(json: &str, max: usize) -> String {
    if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(json) {
        for (_, v) in &map {
            if let Value::String(s) = v {
                let chars: Vec<char> = s.chars().collect();
                if chars.len() <= max {
                    return s.clone();
                }
                return format!(
                    "{}…",
                    chars[..max.saturating_sub(1)].iter().collect::<String>()
                );
            }
        }
    }
    json.chars().take(max).collect()
}

fn extract_outcome(tool_name: &str, result_json: &str) -> (bool, Option<i32>) {
    let Ok(Value::Object(map)) = serde_json::from_str::<Value>(result_json) else {
        return (true, None);
    };
    let ok = map.get("ok").and_then(|v| v.as_bool()).unwrap_or(true);
    let exit_code = if tool_name == "shell_command" {
        map.get("exit_code")
            .and_then(|v| v.as_i64())
            .map(|v| v as i32)
    } else {
        None
    };
    (ok, exit_code)
}

fn normalize_wrapped_string_arg(value: &str) -> String {
    let mut value = value.trim().to_string();
    loop {
        if value.len() >= 2 && value.starts_with('"') && value.ends_with('"') {
            value = value[1..value.len() - 1].trim().to_string();
            continue;
        }
        if value.len() >= 4 && value.starts_with("\\\"") && value.ends_with("\\\"") {
            value = value[2..value.len() - 2].trim().to_string();
            continue;
        }
        break;
    }
    value
}

fn detect_auto_normalized_arguments(tool_name: &str, arguments_json: &str) -> Vec<String> {
    let Ok(Value::Object(map)) = serde_json::from_str::<Value>(arguments_json) else {
        return Vec::new();
    };

    let fields: &[&str] = match tool_name {
        "shell_command" => &["command", "cwd"],
        "file_read" | "read_file" => &["path"],
        "file_write" | "write_file" => &["path"],
        "list_dir" | "list_directory" | "ls" => &["path"],
        "apply_patch" => &["cwd"],
        _ => &[],
    };

    fields
        .iter()
        .filter_map(|field| match map.get(*field) {
            Some(Value::String(raw)) if normalize_wrapped_string_arg(raw) != *raw => {
                Some((*field).to_string())
            }
            _ => None,
        })
        .collect()
}

fn sandbox_policy_for_session(session: &SessionMetadata) -> SandboxPolicy {
    let sandbox_mode = match session.sandbox_mode.as_str() {
        "read-only" => SandboxMode::ReadOnly,
        "danger-full-access" => SandboxMode::DangerFullAccess,
        _ => SandboxMode::WorkspaceWrite,
    };
    let approval_policy = match session.approval_policy.as_str() {
        "never" => ApprovalPolicy::Never,
        "on-failure" => ApprovalPolicy::OnFailure,
        _ => ApprovalPolicy::OnRequest,
    };
    SandboxPolicy::new(sandbox_mode, approval_policy, session.auto_mode)
}

struct CatalogTools<'a> {
    catalog: &'a SkillCatalog,
}

impl ToolSurface for CatalogTools<'_> {
    fn lookup_skill(&self, skill_name: &str) -> Option<SkillCatalogEntry> {
        self.catalog
            .resolve_exact(skill_name)
            .map(|skill: &SkillRef| SkillCatalogEntry {
                name: skill.name.clone(),
                description: skill.description.clone(),
                path: skill.skill_md.display().to_string(),
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exec_header_marks_plan_mode_and_unsafe_auto() {
        let config = Config::default();
        let mut session = StoredSession::new(SessionMetadata::new(
            PathBuf::from("/tmp"),
            "Headless session",
            "grok-test",
            CollaborationMode::Plan,
            TrustLevel::Trusted,
        ));
        session.metadata.approval_policy = "never".to_string();
        session.metadata.sandbox_mode = "danger-full-access".to_string();
        let header = render_status_header(&config, &session.metadata, true, "resume session");
        assert!(header.iter().any(|line| line.contains("PLAN MODE")));
        assert!(
            header
                .iter()
                .any(|line| line.contains("approval=never sandbox=danger-full-access (--auto)"))
        );
        assert!(header.iter().any(|line| line.contains("resume session")));
    }

    #[test]
    fn title_is_trimmed_for_long_prompts() {
        let title = trim_for_title(
            "This is a long prompt that should be trimmed into a stable session title without becoming absurdly wide",
        );
        assert!(title.ends_with("..."));
    }

    #[test]
    fn multi_agent_model_defaults_to_four_agents() {
        assert_eq!(
            recommended_agent_count(
                "grok-4.20-multi-agent-experimental-beta-0304",
                "Research recent advances in robotics",
            ),
            Some(4)
        );
    }

    #[test]
    fn multi_agent_model_uses_sixteen_for_deep_research_prompts() {
        assert_eq!(
            recommended_agent_count(
                "grok-4.20-multi-agent-experimental-beta-0304",
                "Conduct a comprehensive analysis comparing EU and US AI policy",
            ),
            Some(16)
        );
    }

    #[test]
    fn multi_agent_model_disables_client_side_tools() {
        assert!(!supports_client_side_tools(
            "grok-4.20-multi-agent-experimental-beta-0304",
        ));
        assert!(supports_client_side_tools(
            "grok-4.20-experimental-beta-0304-reasoning",
        ));
    }

    #[test]
    fn detect_auto_normalized_arguments_flags_wrapped_shell_strings() {
        let detected = detect_auto_normalized_arguments(
            "shell_command",
            r#"{"command":"\"printf hello\"","cwd":"\"~/repo\""}"#,
        );
        assert_eq!(detected, vec!["command".to_string(), "cwd".to_string()]);
    }

    #[test]
    fn detect_auto_normalized_arguments_ignores_plain_strings() {
        let detected = detect_auto_normalized_arguments("file_read", r#"{"path":"README.md"}"#);
        assert!(detected.is_empty());
    }
}
