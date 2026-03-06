use grok_sandbox_macos::{SandboxViolation, WorkspaceJail};
use std::fs;
use tempfile::tempdir;

#[test]
fn sandbox_rejects_paths_that_escape_the_workspace_root() {
    let temp = tempdir().expect("tempdir");
    let workspace = temp.path().join("workspace");
    let outside = temp.path().join("outside");
    fs::create_dir_all(workspace.join("src")).expect("workspace");
    fs::create_dir_all(&outside).expect("outside");
    fs::write(outside.join("secret.txt"), "secret").expect("secret file");

    let jail = WorkspaceJail::new(&workspace).expect("jail");
    let err = jail
        .resolve("../outside/secret.txt")
        .expect_err("must reject escape");

    assert!(matches!(err, SandboxViolation::EscapesWorkspace { .. }));
}

#[test]
fn sandbox_rejects_symlink_escape_attempts_after_canonicalization() {
    let temp = tempdir().expect("tempdir");
    let workspace = temp.path().join("workspace");
    let outside = temp.path().join("outside");
    fs::create_dir_all(&workspace).expect("workspace");
    fs::create_dir_all(&outside).expect("outside");
    fs::write(outside.join("secret.txt"), "secret").expect("secret file");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, workspace.join("escape-link")).expect("symlink");

    let jail = WorkspaceJail::new(&workspace).expect("jail");
    let err = jail
        .resolve("escape-link/secret.txt")
        .expect_err("must reject symlink escape");

    assert!(matches!(err, SandboxViolation::EscapesWorkspace { .. }));
}
