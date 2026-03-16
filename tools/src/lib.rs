use grok_mcp_client::{McpServerConfig, McpSessionPolicy, McpTransport, McpTrustState};
use grok_modes::{CollaborationMode, ToolAction, enforce_dispatch_boundary};
use grok_sandbox_macos::{SandboxMode, SandboxPolicy, SandboxViolation, WorkspaceJail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};
use thiserror::Error;

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum ToolConfigError {
    #[error("tool boundary {field} must be greater than zero")]
    NonPositiveBoundary { field: &'static str },
    #[error("tool boundary {field} exceeds allowed limit of {max}")]
    BoundaryTooLarge { field: &'static str, max: u64 },
}

#[derive(Debug, Error)]
pub enum ToolDispatchError {
    #[error("unknown tool: {tool}")]
    UnknownTool { tool: String },
    #[error("tool {tool} expected JSON object arguments: {source}")]
    InvalidArguments {
        tool: String,
        #[source]
        source: serde_json::Error,
    },
    #[error("tool {tool} input exceeds byte limit of {max_bytes}")]
    InputTooLarge { tool: String, max_bytes: usize },
    #[error("tool {tool} output exceeds byte limit of {max_bytes}")]
    OutputTooLarge { tool: String, max_bytes: usize },
    #[error("tool {tool} requires approval under the current policy")]
    ApprovalRequired { tool: String },
    #[error("tool {tool} is blocked by sandbox mode {sandbox_mode}")]
    SandboxBlocked {
        tool: String,
        sandbox_mode: SandboxMode,
    },
    #[error("tool {tool} is blocked while in {mode:?} mode")]
    ModeBlocked {
        tool: String,
        mode: CollaborationMode,
    },
    #[error("tool {tool} attempted to escape the workspace jail: {source}")]
    SandboxViolation {
        tool: String,
        #[source]
        source: SandboxViolation,
    },
    #[error("tool {tool} failed to read or write data: {source}")]
    Io {
        tool: String,
        #[source]
        source: std::io::Error,
    },
    #[error("tool {tool} timed out after {timeout_ms}ms")]
    TimedOut { tool: String, timeout_ms: u64 },
    #[error("tool {tool} command exited with status {status:?}")]
    CommandFailed { tool: String, status: Option<i32> },
}

impl ToolDispatchError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::UnknownTool { .. } => "unknown_tool",
            Self::InvalidArguments { .. } => "invalid_arguments",
            Self::InputTooLarge { .. } => "input_too_large",
            Self::OutputTooLarge { .. } => "output_too_large",
            Self::ApprovalRequired { .. } => "approval_required",
            Self::SandboxBlocked { .. } => "sandbox_blocked",
            Self::ModeBlocked { .. } => "mode_blocked",
            Self::SandboxViolation { .. } => "sandbox_violation",
            Self::Io { .. } => "io_error",
            Self::TimedOut { .. } => "timed_out",
            Self::CommandFailed { .. } => "command_failed",
        }
    }

    pub fn render_json(&self) -> Value {
        json!({
            "ok": false,
            "error": self.code(),
            "message": self.to_string(),
        })
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ToolKind {
    ShellCommand,
    FileRead,
    FileWrite,
    ListDir,
    ApplyPatch,
    UpdateSession,
    SpawnAgent,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ToolMutationPolicy {
    ReadOnly,
    Mutating,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ToolSchema {
    RawText,
    JsonObject,
    JsonArray,
    UnifiedDiffPatch,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ToolBoundaryConfig {
    pub max_input_bytes: u32,
    pub max_output_bytes: u32,
    pub timeout_ms: u32,
    pub schema: ToolSchema,
    pub exact_schema_required: bool,
}

impl ToolBoundaryConfig {
    pub fn validate(&self) -> Result<(), ToolConfigError> {
        if self.max_input_bytes == 0 {
            return Err(ToolConfigError::NonPositiveBoundary {
                field: "max_input_bytes",
            });
        }
        if self.max_output_bytes == 0 {
            return Err(ToolConfigError::NonPositiveBoundary {
                field: "max_output_bytes",
            });
        }
        if self.timeout_ms == 0 {
            return Err(ToolConfigError::NonPositiveBoundary {
                field: "timeout_ms",
            });
        }
        if self.max_input_bytes > 1024 * 1024 {
            return Err(ToolConfigError::BoundaryTooLarge {
                field: "max_input_bytes",
                max: 1024 * 1024,
            });
        }
        if self.max_output_bytes > 4 * 1024 * 1024 {
            return Err(ToolConfigError::BoundaryTooLarge {
                field: "max_output_bytes",
                max: 4 * 1024 * 1024,
            });
        }
        if self.timeout_ms > 30 * 60 * 1000 {
            return Err(ToolConfigError::BoundaryTooLarge {
                field: "timeout_ms",
                max: 30 * 60 * 1000,
            });
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub kind: ToolKind,
    pub mutation_policy: ToolMutationPolicy,
    pub boundaries: ToolBoundaryConfig,
}

impl ToolSpec {
    pub fn validate(&self) -> Result<(), ToolConfigError> {
        self.boundaries.validate()
    }

    pub fn parameters_schema(&self) -> Value {
        tool_json_schema(&self.name).unwrap_or_else(|| {
            json!({
                "type": "object",
                "properties": {},
                "additionalProperties": true
            })
        })
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ToolCatalog {
    by_name: BTreeMap<String, ToolSpec>,
}

impl ToolCatalog {
    pub fn from_specs(specs: Vec<ToolSpec>) -> Result<Self, ToolConfigError> {
        let mut by_name = BTreeMap::new();
        for spec in specs {
            spec.validate()?;
            by_name.insert(spec.name.clone(), spec);
        }
        Ok(Self { by_name })
    }

    pub fn get(&self, name: &str) -> Option<&ToolSpec> {
        self.by_name.get(name)
    }

    pub fn all(&self) -> impl Iterator<Item = &ToolSpec> {
        self.by_name.values()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToolContract {
    pub spec: ToolSpec,
    pub parameters: Value,
}

#[derive(Debug, Clone)]
pub struct ToolExecutionContext {
    pub workspace_root: PathBuf,
    pub session_cwd: PathBuf,
    pub policy: SandboxPolicy,
    pub mode: CollaborationMode,
}

#[derive(Debug, Clone)]
pub struct ToolExecutionRequest {
    pub name: String,
    pub arguments: Value,
    pub workspace_root: PathBuf,
    pub sandbox_policy: SandboxPolicy,
    pub mode: CollaborationMode,
}

pub type DispatchContext = ToolExecutionContext;
pub type ToolCallOutput = ToolExecutionResult;

impl ToolExecutionContext {
    pub fn new(
        workspace_root: PathBuf,
        session_cwd: PathBuf,
        mode: CollaborationMode,
        policy: SandboxPolicy,
    ) -> Self {
        Self {
            workspace_root,
            session_cwd,
            policy,
            mode,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ToolCallRequest {
    pub tool_name: String,
    pub arguments_json: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ToolExecutionResult {
    pub tool_name: String,
    pub success: bool,
    pub payload: Value,
}

impl ToolExecutionResult {
    pub fn ok(tool_name: impl Into<String>, payload: Value) -> Self {
        Self {
            tool_name: tool_name.into(),
            success: true,
            payload,
        }
    }

    pub fn err(tool_name: impl Into<String>, error: &ToolDispatchError) -> Self {
        Self {
            tool_name: tool_name.into(),
            success: false,
            payload: error.render_json(),
        }
    }

    pub fn to_function_output(&self) -> String {
        serde_json::to_string(&self.payload).unwrap_or_else(|_| {
            json!({
                "ok": false,
                "error": "serialization_failed",
                "message": "tool result could not be serialized",
            })
            .to_string()
        })
    }

    pub fn as_function_output(&self) -> anyhow::Result<String> {
        Ok(self.to_function_output())
    }
}

#[derive(Debug, Clone)]
pub struct ToolDispatcher {
    catalog: ToolCatalog,
}

impl Default for ToolDispatcher {
    fn default() -> Self {
        Self {
            catalog: ToolCatalog::from_specs(default_tool_specs())
                .expect("default tool specs must validate"),
        }
    }
}

impl ToolDispatcher {
    pub fn default_dispatcher() -> Self {
        Self::default()
    }

    pub fn new(catalog: ToolCatalog) -> Self {
        Self { catalog }
    }

    pub fn catalog(&self) -> &ToolCatalog {
        &self.catalog
    }

    pub fn contracts(&self) -> Vec<ToolContract> {
        self.catalog
            .all()
            .filter_map(|spec| match spec.kind {
                ToolKind::ShellCommand
                | ToolKind::FileRead
                | ToolKind::FileWrite
                | ToolKind::ListDir
                | ToolKind::ApplyPatch => Some(ToolContract {
                    spec: spec.clone(),
                    parameters: spec.parameters_schema(),
                }),
                ToolKind::UpdateSession | ToolKind::SpawnAgent => None,
            })
            .collect()
    }

    pub fn execute(
        &self,
        request: ToolExecutionRequest,
    ) -> Result<ToolExecutionResult, ToolDispatchError> {
        let call = ToolCallRequest {
            tool_name: request.name,
            arguments_json: serde_json::to_string(&request.arguments).map_err(|source| {
                ToolDispatchError::InvalidArguments {
                    tool: "tool_dispatch".to_string(),
                    source,
                }
            })?,
        };
        let context = ToolExecutionContext {
            workspace_root: request.workspace_root.clone(),
            session_cwd: request.workspace_root,
            policy: request.sandbox_policy,
            mode: request.mode,
        };
        self.dispatch(&call, &context)
    }

    pub fn dispatch(
        &self,
        request: &ToolCallRequest,
        context: &ToolExecutionContext,
    ) -> Result<ToolExecutionResult, ToolDispatchError> {
        let spec = self.resolve_spec(&request.tool_name).ok_or_else(|| {
            ToolDispatchError::UnknownTool {
                tool: request.tool_name.clone(),
            }
        })?;
        self.enforce_boundaries(spec, &request.arguments_json)?;
        let action = self.request_action(spec, request)?;
        self.enforce_policy(spec, context, action)?;

        let payload = match spec.kind {
            ToolKind::ShellCommand => self.exec_shell(spec, request, context)?,
            ToolKind::FileRead => self.exec_file_read(spec, request, context)?,
            ToolKind::FileWrite => self.exec_file_write(spec, request, context)?,
            ToolKind::ListDir => self.exec_list_dir(spec, request, context)?,
            ToolKind::ApplyPatch => self.exec_apply_patch(spec, request, context)?,
            ToolKind::UpdateSession | ToolKind::SpawnAgent => {
                return Err(ToolDispatchError::UnknownTool {
                    tool: request.tool_name.clone(),
                });
            }
        };

        self.enforce_output_limit(spec, &payload)?;
        Ok(ToolExecutionResult::ok(request.tool_name.clone(), payload))
    }

    fn resolve_spec(&self, tool_name: &str) -> Option<&ToolSpec> {
        self.catalog.get(tool_name).or_else(|| match tool_name {
            "read_file" => self.catalog.get("file_read"),
            "write_file" => self.catalog.get("file_write"),
            "list_directory" | "ls" => self.catalog.get("list_dir"),
            other => self.catalog.get(other),
        })
    }

    fn enforce_boundaries(
        &self,
        spec: &ToolSpec,
        arguments_json: &str,
    ) -> Result<(), ToolDispatchError> {
        if arguments_json.len() > spec.boundaries.max_input_bytes as usize {
            return Err(ToolDispatchError::InputTooLarge {
                tool: spec.name.clone(),
                max_bytes: spec.boundaries.max_input_bytes as usize,
            });
        }
        Ok(())
    }

    fn enforce_output_limit(
        &self,
        spec: &ToolSpec,
        payload: &Value,
    ) -> Result<(), ToolDispatchError> {
        let rendered = serde_json::to_vec(payload).map_err(|source| ToolDispatchError::Io {
            tool: spec.name.clone(),
            source: std::io::Error::other(source),
        })?;
        if rendered.len() > spec.boundaries.max_output_bytes as usize {
            return Err(ToolDispatchError::OutputTooLarge {
                tool: spec.name.clone(),
                max_bytes: spec.boundaries.max_output_bytes as usize,
            });
        }
        Ok(())
    }

    fn enforce_policy(
        &self,
        spec: &ToolSpec,
        context: &ToolExecutionContext,
        action: ToolAction,
    ) -> Result<(), ToolDispatchError> {
        enforce_dispatch_boundary(context.mode, action).map_err(|_| {
            ToolDispatchError::ModeBlocked {
                tool: spec.name.clone(),
                mode: context.mode,
            }
        })?;

        let is_mutating = matches!(
            action,
            ToolAction::RunMutatingCommand | ToolAction::ApplyPatch | ToolAction::WriteFile
        );
        if is_mutating && !context.policy.can_mutate_files() {
            return Err(ToolDispatchError::SandboxBlocked {
                tool: spec.name.clone(),
                sandbox_mode: context.policy.sandbox_mode,
            });
        }
        if context.policy.requires_preflight_approval(is_mutating) && !context.policy.auto_mode {
            return Err(ToolDispatchError::ApprovalRequired {
                tool: spec.name.clone(),
            });
        }
        Ok(())
    }

    fn request_action(
        &self,
        spec: &ToolSpec,
        request: &ToolCallRequest,
    ) -> Result<ToolAction, ToolDispatchError> {
        match spec.kind {
            ToolKind::ShellCommand => {
                let args: ShellCommandArgs = serde_json::from_str(&request.arguments_json)
                    .map_err(|source| ToolDispatchError::InvalidArguments {
                        tool: spec.name.clone(),
                        source,
                    })?;
                if args.is_read_only.unwrap_or(false) {
                    Ok(ToolAction::RunReadOnlyCommand)
                } else {
                    Ok(ToolAction::RunMutatingCommand)
                }
            }
            ToolKind::FileRead | ToolKind::ListDir => Ok(ToolAction::ReadFile),
            ToolKind::FileWrite => Ok(ToolAction::WriteFile),
            ToolKind::ApplyPatch => Ok(ToolAction::ApplyPatch),
            ToolKind::UpdateSession | ToolKind::SpawnAgent => Ok(ToolAction::SpawnAgent),
        }
    }

    fn exec_shell(
        &self,
        spec: &ToolSpec,
        request: &ToolCallRequest,
        context: &ToolExecutionContext,
    ) -> Result<Value, ToolDispatchError> {
        let args: ShellCommandArgs =
            serde_json::from_str(&request.arguments_json).map_err(|source| {
                ToolDispatchError::InvalidArguments {
                    tool: spec.name.clone(),
                    source,
                }
            })?;
        let cwd = self.resolve_workdir(spec, context, args.cwd.as_deref())?;
        let timeout_ms = args
            .timeout_ms
            .unwrap_or(spec.boundaries.timeout_ms)
            .min(spec.boundaries.timeout_ms) as u64;
        let jail = workspace_jail(&spec.name, context)?;
        let command_text = normalize_shell_command_arg(&args.command);
        let mut command = sandboxed_command(context, &jail, "zsh");
        command
            .arg("-lc")
            .arg(&command_text)
            .current_dir(&cwd)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let output = run_command_with_timeout(spec.name.as_str(), timeout_ms, &mut command)?;
        Ok(render_process_output(&output))
    }

    fn exec_file_read(
        &self,
        spec: &ToolSpec,
        request: &ToolCallRequest,
        context: &ToolExecutionContext,
    ) -> Result<Value, ToolDispatchError> {
        let args: FileReadArgs =
            serde_json::from_str(&request.arguments_json).map_err(|source| {
                ToolDispatchError::InvalidArguments {
                    tool: spec.name.clone(),
                    source,
                }
            })?;
        let path = self.resolve_existing_path(spec, context, &args.path)?;
        let mut file = File::open(&path).map_err(|source| ToolDispatchError::Io {
            tool: spec.name.clone(),
            source,
        })?;
        if args.offset > 0 {
            file.seek(SeekFrom::Start(args.offset))
                .map_err(|source| ToolDispatchError::Io {
                    tool: spec.name.clone(),
                    source,
                })?;
        }
        let max_bytes = args
            .max_bytes
            .unwrap_or(spec.boundaries.max_output_bytes)
            .min(spec.boundaries.max_output_bytes) as usize;
        let mut bytes = vec![0_u8; max_bytes.saturating_add(1)];
        let read = file
            .read(&mut bytes)
            .map_err(|source| ToolDispatchError::Io {
                tool: spec.name.clone(),
                source,
            })?;
        bytes.truncate(read);
        let truncated = bytes.len() > max_bytes;
        if truncated {
            bytes.truncate(max_bytes);
        }
        Ok(json!({
            "ok": true,
            "path": path.display().to_string(),
            "content": String::from_utf8_lossy(&bytes).to_string(),
            "bytes": bytes.len(),
            "truncated": truncated,
        }))
    }

    fn exec_file_write(
        &self,
        spec: &ToolSpec,
        request: &ToolCallRequest,
        context: &ToolExecutionContext,
    ) -> Result<Value, ToolDispatchError> {
        let args: FileWriteArgs =
            serde_json::from_str(&request.arguments_json).map_err(|source| {
                ToolDispatchError::InvalidArguments {
                    tool: spec.name.clone(),
                    source,
                }
            })?;
        if args.content.len() > spec.boundaries.max_input_bytes as usize {
            return Err(ToolDispatchError::InputTooLarge {
                tool: spec.name.clone(),
                max_bytes: spec.boundaries.max_input_bytes as usize,
            });
        }
        let path = self.resolve_create_path(spec, context, &args.path)?;
        if args.create_parents.unwrap_or(true) {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).map_err(|source| ToolDispatchError::Io {
                    tool: spec.name.clone(),
                    source,
                })?;
            }
        }
        if let Some(parent) = path.parent() {
            if !parent.exists() {
                return Err(ToolDispatchError::Io {
                    tool: spec.name.clone(),
                    source: std::io::Error::new(
                        std::io::ErrorKind::NotFound,
                        "parent directory does not exist",
                    ),
                });
            }
        }
        let created = !path.exists();
        fs::write(&path, args.content.as_bytes()).map_err(|source| ToolDispatchError::Io {
            tool: spec.name.clone(),
            source,
        })?;
        Ok(json!({
            "ok": true,
            "path": path.display().to_string(),
            "bytes": args.content.len(),
            "created": created,
        }))
    }

    fn exec_list_dir(
        &self,
        spec: &ToolSpec,
        request: &ToolCallRequest,
        context: &ToolExecutionContext,
    ) -> Result<Value, ToolDispatchError> {
        let args: ListDirArgs =
            serde_json::from_str(&request.arguments_json).map_err(|source| {
                ToolDispatchError::InvalidArguments {
                    tool: spec.name.clone(),
                    source,
                }
            })?;
        let path = self.resolve_existing_path(spec, context, Path::new(&args.path))?;
        let read_dir = fs::read_dir(&path).map_err(|source| ToolDispatchError::Io {
            tool: spec.name.clone(),
            source,
        })?;

        let show_hidden = args.hidden.unwrap_or(false);
        let mut entries: Vec<Value> = Vec::new();

        for entry in read_dir {
            let entry = entry.map_err(|source| ToolDispatchError::Io {
                tool: spec.name.clone(),
                source,
            })?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if !show_hidden && name.starts_with('.') {
                continue;
            }
            let metadata = entry.metadata().map_err(|source| ToolDispatchError::Io {
                tool: spec.name.clone(),
                source,
            })?;
            let kind = if metadata.is_dir() {
                "dir"
            } else if metadata.is_symlink() {
                "symlink"
            } else {
                "file"
            };
            let modified = metadata
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| unix_secs_to_iso(d.as_secs()));
            let mut obj = serde_json::json!({
                "name": name,
                "kind": kind,
            });
            if metadata.is_file() {
                obj["size"] = metadata.len().into();
            }
            if let Some(m) = modified {
                obj["modified"] = m.into();
            }
            entries.push(obj);
            if entries.len() >= 500 {
                break;
            }
        }

        // dirs first, then alphabetical by name
        entries.sort_by_key(|e| {
            let kind_order: u8 = if e["kind"] == "dir" { 0 } else { 1 };
            let name = e["name"].as_str().unwrap_or("").to_string();
            (kind_order, name)
        });

        let count = entries.len();
        Ok(json!({
            "ok": true,
            "path": path.display().to_string(),
            "entries": entries,
            "count": count,
        }))
    }

    fn exec_apply_patch(
        &self,
        spec: &ToolSpec,
        request: &ToolCallRequest,
        context: &ToolExecutionContext,
    ) -> Result<Value, ToolDispatchError> {
        let args: ApplyPatchArgs =
            serde_json::from_str(&request.arguments_json).map_err(|source| {
                ToolDispatchError::InvalidArguments {
                    tool: spec.name.clone(),
                    source,
                }
            })?;
        let patch = normalize_unified_diff(&args.patch);
        let cwd = self.resolve_workdir(spec, context, args.cwd.as_deref())?;
        self.validate_patch_targets(spec, context, &patch)?;

        let mut last_failure = None;
        let mut strip_counts = Vec::new();
        if let Some(strip) = args.strip {
            strip_counts.push(strip);
        } else {
            strip_counts.extend([1, 0]);
        }
        for strip_count in strip_counts {
            match run_patch_attempt(spec.name.as_str(), context, &cwd, &patch, strip_count)? {
                PatchAttempt::Applied(output) => {
                    return Ok(json!({
                        "ok": true,
                        "strip": strip_count,
                        "stdout": String::from_utf8_lossy(&output.stdout).to_string(),
                        "stderr": String::from_utf8_lossy(&output.stderr).to_string(),
                        "status": output.status.code(),
                    }));
                }
                PatchAttempt::Rejected(output) => {
                    last_failure = Some((strip_count, output));
                }
            }
        }

        let (strip_count, output) = last_failure.expect("patch attempts always set failure");
        Err(ToolDispatchError::CommandFailed {
            tool: format!("{}(p{})", spec.name, strip_count),
            status: output.status.code(),
        })
    }

    fn resolve_workdir(
        &self,
        spec: &ToolSpec,
        context: &ToolExecutionContext,
        cwd: Option<&str>,
    ) -> Result<PathBuf, ToolDispatchError> {
        let candidate = cwd
            .map(PathBuf::from)
            .unwrap_or_else(|| context.session_cwd.clone());
        self.resolve_existing_path(spec, context, candidate)
    }

    fn resolve_existing_path(
        &self,
        spec: &ToolSpec,
        context: &ToolExecutionContext,
        candidate: impl AsRef<Path>,
    ) -> Result<PathBuf, ToolDispatchError> {
        resolve_path(spec, context, candidate.as_ref(), false)
    }

    fn resolve_create_path(
        &self,
        spec: &ToolSpec,
        context: &ToolExecutionContext,
        candidate: impl AsRef<Path>,
    ) -> Result<PathBuf, ToolDispatchError> {
        resolve_path(spec, context, candidate.as_ref(), true)
    }

    fn validate_patch_targets(
        &self,
        spec: &ToolSpec,
        context: &ToolExecutionContext,
        patch: &str,
    ) -> Result<(), ToolDispatchError> {
        if context.policy.sandbox_mode == SandboxMode::DangerFullAccess {
            return Ok(());
        }
        for path in extract_patch_paths(patch) {
            let normalized = normalize_patch_path(&path);
            if normalized == Path::new("/dev/null") {
                continue;
            }
            let _ = self.resolve_create_path(spec, context, normalized)?;
        }
        Ok(())
    }
}

#[derive(Debug, Deserialize)]
struct ShellCommandArgs {
    command: String,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    timeout_ms: Option<u32>,
    #[serde(default)]
    is_read_only: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct FileReadArgs {
    path: String,
    #[serde(default)]
    offset: u64,
    #[serde(default)]
    max_bytes: Option<u32>,
}

#[derive(Debug, Deserialize)]
struct FileWriteArgs {
    path: String,
    content: String,
    #[serde(default, deserialize_with = "deserialize_boolish_opt")]
    create_parents: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct ListDirArgs {
    path: String,
    #[serde(default)]
    hidden: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct ApplyPatchArgs {
    patch: String,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    strip: Option<u8>,
}

pub fn default_tool_specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: "shell_command".to_string(),
            description: "Run a local shell command in zsh -lc within the configured workspace, returning stdout, stderr, and exit status.".to_string(),
            kind: ToolKind::ShellCommand,
            mutation_policy: ToolMutationPolicy::Mutating,
            boundaries: ToolBoundaryConfig {
                max_input_bytes: 16 * 1024,
                max_output_bytes: 512 * 1024,
                timeout_ms: 10 * 60 * 1000,
                schema: ToolSchema::JsonObject,
                exact_schema_required: true,
            },
        },
        ToolSpec {
            name: "file_read".to_string(),
            description: "Read a local text file from the workspace by path.".to_string(),
            kind: ToolKind::FileRead,
            mutation_policy: ToolMutationPolicy::ReadOnly,
            boundaries: ToolBoundaryConfig {
                max_input_bytes: 8 * 1024,
                max_output_bytes: 256 * 1024,
                timeout_ms: 30 * 1000,
                schema: ToolSchema::JsonObject,
                exact_schema_required: true,
            },
        },
        ToolSpec {
            name: "list_dir".to_string(),
            description: "List the contents of a local directory, returning each entry's name, kind (file/dir/symlink), size, and last-modified time. Prefer this over shell_command for directory listings.".to_string(),
            kind: ToolKind::ListDir,
            mutation_policy: ToolMutationPolicy::ReadOnly,
            boundaries: ToolBoundaryConfig {
                max_input_bytes: 8 * 1024,
                max_output_bytes: 256 * 1024,
                timeout_ms: 15 * 1000,
                schema: ToolSchema::JsonObject,
                exact_schema_required: true,
            },
        },
        ToolSpec {
            name: "file_write".to_string(),
            description: "Write a local text file inside the workspace.".to_string(),
            kind: ToolKind::FileWrite,
            mutation_policy: ToolMutationPolicy::Mutating,
            boundaries: ToolBoundaryConfig {
                max_input_bytes: 256 * 1024,
                max_output_bytes: 64 * 1024,
                timeout_ms: 30 * 1000,
                schema: ToolSchema::JsonObject,
                exact_schema_required: true,
            },
        },
        ToolSpec {
            name: "apply_patch".to_string(),
            description: "Apply a unified diff patch to files inside the workspace.".to_string(),
            kind: ToolKind::ApplyPatch,
            mutation_policy: ToolMutationPolicy::Mutating,
            boundaries: ToolBoundaryConfig {
                max_input_bytes: 512 * 1024,
                max_output_bytes: 128 * 1024,
                timeout_ms: 60 * 1000,
                schema: ToolSchema::JsonObject,
                exact_schema_required: true,
            },
        },
        ToolSpec {
            name: "update_session".to_string(),
            description: "Persist structured session metadata updates.".to_string(),
            kind: ToolKind::UpdateSession,
            mutation_policy: ToolMutationPolicy::Mutating,
            boundaries: ToolBoundaryConfig {
                max_input_bytes: 32 * 1024,
                max_output_bytes: 32 * 1024,
                timeout_ms: 15 * 1000,
                schema: ToolSchema::JsonObject,
                exact_schema_required: true,
            },
        },
        ToolSpec {
            name: "spawn_agent".to_string(),
            description: "Create a subagent thread using a structured request.".to_string(),
            kind: ToolKind::SpawnAgent,
            mutation_policy: ToolMutationPolicy::Mutating,
            boundaries: ToolBoundaryConfig {
                max_input_bytes: 64 * 1024,
                max_output_bytes: 64 * 1024,
                timeout_ms: 30 * 1000,
                schema: ToolSchema::JsonObject,
                exact_schema_required: true,
            },
        },
    ]
}

pub fn tool_json_schema(tool_name: &str) -> Option<Value> {
    Some(match tool_name {
        "shell_command" => json!({
            "type": "object",
            "properties": {
                "command": { "type": "string", "description": "Shell command to run with zsh -lc. Pass the plain command text only; do not wrap the entire command in extra surrounding quotes." },
                "cwd": { "type": "string", "description": "Optional absolute or workspace-relative working directory. Pass a plain path string with no extra surrounding quotes." },
                "timeout_ms": { "type": "integer", "minimum": 1, "description": "Optional timeout capped by the CLI tool boundary." },
                "is_read_only": { "type": "boolean", "description": "Set true for inspection-only commands so plan mode can allow them." }
            },
            "required": ["command"],
            "additionalProperties": false
        }),
        "file_read" | "read_file" => json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "Absolute or workspace-relative file path. Pass a plain path string with no extra surrounding quotes." },
                "offset": { "type": "integer", "minimum": 0, "description": "Optional byte offset for partial reads." },
                "max_bytes": { "type": "integer", "minimum": 1, "description": "Optional byte cap for partial reads." }
            },
            "required": ["path"],
            "additionalProperties": false
        }),
        "list_dir" | "list_directory" | "ls" => json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "Absolute or workspace-relative directory path. Pass a plain path string with no extra surrounding quotes." },
                "hidden": { "type": "boolean", "description": "Include hidden entries (names starting with '.'). Default false." }
            },
            "required": ["path"],
            "additionalProperties": false
        }),
        "file_write" | "write_file" => json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "Absolute or workspace-relative file path. Pass a plain path string with no extra surrounding quotes." },
                "content": { "type": "string", "description": "Full replacement file content." },
                "create_parents": { "type": "boolean", "description": "Create parent directories if they do not already exist." }
            },
            "required": ["path", "content"],
            "additionalProperties": false
        }),
        "apply_patch" => json!({
            "type": "object",
            "properties": {
                "patch": { "type": "string", "description": "Unified diff patch text. Use relative workspace paths." },
                "cwd": { "type": "string", "description": "Optional patch working directory." },
                "strip": { "type": "integer", "minimum": 0, "maximum": 16, "description": "Optional patch strip count." }
            },
            "required": ["patch"],
            "additionalProperties": false
        }),
        "spawn_agent" => json!({
            "type": "object",
            "properties": {
                "prompt": { "type": "string", "description": "Task for the child worker session." },
                "nickname": { "type": "string", "description": "Optional short worker nickname." },
                "role": { "type": "string", "description": "Optional worker role label, such as worker or explorer." }
            },
            "required": ["prompt"],
            "additionalProperties": false
        }),
        _ => return None,
    })
}

