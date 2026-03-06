use grok_core::{
    ActivatedSkill, AgentRuntime, CollaborationMode, DefaultTrustPolicy, ExecutionOverrides,
    MutationGuard, NoopRedactor, PersistableRecord, PromptInput, RuntimeError, SessionMetadata,
    SkillCatalogEntry, ToolActionKind, ToolSurface, TrustLevel, TurnRequest,
};

struct FakeTools;

impl ToolSurface for FakeTools {
    fn lookup_skill(&self, skill_name: &str) -> Option<SkillCatalogEntry> {
        (skill_name == "known-skill").then(|| SkillCatalogEntry {
            name: "known-skill".to_string(),
            description: "Known test skill".to_string(),
            path: "/tmp/skills/known-skill/SKILL.md".to_string(),
        })
    }
}

#[test]
fn auto_mode_is_allowed_for_untrusted_sessions() {
    let runtime = AgentRuntime::default();
    let tools = FakeTools;
    let trust_policy = DefaultTrustPolicy;
    let mut session = SessionMetadata::new(
        "session",
        "/tmp/project",
        "grok-4.20-experimental-beta-0304-reasoning",
    );
    session.trust_level = TrustLevel::Untrusted;

    let request = TurnRequest {
        mode: CollaborationMode::Default,
        input: PromptInput::Text("ship it".to_string()),
        overrides: ExecutionOverrides {
            auto_mode: true,
            ..ExecutionOverrides::default()
        },
    };

    let transition = runtime
        .apply_turn_command(&mut session, &tools, &trust_policy, &request)
        .expect("untrusted session should allow --auto");
    assert_eq!(transition.approval_policy, "never");
    assert_eq!(transition.sandbox_mode, "danger-full-access");
}

#[test]
fn plan_mode_blocks_mutating_tool_actions() {
    let error =
        MutationGuard::ensure_tool_allowed(CollaborationMode::Plan, ToolActionKind::Mutating)
            .expect_err("plan mode must block mutating tools");

    assert!(matches!(
        error,
        RuntimeError::ToolActionBlocked {
            mode: CollaborationMode::Plan,
            action: ToolActionKind::Mutating,
        }
    ));
}

#[test]
fn plan_mode_allows_read_only_tool_actions() {
    MutationGuard::ensure_tool_allowed(CollaborationMode::Plan, ToolActionKind::ReadOnly)
        .expect("read-only tools should remain available in plan mode");
}

#[test]
fn persisted_session_metadata_can_be_redacted() {
    struct FixedRedactor;

    impl grok_core::Redactor for FixedRedactor {
        fn redact(&self, field: &'static str, _value: &str) -> String {
            format!("<redacted:{field}>")
        }
    }

    let mut session = SessionMetadata::new(
        "sensitive title",
        "/Users/kairi/secret-project",
        "grok-4.20-experimental-beta-0304-reasoning",
    );
    session.previous_response_id = Some("resp_123".to_string());
    session.activated_skills.push(ActivatedSkill {
        name: "private-skill".to_string(),
        path: "/Users/kairi/.grok/skills/private-skill/SKILL.md".to_string(),
        activated_by_user: true,
    });

    let persisted = session.to_persisted(&FixedRedactor);

    assert_eq!(persisted.title, "<redacted:session.title>");
    assert_eq!(persisted.cwd, "<redacted:session.cwd>");
    assert_eq!(
        persisted.previous_response_id.as_deref(),
        Some("<redacted:session.previous_response_id>")
    );
    assert_eq!(persisted.activated_skills[0].name, "<redacted:skill.name>");
    assert_eq!(persisted.activated_skills[0].path, "<redacted:skill.path>");
}

#[test]
fn noop_redactor_leaves_fields_unchanged() {
    let session = SessionMetadata::new(
        "title",
        "/tmp/project",
        "grok-4.20-experimental-beta-0304-reasoning",
    );
    let persisted = session.to_persisted(&NoopRedactor);
    assert_eq!(persisted.title, "title");
    assert_eq!(persisted.cwd, "/tmp/project");
}
