use crate::collaboration::CollaborationMode;
use crate::collaboration::ToolActionKind;
use crate::model::ModelCatalog;
use crate::session::SessionMetadata;
use crate::session::TrustLevel;
use crate::skill::ActivatedSkill;
use crate::skill::SkillCatalogEntry;
use crate::turn::{PromptInput, SessionCommand, SessionTransition, TurnRequest};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum RuntimeError {
    #[error("unknown model slug: {0}")]
    UnknownModel(String),
    #[error("unknown skill: {0}")]
    UnknownSkill(String),
    #[error("auto mode requires a trusted session")]
    AutoModeRequiresTrustedSession,
    #[error("tool action {action:?} is blocked while in {mode:?} mode")]
    ToolActionBlocked {
        mode: CollaborationMode,
        action: ToolActionKind,
    },
}

pub trait SessionStore {
    fn save_session(&mut self, session: &SessionMetadata) -> Result<(), RuntimeError>;
}

pub trait ToolSurface {
    fn lookup_skill(&self, skill_name: &str) -> Option<SkillCatalogEntry>;
}

pub trait TrustPolicy {
    fn allow_auto_mode(&self, trust_level: TrustLevel) -> Result<(), RuntimeError>;
}

#[derive(Debug, Clone, Copy, Default)]
pub struct DefaultTrustPolicy;