pub fn default_builtin_mcp_policy(
    trusted: bool,
    servers: impl IntoIterator<Item = (String, String)>,
) -> (Vec<McpServerConfig>, McpSessionPolicy) {
    let mut configs = Vec::new();
    let mut policy = McpSessionPolicy::default();
    for (name, url) in servers {
        let mut config = McpServerConfig::new(name.clone(), McpTransport::StreamableHttp { url });
        config.trust_state = if trusted {
            McpTrustState::Trusted
        } else {
            McpTrustState::Unknown
        };
        if trusted {
            policy.allow_auto_activation(name.clone());
        }
        if config.validate().is_ok() {
            configs.push(config);
        }
    }
    (configs, policy)
}

/// Strip surrounding quote characters that the model sometimes adds to path arguments.
/// Handles `"path"`, `\"path\"`, and nested combinations thereof.
fn normalize_path_arg(s: &str) -> String {
    let mut s = s.trim().to_string();
    loop {
        if s.len() >= 2 && s.starts_with('"') && s.ends_with('"') {
            s = s[1..s.len() - 1].trim().to_string();
            continue;
        }
        if s.len() >= 4 && s.starts_with("\\\"") && s.ends_with("\\\"") {
            s = s[2..s.len() - 2].trim().to_string();
            continue;
        }
        break;
    }
    s
}

