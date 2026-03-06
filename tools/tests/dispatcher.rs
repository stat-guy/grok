use grok_modes::CollaborationMode;
use grok_sandbox_macos::{ApprovalPolicy, SandboxMode, SandboxPolicy};
use grok_tools::{ToolCallRequest, ToolDispatchError, ToolDispatcher, ToolExecutionContext};
use serde_json::json;
use std::fs;
use std::path::Path;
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
fn read_file_alias_supports_offsets_and_truncation() {
    let temp = tempdir().expect("tempdir");
    fs::write(temp.path().join("note.txt"), "abcdef").expect("file");
    let dispatcher = ToolDispatcher::default();

    let result = dispatcher
        .dispatch(
            &ToolCallRequest {
                tool_name: "read_file".to_string(),
                arguments_json: json!({
                    "path": "note.txt",
                    "offset": 2,
                    "max_bytes": 3
                })
                .to_string(),
            },
            &context(temp.path()),
        )
        .expect("read result");

    assert_eq!(result.payload["content"], "cde");
    assert_eq!(result.payload["bytes"], 3);
    assert_eq!(result.payload["truncated"], true);
}

#[test]
fn write_file_alias_requires_approval_under_on_request() {
    let temp = tempdir().expect("tempdir");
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
                tool_name: "write_file".to_string(),
                arguments_json: json!({
                    "path": "notes.txt",
                    "content": "hello"
                })
                .to_string(),
            },
            &ctx,
        )
        .expect_err("approval required");

    assert!(matches!(err, ToolDispatchError::ApprovalRequired { .. }));
}

#[test]
fn shell_command_uses_workspace_sandbox_to_block_escape_writes() {
    let temp = tempdir().expect("tempdir");
    let workspace = temp.path().join("workspace");
    let outside = temp.path().join("outside");
    fs::create_dir_all(&workspace).expect("workspace");
    fs::create_dir_all(&outside).expect("outside");
    let dispatcher = ToolDispatcher::default();

    let result = dispatcher
        .dispatch(
            &ToolCallRequest {
                tool_name: "shell_command".to_string(),
                arguments_json: json!({
                    "command": format!("echo nope > {}", outside.join("escape.txt").display())
                })
                .to_string(),
            },
            &context(&workspace),
        )
        .expect("shell result");

    assert_eq!(result.payload["ok"], false);
    assert!(!outside.join("escape.txt").exists());
}

#[test]
fn plan_mode_allows_read_only_shell_but_blocks_mutating_shell() {
    let temp = tempdir().expect("tempdir");
    let dispatcher = ToolDispatcher::default();
    let mut ctx = context(temp.path());
    ctx.mode = CollaborationMode::Plan;

    let ok = dispatcher
        .dispatch(
            &ToolCallRequest {
                tool_name: "shell_command".to_string(),
                arguments_json: json!({
                    "command": "printf hello",
                    "is_read_only": true
                })
                .to_string(),
            },
            &ctx,
        )
        .expect("read-only shell allowed");
    assert_eq!(ok.payload["stdout"], "hello");

    let err = dispatcher
        .dispatch(
            &ToolCallRequest {
                tool_name: "shell_command".to_string(),
                arguments_json: json!({
                    "command": "printf nope"
                })
                .to_string(),
            },
            &ctx,
        )
        .expect_err("mutating shell blocked");
    assert!(matches!(err, ToolDispatchError::ModeBlocked { .. }));
}

#[test]
fn write_file_can_create_parent_directories() {
    let temp = tempdir().expect("tempdir");
    let workspace = temp.path().join("workspace");
    fs::create_dir_all(&workspace).expect("workspace");
    let dispatcher = ToolDispatcher::default();

    let result = dispatcher
        .dispatch(
            &ToolCallRequest {
                tool_name: "write_file".to_string(),
                arguments_json: json!({
                    "path": "nested/deep/note.txt",
                    "content": "hello",
                    "create_parents": true
                })
                .to_string(),
            },
            &context(&workspace),
        )
        .expect("write result");

    assert_eq!(result.payload["created"], true);
    let written = fs::read_to_string(workspace.join("nested/deep/note.txt")).expect("written");
    assert_eq!(written, "hello");
}

