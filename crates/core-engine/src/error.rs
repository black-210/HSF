//! Structured, typed error hierarchy for `core-engine`.
//!
//! Every error preserves its originating subsystem (`ErrorSubsystem`), a stable
//! machine-readable `error_code()`, and underlying error sources so callers
//! never need to parse human-readable strings.

use std::error::Error as StdError;
use thiserror::Error;
use uuid::Uuid;

/// Identifies the subsystem within `core-engine` that originated an error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorSubsystem {
    /// Runtime module registry and discovery.
    Registry,
    /// Hardware target registration, state transitions, and leases.
    Target,
    /// Execution lifecycle state machine.
    Lifecycle,
    /// Identifier and constraint validation.
    Validation,
    /// Hardware capability matching.
    Capability,
    /// Module execution orchestration, timeouts, and cancellation.
    Execution,
    /// Module or target configuration parsing and validation.
    Configuration,
    /// Internal event propagation bus.
    EventBus,
}

impl std::fmt::Display for ErrorSubsystem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let label = match self {
            Self::Registry => "registry",
            Self::Target => "target",
            Self::Lifecycle => "lifecycle",
            Self::Validation => "validation",
            Self::Capability => "capability",
            Self::Execution => "execution",
            Self::Configuration => "configuration",
            Self::EventBus => "event_bus",
        };
        f.write_str(label)
    }
}