fn normalize_shell_command_arg(s: &str) -> String {
    normalize_path_arg(s)
}

fn expand_tilde(path: &Path) -> PathBuf {
    if let Some(s) = path.to_str() {
        if let Some(rest) = s.strip_prefix("~/") {
            if let Some(home) = dirs::home_dir() {
                return home.join(rest);
            }
        } else if s == "~" {
            if let Some(home) = dirs::home_dir() {
                return home;
            }
        }
    }
    path.to_path_buf()
}

fn resolve_path(
    spec: &ToolSpec,
    context: &ToolExecutionContext,
    candidate: &Path,
    create: bool,
) -> Result<PathBuf, ToolDispatchError> {
    let jail = workspace_jail(&spec.name, context)?;
    // Strip any surrounding quotes the model may have added to the path argument.
    let normalized = candidate
        .to_str()
        .map(normalize_path_arg)
        .map(PathBuf::from)
        .unwrap_or_else(|| candidate.to_path_buf());
    let candidate = expand_tilde(&normalized);
    let absolute = if candidate.is_absolute() {
        candidate
    } else {
        context.session_cwd.join(&candidate)
    };
    let resolved = if create {
        context.policy.resolve_write_path(&jail, &absolute)
    } else {
        context.policy.resolve_read_path(&jail, &absolute)
    };
    resolved.map_err(|source| ToolDispatchError::SandboxViolation {
        tool: spec.name.clone(),
        source,
    })
}

