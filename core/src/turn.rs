use crate::collaboration::CollaborationMode;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SessionCommand {
    SetModel { slug: String },
    ActivateSkill { skill_name: String },
    EnterPlanMode,
    ExitPlanMode,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PromptInput {
    Text(String),
    Command(SessionCommand),
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionOverrides {
    pub model: Option<String>,
    pub approval_policy: Option<String>,
    pub sandbox_mode: Option<String>,
    pub auto_mode: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnRequest {
    pub mode: CollaborationMode,
    pub input: PromptInput,
    pub overrides: ExecutionOverrides,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionTransition {
    pub mode: CollaborationMode,
    pub model: String,
    pub approval_policy: String,
    pub sandbox_mode: String,
}
