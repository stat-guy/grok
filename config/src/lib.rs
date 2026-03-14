use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

pub const CONFIG_MODE: u32 = 0o600;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum ApprovalPolicy {
    Never,
    #[default]
    OnRequest,
    OnFailure,
}

impl ApprovalPolicy {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Never => "never",
            Self::OnRequest => "on-request",
            Self::OnFailure => "on-failure",
        }
    }
}

impl fmt::Display for ApprovalPolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum SandboxMode {
    ReadOnly,
    #[default]
    WorkspaceWrite,
    DangerFullAccess,
}

impl SandboxMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read-only",
            Self::WorkspaceWrite => "workspace-write",
            Self::DangerFullAccess => "danger-full-access",
        }
    }
}

impl fmt::Display for SandboxMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum TrustLevel {
    Trusted,
    #[default]
    Untrusted,
}

impl TrustLevel {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Trusted => "trusted",
            Self::Untrusted => "untrusted",
        }
    }
}

impl fmt::Display for TrustLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct XaiConfig {
    pub api_key: String,
    pub base_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelPresets {
    pub default: String,
    pub fast: String,
    pub research: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FeatureFlags {
    pub multi_agent: bool,
    pub shell_snapshot: bool,
    pub skills: bool,
    pub mcp: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentSettings {
    pub max_threads: usize,
    pub max_depth: usize,
    /// Maximum number of sequential tool-call turns per prompt. Raise this if the model
    /// needs more rounds to complete complex tasks (e.g. 16). Default: 16.
    #[serde(default = "AgentSettings::default_max_tool_turns")]
    pub max_tool_turns: usize,
}

impl AgentSettings {
    fn default_max_tool_turns() -> usize {
        16
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpServerConfig {
    pub url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ProjectConfig {
    #[serde(default)]
    pub trust_level: TrustLevel,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GrokConfig {
    pub model: String,
    pub reasoning_effort: String,
    pub personality: String,
    #[serde(default)]
    pub approval_policy: ApprovalPolicy,
    #[serde(default)]
    pub sandbox_mode: SandboxMode,
    pub xai: XaiConfig,
    pub models: ModelPresets,
    pub features: FeatureFlags,
    pub agents: AgentSettings,
    #[serde(default)]
    pub mcp_servers: BTreeMap<String, McpServerConfig>,
    #[serde(default)]
    pub projects: BTreeMap<String, ProjectConfig>,
}

impl Default for XaiConfig {
    fn default() -> Self {
        Self {
            api_key: "xai-...".to_string(),
            base_url: "https://api.x.ai/v1".to_string(),
        }
    }
}

impl Default for ModelPresets {
    fn default() -> Self {
        Self {
            default: "grok-4.20-experimental-beta-0304-reasoning".to_string(),
            fast: "grok-4.20-experimental-beta-0304-non-reasoning".to_string(),
            research: "grok-4.20-multi-agent-experimental-beta-0304".to_string(),
        }
    }
}

impl Default for FeatureFlags {
    fn default() -> Self {
        Self {
            multi_agent: true,
            shell_snapshot: true,
            skills: true,
            mcp: true,
        }
    }
}

impl Default for AgentSettings {
    fn default() -> Self {
        Self {
            max_threads: 8,
            max_depth: 2,
            max_tool_turns: Self::default_max_tool_turns(),
        }
    }
}

impl Default for GrokConfig {
    fn default() -> Self {
        let mut mcp_servers = BTreeMap::new();
        mcp_servers.insert(
            "xai_docs".to_string(),
            McpServerConfig {
                url: "https://docs.x.ai/api/mcp".to_string(),
            },
        );

        Self {
            model: "grok-4.20-experimental-beta-0304-reasoning".to_string(),
            reasoning_effort: "high".to_string(),
            personality: "pragmatic".to_string(),
            approval_policy: ApprovalPolicy::OnRequest,
            sandbox_mode: SandboxMode::WorkspaceWrite,
            xai: XaiConfig::default(),
            models: ModelPresets::default(),
            features: FeatureFlags::default(),
            agents: AgentSettings::default(),
            mcp_servers,
            projects: BTreeMap::new(),
        }
    }
}

impl GrokConfig {
    pub fn grok_home() -> PathBuf {
        dirs::home_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join(".grok")
    }

    pub fn path() -> PathBuf {
        Self::grok_home().join("config.toml")
    }

    pub fn load() -> Result<Self> {
        Self::load_from_path(&Self::path())
    }

    pub fn load_or_create() -> Result<Self> {
        let path = Self::path();
        if !path.exists() {
            let config = Self::default();
            save_to_path(&config, &path)?;
            return Ok(config);
        }

        Self::load_from_path(&path)
    }

    pub fn load_from_path(path: &Path) -> Result<Self> {
        if !path.exists() {
            bail!("config not found at {}", path.display());
        }

        enforce_config_permissions(path)?;

        let raw = fs::read_to_string(path)
            .with_context(|| format!("failed to read config at {}", path.display()))?;
        let config: Self = toml::from_str(&raw)
            .with_context(|| format!("failed to parse config at {}", path.display()))?;

        validate_loaded_config(&config, path)?;
        Ok(config)
    }

    pub fn save(&self) -> Result<()> {
        save_to_path(self, &Self::path())
    }

    pub fn validate_api_key(&self) -> Result<()> {
        validate_config(self, &Self::path())
    }

    pub fn trust_level_for(&self, cwd: &Path) -> Result<TrustLevel> {
        let canonical_cwd = cwd
            .canonicalize()
            .with_context(|| format!("failed to resolve cwd {}", cwd.display()))?;

        for (raw_path, project) in &self.projects {
            let project_path = PathBuf::from(raw_path);
            if !project_path.exists() {
                continue;
            }

            let canonical_project = project_path.canonicalize().with_context(|| {
                format!(
                    "failed to resolve configured project path {}",
                    project_path.display()
                )
            })?;

            if canonical_cwd == canonical_project || canonical_cwd.starts_with(&canonical_project) {
                return Ok(project.trust_level);
            }
        }

        Ok(TrustLevel::Untrusted)
    }
}

pub type Config = GrokConfig;

pub fn validate_config(config: &GrokConfig, path: &Path) -> Result<()> {
    validate_loaded_config(config, path)?;

    let api_key = config.xai.api_key.trim();
    if api_key.is_empty() || api_key == "xai-..." {
        bail!("xAI API key is missing from {}", path.display());
    }

    Ok(())
}

fn validate_loaded_config(config: &GrokConfig, path: &Path) -> Result<()> {
    if config.model.trim().is_empty() {
        bail!("model is missing from {}", path.display());
    }

    Ok(())
}

pub fn save_to_path(config: &GrokConfig, path: &Path) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create {}", parent.display()))?;
    }

    let rendered = toml::to_string_pretty(config).context("failed to render config")?;

    #[cfg(unix)]
    let mut file = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .mode(CONFIG_MODE)
        .open(path)
        .with_context(|| format!("failed to open {}", path.display()))?;

    #[cfg(not(unix))]
    let mut file = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(path)
        .with_context(|| format!("failed to open {}", path.display()))?;

    file.write_all(rendered.as_bytes())
        .with_context(|| format!("failed to write {}", path.display()))?;
    file.flush()
        .with_context(|| format!("failed to flush {}", path.display()))?;

    #[cfg(unix)]
    fs::set_permissions(path, fs::Permissions::from_mode(CONFIG_MODE))
        .with_context(|| format!("failed to set permissions on {}", path.display()))?;

    Ok(())
}

pub fn enforce_config_permissions(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        let metadata = fs::metadata(path)
            .with_context(|| format!("failed to read metadata for {}", path.display()))?;
        let mode = metadata.permissions().mode() & 0o777;

        if mode != CONFIG_MODE {
            bail!(
                "insecure permissions on {}: expected {:o}, found {:o}",
                path.display(),
                CONFIG_MODE,
                mode
            );
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blank_api_key_is_rejected() {
        let mut config = GrokConfig::default();
        config.xai.api_key = "   ".to_string();

        let err = validate_config(&config, Path::new("/tmp/config.toml")).unwrap_err();
        assert!(err.to_string().contains("xAI API key is missing"));
    }
}
