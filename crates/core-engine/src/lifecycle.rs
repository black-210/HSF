//! Module execution lifecycle state machine.
//!
//! Enforces the deterministic progression:
//! `Registered -> Selected -> Configured -> Validated -> Executing -> Completed | Failed | Cancelled`
//! while allowing explicit transition to `Failed` or `Cancelled` from active
//! pre-execution stages when configuration, validation, or cancellation fails.

use std::fmt;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::error::{LifecycleError, Result};

/// Discrete stages of a module execution run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LifecycleStage {
    /// Module is registered in the runtime registry.
    Registered,
    /// Module and target have been resolved for an execution run.
    Selected,
    /// Execution configuration options have been applied and resolved.
    Configured,
    /// Capabilities, target readiness, and module invariants have been validated.
    Validated,
    /// Target lease acquired and `HardwareModule::execute` is actively running.
    Executing,
    /// Execution finished successfully.
    Completed,
    /// Execution failed due to validation, target, timeout, or module error.
    Failed,
    /// Execution was explicitly cancelled prior to completion.
    Cancelled,
}

impl LifecycleStage {
    /// Returns `true` if this stage represents a terminal outcome.
    #[must_use]
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Cancelled)
    }

    /// Checks whether transitioning from `self` to `next` is permitted by the lifecycle model.
    #[must_use]
    pub const fn can_transition_to(self, next: Self) -> bool {
        matches!(
            (self, next),
            (Self::Registered, Self::Selected)
                | (
                    Self::Selected,
                    Self::Configured | Self::Failed | Self::Cancelled
                )
                | (
                    Self::Configured,
                    Self::Validated | Self::Failed | Self::Cancelled
                )
                | (
                    Self::Validated,
                    Self::Executing | Self::Failed | Self::Cancelled
                )
                | (
                    Self::Executing,
                    Self::Completed | Self::Failed | Self::Cancelled
                )
        )
    }
}

impl fmt::Display for LifecycleStage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let label = match self {
            Self::Registered => "registered",
            Self::Selected => "selected",
            Self::Configured => "configured",
            Self::Validated => "validated",
            Self::Executing => "executing",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        };
        f.write_str(label)
    }
}

/// Terminal outcome classification emitted upon completion of an execution run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionOutcomeKind {
    /// Execution completed normally.
    Completed,
    /// Execution failed with a typed error.
    Failed,
    /// Execution was cancelled via cancellation token.
    Cancelled,
    /// Execution exceeded its configured deadline.
    TimedOut,
}

impl fmt::Display for ExecutionOutcomeKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let label = match self {
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::TimedOut => "timed_out",
        };
        f.write_str(label)
    }
}

/// Recorded transition within an execution run's lifecycle audit trail.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageTransition {
    /// Prior lifecycle stage.
    pub from: LifecycleStage,
    /// New lifecycle stage.
    pub to: LifecycleStage,
    /// UTC timestamp when the transition occurred.
    pub timestamp: DateTime<Utc>,
    /// Optional explanatory note (e.g., failure reason).
    pub note: Option<String>,
}

/// Tracks and validates the lifecycle state of a single module execution run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionLifecycle {
    current: LifecycleStage,
    transitions: Vec<StageTransition>,
}

impl ExecutionLifecycle {
    /// Initializes a new execution lifecycle at [`LifecycleStage::Registered`].
    #[must_use]
    pub fn new() -> Self {
        Self {
            current: LifecycleStage::Registered,
            transitions: Vec::with_capacity(5),
        }
    }

    /// Returns the current lifecycle stage.
    #[must_use]
    pub const fn current(&self) -> LifecycleStage {
        self.current
    }

    /// Returns the ordered sequence of validated transitions recorded so far.
    #[must_use]
    pub fn transitions(&self) -> &[StageTransition] {
        &self.transitions
    }

    /// Advances the lifecycle to `next`, recording a timestamped transition.
    pub fn transition_to(&mut self, next: LifecycleStage, note: Option<String>) -> Result<()> {
        if self.current.is_terminal() {
            return Err(LifecycleError::AlreadyTerminal {
                stage: self.current.to_string(),
            }
            .into());
        }
        if !self.current.can_transition_to(next) {
            return Err(LifecycleError::InvalidTransition {
                from: self.current.to_string(),
                to: next.to_string(),
            }
            .into());
        }
        let transition = StageTransition {
            from: self.current,
            to: next,
            timestamp: Utc::now(),
            note,
        };
        self.current = next;
        self.transitions.push(transition);
        Ok(())
    }
}

impl Default for ExecutionLifecycle {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn happy_path_lifecycle_transitions() -> Result<()> {
        let mut lc = ExecutionLifecycle::new();
        assert_eq!(lc.current(), LifecycleStage::Registered);

        lc.transition_to(LifecycleStage::Selected, None)?;
        lc.transition_to(LifecycleStage::Configured, None)?;
        lc.transition_to(LifecycleStage::Validated, None)?;
        lc.transition_to(LifecycleStage::Executing, None)?;
        lc.transition_to(LifecycleStage::Completed, Some("ok".to_owned()))?;

        assert_eq!(lc.current(), LifecycleStage::Completed);
        assert!(lc.current().is_terminal());
        assert_eq!(lc.transitions().len(), 5);
        Ok(())
    }

    #[test]
    fn rejects_skipped_stage_and_post_terminal_mutation() -> Result<()> {
        let mut lc = ExecutionLifecycle::new();
        let err = lc.transition_to(LifecycleStage::Executing, None);
        assert!(err.is_err());

        lc.transition_to(LifecycleStage::Selected, None)?;
        lc.transition_to(LifecycleStage::Failed, Some("validation failed".to_owned()))?;
        let post_terminal = lc.transition_to(LifecycleStage::Completed, None);
        assert!(post_terminal.is_err());
        Ok(())
    }
}
