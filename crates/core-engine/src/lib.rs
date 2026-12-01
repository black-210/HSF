//! Core orchestration engine for the Hardware Security & Physical Assessment Framework.
//!
//! `core-engine` provides protocol-agnostic abstractions shared by every subsystem
//! in the workspace:
//!
//! - [`HardwareModule`]: Asynchronous, capability-declared trait for extensible modules.
//! - [`ModuleRegistry`]: Concurrent runtime registry supporting deterministic discovery,
//!   active run cancellation, bounded [`ExecutionHistory`], and lock-free dispatch.
//! - [`TargetManager`] & [`TargetHandle`]: Multi-target state management with validated
//!   operational state transitions, telemetry counters, and RAII [`TargetExecutionLease`] guards.
//! - [`EngineRuntime`]: Unified runtime facade coordinating events, modules, and targets.
//!
//! # Quick Example
//!
//! ```rust
//! use core_engine::{
//!     CapabilityId, CapabilitySet, EngineRuntime, OperationalState, TargetId, TargetSpec,
//!     TransportKind,
//! };
//!
//! # fn main() -> core_engine::Result<()> {
//! let runtime = EngineRuntime::new();
//! let target_id = TargetId::new("uart-0")?;
//! runtime.targets().register(
//!     TargetSpec::new(target_id.clone(), "Mock UART", TransportKind::Mock)
//!         .with_capabilities(CapabilitySet::new().with(CapabilityId::UART)),
//! )?;
//! runtime.targets().connect(&target_id)?;
//! runtime.targets().mark_ready(&target_id)?;
//! assert_eq!(
//!     runtime.targets().get(&target_id)?.operational_state()?,
//!     OperationalState::Ready
//! );
//! # Ok(())
//! # }
//! ```

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod context;
pub mod error;
pub mod events;
pub mod execution;
pub mod lifecycle;
pub mod metadata;
pub mod module;
pub mod registry;
pub mod target;

pub use context::{DiagnosticEntry, DiagnosticSink, ExecutionContext, ExecutionMetadata};
pub use error::{
    CapabilityError, ConfigError, EngineError, ErrorSubsystem, EventBusError, ExecutionError,
    LifecycleError, RegistryError, Result, TargetError, ValidationError,
};
pub use events::{EngineEvent, EventBus, EventLevel, DEFAULT_EVENT_BUS_CAPACITY};
pub use execution::{
    ActiveRunInfo, ActiveRunTracker, ExecutionHistory, ExecutionReport, ExecutionRequest,
    ExecutionStats, TrackedExecutionError, DEFAULT_EXECUTION_HISTORY_CAPACITY,
};
pub use lifecycle::{ExecutionLifecycle, ExecutionOutcomeKind, LifecycleStage, StageTransition};
pub use metadata::{
    CapabilityId, CapabilitySet, ConfigConstraint, ConfigOptionSpec, ConfigValue, ConfigValueType,
    ModuleCategory, ModuleConfig, ModuleId, ModuleMetadata,
};
pub use module::{
    DynHardwareModule, ExecutionArtifact, ExecutionOutput, HardwareModule, MetricValue,
};
pub use registry::ModuleRegistry;
pub use target::{
    ConnectionState, DiagnosticSnapshot, HardwareMetadata, OperationalState, TargetExecutionLease,
    TargetHandle, TargetId, TargetManager, TargetSnapshot, TargetSpec, TargetStats, TransportKind,
};

/// Unified runtime facade coordinating a shared [`EventBus`], [`ModuleRegistry`],
/// and [`TargetManager`].
#[derive(Debug, Clone)]
pub struct EngineRuntime {
    events: EventBus,
    registry: ModuleRegistry,
    targets: TargetManager,
}

impl EngineRuntime {
    /// Creates an [`EngineRuntime`] with default event bus and execution history capacities.
    #[must_use]
    pub fn new() -> Self {
        Self::with_capacities(
            DEFAULT_EVENT_BUS_CAPACITY,
            DEFAULT_EXECUTION_HISTORY_CAPACITY,
        )
    }

    /// Creates an [`EngineRuntime`] with explicit bounded capacities for events and history.
    #[must_use]
    pub fn with_capacities(event_capacity: usize, history_capacity: usize) -> Self {
        let events = EventBus::new(event_capacity);
        let registry = ModuleRegistry::with_history_capacity(events.clone(), history_capacity);
        let targets = TargetManager::new(events.clone());
        Self {
            events,
            registry,
            targets,
        }
    }

    /// Returns the shared [`EventBus`].
    #[must_use]
    pub const fn events(&self) -> &EventBus {
        &self.events
    }

    /// Returns the runtime [`ModuleRegistry`].
    #[must_use]
    pub const fn registry(&self) -> &ModuleRegistry {
        &self.registry
    }

    /// Returns the multi-target [`TargetManager`].
    #[must_use]
    pub const fn targets(&self) -> &TargetManager {
        &self.targets
    }

    /// Dispatches an [`ExecutionRequest`] through the shared registry and target manager.
    pub async fn execute(&self, request: ExecutionRequest) -> Result<ExecutionReport> {
        self.registry.execute(request, &self.targets).await
    }

    /// Cancels all active runs and returns how many in-flight executions were signalled.
    #[must_use]
    pub fn shutdown(&self) -> usize {
        self.registry.cancel_all()
    }
}

impl Default for EngineRuntime {
    fn default() -> Self {
        Self::new()
    }
}
