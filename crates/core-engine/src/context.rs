//! Independent execution context passed into [`crate::HardwareModule::execute`].
//!
//! Provides controlled access to the target handle, resolved configuration,
//! cancellation signaling, execution metadata, and bounded diagnostic sinks
//! without exposing internal [`crate::ModuleRegistry`] implementation details.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::events::{EngineEvent, EventBus, EventLevel};
use crate::metadata::ModuleConfig;
use crate::target::TargetHandle;

/// Maximum number of diagnostic entries retained per execution run.
pub const DEFAULT_MAX_DIAGNOSTICS_PER_RUN: usize = 512;

/// Metadata describing who or what initiated an execution run and any bounds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionMetadata {
    /// Logical initiator identifier (e.g. `"cli-console"`, `"fuzzer-campaign"`, `"test"`).
    pub initiator: String,
    /// Optional execution timeout requested by the caller.
    pub timeout: Option<Duration>,
    /// Arbitrary key-value correlation tags.
    pub tags: BTreeMap<String, String>,
}

impl Default for ExecutionMetadata {
    fn default() -> Self {
        Self {
            initiator: "engine".to_owned(),
            timeout: None,
            tags: BTreeMap::new(),
        }
    }
}

impl ExecutionMetadata {
    /// Creates metadata with the specified initiator label.
    #[must_use]
    pub fn with_initiator(initiator: impl Into<String>) -> Self {
        Self {
            initiator: initiator.into(),
            timeout: None,
            tags: BTreeMap::new(),
        }
    }

    /// Adds a correlation tag.
    #[must_use]
    pub fn with_tag(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.tags.insert(key.into(), value.into());
        self
    }
}

/// Structured diagnostic entry emitted during module execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiagnosticEntry {
    /// UTC timestamp when the diagnostic was recorded.
    pub timestamp: DateTime<Utc>,
    /// Severity level.
    pub level: EventLevel,
    /// Subsystem or module component tag.
    pub subsystem: String,
    /// Diagnostic message.
    pub message: String,
}

#[derive(Debug)]
struct DiagnosticBuffer {
    entries: VecDeque<DiagnosticEntry>,
    capacity: usize,
    dropped_count: u64,
}

/// Thread-safe, bounded diagnostic sink shared across an execution run.
#[derive(Debug, Clone)]
pub struct DiagnosticSink {
    run_id: Uuid,
    buffer: Arc<Mutex<DiagnosticBuffer>>,
    events: Option<EventBus>,
}

impl DiagnosticSink {
    /// Creates a new bounded diagnostic sink.
    #[must_use]
    pub fn new(run_id: Uuid, capacity: usize, events: Option<EventBus>) -> Self {
        let bounded = capacity.max(16);
        Self {
            run_id,
            buffer: Arc::new(Mutex::new(DiagnosticBuffer {
                entries: VecDeque::with_capacity(bounded.min(64)),
                capacity: bounded,
                dropped_count: 0,
            })),
            events,
        }
    }

    /// Records a diagnostic entry and forwards it to the engine [`EventBus`] if wired.
    pub fn record(
        &self,
        level: EventLevel,
        subsystem: impl Into<String>,
        message: impl Into<String>,
    ) {
        let subsystem_str = subsystem.into();
        let message_str = message.into();
        let timestamp = Utc::now();

        let entry = DiagnosticEntry {
            timestamp,
            level,
            subsystem: subsystem_str.clone(),
            message: message_str.clone(),
        };

        if let Ok(mut guard) = self.buffer.lock() {
            if guard.entries.len() >= guard.capacity {
                guard.entries.pop_front();
                guard.dropped_count = guard.dropped_count.saturating_add(1);
            }
            guard.entries.push_back(entry);
        }

        if let Some(bus) = &self.events {
            bus.publish(EngineEvent::ExecutionDiagnostic {
                run_id: self.run_id,
                level,
                subsystem: subsystem_str,
                message: message_str,
                timestamp,
            });
        }
    }

    /// Returns a snapshot of all retained diagnostic entries in chronological order.
    #[must_use]
    pub fn snapshot(&self) -> Vec<DiagnosticEntry> {
        self.buffer.lock().map_or_else(
            |_| Vec::new(),
            |guard| guard.entries.iter().cloned().collect(),
        )
    }

    /// Returns the number of older diagnostic entries evicted due to capacity bounds.
    #[must_use]
    pub fn dropped_count(&self) -> u64 {
        self.buffer.lock().map_or(0, |guard| guard.dropped_count)
    }
}

