use grok_modes::CollaborationMode;
use grok_sandbox_macos::{ApprovalPolicy, SandboxMode, SandboxPolicy};
use grok_tools::{ToolCallRequest, ToolDispatchError, ToolDispatcher, ToolExecutionContext};
use serde_json::json;
use std::fs;
use std::path::Path;
use tempfile::tempdir;

fn auto_context(root: &Path) -> ToolExecutionContext {
    ToolExecutionContext {
        workspace_root: root.to_path_buf(),
        session_cwd: root.to_path_buf(),
        policy: SandboxPolicy::for_auto_mode(),
        mode: CollaborationMode::Default,
    }
}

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

#[test]
fn list_dir_returns_workspace_entries() {
    let temp = tempdir().expect("tempdir");
    let workspace = temp.path().join("workspace");
    fs::create_dir_all(&workspace).expect("workspace");
    fs::write(workspace.join("file.txt"), "content").expect("file");
    fs::create_dir(workspace.join("subdir")).expect("subdir");
    let dispatcher = ToolDispatcher::default();

    let result = dispatcher
        .dispatch(
            &ToolCallRequest {
                tool_name: "list_dir".to_string(),
                arguments_json: json!({ "path": workspace.display().to_string() }).to_string(),
            },
            &context(&workspace),
        )
        .expect("list_dir result");

    assert_eq!(result.payload["ok"], true);
    let entries = result.payload["entries"].as_array().expect("entries array");
    assert_eq!(result.payload["count"], 2);
    let names: Vec<&str> = entries
        .iter()
        .map(|e| e["name"].as_str().unwrap_or(""))
        .collect();
    assert!(names.contains(&"file.txt"), "file.txt in entries");
    assert!(names.contains(&"subdir"), "subdir in entries");

    let dir_entry = entries.iter().find(|e| e["name"] == "subdir").unwrap();
    assert_eq!(dir_entry["kind"], "dir");

    let file_entry = entries.iter().find(|e| e["name"] == "file.txt").unwrap();
    assert_eq!(file_entry["kind"], "file");
    assert_eq!(file_entry["size"], 7);
}

#[test]
fn list_dir_hides_dotfiles_by_default() {
    let temp = tempdir().expect("tempdir");
    let workspace = temp.path().join("workspace");
    fs::create_dir_all(&workspace).expect("workspace");
    fs::write(workspace.join("visible.txt"), "hi").expect("visible");
    fs::write(workspace.join(".hidden"), "secret").expect("hidden");
    let dispatcher = ToolDispatcher::default();

    let result = dispatcher
        .dispatch(
            &ToolCallRequest {
                tool_name: "list_dir".to_string(),
                arguments_json: json!({ "path": workspace.display().to_string() }).to_string(),
            },
            &context(&workspace),
        )
        .expect("list result");

    let entries = result.payload["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["name"], "visible.txt");
}

#[test]
fn list_dir_shows_dotfiles_when_hidden_true() {
    let temp = tempdir().expect("tempdir");
    let workspace = temp.path().join("workspace");
    fs::create_dir_all(&workspace).expect("workspace");
    fs::write(workspace.join("visible.txt"), "hi").expect("visible");
    fs::write(workspace.join(".hidden"), "secret").expect("hidden");
    let dispatcher = ToolDispatcher::default();

    let result = dispatcher
        .dispatch(
            &ToolCallRequest {
                tool_name: "list_dir".to_string(),
                arguments_json: json!({
                    "path": workspace.display().to_string(),
                    "hidden": true
                })
                .to_string(),
            },
            &context(&workspace),
        )
        .expect("list result");

    let entries = result.payload["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 2);
}

#[test]
fn list_dir_alias_list_directory_resolves() {
    let temp = tempdir().expect("tempdir");
    fs::write(temp.path().join("a.txt"), "x").expect("file");
    let dispatcher = ToolDispatcher::default();

    let result = dispatcher
        .dispatch(
            &ToolCallRequest {
                tool_name: "list_directory".to_string(),
                arguments_json: json!({ "path": temp.path().display().to_string() }).to_string(),
            },
            &auto_context(temp.path()),
        )
        .expect("alias resolves");

    assert_eq!(result.payload["ok"], true);
}

#[test]
fn list_dir_blocked_by_workspace_sandbox_outside_root() {
    let temp = tempdir().expect("tempdir");
    let workspace = temp.path().join("workspace");
    let outside = temp.path().join("outside");
    fs::create_dir_all(&workspace).expect("workspace");
    fs::create_dir_all(&outside).expect("outside");
    let dispatcher = ToolDispatcher::default();

    let err = dispatcher
        .dispatch(
            &ToolCallRequest {
                tool_name: "list_dir".to_string(),
                arguments_json: json!({ "path": outside.display().to_string() }).to_string(),
            },
            &context(&workspace),
        )
        .expect_err("sandbox should block outside path");

    assert!(matches!(err, ToolDispatchError::SandboxViolation { .. }));
}

#[test]
fn list_dir_allowed_outside_root_in_auto_mode() {
    let temp = tempdir().expect("tempdir");
    let workspace = temp.path().join("workspace");
    let outside = temp.path().join("outside");
    fs::create_dir_all(&workspace).expect("workspace");
    fs::create_dir_all(&outside).expect("outside");
    fs::write(outside.join("data.txt"), "hi").expect("file");
    let dispatcher = ToolDispatcher::default();

    let result = dispatcher
        .dispatch(
            &ToolCallRequest {
                tool_name: "list_dir".to_string(),
                arguments_json: json!({ "path": outside.display().to_string() }).to_string(),
            },
            &auto_context(&workspace),
        )
        .expect("auto mode allows outside reads");

    assert_eq!(result.payload["ok"], true);
    let entries = result.payload["entries"].as_array().unwrap();
    assert!(entries.iter().any(|e| e["name"] == "data.txt"));
}

#[test]
fn list_dir_sorts_dirs_before_files() {
    let temp = tempdir().expect("tempdir");
    let workspace = temp.path().join("workspace");
    fs::create_dir_all(workspace.join("alpha-dir")).expect("dir");
    fs::write(workspace.join("alpha-file.txt"), "x").expect("file");
    fs::create_dir_all(workspace.join("beta-dir")).expect("dir");
    let dispatcher = ToolDispatcher::default();

    let result = dispatcher
        .dispatch(
            &ToolCallRequest {
                tool_name: "list_dir".to_string(),
                arguments_json: json!({ "path": workspace.display().to_string() }).to_string(),
            },
            &context(&workspace),
        )
        .expect("list result");

    let entries = result.payload["entries"].as_array().unwrap();
    assert_eq!(entries[0]["kind"], "dir");
    assert_eq!(entries[1]["kind"], "dir");
    assert_eq!(entries[2]["kind"], "file");
}
