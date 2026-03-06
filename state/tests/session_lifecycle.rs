use std::collections::BTreeMap;
use std::path::PathBuf;

use grok_config::TrustLevel;
use grok_modes::CollaborationMode;
use grok_state::{
    DefaultRedactor, MessageRole, SessionMetadata, SessionStore, prepare_json_for_persistence,
};
use tempfile::tempdir;

#[test]
fn new_session_metadata_starts_without_parent_or_skills() {
    let session = SessionMetadata::new(
        PathBuf::from("/tmp/project"),
        "New session",
        "grok-4.20-experimental-beta-0304-reasoning",
        CollaborationMode::Default,
        TrustLevel::Trusted,
    );

    assert!(session.parent_session_id.is_none());
    assert!(session.previous_response_id.is_none());
    assert!(session.activated_skills.is_empty());
}

#[test]
fn persistence_redacts_known_secret_keys_from_maps() {
    let mut values = BTreeMap::new();
    values.insert("api_key".to_string(), "xai-secret".to_string());
    values.insert("authorization".to_string(), "Bearer token".to_string());
    values.insert("safe".to_string(), "value".to_string());

    let json = prepare_json_for_persistence(&DefaultRedactor, &values).expect("redact map");
    let payload = &json["payload"];

    assert_eq!(payload["api_key"], "<redacted>");
    assert_eq!(payload["authorization"], "<redacted>");
    assert_eq!(payload["safe"], "value");
}

#[test]
fn resume_uses_existing_session_id_and_mode() {
    let temp = tempdir().expect("tempdir");
    let store = SessionStore::new(temp.path().to_path_buf(), DefaultRedactor);
    let mut session = store.create_session(
        PathBuf::from("/tmp/project"),
        "Existing session",
        "grok-4.20-experimental-beta-0304-reasoning",
        CollaborationMode::Plan,
        TrustLevel::Trusted,
    );
    session.metadata.previous_response_id = Some("resp_123".to_string());
    session.metadata.approval_policy = "never".to_string();
    session.metadata.sandbox_mode = "danger-full-access".to_string();
    session.metadata.auto_mode = true;
    store
        .append_message(&mut session, MessageRole::User, "continue this thread")
        .expect("append user message");
    store.save_session(&session).expect("save session");

    let resumed = store
        .load_session(session.metadata.session_id)
        .expect("load existing session");

    assert_eq!(resumed.metadata.session_id, session.metadata.session_id);
    assert_eq!(resumed.metadata.mode, CollaborationMode::Plan);
    assert_eq!(
        resumed.metadata.previous_response_id.as_deref(),
        Some("resp_123")
    );
    assert_eq!(resumed.metadata.approval_policy, "never");
    assert_eq!(resumed.metadata.sandbox_mode, "danger-full-access");
    assert!(resumed.metadata.auto_mode);
    assert_eq!(resumed.messages.len(), 1);
    assert_eq!(resumed.messages[0].role, MessageRole::User);
    assert_eq!(resumed.messages[0].content, "continue this thread");
}

#[test]
fn fork_creates_new_session_id_with_parent_linkage() {
    let temp = tempdir().expect("tempdir");
    let store = SessionStore::new(temp.path().to_path_buf(), DefaultRedactor);
    let mut parent = store.create_session(
        PathBuf::from("/tmp/project"),
        "Parent session",
        "grok-4.20-experimental-beta-0304-reasoning",
        CollaborationMode::Default,
        TrustLevel::Trusted,
    );
    parent.metadata.previous_response_id = Some("resp_parent".to_string());
    parent
        .metadata
        .activated_skills
        .push("code-review".to_string());
    store
        .append_message(&mut parent, MessageRole::User, "review the repository")
        .expect("append parent message");
    store.save_session(&parent).expect("save parent");

    let fork = store.fork_session(&parent);
    store.save_session(&fork).expect("save fork");
    let loaded_fork = store
        .load_session(fork.metadata.session_id)
        .expect("load fork");

    assert_ne!(loaded_fork.metadata.session_id, parent.metadata.session_id);
    assert_eq!(
        loaded_fork.metadata.parent_session_id,
        Some(parent.metadata.session_id)
    );
    assert_eq!(loaded_fork.metadata.previous_response_id, None);
    assert_eq!(loaded_fork.metadata.mode, parent.metadata.mode);
    assert_eq!(
        loaded_fork.metadata.trust_state,
        parent.metadata.trust_state
    );
    assert_eq!(
        loaded_fork.metadata.activated_skills,
        parent.metadata.activated_skills
    );
    assert_eq!(loaded_fork.messages, parent.messages);
    assert_eq!(
        loaded_fork.metadata.title,
        format!("Forked from {}", parent.metadata.session_id)
    );
}

#[test]
fn recent_sessions_are_sorted_with_newest_first() {
    let temp = tempdir().expect("tempdir");
    let store = SessionStore::new(temp.path().to_path_buf(), DefaultRedactor);
    let mut older = store.create_session(
        PathBuf::from("/tmp/older"),
        "Older session",
        "grok-4.20-experimental-beta-0304-reasoning",
        CollaborationMode::Default,
        TrustLevel::Trusted,
    );
    let mut newer = store.create_session(
        PathBuf::from("/tmp/newer"),
        "Newer session",
        "grok-4.20-experimental-beta-0304-reasoning",
        CollaborationMode::Plan,
        TrustLevel::Trusted,
    );

    older.metadata.updated_at = older.metadata.updated_at - time::Duration::minutes(5);
    store.save_session(&older).expect("save older");
    store
        .append_message(&mut newer, MessageRole::User, "latest prompt")
        .expect("touch newer");
    store.save_session(&newer).expect("save newer");

    let sessions = store.list_recent_sessions(2).expect("list recent sessions");
    assert_eq!(sessions.len(), 2);
    assert_eq!(sessions[0].session_id, newer.metadata.session_id);
    assert_eq!(sessions[1].session_id, older.metadata.session_id);
}
