use serde::{Deserialize, Serialize};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use thiserror::Error;

#[derive(Debug, Error, Clone, PartialEq, Eq)]
#[error("unsupported policy value: {value}")]
pub struct ParsePolicyError {
    value: String,
}

#[derive(Debug, Error)]
pub enum SandboxViolation {
    #[error("failed to resolve sandbox root {path}: {source}")]
    RootCanonicalization {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to resolve candidate path {path}: {source}")]
    PathCanonicalization {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("path escapes workspace root: {path}")]
    EscapesWorkspace { path: PathBuf },
    #[error("filesystem mutation is blocked by sandbox mode {mode} for path {path}")]
    FilesystemMutationDenied { path: PathBuf, mode: SandboxMode },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SandboxMode {
    ReadOnly,
    WorkspaceWrite,
    DangerFullAccess,
}

impl SandboxMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read-only",
            Self::WorkspaceWrite => "workspace-write",
            Self::DangerFullAccess => "danger-full-access",
        }
    }

    pub fn from_str(value: &str) -> Result<Self, ParsePolicyError> {
        match value.trim() {
            "read-only" => Ok(Self::ReadOnly),
            "workspace-write" => Ok(Self::WorkspaceWrite),
            "danger-full-access" => Ok(Self::DangerFullAccess),
            other => Err(ParsePolicyError {
                value: other.to_string(),
            }),
        }
    }

    pub fn allows_filesystem_mutation(self) -> bool {
        matches!(self, Self::WorkspaceWrite | Self::DangerFullAccess)
    }

    pub fn bypasses_sandbox(self) -> bool {
        matches!(self, Self::DangerFullAccess)
    }
}

impl fmt::Display for SandboxMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ApprovalPolicy {
    Never,
    OnRequest,
    OnFailure,
}