fn run_command_with_timeout(
    tool_name: &str,
    timeout_ms: u64,
    command: &mut Command,
) -> Result<Output, ToolDispatchError> {
    let start = Instant::now();
    let mut child = command.spawn().map_err(|source| ToolDispatchError::Io {
        tool: tool_name.to_string(),
        source,
    })?;

    loop {
        if child
            .try_wait()
            .map_err(|source| ToolDispatchError::Io {
                tool: tool_name.to_string(),
                source,
            })?
            .is_some()
        {
            return child
                .wait_with_output()
                .map_err(|source| ToolDispatchError::Io {
                    tool: tool_name.to_string(),
                    source,
                });
        }

        if start.elapsed() >= Duration::from_millis(timeout_ms) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(ToolDispatchError::TimedOut {
                tool: tool_name.to_string(),
                timeout_ms,
            });
        }

        thread::sleep(Duration::from_millis(25));
    }
}

enum PatchAttempt {
    Applied(Output),
    Rejected(Output),
}

fn run_patch_attempt(
    tool_name: &str,
    _context: &ToolExecutionContext,
    cwd: &Path,
    patch: &str,
    strip_count: u8,
) -> Result<PatchAttempt, ToolDispatchError> {
    let mut command = Command::new("patch");
    command
        .current_dir(cwd)
        .arg(format!("-p{strip_count}"))
        .arg("--forward")
        .arg("--batch")
        .arg("--silent")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|source| ToolDispatchError::Io {
        tool: tool_name.to_string(),
        source,
    })?;

    if let Some(stdin) = child.stdin.as_mut() {
        stdin
            .write_all(patch.as_bytes())
            .map_err(|source| ToolDispatchError::Io {
                tool: tool_name.to_string(),
                source,
            })?;
    }
    let output = child
        .wait_with_output()
        .map_err(|source| ToolDispatchError::Io {
            tool: tool_name.to_string(),
            source,
        })?;
    if output.status.success() {
        Ok(PatchAttempt::Applied(output))
    } else {
        let git_output = run_git_apply_attempt(tool_name, cwd, patch, strip_count)?;
        if git_output.status.success() {
            Ok(PatchAttempt::Applied(git_output))
        } else {
            Ok(PatchAttempt::Rejected(git_output))
        }
    }
}

