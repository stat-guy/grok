use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use thiserror::Error;
use unicode_normalization::UnicodeNormalization;

#[derive(Debug, Error)]
pub enum SkillCatalogError {
    #[error("failed to read skill root {path}: {source}")]
    ReadDir {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to read skill file {path}: {source}")]
    ReadFile {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum SkillScope {
    Project,
    User,
}

const DEFAULT_GROK_X_SKILL: &str = include_str!("../builtins/grok-x/SKILL.md");

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SkillRef {
    pub name: String,
    pub normalized_name: String,
    pub description: String,
    pub skill_md: PathBuf,
    pub scope: SkillScope,
}

impl SkillRef {
    pub fn activation_token(&self) -> String {
        format!("${}", self.name)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SkillCatalog {
    skills: Vec<SkillRef>,
    by_normalized_name: BTreeMap<String, usize>,
}

impl SkillCatalog {
    pub fn from_parts(skills: Vec<SkillRef>, by_normalized_name: BTreeMap<String, usize>) -> Self {
        Self {
            skills,
            by_normalized_name,
        }
    }

    pub fn discover(cwd: &Path) -> Result<Self, SkillCatalogError> {
        bootstrap_default_skills()?;

        let mut skills = Vec::new();
        let mut by_normalized_name = BTreeMap::new();

        for (scope, root) in skill_roots(cwd) {
            if !root.exists() {
                continue;
            }
            let entries = fs::read_dir(&root).map_err(|source| SkillCatalogError::ReadDir {
                path: root.clone(),
                source,
            })?;
            for entry in entries {
                let entry = entry.map_err(|source| SkillCatalogError::ReadDir {
                    path: root.clone(),
                    source,
                })?;
                let path = entry.path();
                if !path.is_dir() {
                    continue;
                }
                let skill_md = path.join("SKILL.md");
                if !skill_md.exists() {
                    continue;
                }
                let raw = fs::read_to_string(&skill_md).map_err(|source| {
                    SkillCatalogError::ReadFile {
                        path: skill_md.clone(),
                        source,
                    }
                })?;
                let (name, description) =
                    parse_frontmatter(&raw).unwrap_or_else(|| fallback_from_path(&path));
                let normalized_name = normalize_skill_name(&name);
                if normalized_name.is_empty() || by_normalized_name.contains_key(&normalized_name) {
                    continue;
                }
                let index = skills.len();
                skills.push(SkillRef {
                    name,
                    normalized_name: normalized_name.clone(),
                    description,
                    skill_md,
                    scope,
                });
                by_normalized_name.insert(normalized_name, index);
            }
        }

        Ok(Self {
            skills,
            by_normalized_name,
        })
    }

    pub fn all(&self) -> &[SkillRef] {
        &self.skills
    }

    pub fn resolve_exact(&self, name: &str) -> Option<&SkillRef> {
        let normalized = normalize_skill_name(name);
        self.by_normalized_name
            .get(&normalized)
            .and_then(|index| self.skills.get(*index))
    }

    pub fn resolve_explicit_invocation(&self, input: &str) -> Option<&SkillRef> {
        let token = parse_explicit_skill_invocation(input)?;
        self.resolve_exact(token)
    }

    pub fn load_skill_body(&self, skill: &SkillRef) -> Result<String, SkillCatalogError> {
        fs::read_to_string(&skill.skill_md).map_err(|source| SkillCatalogError::ReadFile {
            path: skill.skill_md.clone(),
            source,
        })
    }
}

pub fn discover_skills(cwd: &Path) -> Result<Vec<SkillRef>, SkillCatalogError> {
    SkillCatalog::discover(cwd).map(|catalog| catalog.skills)
}

pub fn normalize_skill_name(name: &str) -> String {
    name.nfkc()
        .collect::<String>()
        .trim()
        .trim_start_matches('$')
        .to_ascii_lowercase()
}

pub fn parse_explicit_skill_invocation(input: &str) -> Option<&str> {
    let trimmed = input.trim();
    if !trimmed.starts_with('$') || trimmed.len() < 2 {
        return None;
    }
    if trimmed[1..].contains(char::is_whitespace) {
        return None;
    }
    Some(&trimmed[1..])
}

fn skill_roots(cwd: &Path) -> Vec<(SkillScope, PathBuf)> {
    let mut roots = vec![(SkillScope::Project, cwd.join(".agents/skills"))];
    if let Some(home) = dirs::home_dir() {
        roots.push((SkillScope::User, home.join(".grok/skills")));
    }
    roots
}

fn bootstrap_default_skills() -> Result<(), SkillCatalogError> {
    let Some(home) = dirs::home_dir() else {
        return Ok(());
    };

    let grok_skill_path = home.join(".grok/skills/grok-x/SKILL.md");
    if grok_skill_path.exists() {
        return Ok(());
    }

    let source = home.join(".claude/skills/grok-x/SKILL.md");
    let body = if source.exists() {
        fs::read_to_string(&source).map_err(|source_error| SkillCatalogError::ReadFile {
            path: source.clone(),
            source: source_error,
        })?
    } else {
        DEFAULT_GROK_X_SKILL.to_string()
    };

    let parent = grok_skill_path
        .parent()
        .expect("grok-x skill path has parent");
    fs::create_dir_all(parent).map_err(|source| SkillCatalogError::ReadDir {
        path: parent.to_path_buf(),
        source,
    })?;
    fs::write(&grok_skill_path, body).map_err(|source| SkillCatalogError::ReadFile {
        path: grok_skill_path.clone(),
        source,
    })?;
    Ok(())
}

fn parse_frontmatter(raw: &str) -> Option<(String, String)> {
    let mut lines = raw.lines();
    if lines.next()?.trim() != "---" {
        return None;
    }

    let mut name = None;
    let mut description = None;
    for line in lines {
        if line.trim() == "---" {
            break;
        }
        if let Some(value) = line.strip_prefix("name:") {
            name = Some(value.trim().trim_matches('"').to_string());
        } else if let Some(value) = line.strip_prefix("description:") {
            description = Some(value.trim().trim_matches('"').to_string());
        }
    }

    Some((name?, description.unwrap_or_default()))
}

fn fallback_from_path(path: &Path) -> (String, String) {
    let name = path
        .file_name()
        .and_then(|segment| segment.to_str())
        .unwrap_or("unknown-skill")
        .to_string();
    (name, String::new())
}

#[cfg(test)]
mod tests {
    use super::{SkillCatalog, normalize_skill_name, parse_explicit_skill_invocation};
    use std::fs;
    use std::sync::{Mutex, OnceLock};
    use tempfile::tempdir;

    fn env_lock() -> &'static Mutex<()> {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| Mutex::new(()))
    }

    #[test]
    fn normalizes_only_case_and_sigil() {
        assert_eq!(normalize_skill_name("$My-Skill"), "my-skill");
        assert_eq!(normalize_skill_name("  Skill:Name  "), "skill:name");
    }

    #[test]
    fn explicit_invocation_requires_whole_token() {
        assert_eq!(
            parse_explicit_skill_invocation("$skill-name"),
            Some("skill-name")
        );
        assert_eq!(parse_explicit_skill_invocation("$skill name"), None);
        assert_eq!(
            parse_explicit_skill_invocation("please use $skill-name"),
            None
        );
    }

    #[test]
    fn discover_bootstraps_default_grok_x_skill() {
        let _guard = env_lock().lock().expect("lock HOME");
        let temp = tempdir().expect("tempdir");
        let home = temp.path();
        let prior_home = std::env::var_os("HOME");
        unsafe {
            std::env::set_var("HOME", home);
        }

        let cwd = home.join("workspace");
        fs::create_dir_all(&cwd).expect("create cwd");
        let catalog = SkillCatalog::discover(&cwd).expect("discover skills");
        let grok_x = catalog
            .resolve_exact("grok-x")
            .expect("builtin grok-x skill");
        assert_eq!(grok_x.scope, super::SkillScope::User);
        assert!(grok_x.skill_md.exists());
        let body = catalog.load_skill_body(grok_x).expect("load skill body");
        assert!(body.contains("Grok X Intelligence"));

        match prior_home {
            Some(value) => unsafe { std::env::set_var("HOME", value) },
            None => unsafe { std::env::remove_var("HOME") },
        }
    }

    #[test]
    fn discover_prefers_existing_claude_grok_x_skill_body() {
        let _guard = env_lock().lock().expect("lock HOME");
        let temp = tempdir().expect("tempdir");
        let home = temp.path();
        let prior_home = std::env::var_os("HOME");
        unsafe {
            std::env::set_var("HOME", home);
        }

        let claude_skill = home.join(".claude/skills/grok-x");
        fs::create_dir_all(&claude_skill).expect("create claude skill dir");
        fs::write(
            claude_skill.join("SKILL.md"),
            "---
name: grok-x
description: copied
---

# Copied
",
        )
        .expect("write claude skill");

        let cwd = home.join("workspace");
        fs::create_dir_all(&cwd).expect("create cwd");
        let catalog = SkillCatalog::discover(&cwd).expect("discover skills");
        let grok_x = catalog.resolve_exact("grok-x").expect("grok-x skill");
        let body = catalog.load_skill_body(grok_x).expect("load skill body");
        assert!(body.contains("# Copied"));

        match prior_home {
            Some(value) => unsafe { std::env::set_var("HOME", value) },
            None => unsafe { std::env::remove_var("HOME") },
        }
    }
}