/// Top-level error type returned by `core-engine` public APIs.
#[derive(Debug, Error)]
pub enum EngineError {
    /// Error from the runtime module registry.
    #[error("[registry] {0}")]
    Registry(#[from] RegistryError),

    /// Error from target management or target state transitions.
    #[error("[target] {0}")]
    Target(#[from] TargetError),

    /// Error from the execution lifecycle state machine.
    #[error("[lifecycle] {0}")]
    Lifecycle(#[from] LifecycleError),

    /// Error from identifier or invariant validation.
    #[error("[validation] {0}")]
    Validation(#[from] ValidationError),

    /// Error from hardware capability verification.
    #[error("[capability] {0}")]
    Capability(#[from] CapabilityError),

    /// Error during module execution, cancellation, or timeout handling.
    #[error("[execution] {0}")]
    Execution(#[from] ExecutionError),

    /// Error validating or resolving module/target configuration.
    #[error("[configuration] {0}")]
    Configuration(#[from] ConfigError),

    /// Error from the internal event propagation bus.
    #[error("[event_bus] {0}")]
    EventBus(#[from] EventBusError),
}

impl EngineError {
    /// Returns the subsystem that originated this error.
    #[must_use]
    pub const fn subsystem(&self) -> ErrorSubsystem {
        match self {
            Self::Registry(_) => ErrorSubsystem::Registry,
            Self::Target(_) => ErrorSubsystem::Target,
            Self::Lifecycle(_) => ErrorSubsystem::Lifecycle,
            Self::Validation(_) => ErrorSubsystem::Validation,
            Self::Capability(_) => ErrorSubsystem::Capability,
            Self::Execution(_) => ErrorSubsystem::Execution,
            Self::Configuration(_) => ErrorSubsystem::Configuration,
            Self::EventBus(_) => ErrorSubsystem::EventBus,
        }
    }

    /// Returns a stable, machine-readable error code for programmatic handling.
    #[must_use]
    pub const fn error_code(&self) -> &'static str {
        match self {
            Self::Registry(err) => err.error_code(),
            Self::Target(err) => err.error_code(),
            Self::Lifecycle(err) => err.error_code(),
            Self::Validation(err) => err.error_code(),
            Self::Capability(err) => err.error_code(),
            Self::Execution(err) => err.error_code(),
            Self::Configuration(err) => err.error_code(),
            Self::EventBus(err) => err.error_code(),
        }
    }
}

/// Errors produced by [`crate::ModuleRegistry`].
#[derive(Debug, Error)]
pub enum RegistryError {
    /// Attempted to register a module whose identifier is already present.
    #[error("module '{id}' is already registered")]
    DuplicateModule {
        /// Conflicting module identifier.
        id: String,
    },

    /// Requested module identifier does not exist in the registry.
    #[error("module '{id}' was not found")]
    ModuleNotFound {
        /// Missing module identifier.
        id: String,
    },

    /// A synchronization lock protecting registry state was poisoned.
    #[error("registry synchronization lock was poisoned")]
    LockPoisoned,
}

impl RegistryError {
    /// Returns the stable machine-readable code for this registry error.
    #[must_use]
    pub const fn error_code(&self) -> &'static str {
        match self {
            Self::DuplicateModule { .. } => "REG_DUPLICATE_MODULE",
            Self::ModuleNotFound { .. } => "REG_MODULE_NOT_FOUND",
            Self::LockPoisoned => "REG_LOCK_POISONED",
        }
    }
}

/// Errors produced by [`crate::TargetManager`] and [`crate::TargetHandle`].
#[derive(Debug, Error)]
pub enum TargetError {
    /// Attempted to register a target whose identifier already exists.
    #[error("target '{id}' is already registered")]
    DuplicateTarget {
        /// Conflicting target identifier.
        id: String,
    },

    /// Requested target identifier was not found.
    #[error("target '{id}' was not found")]
    TargetNotFound {
        /// Missing target identifier.
        id: String,
    },

    /// Attempted an illegal operational state transition.
    #[error("invalid state transition for target '{target_id}': {from} -> {to}")]
    InvalidStateTransition {
        /// Target identifier.
        target_id: String,
        /// Current operational state.
        from: String,
        /// Requested operational state.
        to: String,
    },

    /// Target exists but is not in the `Ready` operational state.
    #[error("target '{target_id}' is not ready (current state: {state})")]
    NotReady {
        /// Target identifier.
        target_id: String,
        /// Current operational state.
        state: String,
    },

    /// Target is currently executing another operation.
    #[error("target '{target_id}' is busy with an active execution")]
    TargetBusy {
        /// Target identifier.
        target_id: String,
    },

    /// Target is in a faulted state and requires explicit recovery before execution.
    #[error("target '{target_id}' is faulted: {reason}")]
    TargetFaulted {
        /// Target identifier.
        target_id: String,
        /// Recorded fault reason.
        reason: String,
    },

    /// Target is currently disconnected.
    #[error("target '{target_id}' is disconnected")]
    TargetDisconnected {
        /// Target identifier.
        target_id: String,
    },

    /// Synchronization lock protecting target state was poisoned.
    #[error("target synchronization lock was poisoned")]
    LockPoisoned,
}

impl TargetError {
    /// Returns the stable machine-readable code for this target error.
    #[must_use]
    pub const fn error_code(&self) -> &'static str {
        match self {
            Self::DuplicateTarget { .. } => "TGT_DUPLICATE_TARGET",
            Self::TargetNotFound { .. } => "TGT_NOT_FOUND",
            Self::InvalidStateTransition { .. } => "TGT_INVALID_TRANSITION",
            Self::NotReady { .. } => "TGT_NOT_READY",
            Self::TargetBusy { .. } => "TGT_BUSY",
            Self::TargetFaulted { .. } => "TGT_FAULTED",
            Self::TargetDisconnected { .. } => "TGT_DISCONNECTED",
            Self::LockPoisoned => "TGT_LOCK_POISONED",
        }
    }
}

/// Errors produced by [`crate::ExecutionLifecycle`].
#[derive(Debug, Error)]
pub enum LifecycleError {
    /// Attempted a disallowed lifecycle stage transition.
    #[error("invalid lifecycle transition from {from} to {to}")]
    InvalidTransition {
        /// Current lifecycle stage.
        from: String,
        /// Requested lifecycle stage.
        to: String,
    },

    /// Lifecycle has already reached a terminal stage.
    #[error("execution lifecycle already terminated at stage {stage}")]
    AlreadyTerminal {
        /// Terminal lifecycle stage.
        stage: String,
    },
}

impl LifecycleError {
    /// Returns the stable machine-readable code for this lifecycle error.
    #[must_use]
    pub const fn error_code(&self) -> &'static str {
        match self {
            Self::InvalidTransition { .. } => "LC_INVALID_TRANSITION",
            Self::AlreadyTerminal { .. } => "LC_ALREADY_TERMINAL",
        }
    }
}

/// Errors produced when validating identifiers or structural invariants.
#[derive(Debug, Error)]
pub enum ValidationError {
    /// Provided identifier string failed syntax validation.
    #[error("invalid {kind} identifier '{value}': {reason}")]
    InvalidIdentifier {
        /// Identifier type name (e.g., `module`, `target`, `capability`).
        kind: &'static str,
        /// Rejected input string.
        value: String,
        /// Explanation of why validation failed.
        reason: String,
    },

    /// General structural constraint violation.
    #[error("constraint violation on '{field}': {message}")]
    ConstraintViolation {
        /// Field or attribute name.
        field: String,
        /// Violation detail.
        message: String,
    },
}

impl ValidationError {
    /// Returns the stable machine-readable code for this validation error.
    #[must_use]
    pub const fn error_code(&self) -> &'static str {
        match self {
            Self::InvalidIdentifier { .. } => "VAL_INVALID_IDENTIFIER",
            Self::ConstraintViolation { .. } => "VAL_CONSTRAINT_VIOLATION",
        }
    }
}

/// Errors produced when checking required capabilities against a target.
#[derive(Debug, Error)]
pub enum CapabilityError {
    /// Target lacks one or more capabilities declared by the module.
    #[error("target '{target_id}' is missing required capabilities: {}", missing.join(", "))]
    MissingCapabilities {
        /// Target identifier.
        target_id: String,
        /// Missing capability identifiers.
        missing: Vec<String>,
    },
}

impl CapabilityError {
    /// Returns the stable machine-readable code for this capability error.
    #[must_use]
    pub const fn error_code(&self) -> &'static str {
        match self {
            Self::MissingCapabilities { .. } => "CAP_MISSING_CAPABILITIES",
        }
    }
}

/// Errors produced during module execution.
#[derive(Debug, Error)]
pub enum ExecutionError {
    /// Module execution exceeded its configured timeout.
    #[error("execution run {run_id} timed out after {duration_ms} ms")]
    Timeout {
        /// Unique execution run identifier.
        run_id: Uuid,
        /// Configured timeout duration in milliseconds.
        duration_ms: u64,
    },

    /// Module execution was cancelled via its cancellation token.
    #[error("execution run {run_id} was cancelled")]
    Cancelled {
        /// Unique execution run identifier.
        run_id: Uuid,
    },

    /// Module returned a domain-specific failure during execution.
    #[error("module '{module_id}' execution failed: {reason}")]
    ModuleFailed {
        /// Module identifier.
        module_id: String,
        /// Failure summary.
        reason: String,
        /// Optional underlying source error.
        #[source]
        source: Option<Box<dyn StdError + Send + Sync>>,
    },

    /// Requested active execution run identifier was not found or already completed.
    #[error("active execution run {run_id} was not found")]
    RunNotFound {
        /// Missing or already-finished run identifier.
        run_id: Uuid,
    },

    /// Internal engine invariant failure.
    #[error("internal execution invariant violated: {message}")]
    InternalInvariant {
        /// Invariant violation detail.
        message: String,
    },
}

impl ExecutionError {
    /// Convenience constructor for [`ExecutionError::ModuleFailed`] without a boxed source.
    #[must_use]
    pub fn module_failed(module_id: impl Into<String>, reason: impl Into<String>) -> Self {
        Self::ModuleFailed {
            module_id: module_id.into(),
            reason: reason.into(),
            source: None,
        }
    }

    /// Convenience constructor for [`ExecutionError::ModuleFailed`] preserving a source error.
    #[must_use]
    pub fn module_failed_with_source<E>(
        module_id: impl Into<String>,
        reason: impl Into<String>,
        source: E,
    ) -> Self
    where
        E: StdError + Send + Sync + 'static,
    {
        Self::ModuleFailed {
            module_id: module_id.into(),
            reason: reason.into(),
            source: Some(Box::new(source)),
        }
    }

    /// Returns the stable machine-readable code for this execution error.
    #[must_use]
    pub const fn error_code(&self) -> &'static str {
        match self {
            Self::Timeout { .. } => "EXE_TIMEOUT",
            Self::Cancelled { .. } => "EXE_CANCELLED",
            Self::ModuleFailed { .. } => "EXE_MODULE_FAILED",
            Self::RunNotFound { .. } => "EXE_RUN_NOT_FOUND",
            Self::InternalInvariant { .. } => "EXE_INTERNAL_INVARIANT",
        }
    }
}

/// Errors produced when validating or accessing module configuration options.
#[derive(Debug, Error)]
pub enum ConfigError {
    /// A required configuration option was omitted.
    #[error("missing required configuration option '{key}'")]
    MissingRequiredOption {
        /// Configuration key name.
        key: String,
    },

