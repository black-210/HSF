//! Bounded, non-blocking event propagation bus for engine observability.

use chrono::{DateTime, Utc};
use semver::Version;
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;
use uuid::Uuid;

use crate::lifecycle::{ExecutionOutcomeKind, LifecycleStage};
use crate::metadata::ModuleId;
use crate::target::{OperationalState, TargetId, TransportKind};

/// Default bounded capacity of the broadcast event channel.
pub const DEFAULT_EVENT_BUS_CAPACITY: usize = 256;

/// Severity level for diagnostic events emitted during module execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventLevel {
    /// Fine-grained trace diagnostics.
    Trace,
    /// Developer debugging diagnostics.
    Debug,
    /// Informational operational milestones.
    Info,
    /// Non-fatal conditions or degraded responses.
    Warn,
    /// Execution or hardware errors.
    Error,
}

impl std::fmt::Display for EventLevel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let label = match self {
            Self::Trace => "trace",
            Self::Debug => "debug",
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Error => "error",
        };
        f.write_str(label)
    }
}

/// Structured events emitted by `core-engine` subsystems.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event_type", rename_all = "snake_case")]
pub enum EngineEvent {
    /// A module was registered in the runtime registry.
    ModuleRegistered {
        /// Registered module ID.
        module_id: ModuleId,
        /// Registered module version.
        version: Version,
        /// Event timestamp.
        timestamp: DateTime<Utc>,
    },
    /// A module was removed from the runtime registry.
    ModuleUnregistered {
        /// Unregistered module ID.
        module_id: ModuleId,
        /// Event timestamp.
        timestamp: DateTime<Utc>,
    },
    /// A hardware target was registered.
    TargetRegistered {
        /// Registered target ID.
        target_id: TargetId,
        /// Target transport classification.
        transport: TransportKind,
        /// Event timestamp.
        timestamp: DateTime<Utc>,
    },
    /// A hardware target was unregistered.
    TargetUnregistered {
        /// Unregistered target ID.
        target_id: TargetId,
        /// Event timestamp.
        timestamp: DateTime<Utc>,
    },
    /// A hardware target transitioned between operational states.
    TargetStateChanged {
        /// Target identifier.
        target_id: TargetId,
        /// Previous operational state.
        from: OperationalState,
        /// New operational state.
        to: OperationalState,
        /// Reason for the transition.
        reason: String,
        /// Event timestamp.
        timestamp: DateTime<Utc>,
    },
    /// An execution run advanced to a new lifecycle stage.
    LifecycleStageChanged {
        /// Execution run ID.
        run_id: Uuid,
        /// Module ID.
        module_id: ModuleId,
        /// Target ID.
        target_id: TargetId,
        /// Newly entered lifecycle stage.
        stage: LifecycleStage,
        /// Event timestamp.
        timestamp: DateTime<Utc>,
    },
    /// A module emitted a structured diagnostic message during execution.
    ExecutionDiagnostic {
        /// Execution run ID.
        run_id: Uuid,
        /// Diagnostic severity level.
        level: EventLevel,
        /// Originating subsystem or component tag.
        subsystem: String,
        /// Diagnostic text message.
        message: String,
        /// Event timestamp.
        timestamp: DateTime<Utc>,
    },
    /// An execution run reached a terminal outcome.
    ExecutionFinished {
        /// Execution run ID.
        run_id: Uuid,
        /// Module ID.
        module_id: ModuleId,
        /// Target ID.
        target_id: TargetId,
        /// Terminal outcome classification.
        outcome: ExecutionOutcomeKind,
        /// Total execution duration in milliseconds.
        duration_ms: u64,
        /// Event timestamp.
        timestamp: DateTime<Utc>,
    },
}

/// Bounded, multi-consumer broadcast event bus.
///
/// Slow consumers automatically lag without applying unbounded memory growth or
/// blocking engine execution paths.
#[derive(Debug, Clone)]
pub struct EventBus {
    sender: broadcast::Sender<EngineEvent>,
    capacity: usize,
}

impl EventBus {
    /// Creates an [`EventBus`] with the requested bounded ring capacity (minimum 16).
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        let bounded = capacity.max(16);
        let (sender, _) = broadcast::channel(bounded);
        Self {
            sender,
            capacity: bounded,
        }
    }

    /// Returns the configured ring buffer capacity.
    #[must_use]
    pub const fn capacity(&self) -> usize {
        self.capacity
    }

    /// Publishes an event to all active subscribers without blocking.
    ///
    /// Returns the number of active subscribers that received the event.
    pub fn publish(&self, event: EngineEvent) -> usize {
        tracing::trace!(?event, "engine event published");
        self.sender.send(event).unwrap_or(0)
    }

    /// Creates a new broadcast receiver subscribed from this point forward.
    #[must_use]
    pub fn subscribe(&self) -> broadcast::Receiver<EngineEvent> {
        self.sender.subscribe()
    }

    /// Returns the number of currently active subscribers.
    #[must_use]
    pub fn subscriber_count(&self) -> usize {
        self.sender.receiver_count()
    }
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new(DEFAULT_EVENT_BUS_CAPACITY)
    }
}