impl ApprovalPolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Never => "never",
            Self::OnRequest => "on-request",
            Self::OnFailure => "on-failure",
        }
    }

    pub fn from_str(value: &str) -> Result<Self, ParsePolicyError> {
        match value.trim() {
            "never" => Ok(Self::Never),
            "on-request" => Ok(Self::OnRequest),
            "on-failure" => Ok(Self::OnFailure),
            other => Err(ParsePolicyError {
                value: other.to_string(),
            }),
        }
    }

    pub fn requires_preflight_confirmation(self) -> bool {
        matches!(self, Self::OnRequest)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxPolicy {
    pub sandbox_mode: SandboxMode,
    pub approval_policy: ApprovalPolicy,
    pub auto_mode: bool,
}

impl SandboxPolicy {
    pub fn new(
        sandbox_mode: SandboxMode,
        approval_policy: ApprovalPolicy,
        auto_mode: bool,
    ) -> Self {
        Self {
            sandbox_mode,
            approval_policy,
            auto_mode,
        }
    }

    pub fn default_safe() -> Self {
        Self::new(
            SandboxMode::WorkspaceWrite,
            ApprovalPolicy::OnRequest,
            false,
        )
    }

    pub fn for_auto_mode() -> Self {
        Self::new(SandboxMode::DangerFullAccess, ApprovalPolicy::Never, true)
    }

    pub fn dangerously_bypasses_all_safeguards(self) -> bool {
        self.auto_mode
            && self.sandbox_mode.bypasses_sandbox()
            && self.approval_policy == ApprovalPolicy::Never
    }

    pub fn can_mutate_files(self) -> bool {
        self.sandbox_mode.allows_filesystem_mutation()
    }

    pub fn requires_preflight_approval(self, is_mutating: bool) -> bool {
        is_mutating && self.approval_policy.requires_preflight_confirmation()
    }

    pub fn should_offer_retry_with_approval(self, is_mutating: bool) -> bool {
        is_mutating && self.approval_policy == ApprovalPolicy::OnFailure
    }

    pub fn resolve_read_path(
        self,
        jail: &WorkspaceJail,
        candidate: impl AsRef<Path>,
    ) -> Result<PathBuf, SandboxViolation> {
        if self.sandbox_mode.bypasses_sandbox() {
            return absolutize_existing(candidate, jail.root());
        }

        jail.resolve(candidate)
    }

    pub fn resolve_write_path(
        self,
        jail: &WorkspaceJail,
        candidate: impl AsRef<Path>,
    ) -> Result<PathBuf, SandboxViolation> {
        let absolute = absolutize_noncanonical(candidate.as_ref(), jail.root());
        if !self.can_mutate_files() {
            return Err(SandboxViolation::FilesystemMutationDenied {
                path: absolute,
                mode: self.sandbox_mode,
            });
        }

        if self.sandbox_mode.bypasses_sandbox() {
            return Ok(absolute);
        }

        jail.resolve_for_create(candidate)
    }

    pub fn resolve_workdir(
        self,
        jail: &WorkspaceJail,
        cwd: impl AsRef<Path>,
    ) -> Result<PathBuf, SandboxViolation> {
        if self.sandbox_mode.bypasses_sandbox() {
            return absolutize_existing(cwd, jail.root());
        }

        jail.resolve(cwd)
    }

    pub fn sandbox_exec_profile(self, jail: &WorkspaceJail) -> Option<String> {
        if self.sandbox_mode.bypasses_sandbox() {
            return None;
        }

        let workspace = quote_profile_path(jail.root());
        let mut profile = String::from("(version 1)\n");
        profile.push_str("(deny default)\n");
        profile.push_str("(import \"system.sb\")\n");
        profile.push_str("(allow process*)\n");
        profile.push_str("(allow signal)\n");
        profile.push_str("(allow sysctl-read)\n");
        profile.push_str("(allow file-read*\n");
        for path in system_read_allowlist() {
            profile.push_str(&format!(
                "    (subpath {})\n",
                quote_profile_path(Path::new(path))
            ));
        }
        profile.push_str(&format!("    (subpath {})\n", workspace));
        profile.push_str(")\n");

        if self.can_mutate_files() {
            profile.push_str("(deny file-write*)\n");
            profile.push_str(&format!(
                "(allow file-write*\n    (subpath {})\n)\n",
                workspace
            ));
        } else {
            profile.push_str("(deny file-write*)\n");
        }

        Some(profile)
    }
}

#[derive(Debug, Clone)]
pub struct WorkspaceJail {
    root: PathBuf,
}

impl WorkspaceJail {
    pub fn new(root: impl AsRef<Path>) -> Result<Self, SandboxViolation> {
        let root = root.as_ref().to_path_buf();
        let canonical_root = fs::canonicalize(&root)
            .map_err(|source| SandboxViolation::RootCanonicalization { path: root, source })?;
        Ok(Self {
            root: canonical_root,
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn resolve(&self, candidate: impl AsRef<Path>) -> Result<PathBuf, SandboxViolation> {
        let candidate = candidate.as_ref();
        let absolute = absolutize_noncanonical(candidate, &self.root);
        let canonical = fs::canonicalize(&absolute).map_err(|source| {
            SandboxViolation::PathCanonicalization {
                path: absolute.clone(),
                source,
            }
        })?;
        self.ensure_contains(&canonical)
    }

    pub fn resolve_for_create(
        &self,
        candidate: impl AsRef<Path>,
    ) -> Result<PathBuf, SandboxViolation> {
        let candidate = candidate.as_ref();
        let absolute = absolutize_noncanonical(candidate, &self.root);

        let parent = absolute.parent().unwrap_or(self.root());
        let existing_parent = nearest_existing_ancestor(parent).ok_or_else(|| {
            SandboxViolation::PathCanonicalization {
                path: parent.to_path_buf(),
                source: std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "no existing ancestor found for create path",
                ),
            }
        })?;
        let canonical_parent = fs::canonicalize(existing_parent).map_err(|source| {
            SandboxViolation::PathCanonicalization {
                path: existing_parent.to_path_buf(),
                source,
            }
        })?;
        self.ensure_contains(&canonical_parent)?;
        Ok(absolute)
    }

    fn ensure_contains(&self, candidate: &Path) -> Result<PathBuf, SandboxViolation> {
        if candidate == self.root || candidate.starts_with(&self.root) {
            return Ok(candidate.to_path_buf());
        }
        Err(SandboxViolation::EscapesWorkspace {
            path: candidate.to_path_buf(),
        })
    }
}

fn absolutize_existing(
    candidate: impl AsRef<Path>,
    root: &Path,
) -> Result<PathBuf, SandboxViolation> {
    let absolute = absolutize_noncanonical(candidate.as_ref(), root);
    fs::canonicalize(&absolute).map_err(|source| SandboxViolation::PathCanonicalization {
        path: absolute,
        source,
    })
}

fn absolutize_noncanonical(candidate: &Path, root: &Path) -> PathBuf {
    if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        root.join(candidate)
    }
}

fn nearest_existing_ancestor(mut path: &Path) -> Option<&Path> {
    loop {
        if path.exists() {
            return Some(path);
        }
        path = path.parent()?;
    }
}

fn quote_profile_path(path: &Path) -> String {
    let escaped = path
        .display()
        .to_string()
        .replace('\\', "\\\\")
        .replace('\"', "\\\"");
    format!("\"{escaped}\"")
}

fn system_read_allowlist() -> &'static [&'static str] {
    &[
        "/System",
        "/Library",
        "/usr",
        "/bin",
        "/sbin",
        "/dev",
        "/private/etc",
        "/private/tmp",
        "/tmp",
        "/var",
    ]
}

#[cfg(test)]
mod tests {
    use super::{ApprovalPolicy, SandboxMode, SandboxPolicy, SandboxViolation, WorkspaceJail};
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn auto_mode_forces_dangerous_policy_shape() {
        let policy = SandboxPolicy::for_auto_mode();
        assert_eq!(policy.sandbox_mode, SandboxMode::DangerFullAccess);
        assert_eq!(policy.approval_policy, ApprovalPolicy::Never);
        assert!(policy.dangerously_bypasses_all_safeguards());
    }

    #[test]
    fn safe_default_is_not_auto() {
        let policy = SandboxPolicy::default_safe();
        assert!(!policy.dangerously_bypasses_all_safeguards());
    }

    #[test]
    fn jail_resolves_workspace_relative_paths() {
        let temp = tempdir().unwrap();
        let root = temp.path().join("workspace");
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("src/lib.rs"), "fn main() {}").unwrap();

        let jail = WorkspaceJail::new(&root).unwrap();
        let resolved = jail.resolve("src/lib.rs").unwrap();

        assert!(resolved.starts_with(jail.root()));
        assert!(resolved.ends_with("lib.rs"));
    }

    #[test]
    fn read_only_policy_denies_write_path_resolution() {
        let temp = tempdir().unwrap();
        let root = temp.path().join("workspace");
        fs::create_dir_all(&root).unwrap();
        let jail = WorkspaceJail::new(&root).unwrap();
        let policy = SandboxPolicy::new(SandboxMode::ReadOnly, ApprovalPolicy::Never, false);

        let err = policy
            .resolve_write_path(&jail, "out.txt")
            .expect_err("read-only policy must reject writes");

        assert!(matches!(
            err,
            SandboxViolation::FilesystemMutationDenied {
                mode: SandboxMode::ReadOnly,
                ..
            }
        ));
    }

    #[test]
    fn workspace_profile_allows_workspace_write_only() {
        let temp = tempdir().unwrap();
        let root = temp.path().join("workspace");
        fs::create_dir_all(&root).unwrap();
        let jail = WorkspaceJail::new(&root).unwrap();
        let policy = SandboxPolicy::new(SandboxMode::WorkspaceWrite, ApprovalPolicy::Never, false);

        let profile = policy.sandbox_exec_profile(&jail).expect("profile");

        assert!(profile.contains("(deny file-write*)"));
        assert!(profile.contains("(allow file-write*"));
        assert!(profile.contains(&root.display().to_string()));
    }

    #[test]
    fn read_only_profile_denies_writes_in_profile() {
        let temp = tempdir().unwrap();
        let root = temp.path().join("workspace");
        fs::create_dir_all(&root).unwrap();
        let jail = WorkspaceJail::new(&root).unwrap();
        let policy = SandboxPolicy::new(SandboxMode::ReadOnly, ApprovalPolicy::Never, false);

        let profile = policy.sandbox_exec_profile(&jail).expect("profile");

        assert!(profile.contains("(deny file-write*)"));
    }
}