fn run_git_apply_attempt(
    tool_name: &str,
    cwd: &Path,
    patch: &str,
    strip_count: u8,
) -> Result<Output, ToolDispatchError> {
    let mut command = Command::new("git");
    command
        .current_dir(cwd)
        .arg("apply")
        .arg("--no-index")
        .arg("--recount")
        .arg("--inaccurate-eof")
        .arg(format!("-p{strip_count}"))
        .arg("-")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|source| ToolDispatchError::Io {
        tool: tool_name.to_string(),
        source,
    })?;

    if let Some(stdin) = child.stdin.as_mut() {
        stdin
            .write_all(patch.as_bytes())
            .map_err(|source| ToolDispatchError::Io {
                tool: tool_name.to_string(),
                source,
            })?;
    }

    child
        .wait_with_output()
        .map_err(|source| ToolDispatchError::Io {
            tool: tool_name.to_string(),
            source,
        })
}

fn normalize_unified_diff(patch: &str) -> String {
    let mut normalized = Vec::new();
    let mut in_hunk = false;

    for line in patch.lines() {
        let fixed = if line.starts_with("@@") {
            in_hunk = true;
            line.to_string()
        } else if in_hunk {
            if line.starts_with("--- ")
                || line.starts_with("+++ ")
                || line.starts_with("diff ")
                || line.starts_with("index ")
            {
                in_hunk = false;
                line.to_string()
            } else if line.starts_with('+')
                || line.starts_with('-')
                || line.starts_with(' ')
                || line.starts_with('\\')
                || line.is_empty()
            {
                line.to_string()
            } else {
                format!(" {line}")
            }
        } else {
            line.to_string()
        };
        normalized.push(fixed);
    }

    let mut output = normalized.join("\n");
    if !output.ends_with('\n') {
        output.push('\n');
    }
    output
}

