use anyhow::{Context, Result};
use grok_config::TrustLevel;
use grok_modes::CollaborationMode;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use time::format_description::well_known::Rfc3339;
use time::{Date, OffsetDateTime};
use uuid::Uuid;

#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionMetadata {
    pub session_id: Uuid,
    pub parent_session_id: Option<Uuid>,
    pub cwd: PathBuf,
    pub title: String,
    pub model: String,
    pub previous_response_id: Option<String>,
    pub mode: CollaborationMode,
    pub trust_state: TrustLevel,
    pub activated_skills: Vec<String>,
    pub approval_policy: String,
    pub sandbox_mode: String,
    pub auto_mode: bool,
    #[serde(default)]
    pub worktree_dir: Option<PathBuf>,
    #[serde(default)]
    pub lineage_depth: u8,
    #[serde(default)]
    pub agent_nickname: Option<String>,
    #[serde(default)]
    pub agent_role: Option<String>,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
}

impl SessionMetadata {
    pub fn new(
        cwd: PathBuf,
        title: impl Into<String>,
        model: impl Into<String>,
        mode: CollaborationMode,
        trust_state: TrustLevel,
    ) -> Self {
        let now = OffsetDateTime::now_utc();

        Self {
            session_id: Uuid::now_v7(),
            parent_session_id: None,
            cwd,
            title: title.into(),
            model: model.into(),
            previous_response_id: None,
            mode,
            trust_state,
            activated_skills: Vec::new(),
            approval_policy: "on-request".to_string(),
            sandbox_mode: "workspace-write".to_string(),
            auto_mode: false,
            worktree_dir: None,
            lineage_depth: 0,
            agent_nickname: None,
            agent_role: None,
            created_at: now,
            updated_at: now,
        }
    }