#[test]
fn apply_patch_updates_workspace_file_via_public_dispatcher() {
    let temp = tempdir().expect("tempdir");
    let workspace = temp.path().join("workspace");
    fs::create_dir_all(&workspace).expect("workspace");
    fs::write(workspace.join("hello.txt"), "hello\n").expect("seed file");
    let dispatcher = ToolDispatcher::default();
    let patch = "\
--- hello.txt\n\
+++ hello.txt\n\
@@ -1 +1 @@\n\
-hello\n\
+goodbye\n";

    let result = dispatcher
        .dispatch(
            &ToolCallRequest {
                tool_name: "apply_patch".to_string(),
                arguments_json: json!({ "patch": patch }).to_string(),
            },
            &context(&workspace),
        )
        .expect("patch result");

    assert_eq!(result.payload["ok"], true);
    let written = fs::read_to_string(workspace.join("hello.txt")).expect("read file");
    assert_eq!(written, "goodbye\n");
}

#[test]
fn apply_patch_requires_approval_under_on_request() {
    let temp = tempdir().expect("tempdir");
    let workspace = temp.path().join("workspace");
    fs::create_dir_all(&workspace).expect("workspace");
    fs::write(workspace.join("hello.txt"), "hello\n").expect("seed file");
    let dispatcher = ToolDispatcher::default();
    let mut ctx = context(&workspace);
    ctx.policy = SandboxPolicy::new(
        SandboxMode::WorkspaceWrite,
        ApprovalPolicy::OnRequest,
        false,
    );
    let patch = "\
--- hello.txt\n\
+++ hello.txt\n\
@@ -1 +1 @@\n\
-hello\n\
+blocked\n";

    let err = dispatcher
        .dispatch(
            &ToolCallRequest {
                tool_name: "apply_patch".to_string(),
                arguments_json: json!({ "patch": patch }).to_string(),
            },
            &ctx,
        )
        .expect_err("approval required");

    assert!(matches!(err, ToolDispatchError::ApprovalRequired { .. }));
    let written = fs::read_to_string(workspace.join("hello.txt")).expect("read file");
    assert_eq!(written, "hello\n");
}

#[test]
fn write_file_rejects_absolute_escape_path() {
    let temp = tempdir().expect("tempdir");
    let workspace = temp.path().join("workspace");
    fs::create_dir_all(&workspace).expect("workspace");
    let outside = temp.path().join("outside.txt");
    let dispatcher = ToolDispatcher::default();

    let err = dispatcher
        .dispatch(
            &ToolCallRequest {
                tool_name: "write_file".to_string(),
                arguments_json: json!({
                    "path": outside.display().to_string(),
                    "content": "nope"
                })
                .to_string(),
            },
            &context(&workspace),
        )
        .expect_err("workspace escape blocked");

    assert!(matches!(err, ToolDispatchError::SandboxViolation { .. }));
    assert!(!outside.exists());
}

#[test]
fn write_file_accepts_string_bool_for_create_parents() {
    let temp = tempdir().expect("tempdir");
    let workspace = temp.path().join("workspace");
    fs::create_dir_all(&workspace).expect("workspace");
    let dispatcher = ToolDispatcher::default();

    dispatcher
        .dispatch(
            &ToolCallRequest {
                tool_name: "write_file".to_string(),
                arguments_json: json!({
                    "path": "nested/string-bool.txt",
                    "content": "hello",
                    "create_parents": "true"
                })
                .to_string(),
            },
            &context(&workspace),
        )
        .expect("write result");

    let written = fs::read_to_string(workspace.join("nested/string-bool.txt")).expect("written");
    assert_eq!(written, "hello");
}
