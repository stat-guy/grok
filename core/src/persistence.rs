use crate::session::{SessionMetadata, TrustLevel};
use crate::skill::ActivatedSkill;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

pub trait Redactor {
    fn redact(&self, field: &'static str, value: &str) -> String;
}

#[derive(Debug, Default, Clone, Copy)]
pub struct NoopRedactor;

impl Redactor for NoopRedactor {
    fn redact(&self, _field: &'static str, value: &str) -> String {
        value.to_string()
    }
}

pub trait PersistableRecord {
    type Persisted;

    fn to_persisted<R: Redactor>(&self, redactor: &R) -> Self::Persisted;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersistedSessionMetadata {
    pub id: String,
    pub title: String,
    pub cwd: String,
    pub model: String,
    pub mode: String,
    pub trust_level: TrustLevel,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
    pub previous_response_id: Option<String>,
    pub approval_policy: String,
    pub sandbox_mode: String,
    pub activated_skills: Vec<ActivatedSkill>,
}

impl PersistableRecord for SessionMetadata {
    type Persisted = PersistedSessionMetadata;

    fn to_persisted<R: Redactor>(&self, redactor: &R) -> Self::Persisted {
        PersistedSessionMetadata {
            id: self.id.as_uuid().to_string(),
            title: redactor.redact("session.title", &self.title),
            cwd: redactor.redact("session.cwd", &self.cwd),
            model: self.model.clone(),
            mode: self.mode.as_str().to_string(),
            trust_level: self.trust_level,
            created_at: self.created_at,
            updated_at: self.updated_at,
            previous_response_id: self
                .previous_response_id
                .as_ref()
                .map(|value| redactor.redact("session.previous_response_id", value)),
            approval_policy: self.approval_policy.clone(),
            sandbox_mode: self.sandbox_mode.clone(),
            activated_skills: self
                .activated_skills
                .iter()
                .map(|skill| ActivatedSkill {
                    name: redactor.redact("skill.name", &skill.name),
                    path: redactor.redact("skill.path", &skill.path),
                    activated_by_user: skill.activated_by_user,
                })
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::SessionMetadata;
    use crate::skill::ActivatedSkill;

    struct PrefixRedactor;

    impl Redactor for PrefixRedactor {
        fn redact(&self, field: &'static str, value: &str) -> String {
            format!("{field}:{value}")
        }
    }

    #[test]
    fn session_metadata_is_redacted_before_persistence() {
        let mut session = SessionMetadata::new(
            "secret project",
            "/Users/kairi/grok-cli-build",
            "grok-4.20-experimental-beta-0304-reasoning",
        );
        session.previous_response_id = Some("resp_123".to_string());
        session.activated_skills.push(ActivatedSkill {
            name: "doc".to_string(),
            path: "/tmp/skills/doc/SKILL.md".to_string(),
            activated_by_user: true,
        });

        let persisted = session.to_persisted(&PrefixRedactor);

        assert_eq!(persisted.title, "session.title:secret project");
        assert_eq!(persisted.cwd, "session.cwd:/Users/kairi/grok-cli-build");
        assert_eq!(
            persisted.previous_response_id,
            Some("session.previous_response_id:resp_123".to_string())
        );
        assert_eq!(persisted.activated_skills[0].name, "skill.name:doc");
        assert_eq!(
            persisted.activated_skills[0].path,
            "skill.path:/tmp/skills/doc/SKILL.md"
        );
    }
}