    pub fn touch(&mut self) {
        self.updated_at = OffsetDateTime::now_utc();
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MessageRole {
    Developer,
    User,
    Assistant,
}

impl MessageRole {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Developer => "developer",
            Self::User => "user",
            Self::Assistant => "assistant",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ConversationMessage {
    pub role: MessageRole,
    pub content: String,
    #[serde(default)]
    pub attachments: Vec<FileAttachment>,
    pub created_at: OffsetDateTime,
}

impl ConversationMessage {
    pub fn new(role: MessageRole, content: impl Into<String>) -> Self {
        Self {
            role,
            content: content.into(),
            attachments: Vec::new(),
            created_at: OffsetDateTime::now_utc(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FileAttachment {
    pub mention: String,
    pub path: String,
    #[serde(default)]
    pub media_type: String,
    #[serde(default)]
    pub size_bytes: u64,
    #[serde(default)]
    pub uploaded_file_id: Option<String>,
    pub content: String,
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StoredSession {
    pub metadata: SessionMetadata,
    #[serde(default)]
    pub messages: Vec<ConversationMessage>,
}

impl StoredSession {
    pub fn new(metadata: SessionMetadata) -> Self {
        Self {
            metadata,
            messages: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RedactionMarker {
    pub field: String,
    pub strategy: RedactionStrategy,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RedactionStrategy {
    Drop,
    PartialMask,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PersistenceEnvelope<T> {
    pub payload: T,
    #[serde(default)]
    pub redactions: Vec<RedactionMarker>,
}

pub trait Redactor {
    fn redact_session_metadata(
        &self,
        metadata: &SessionMetadata,
    ) -> Result<PersistenceEnvelope<SessionMetadata>>;

    fn redact_map(
        &self,
        values: &BTreeMap<String, String>,
    ) -> Result<PersistenceEnvelope<BTreeMap<String, String>>>;
}

#[derive(Debug, Default, Clone, Copy)]
pub struct DefaultRedactor;

impl Redactor for DefaultRedactor {
    fn redact_session_metadata(
        &self,
        metadata: &SessionMetadata,
    ) -> Result<PersistenceEnvelope<SessionMetadata>> {
        Ok(PersistenceEnvelope {
            payload: metadata.clone(),
            redactions: Vec::new(),
        })
    }

    fn redact_map(
        &self,
        values: &BTreeMap<String, String>,
    ) -> Result<PersistenceEnvelope<BTreeMap<String, String>>> {
        let mut payload = values.clone();
        let mut redactions = Vec::new();

        for key in [
            "api_key",
            "authorization",
            "token",
            "refresh_token",
            "id_token",
        ] {
            if payload.contains_key(key) {
                payload.insert(key.to_string(), "<redacted>".to_string());
                redactions.push(RedactionMarker {
                    field: key.to_string(),
                    strategy: RedactionStrategy::PartialMask,
                });
            }
        }

        Ok(PersistenceEnvelope {
            payload,
            redactions,
        })
    }
}

pub fn prepare_session_metadata_for_persistence<R: Redactor>(
    redactor: &R,
    metadata: &SessionMetadata,
) -> Result<PersistenceEnvelope<SessionMetadata>> {
    redactor.redact_session_metadata(metadata)
}

pub fn prepare_json_for_persistence<R: Redactor>(
    redactor: &R,
    values: &BTreeMap<String, String>,
) -> Result<Value> {
    let envelope = redactor.redact_map(values)?;
    Ok(serde_json::to_value(envelope)?)
}

#[derive(Debug, Clone)]
pub struct SessionStore<R = DefaultRedactor> {
    home: PathBuf,
    redactor: R,
}

impl Default for SessionStore<DefaultRedactor> {
    fn default() -> Self {
        Self {
            home: grok_home(),
            redactor: DefaultRedactor,
        }
    }
}

impl<R: Redactor> SessionStore<R> {
    pub fn new(home: PathBuf, redactor: R) -> Self {
        Self { home, redactor }
    }

    pub fn create_session(
        &self,
        cwd: PathBuf,
        title: impl Into<String>,
        model: impl Into<String>,
        mode: CollaborationMode,
        trust_state: TrustLevel,
    ) -> StoredSession {
        StoredSession::new(SessionMetadata::new(cwd, title, model, mode, trust_state))
    }

    pub fn save_session(&self, session: &StoredSession) -> Result<()> {
        fs::create_dir_all(self.session_index_dir())
            .with_context(|| format!("failed to create {}", self.session_index_dir().display()))?;

        let rendered =
            serde_json::to_vec_pretty(session).context("failed to serialize stored session")?;
        write_secure_file(
            &self.session_file_path(session.metadata.session_id),
            &rendered,
        )?;

        let redacted = prepare_session_metadata_for_persistence(&self.redactor, &session.metadata)?;
        let event = json!({
            "timestamp": session.metadata.updated_at.format(&Rfc3339)?,
            "session_id": session.metadata.session_id,
            "title": redacted.payload.title,
            "mode": redacted.payload.mode,
            "parent_session_id": session.metadata.parent_session_id,
            "message_count": session.messages.len(),
            "redactions": redacted.redactions,
        });
        self.append_rollout_event(&session.metadata, &event)?;
        Ok(())
    }

    pub fn load_session(&self, session_id: Uuid) -> Result<StoredSession> {
        let path = self.session_file_path(session_id);
        let raw = fs::read_to_string(&path)
            .with_context(|| format!("failed to read {}", path.display()))?;
        let session = serde_json::from_str(&raw)
            .with_context(|| format!("failed to parse {}", path.display()))?;
        Ok(session)
    }

    pub fn load_most_recent_session(&self) -> Result<Option<StoredSession>> {
        let recent = self.list_recent_sessions(1)?;
        if let Some(metadata) = recent.into_iter().next() {
            return Ok(Some(self.load_session(metadata.session_id)?));
        }
        Ok(None)
    }

    pub fn list_recent_sessions(&self, limit: usize) -> Result<Vec<SessionMetadata>> {
        if !self.session_index_dir().exists() {
            return Ok(Vec::new());
        }

        let mut items = Vec::new();
        for entry in fs::read_dir(self.session_index_dir())
            .with_context(|| format!("failed to read {}", self.session_index_dir().display()))?
        {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
                continue;
            }
            let raw = fs::read_to_string(&path)
                .with_context(|| format!("failed to read {}", path.display()))?;
            let session: StoredSession = serde_json::from_str(&raw)
                .with_context(|| format!("failed to parse {}", path.display()))?;
            items.push(session.metadata);
        }

        items.sort_by(|left, right| right.updated_at.cmp(&left.updated_at));
        if items.len() > limit {
            items.truncate(limit);
        }
        Ok(items)
    }

    pub fn fork_session(&self, source: &StoredSession) -> StoredSession {
        let mut fork = source.clone();
        let now = OffsetDateTime::now_utc();
        fork.metadata.parent_session_id = Some(source.metadata.session_id);
        fork.metadata.session_id = Uuid::now_v7();
        fork.metadata.title = format!("Forked from {}", source.metadata.session_id);
        fork.metadata.created_at = now;
        fork.metadata.updated_at = now;
        fork.metadata.previous_response_id = None;
        fork.metadata.worktree_dir = None;
        fork.metadata.lineage_depth = source.metadata.lineage_depth.saturating_add(1);
        fork.metadata.agent_nickname = None;
        fork.metadata.agent_role = None;
        fork
    }

    pub fn fork_session_with_worktree(&self, source: &StoredSession) -> Result<StoredSession> {
        let mut fork = self.fork_session(source);
        if let Some(worktree_dir) =
            ensure_git_worktree(&self.home, &source.metadata.cwd, fork.metadata.session_id)?
        {
            fork.metadata.cwd = preserve_relative_cwd(&source.metadata.cwd, &worktree_dir)?;
            fork.metadata.worktree_dir = Some(worktree_dir);
        }
        Ok(fork)
    }

    pub fn annotate_agent(
        &self,
        session: &mut StoredSession,
        nickname: Option<String>,
        role: Option<String>,
    ) {
        session.metadata.agent_nickname = nickname;
        session.metadata.agent_role = role;
        session.metadata.touch();
    }

    pub fn list_child_sessions(&self, parent_session_id: Uuid) -> Result<Vec<SessionMetadata>> {
        let mut items = self
            .list_recent_sessions(usize::MAX)?
            .into_iter()
            .filter(|session| session.parent_session_id == Some(parent_session_id))
            .collect::<Vec<_>>();
        items.sort_by(|left, right| right.updated_at.cmp(&left.updated_at));
        Ok(items)
    }

    pub fn append_message(
        &self,
        session: &mut StoredSession,
        role: MessageRole,
        content: impl Into<String>,
    ) -> Result<()> {
        self.append_message_with_attachments(session, role, content, Vec::new())
    }

    pub fn append_message_with_attachments(
        &self,
        session: &mut StoredSession,
        role: MessageRole,
        content: impl Into<String>,
        attachments: Vec<FileAttachment>,
    ) -> Result<()> {
        let content = content.into();
        let mut message = ConversationMessage::new(role, content.clone());
        message.attachments = attachments.clone();
        session.messages.push(message);
        session.metadata.touch();

        if role == MessageRole::User {
            self.append_history_entry(session.metadata.session_id, &content)?;
        }

        let event = json!({
            "timestamp": session.metadata.updated_at.format(&Rfc3339)?,
            "session_id": session.metadata.session_id,
            "role": role.as_str(),
            "content": content,
            "attachments": attachments,
        });
        self.append_rollout_event(&session.metadata, &event)?;
        Ok(())
    }

    pub fn set_previous_response_id(
        &self,
        session: &mut StoredSession,
        previous_response_id: Option<String>,
    ) {
        session.metadata.previous_response_id = previous_response_id;
        session.metadata.touch();
    }

    pub fn record_event(
        &self,
        session: &mut StoredSession,
        event_type: &str,
        payload: Value,
    ) -> Result<()> {
        session.metadata.touch();
        let event = json!({
            "timestamp": session.metadata.updated_at.format(&Rfc3339)?,
            "session_id": session.metadata.session_id,
            "type": event_type,
            "payload": payload,
        });
        self.append_rollout_event(&session.metadata, &event)
    }

    pub fn append_event(&self, session: &mut StoredSession, event: &Value) -> Result<()> {
        session.metadata.touch();
        self.append_rollout_event(&session.metadata, event)
    }

    fn append_history_entry(&self, session_id: Uuid, prompt: &str) -> Result<()> {
        if let Some(parent) = history_path().parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("failed to create {}", parent.display()))?;
        }

        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(history_path())
            .with_context(|| format!("failed to open {}", history_path().display()))?;
        writeln!(
            file,
            "{}",
            serde_json::to_string(&json!({
                "timestamp": OffsetDateTime::now_utc().format(&Rfc3339)?,
                "session_id": session_id,
                "prompt": prompt,
            }))?
        )
        .with_context(|| format!("failed to append {}", history_path().display()))?;
        Ok(())
    }

    fn append_rollout_event(&self, metadata: &SessionMetadata, event: &Value) -> Result<()> {
        let path = self.rollout_path(metadata);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("failed to create {}", parent.display()))?;
        }
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .with_context(|| format!("failed to open {}", path.display()))?;
        writeln!(file, "{}", serde_json::to_string(event)?)
            .with_context(|| format!("failed to append {}", path.display()))?;
        Ok(())
    }

    fn session_index_dir(&self) -> PathBuf {
        self.home.join("sessions").join("by-id")
    }

    fn session_file_path(&self, session_id: Uuid) -> PathBuf {
        self.session_index_dir().join(format!("{session_id}.json"))
    }

    fn rollout_path(&self, metadata: &SessionMetadata) -> PathBuf {
        let (year, month, day) = date_parts(metadata.created_at.date());
        self.home
            .join("sessions")
            .join(format!("{year:04}"))
            .join(format!("{month:02}"))
            .join(format!("{day:02}"))
            .join(format!("rollout-{}.jsonl", metadata.session_id))
    }
}

fn date_parts(date: Date) -> (i32, u8, u8) {
    let month: u8 = date.month().into();
    (date.year(), month, date.day())
}

fn write_secure_file(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create {}", parent.display()))?;
    }

    #[cfg(unix)]
    let mut file = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .mode(0o600)
        .open(path)
        .with_context(|| format!("failed to open {}", path.display()))?;

    #[cfg(not(unix))]
    let mut file = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(path)
        .with_context(|| format!("failed to open {}", path.display()))?;

    file.write_all(bytes)
        .with_context(|| format!("failed to write {}", path.display()))?;
    file.flush()
        .with_context(|| format!("failed to flush {}", path.display()))?;
    Ok(())
}

fn ensure_git_worktree(
    home: &Path,
    source_cwd: &Path,
    session_id: Uuid,
) -> Result<Option<PathBuf>> {
    let Some(repo_root) = ensure_repo_ready(source_cwd)? else {
        return Ok(None);
    };

    let worktree_dir = home.join("worktrees").join(session_id.to_string());
    if let Some(parent) = worktree_dir.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create {}", parent.display()))?;
    }

    let output = Command::new("git")
        .arg("-C")
        .arg(&repo_root)
        .arg("worktree")
        .arg("add")
        .arg("--detach")
        .arg(&worktree_dir)
        .arg("HEAD")
        .output()
        .with_context(|| format!("failed to run git worktree add in {}", repo_root.display()))?;
    if !output.status.success() {
        anyhow::bail!(
            "git worktree add failed for {}: {}",
            repo_root.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }

    Ok(Some(worktree_dir))
}

fn repo_has_head_commit(repo_root: &Path) -> Result<bool> {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo_root)
        .args(["rev-parse", "--verify", "HEAD"])
        .output()
        .with_context(|| format!("failed to verify HEAD in {}", repo_root.display()))?;
    Ok(output.status.success())
}

fn bootstrap_repo_commit(repo_root: &Path) -> Result<()> {
    let add = Command::new("git")
        .arg("-C")
        .arg(repo_root)
        .arg("add")
        .arg("-A")
        .output()
        .with_context(|| format!("failed to stage files in {}", repo_root.display()))?;
    if !add.status.success() {
        anyhow::bail!(
            "git add failed in {}: {}",
            repo_root.display(),
            String::from_utf8_lossy(&add.stderr).trim()
        );
    }

    let config_name = Command::new("git")
        .arg("-C")
        .arg(repo_root)
        .args(["config", "user.name", "Grok CLI"])
        .output()
        .with_context(|| {
            format!(
                "failed to configure git user.name in {}",
                repo_root.display()
            )
        })?;
    if !config_name.status.success() {
        anyhow::bail!(
            "git config user.name failed in {}: {}",
            repo_root.display(),
            String::from_utf8_lossy(&config_name.stderr).trim()
        );
    }

    let config_email = Command::new("git")
        .arg("-C")
        .arg(repo_root)
        .args(["config", "user.email", "grok-cli@local"])
        .output()
        .with_context(|| {
            format!(
                "failed to configure git user.email in {}",
                repo_root.display()
            )
        })?;
    if !config_email.status.success() {
        anyhow::bail!(
            "git config user.email failed in {}: {}",
            repo_root.display(),
            String::from_utf8_lossy(&config_email.stderr).trim()
        );
    }

    let commit = Command::new("git")
        .arg("-C")
        .arg(repo_root)
        .args([
            "commit",
            "--allow-empty",
            "-m",
            "Initialize Grok CLI workspace",
        ])
        .output()
        .with_context(|| {
            format!(
                "failed to create initial git commit in {}",
                repo_root.display()
            )
        })?;
    if !commit.status.success() {
        anyhow::bail!(
            "git commit failed in {}: {}",
            repo_root.display(),
            String::from_utf8_lossy(&commit.stderr).trim()
        );
    }

    Ok(())
}

fn ensure_repo_ready(source_cwd: &Path) -> Result<Option<PathBuf>> {
    if let Some(repo_root) = git_toplevel(source_cwd)? {
        if !repo_has_head_commit(&repo_root)? {
            bootstrap_repo_commit(&repo_root)?;
        }
        return Ok(Some(repo_root));
    }

    let init = Command::new("git")
        .arg("-C")
        .arg(source_cwd)
        .arg("init")
        .output()
        .with_context(|| format!("failed to initialize git repo in {}", source_cwd.display()))?;
    if !init.status.success() {
        anyhow::bail!(
            "git init failed in {}: {}",
            source_cwd.display(),
            String::from_utf8_lossy(&init.stderr).trim()
        );
    }

    let repo_root = git_toplevel(source_cwd)?
        .context("git init succeeded but repository root could not be resolved")?;
    bootstrap_repo_commit(&repo_root)?;
    Ok(Some(repo_root))
}

fn git_toplevel(source_cwd: &Path) -> Result<Option<PathBuf>> {
    let output = Command::new("git")
        .arg("-C")
        .arg(source_cwd)
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .with_context(|| format!("failed to run git rev-parse in {}", source_cwd.display()))?;
    if !output.status.success() {
        return Ok(None);
    }

    let root = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if root.is_empty() {
        return Ok(None);
    }
    Ok(Some(PathBuf::from(root)))
}

fn preserve_relative_cwd(source_cwd: &Path, worktree_dir: &Path) -> Result<PathBuf> {
    let Some(repo_root) = git_toplevel(source_cwd)? else {
        return Ok(worktree_dir.to_path_buf());
    };
    let relative = source_cwd
        .strip_prefix(&repo_root)
        .unwrap_or_else(|_| Path::new(""));
    Ok(worktree_dir.join(relative))
}

pub fn grok_home() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".grok")
}

pub fn history_path() -> PathBuf {
    grok_home().join("history.jsonl")
}

pub fn sessions_root() -> PathBuf {
    grok_home().join("sessions")
}

pub fn worktrees_root() -> PathBuf {
    grok_home().join("worktrees")
}

pub fn sqlite_path() -> PathBuf {
    grok_home().join("state.sqlite")
}

pub fn models_cache_path() -> PathBuf {
    grok_home().join("models_cache.json")
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn default_redactor_masks_known_secret_keys() {
        let mut values = BTreeMap::new();
        values.insert("api_key".to_string(), "xai-secret".to_string());
        values.insert("token".to_string(), "abc123".to_string());
        values.insert("safe".to_string(), "value".to_string());

        let envelope = DefaultRedactor.redact_map(&values).unwrap();

        assert_eq!(envelope.payload["api_key"], "<redacted>");
        assert_eq!(envelope.payload["token"], "<redacted>");
        assert_eq!(envelope.payload["safe"], "value");
        assert_eq!(envelope.redactions.len(), 2);
    }

    #[test]
    fn store_saves_and_loads_session() {
        let temp = tempdir().unwrap();
        let store = SessionStore::new(temp.path().to_path_buf(), DefaultRedactor);
        let mut session = store.create_session(
            PathBuf::from("/tmp/project"),
            "Test session",
            "model",
            CollaborationMode::Default,
            TrustLevel::Trusted,
        );
        store
            .append_message(&mut session, MessageRole::User, "hello")
            .unwrap();
        store.save_session(&session).unwrap();

        let loaded = store.load_session(session.metadata.session_id).unwrap();
        assert_eq!(loaded.metadata.session_id, session.metadata.session_id);
        assert_eq!(loaded.messages.len(), 1);
        assert_eq!(loaded.messages[0].content, "hello");
    }
}
