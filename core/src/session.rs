use crate::collaboration::CollaborationMode;
use crate::skill::ActivatedSkill;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SessionId(Uuid);

impl SessionId {
    pub fn new() -> Self {
        Self(Uuid::now_v7())
    }

    pub fn from_uuid(uuid: Uuid) -> Self {
        Self(uuid)
    }

    pub fn as_uuid(self) -> Uuid {
        self.0
    }
}

impl Default for SessionId {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TrustLevel {
    Trusted,
    Untrusted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionLineage {
    pub parent: Option<SessionId>,
    pub depth: u8,
    pub agent_nickname: Option<String>,
    pub agent_role: Option<String>,
}

impl Default for SessionLineage {
    fn default() -> Self {
        Self {
            parent: None,
            depth: 0,
            agent_nickname: None,
            agent_role: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionMetadata {
    pub id: SessionId,
    pub title: String,
    pub cwd: String,
    pub model: String,
    pub mode: CollaborationMode,
    pub trust_level: TrustLevel,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
    pub previous_response_id: Option<String>,
    pub approval_policy: String,
    pub sandbox_mode: String,
    pub activated_skills: Vec<ActivatedSkill>,
    pub lineage: SessionLineage,
}

impl SessionMetadata {
    pub fn new(title: impl Into<String>, cwd: impl Into<String>, model: impl Into<String>) -> Self {
        let now = OffsetDateTime::now_utc();
        Self {
            id: SessionId::new(),
            title: title.into(),
            cwd: cwd.into(),
            model: model.into(),
            mode: CollaborationMode::Default,
            trust_level: TrustLevel::Untrusted,
            created_at: now,
            updated_at: now,
            previous_response_id: None,
            approval_policy: "on-request".to_string(),
            sandbox_mode: "workspace-write".to_string(),
            activated_skills: Vec::new(),
            lineage: SessionLineage::default(),
        }
    }

    pub fn is_trusted(&self) -> bool {
        matches!(self.trust_level, TrustLevel::Trusted)
    }

    pub fn activated_skill(&self, skill_name: &str) -> Option<&ActivatedSkill> {
        self.activated_skills
            .iter()
            .find(|skill| skill.name == skill_name)
    }

    pub fn touch(&mut self) {
        self.updated_at = OffsetDateTime::now_utc();
    }
}
