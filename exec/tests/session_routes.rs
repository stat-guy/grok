use grok_config::{Config, ProjectConfig, TrustLevel};
use grok_exec::{ExecInput, ExecRequest, SessionRoute, open_session, run_exec};
use grok_skills::SkillCatalog;
use grok_state::SessionStore;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

fn env_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

fn unique_temp_dir(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock drift")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("grok-cli-{label}-{nanos}"));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn with_temp_home<T>(label: &str, f: impl FnOnce(PathBuf) -> T) -> T {
    let _guard = env_lock().lock().expect("lock HOME");
    let temp_home = unique_temp_dir(label);
    let prior_home = std::env::var_os("HOME");
    unsafe {
        std::env::set_var("HOME", &temp_home);
    }
    let result = f(temp_home.clone());
    match prior_home {
        Some(value) => unsafe {
            std::env::set_var("HOME", value);
        },
        None => unsafe {
            std::env::remove_var("HOME");
        },
    }
    let _ = fs::remove_dir_all(temp_home);
    result
}

fn trusted_config_for(cwd: &Path) -> Config {
    let mut config = Config::default();
    config.xai.api_key = "xai-test-key".to_string();
    config.projects = BTreeMap::from([(
        cwd.display().to_string(),
        ProjectConfig {
            trust_level: TrustLevel::Trusted,
        },
    )]);
    config
}

#[test]
fn resume_without_id_uses_most_recent_session() {
    with_temp_home("resume-most-recent", |home| {
        let cwd = home.join("workspace");
        fs::create_dir_all(&cwd).expect("create cwd");
        let config = trusted_config_for(&cwd);
        let store = SessionStore::default();

        let first = open_session(&config, &SessionRoute::New, &cwd, false).expect("first session");
        store.save_session(&first).expect("save first");

        let mut second =
            open_session(&config, &SessionRoute::New, &cwd, false).expect("second session");
        store
            .append_message(
                &mut second,
                grok_state::MessageRole::User,
                "latest activity",
            )
            .expect("touch second");
        store.save_session(&second).expect("save second");

        let resumed = open_session(
            &config,
            &SessionRoute::Resume { session_id: None },
            &cwd,
            false,
        )
        .expect("resume latest");
        assert_eq!(resumed.metadata.session_id, second.metadata.session_id);
    });
}

#[test]
fn fork_without_id_uses_most_recent_session_as_parent() {
    with_temp_home("fork-most-recent", |home| {
        let cwd = home.join("workspace");
        fs::create_dir_all(&cwd).expect("create cwd");
        let config = trusted_config_for(&cwd);
        let store = SessionStore::default();

        let mut source =
            open_session(&config, &SessionRoute::New, &cwd, false).expect("source session");
        store
            .append_message(&mut source, grok_state::MessageRole::User, "fork from this")
            .expect("append message");
        store.save_session(&source).expect("save source");

        let forked = open_session(
            &config,
            &SessionRoute::Fork { session_id: None },
            &cwd,
            false,
        )
        .expect("fork latest");
        assert_ne!(forked.metadata.session_id, source.metadata.session_id);
        assert_eq!(
            forked.metadata.parent_session_id,
            Some(source.metadata.session_id)
        );
        assert_eq!(forked.messages, source.messages);
    });
}

#[test]
fn plan_command_persists_mode_on_resumed_session() {
    with_temp_home("plan-persist", |home| {
        let cwd = home.join("workspace");
        fs::create_dir_all(&cwd).expect("create cwd");
        let mut config = trusted_config_for(&cwd);
        let store = SessionStore::default();
        let session = open_session(&config, &SessionRoute::New, &cwd, false).expect("new session");
        store.save_session(&session).expect("save session");

        let outcome = run_exec(
            &mut config,
            ExecRequest {
                route: SessionRoute::Resume {
                    session_id: Some(session.metadata.session_id),
                },
                input: ExecInput::Control("/plan".to_string()),
                cwd: cwd.clone(),
                auto: false,
                activated_skill: None,
                attachments: Vec::new(),
                on_tool_event: None,
            },
            &SkillCatalog::default(),
            |_| {},
        )
        .expect("run /plan control");

        assert_eq!(
            outcome.session.metadata.session_id,
            session.metadata.session_id
        );
        assert_eq!(
            outcome.session.metadata.mode,
            grok_modes::CollaborationMode::Plan
        );

        let persisted = store
            .load_session(session.metadata.session_id)
            .expect("reload session");
        assert_eq!(persisted.metadata.mode, grok_modes::CollaborationMode::Plan);
    });
}

#[test]
fn fork_bootstraps_git_and_allocates_worktree_for_plain_folder() {
    with_temp_home("fork-worktree", |home| {
        let cwd = home.join("workspace");
        fs::create_dir_all(&cwd).expect("create cwd");
        fs::write(
            cwd.join("notes.txt"),
            "hello
",
        )
        .expect("seed workspace");
        let config = trusted_config_for(&cwd);
        let store = SessionStore::default();

        let source =
            open_session(&config, &SessionRoute::New, &cwd, false).expect("source session");
        store.save_session(&source).expect("save source");

        let forked = open_session(
            &config,
            &SessionRoute::Fork {
                session_id: Some(source.metadata.session_id),
            },
            &cwd,
            false,
        )
        .expect("fork session");

        assert!(
            cwd.join(".git").exists(),
            "workspace should be initialized as a git repo"
        );
        let worktree_dir = forked
            .metadata
            .worktree_dir
            .clone()
            .expect("fork should allocate worktree");
        assert!(worktree_dir.exists(), "worktree directory should exist");
        assert!(forked.metadata.cwd.starts_with(&worktree_dir));
        assert_eq!(
            forked.metadata.parent_session_id,
            Some(source.metadata.session_id)
        );
    });
}