fn workspace_jail(
    tool_name: &str,
    context: &ToolExecutionContext,
) -> Result<WorkspaceJail, ToolDispatchError> {
    WorkspaceJail::new(&context.workspace_root).map_err(|source| {
        ToolDispatchError::SandboxViolation {
            tool: tool_name.to_string(),
            source,
        }
    })
}

fn sandboxed_command(
    context: &ToolExecutionContext,
    jail: &WorkspaceJail,
    program: &str,
) -> Command {
    if let Some(profile) = context.policy.sandbox_exec_profile(jail) {
        let mut command = Command::new("/usr/bin/sandbox-exec");
        command.arg("-p").arg(profile).arg(program);
        command
    } else {
        Command::new(program)
    }
}

fn render_process_output(output: &Output) -> Value {
    json!({
        "ok": output.status.success(),
        "status": output.status.code(),
        "stdout": String::from_utf8_lossy(&output.stdout).to_string(),
        "stderr": String::from_utf8_lossy(&output.stderr).to_string(),
    })
}

fn extract_patch_paths(patch: &str) -> Vec<String> {
    patch
        .lines()
        .filter_map(|line| {
            if let Some(path) = line.strip_prefix("+++ ") {
                return Some(path.to_string());
            }
            if let Some(path) = line.strip_prefix("--- ") {
                return Some(path.to_string());
            }
            None
        })
        .map(|raw| {
            raw.split_whitespace()
                .next()
                .unwrap_or_default()
                .to_string()
        })
        .filter(|path| !path.is_empty())
        .collect()
}