    /// An unrecognized configuration option was provided when strict validation is enabled.
    #[error("unknown configuration option '{key}'")]
    UnknownOption {
        /// Unrecognized configuration key name.
        key: String,
    },

    /// Configuration option value type did not match the declared schema.
    #[error("configuration option '{key}' expected {expected}, got {actual}")]
    TypeMismatch {
        /// Configuration key name.
        key: String,
        /// Expected value type.
        expected: String,
        /// Actual value type.
        actual: String,
    },

    /// Configuration value failed semantic validation.
    #[error("invalid value for configuration option '{key}': {reason}")]
    InvalidValue {
        /// Configuration key name.
        key: String,
        /// Explanation of why the value is invalid.
        reason: String,
    },
}

impl ConfigError {
    /// Returns the stable machine-readable code for this configuration error.
    #[must_use]
    pub const fn error_code(&self) -> &'static str {
        match self {
            Self::MissingRequiredOption { .. } => "CFG_MISSING_REQUIRED",
            Self::UnknownOption { .. } => "CFG_UNKNOWN_OPTION",
            Self::TypeMismatch { .. } => "CFG_TYPE_MISMATCH",
            Self::InvalidValue { .. } => "CFG_INVALID_VALUE",
        }
    }
}

/// Errors produced by the internal event bus.
#[derive(Debug, Error)]
pub enum EventBusError {
    /// Event dispatch failed.
    #[error("failed to dispatch event: {reason}")]
    SendFailed {
        /// Failure detail.
        reason: String,
    },
}

impl EventBusError {
    /// Returns the stable machine-readable code for this event bus error.
    #[must_use]
    pub const fn error_code(&self) -> &'static str {
        match self {
            Self::SendFailed { .. } => "EVT_SEND_FAILED",
        }
    }
}

/// Standard `Result` alias used across `core-engine`.
pub type Result<T> = std::result::Result<T, EngineError>;