/// Independent execution context delivered to each module invocation.
#[derive(Debug, Clone)]
pub struct ExecutionContext {
    run_id: Uuid,
    target: TargetHandle,
    config: Arc<ModuleConfig>,
    metadata: ExecutionMetadata,
    cancellation: CancellationToken,
    started_at: DateTime<Utc>,
    diagnostics: DiagnosticSink,
}

impl ExecutionContext {
    /// Constructs a new execution context for a validated run.
    #[must_use]
    pub fn new(
        run_id: Uuid,
        target: TargetHandle,
        config: Arc<ModuleConfig>,
        metadata: ExecutionMetadata,
        cancellation: CancellationToken,
        started_at: DateTime<Utc>,
        diagnostics: DiagnosticSink,
    ) -> Self {
        Self {
            run_id,
            target,
            config,
            metadata,
            cancellation,
            started_at,
            diagnostics,
        }
    }

    /// Unique identifier for this execution run.
    #[must_use]
    pub const fn run_id(&self) -> Uuid {
        self.run_id
    }

    /// Handle to the target selected for this execution run.
    #[must_use]
    pub const fn target(&self) -> &TargetHandle {
        &self.target
    }

    /// Resolved module configuration options for this run.
    #[must_use]
    pub fn config(&self) -> &ModuleConfig {
        &self.config
    }

    /// Execution metadata (initiator, timeout, correlation tags).
    #[must_use]
    pub const fn metadata(&self) -> &ExecutionMetadata {
        &self.metadata
    }

    /// Returns the cancellation token associated with this run.
    #[must_use]
    pub const fn cancellation_token(&self) -> &CancellationToken {
        &self.cancellation
    }

    /// Returns `true` if cancellation has been requested for this run.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.cancellation.is_cancelled()
    }

    /// Asynchronously awaits cancellation of this run.
    pub async fn cancelled(&self) {
        self.cancellation.cancelled().await;
    }

    /// UTC timestamp when the execution run began.
    #[must_use]
    pub const fn started_at(&self) -> DateTime<Utc> {
        self.started_at
    }

    /// Emits a structured diagnostic entry into the run's diagnostic sink and event bus.
    pub fn emit_diagnostic(
        &self,
        level: EventLevel,
        subsystem: impl Into<String>,
        message: impl Into<String>,
    ) {
        self.diagnostics.record(level, subsystem, message);
    }

    /// Convenience helper for informational diagnostics.
    pub fn info(&self, subsystem: impl Into<String>, message: impl Into<String>) {
        self.emit_diagnostic(EventLevel::Info, subsystem, message);
    }

    /// Convenience helper for warning diagnostics.
    pub fn warn(&self, subsystem: impl Into<String>, message: impl Into<String>) {
        self.emit_diagnostic(EventLevel::Warn, subsystem, message);
    }

    /// Convenience helper for error diagnostics.
    pub fn error(&self, subsystem: impl Into<String>, message: impl Into<String>) {
        self.emit_diagnostic(EventLevel::Error, subsystem, message);
    }

    /// Records a hardware/target fault diagnostic and transitions the leased target
    /// to [`crate::OperationalState::Faulted`].
    ///
    /// Subsequent runs against this target will be rejected with `TGT_FAULTED`
    /// until an explicit recovery transition is performed.
    pub fn report_target_fault(
        &self,
        reason: impl Into<String>,
        error_code: Option<String>,
    ) -> crate::error::Result<()> {
        let reason_str = reason.into();
        self.error("target", reason_str.clone());
        self.target
            .record_diagnostic(crate::target::DiagnosticSnapshot::faulted(
                reason_str.clone(),
                error_code,
            ))?;
        self.target
            .transition_to(crate::target::OperationalState::Faulted, reason_str)
    }

    /// Returns a snapshot of diagnostics recorded so far.
    #[must_use]
    pub fn diagnostics_snapshot(&self) -> Vec<DiagnosticEntry> {
        self.diagnostics.snapshot()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagnostic_sink_enforces_bounded_ring_capacity() {
        let sink = DiagnosticSink::new(Uuid::new_v4(), 16, None);
        for idx in 0..25_u32 {
            sink.record(EventLevel::Info, "test", format!("msg-{idx}"));
        }

        let entries = sink.snapshot();
        assert_eq!(entries.len(), 16);
        assert_eq!(sink.dropped_count(), 9);
        assert_eq!(entries[0].message, "msg-9");
        assert_eq!(entries[15].message, "msg-24");
    }
}