fn unix_secs_to_iso(secs: u64) -> String {
    // Minimal RFC 3339 / ISO 8601 formatter without external crates.
    const SECS_PER_MIN: u64 = 60;
    const SECS_PER_HOUR: u64 = 3600;
    const SECS_PER_DAY: u64 = 86400;

    let days_since_epoch = secs / SECS_PER_DAY;
    let time_of_day = secs % SECS_PER_DAY;
    let hour = time_of_day / SECS_PER_HOUR;
    let minute = (time_of_day % SECS_PER_HOUR) / SECS_PER_MIN;
    let second = time_of_day % SECS_PER_MIN;

    // Civil-date algorithm (Gregorian calendar) from Howard Hinnant.
    let z = days_since_epoch as i64 + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };

    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        y, m, d, hour, minute, second
    )
}

fn normalize_patch_path(path: &str) -> &Path {
    let cleaned = path
        .strip_prefix("a/")
        .or_else(|| path.strip_prefix("b/"))
        .unwrap_or(path);
    Path::new(cleaned)
}

fn deserialize_boolish_opt<'de, D>(deserializer: D) -> Result<Option<bool>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Boolish {
        Bool(bool),
        String(String),
    }

    let value = Option::<Boolish>::deserialize(deserializer)?;
    Ok(match value {
        None => None,
        Some(Boolish::Bool(value)) => Some(value),
        Some(Boolish::String(value)) => match value.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" => Some(true),
            "false" | "0" | "no" => Some(false),
            _ => None,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use grok_sandbox_macos::ApprovalPolicy;
    use tempfile::tempdir;

    fn context(root: &Path) -> ToolExecutionContext {
        ToolExecutionContext {
            workspace_root: root.to_path_buf(),
            session_cwd: root.to_path_buf(),
            policy: SandboxPolicy::new(SandboxMode::WorkspaceWrite, ApprovalPolicy::Never, false),
            mode: CollaborationMode::Default,
        }
    }

    #[test]
    fn rejects_oversized_output_limit() {
        let config = ToolBoundaryConfig {
            max_input_bytes: 1,
            max_output_bytes: (4 * 1024 * 1024) + 1,
            timeout_ms: 1,
            schema: ToolSchema::JsonObject,
            exact_schema_required: true,
        };

        assert!(matches!(
            config.validate(),
            Err(ToolConfigError::BoundaryTooLarge {
                field: "max_output_bytes",
                ..
            })
        ));
    }

    #[test]
    fn shell_command_executes_and_captures_stdout() {
        let temp = tempdir().unwrap();
        let dispatcher = ToolDispatcher::default();
        let result = dispatcher
            .dispatch(
                &ToolCallRequest {
                    tool_name: "shell_command".to_string(),
                    arguments_json: json!({"command": "printf hello"}).to_string(),
                },
                &context(temp.path()),
            )
            .unwrap();
        assert_eq!(result.payload["stdout"], "hello");
        assert_eq!(result.payload["ok"], true);
    }

    #[test]
    fn shell_command_strips_extra_surrounding_quotes() {
        let temp = tempdir().unwrap();
        let dispatcher = ToolDispatcher::default();
        let result = dispatcher
            .dispatch(
                &ToolCallRequest {
                    tool_name: "shell_command".to_string(),
                    arguments_json: json!({"command": "\"printf hello\""}).to_string(),
                },
                &context(temp.path()),
            )
            .unwrap();
        assert_eq!(result.payload["stdout"], "hello");
        assert_eq!(result.payload["ok"], true);
    }

    #[test]
    fn file_write_and_read_round_trip() {
        let temp = tempdir().unwrap();
        let dispatcher = ToolDispatcher::default();
        dispatcher
            .dispatch(
                &ToolCallRequest {
                    tool_name: "file_write".to_string(),
                    arguments_json: json!({"path": "notes.txt", "content": "hello"}).to_string(),
                },
                &context(temp.path()),
            )
            .unwrap();
        let result = dispatcher
            .dispatch(
                &ToolCallRequest {
                    tool_name: "file_read".to_string(),
                    arguments_json: json!({"path": "notes.txt"}).to_string(),
                },
                &context(temp.path()),
            )
            .unwrap();
        assert_eq!(result.payload["content"], "hello");
    }

    #[test]
    fn file_read_strips_extra_surrounding_quotes_on_path() {
        let temp = tempdir().unwrap();
        fs::write(temp.path().join("notes.txt"), "hello").unwrap();
        let dispatcher = ToolDispatcher::default();
        let result = dispatcher
            .dispatch(
                &ToolCallRequest {
                    tool_name: "file_read".to_string(),
                    arguments_json: json!({"path": "\"notes.txt\""}).to_string(),
                },
                &context(temp.path()),
            )
            .unwrap();
        assert_eq!(result.payload["content"], "hello");
    }

    #[test]
    fn mutating_tool_requires_approval_under_on_request() {
        let temp = tempdir().unwrap();
        let dispatcher = ToolDispatcher::default();
        let mut ctx = context(temp.path());
        ctx.policy = SandboxPolicy::new(
            SandboxMode::WorkspaceWrite,
            ApprovalPolicy::OnRequest,
            false,
        );
        let err = dispatcher
            .dispatch(
                &ToolCallRequest {
                    tool_name: "file_write".to_string(),
                    arguments_json: json!({"path": "notes.txt", "content": "hello"}).to_string(),
                },
                &ctx,
            )
            .unwrap_err();
        assert!(matches!(err, ToolDispatchError::ApprovalRequired { .. }));
    }

    #[test]
    fn apply_patch_updates_workspace_file() {
        let temp = tempdir().unwrap();
        let file = temp.path().join("hello.txt");
        fs::write(&file, "hello\n").unwrap();
        let dispatcher = ToolDispatcher::default();
        let patch = "\
--- hello.txt\n\
+++ hello.txt\n\
@@ -1 +1 @@\n\
-hello\n\
+goodbye\n";
        dispatcher
            .dispatch(
                &ToolCallRequest {
                    tool_name: "apply_patch".to_string(),
                    arguments_json: json!({"patch": patch}).to_string(),
                },
                &context(temp.path()),
            )
            .unwrap();
        assert_eq!(fs::read_to_string(file).unwrap(), "goodbye\n");
    }

    #[test]
    fn apply_patch_normalizes_missing_context_prefixes() {
        let temp = tempdir().unwrap();
        let file = temp.path().join("hello.rs");
        fs::write(&file, "// hello\nfn main() {\n}\n").unwrap();
        let dispatcher = ToolDispatcher::default();
        let malformed_patch = "\
--- a/hello.rs\n\
+++ b/hello.rs\n\
@@ -1,3 +1,4 @@\n\
// hello\n\
fn main() {\n\
}\n\
+// patched\n";
        dispatcher
            .dispatch(
                &ToolCallRequest {
                    tool_name: "apply_patch".to_string(),
                    arguments_json: json!({"patch": malformed_patch}).to_string(),
                },
                &context(temp.path()),
            )
            .unwrap();
        assert_eq!(
            fs::read_to_string(file).unwrap(),
            "// hello\nfn main() {\n}\n// patched\n"
        );
    }

    #[test]
    fn patch_targets_cannot_escape_workspace() {
        let temp = tempdir().unwrap();
        let dispatcher = ToolDispatcher::default();
        let patch = "\
--- ../escape.txt\n\
+++ ../escape.txt\n\
@@ -0,0 +1 @@\n\
+oops\n";
        let err = dispatcher
            .dispatch(
                &ToolCallRequest {
                    tool_name: "apply_patch".to_string(),
                    arguments_json: json!({"patch": patch}).to_string(),
                },
                &context(temp.path()),
            )
            .unwrap_err();
        assert!(matches!(err, ToolDispatchError::SandboxViolation { .. }));
    }
}
