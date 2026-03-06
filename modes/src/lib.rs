use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum CollaborationMode {
    #[default]
    Default,
    Plan,
}

impl CollaborationMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Plan => "plan",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolAction {
    ReadFile,
    Search,
    List,
    Inspect,
    RunReadOnlyCommand,
    RunMutatingCommand,
    ApplyPatch,
    WriteFile,
    SpawnAgent,
}

#[derive(Debug, Error)]
pub enum DispatchError {
    #[error("tool action {action:?} is blocked in plan mode")]
    BlockedInPlanMode { action: ToolAction },
}

pub fn enforce_dispatch_boundary(
    mode: CollaborationMode,
    action: ToolAction,
) -> Result<(), DispatchError> {
    if mode == CollaborationMode::Plan && is_mutating(action) {
        return Err(DispatchError::BlockedInPlanMode { action });
    }

    Ok(())
}

pub fn is_mutating(action: ToolAction) -> bool {
    matches!(
        action,
        ToolAction::RunMutatingCommand | ToolAction::ApplyPatch | ToolAction::WriteFile
    )
}

pub fn should_emit_proposed_plan(mode: CollaborationMode) -> bool {
    mode == CollaborationMode::Plan
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_mode_blocks_mutating_actions() {
        assert!(
            enforce_dispatch_boundary(CollaborationMode::Plan, ToolAction::ApplyPatch).is_err()
        );
        assert!(enforce_dispatch_boundary(CollaborationMode::Plan, ToolAction::WriteFile).is_err());
        assert!(
            enforce_dispatch_boundary(CollaborationMode::Plan, ToolAction::RunMutatingCommand)
                .is_err()
        );
    }

    #[test]
    fn plan_mode_allows_non_mutating_actions() {
        assert!(enforce_dispatch_boundary(CollaborationMode::Plan, ToolAction::ReadFile).is_ok());
        assert!(
            enforce_dispatch_boundary(CollaborationMode::Plan, ToolAction::RunReadOnlyCommand)
                .is_ok()
        );
    }
}