impl TrustPolicy for DefaultTrustPolicy {
    fn allow_auto_mode(&self, _trust_level: TrustLevel) -> Result<(), RuntimeError> {
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct MutationGuard;

impl MutationGuard {
    pub fn ensure_tool_allowed(
        mode: CollaborationMode,
        action: ToolActionKind,
    ) -> Result<(), RuntimeError> {
        if mode == CollaborationMode::Plan && action == ToolActionKind::Mutating {
            return Err(RuntimeError::ToolActionBlocked { mode, action });
        }

        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct AgentRuntime {
    models: ModelCatalog,
}

impl Default for AgentRuntime {
    fn default() -> Self {
        Self {
            models: ModelCatalog::default(),
        }
    }
}

impl AgentRuntime {
    pub fn models(&self) -> &ModelCatalog {
        &self.models
    }

    pub fn apply_turn_command<T: ToolSurface, P: TrustPolicy>(
        &self,
        session: &mut SessionMetadata,
        tools: &T,
        trust_policy: &P,
        request: &TurnRequest,
    ) -> Result<SessionTransition, RuntimeError> {
        if request.overrides.auto_mode {
            trust_policy.allow_auto_mode(session.trust_level)?;
            session.approval_policy = "never".to_string();
            session.sandbox_mode = "danger-full-access".to_string();
        }

        if let Some(model) = &request.overrides.model {
            self.ensure_model(model)?;
            session.model = model.clone();
        }

        if let Some(policy) = &request.overrides.approval_policy {
            session.approval_policy = policy.clone();
        }

        if let Some(sandbox) = &request.overrides.sandbox_mode {
            session.sandbox_mode = sandbox.clone();
        }

        match &request.input {
            PromptInput::Text(_) => {
                session.mode = request.mode;
            }
            PromptInput::Command(command) => {
                self.apply_session_command(session, tools, command)?;
            }
        }

        session.touch();

        Ok(SessionTransition {
            mode: session.mode,
            model: session.model.clone(),
            approval_policy: session.approval_policy.clone(),
            sandbox_mode: session.sandbox_mode.clone(),
        })
    }

    fn apply_session_command<T: ToolSurface>(
        &self,
        session: &mut SessionMetadata,
        tools: &T,
        command: &SessionCommand,
    ) -> Result<(), RuntimeError> {
        match command {
            SessionCommand::SetModel { slug } => {
                self.ensure_model(slug)?;
                session.model = slug.clone();
            }
            SessionCommand::ActivateSkill { skill_name } => {
                let skill = tools
                    .lookup_skill(skill_name)
                    .ok_or_else(|| RuntimeError::UnknownSkill(skill_name.clone()))?;

                if session.activated_skill(skill_name).is_none() {
                    session.activated_skills.push(ActivatedSkill {
                        name: skill.name,
                        path: skill.path,
                        activated_by_user: true,
                    });
                }
            }
            SessionCommand::EnterPlanMode => {
                session.mode = CollaborationMode::Plan;
            }
            SessionCommand::ExitPlanMode => {
                session.mode = CollaborationMode::Default;
            }
        }

        Ok(())
    }

    fn ensure_model(&self, slug: &str) -> Result<(), RuntimeError> {
        self.models
            .by_slug(slug)
            .map(|_| ())
            .ok_or_else(|| RuntimeError::UnknownModel(slug.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::turn::ExecutionOverrides;

    struct FakeTools;

    impl ToolSurface for FakeTools {
        fn lookup_skill(&self, skill_name: &str) -> Option<SkillCatalogEntry> {
            (skill_name == "doc").then(|| SkillCatalogEntry {
                name: "doc".to_string(),
                description: "Documentation helper".to_string(),
                path: "/tmp/skills/doc/SKILL.md".to_string(),
            })
        }
    }

    #[test]
    fn auto_mode_forces_unsafe_execution_defaults() {
        let runtime = AgentRuntime::default();
        let tools = FakeTools;
        let trust_policy = DefaultTrustPolicy;
        let mut session = SessionMetadata::new(
            "hello",
            "/tmp",
            "grok-4.20-experimental-beta-0304-reasoning",
        );
        session.trust_level = TrustLevel::Trusted;

        let request = TurnRequest {
            mode: CollaborationMode::Default,
            input: PromptInput::Text("hi".to_string()),
            overrides: ExecutionOverrides {
                auto_mode: true,
                ..ExecutionOverrides::default()
            },
        };

        let transition = runtime
            .apply_turn_command(&mut session, &tools, &trust_policy, &request)
            .expect("turn applies");

        assert_eq!(transition.approval_policy, "never");
        assert_eq!(transition.sandbox_mode, "danger-full-access");
    }

    #[test]
    fn activating_a_known_skill_persists_it_in_session_state() {
        let runtime = AgentRuntime::default();
        let tools = FakeTools;
        let trust_policy = DefaultTrustPolicy;
        let mut session = SessionMetadata::new(
            "hello",
            "/tmp",
            "grok-4.20-experimental-beta-0304-reasoning",
        );

        let request = TurnRequest {
            mode: CollaborationMode::Default,
            input: PromptInput::Command(SessionCommand::ActivateSkill {
                skill_name: "doc".to_string(),
            }),
            overrides: ExecutionOverrides::default(),
        };

        runtime
            .apply_turn_command(&mut session, &tools, &trust_policy, &request)
            .expect("skill applies");

        assert_eq!(session.activated_skills.len(), 1);
        assert_eq!(session.activated_skills[0].name, "doc");
        assert_eq!(session.activated_skills[0].path, "/tmp/skills/doc/SKILL.md");
    }

    #[test]
    fn plan_mode_transition_is_explicit() {
        let runtime = AgentRuntime::default();
        let tools = FakeTools;
        let trust_policy = DefaultTrustPolicy;
        let mut session = SessionMetadata::new(
            "hello",
            "/tmp",
            "grok-4.20-experimental-beta-0304-reasoning",
        );

        let request = TurnRequest {
            mode: CollaborationMode::Default,
            input: PromptInput::Command(SessionCommand::EnterPlanMode),
            overrides: ExecutionOverrides::default(),
        };

        let transition = runtime
            .apply_turn_command(&mut session, &tools, &trust_policy, &request)
            .expect("plan applies");

        assert_eq!(transition.mode, CollaborationMode::Plan);
    }

    #[test]
    fn auto_mode_is_allowed_for_untrusted_sessions() {
        let runtime = AgentRuntime::default();
        let tools = FakeTools;
        let trust_policy = DefaultTrustPolicy;
        let mut session = SessionMetadata::new(
            "hello",
            "/tmp",
            "grok-4.20-experimental-beta-0304-reasoning",
        );

        let request = TurnRequest {
            mode: CollaborationMode::Default,
            input: PromptInput::Text("hi".to_string()),
            overrides: ExecutionOverrides {
                auto_mode: true,
                ..ExecutionOverrides::default()
            },
        };

        let transition = runtime
            .apply_turn_command(&mut session, &tools, &trust_policy, &request)
            .expect("untrusted auto mode should now succeed");

        assert_eq!(transition.approval_policy, "never");
        assert_eq!(transition.sandbox_mode, "danger-full-access");
    }

    #[test]
    fn mutation_guard_blocks_mutating_actions_in_plan_mode() {
        let error =
            MutationGuard::ensure_tool_allowed(CollaborationMode::Plan, ToolActionKind::Mutating)
                .expect_err("mutating tool should be blocked");

        assert!(matches!(
            error,
            RuntimeError::ToolActionBlocked {
                mode: CollaborationMode::Plan,
                action: ToolActionKind::Mutating
            }
        ));
    }

    #[test]
    fn activating_same_skill_twice_does_not_duplicate_session_state() {
        let runtime = AgentRuntime::default();
        let tools = FakeTools;
        let trust_policy = DefaultTrustPolicy;
        let mut session = SessionMetadata::new(
            "hello",
            "/tmp",
            "grok-4.20-experimental-beta-0304-reasoning",
        );

        let request = TurnRequest {
            mode: CollaborationMode::Default,
            input: PromptInput::Command(SessionCommand::ActivateSkill {
                skill_name: "doc".to_string(),
            }),
            overrides: ExecutionOverrides::default(),
        };

        runtime
            .apply_turn_command(&mut session, &tools, &trust_policy, &request)
            .expect("first activation succeeds");
        runtime
            .apply_turn_command(&mut session, &tools, &trust_policy, &request)
            .expect("second activation is idempotent");

        assert_eq!(session.activated_skills.len(), 1);
    }
}
