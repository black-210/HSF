//! Hardware target modeling, validated state machine, RAII execution leases,
//! and multi-target management.
//!
//! `core-engine` models target capabilities, transport classifications, and
//! operational states without coupling to protocol-specific drivers.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;
use std::sync::{Arc, RwLock};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use uuid::Uuid;

use crate::error::{EngineError, Result, TargetError, ValidationError};
use crate::events::{EngineEvent, EventBus};
use crate::metadata::{CapabilitySet, ConfigValue};

/// Validated identifier for a registered hardware target (e.g. `"uart-dut-0"`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct TargetId(String);

impl TargetId {
    /// Validates and constructs a [`TargetId`].
    ///
    /// Allowed characters: ASCII alphanumeric, `.`, `_`, `-`, and `:`.
    pub fn new(raw: impl Into<String>) -> Result<Self> {
        let value = raw.into();
        if value.is_empty() {
            return Err(ValidationError::InvalidIdentifier {
                kind: "target",
                value,
                reason: "target identifier cannot be empty".to_owned(),
            }
            .into());
        }
        if !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b':'))
        {
            return Err(ValidationError::InvalidIdentifier {
                kind: "target",
                value,
                reason: "must contain only [a-zA-Z0-9._-:]".to_owned(),
            }
            .into());
        }
        Ok(Self(value))
    }

    /// Returns the identifier string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl AsRef<str> for TargetId {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for TargetId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for TargetId {
    type Err = EngineError;

    fn from_str(s: &str) -> Result<Self> {
        Self::new(s)
    }
}

impl TryFrom<String> for TargetId {
    type Error = EngineError;

    fn try_from(value: String) -> Result<Self> {
        Self::new(value)
    }
}

impl From<TargetId> for String {
    fn from(value: TargetId) -> Self {
        value.0
    }
}

/// High-level hardware transport classification associated with a target.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransportKind {
    /// Asynchronous serial UART interface.
    Uart,
    /// Universal Serial Bus interface.
    Usb,
    /// Serial Peripheral Interface bus.
    Spi,
    /// Inter-Integrated Circuit bus.
    I2c,
    /// IEEE 1149.1 JTAG debug port.
    Jtag,
    /// ARM Serial Wire Debug port.
    Swd,
    /// Software mock transport for laboratory-free testing.
    Mock,
    /// Custom or composite transport descriptor.
    Custom(String),
}

impl fmt::Display for TransportKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Uart => f.write_str("uart"),
            Self::Usb => f.write_str("usb"),
            Self::Spi => f.write_str("spi"),
            Self::I2c => f.write_str("i2c"),
            Self::Jtag => f.write_str("jtag"),
            Self::Swd => f.write_str("swd"),
            Self::Mock => f.write_str("mock"),
            Self::Custom(label) => write!(f, "custom:{label}"),
        }
    }
}

/// Physical/logical connection status of a hardware target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionState {
    /// No active transport link to the target.
    Disconnected,
    /// Transport link is open.
    Connected,
}

impl fmt::Display for ConnectionState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Disconnected => f.write_str("disconnected"),
            Self::Connected => f.write_str("connected"),
        }
    }
}

/// Operational state machine for a hardware target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationalState {
    /// Target is physically or logically disconnected.
    Disconnected,
    /// Transport link is established, pending readiness verification.
    Connected,
    /// Target is initialized and eligible to accept module execution.
    Ready,
    /// Target is exclusively leased by an active module execution.
    Busy,
    /// Target observed a critical fault and requires explicit recovery.
    Faulted,
    /// Target state could not be determined or awaits resynchronization.
    Unknown,
}

impl OperationalState {
    /// Validates whether transitioning from `self` to `next` is structurally legal.
    #[must_use]
    pub const fn can_transition_to(self, next: Self) -> bool {
        matches!(
            (self, next),
            (
                Self::Disconnected,
                Self::Connected | Self::Faulted | Self::Unknown
            ) | (
                Self::Connected,
                Self::Ready | Self::Disconnected | Self::Faulted | Self::Unknown
            ) | (
                Self::Ready,
                Self::Busy | Self::Connected | Self::Disconnected | Self::Faulted | Self::Unknown
            ) | (Self::Busy, Self::Ready | Self::Faulted | Self::Disconnected)
                | (
                    Self::Faulted,
                    Self::Disconnected | Self::Connected | Self::Ready | Self::Unknown
                )
                | (
                    Self::Unknown,
                    Self::Disconnected | Self::Connected | Self::Ready | Self::Faulted
                )
        )
    }

    /// Maps an operational state change to the corresponding connection state, if unambiguous.
    #[must_use]
    const fn implied_connection_state(self, current: ConnectionState) -> ConnectionState {
        match self {
            Self::Disconnected => ConnectionState::Disconnected,
            Self::Connected | Self::Ready | Self::Busy => ConnectionState::Connected,
            Self::Faulted | Self::Unknown => current,
        }
    }
}

impl fmt::Display for OperationalState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let label = match self {
            Self::Disconnected => "disconnected",
            Self::Connected => "connected",
            Self::Ready => "ready",
            Self::Busy => "busy",
            Self::Faulted => "faulted",
            Self::Unknown => "unknown",
        };
        f.write_str(label)
    }
}

/// Identifying hardware metadata attached to a target record.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HardwareMetadata {
    /// Optional USB/PCI vendor identifier.
    pub vendor_id: Option<u16>,
    /// Optional USB/PCI product identifier.
    pub product_id: Option<u16>,
    /// Optional device serial number.
    pub serial_number: Option<String>,
    /// Target silicon architecture (e.g. `"ARM Cortex-M4"`, `"RISC-V RV32IMAC"`).
    pub architecture: Option<String>,
    /// Hardware or silicon revision string.
    pub revision: Option<String>,
    /// Observed firmware identifier or version.
    pub firmware_version: Option<String>,
    /// Arbitrary vendor/probe metadata attributes.
    pub attributes: BTreeMap<String, String>,
}

/// Last known diagnostic health snapshot recorded for a target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiagnosticSnapshot {
    /// Timestamp when the snapshot was captured.
    pub recorded_at: DateTime<Utc>,
    /// Whether the target was considered healthy at capture time.
    pub healthy: bool,
    /// Human-readable diagnostic summary.
    pub summary: String,
    /// Optional machine-readable error code if unhealthy.
    pub last_error_code: Option<String>,
    /// Optional round-trip probe/transport latency in microseconds.
    pub latency_us: Option<u64>,
    /// Diagnostic counters or measurements.
    pub counters: BTreeMap<String, u64>,
}

impl DiagnosticSnapshot {
    /// Creates a healthy diagnostic snapshot.
    #[must_use]
    pub fn healthy(summary: impl Into<String>) -> Self {
        Self {
            recorded_at: Utc::now(),
            healthy: true,
            summary: summary.into(),
            last_error_code: None,
            latency_us: None,
            counters: BTreeMap::new(),
        }
    }

    /// Creates an unhealthy/fault diagnostic snapshot.
    #[must_use]
    pub fn faulted(summary: impl Into<String>, error_code: Option<String>) -> Self {
        Self {
            recorded_at: Utc::now(),
            healthy: false,
            summary: summary.into(),
            last_error_code: error_code,
            latency_us: None,
            counters: BTreeMap::new(),
        }
    }
}

/// Creation specification for registering a target in [`TargetManager`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TargetSpec {
    /// Unique target identifier.
    pub id: TargetId,
    /// Human-readable display name.
    pub display_name: String,
    /// Transport classification.
    pub transport: TransportKind,
    /// Initial operational state (defaults to `Disconnected`).
    pub initial_state: OperationalState,
    /// Hardware metadata descriptors.
    pub hardware_metadata: HardwareMetadata,
    /// Capabilities exposed by this target.
    pub capabilities: CapabilitySet,
    /// Target-specific configuration attributes (e.g. port path, default baud).
    pub config_attributes: BTreeMap<String, ConfigValue>,
}

impl TargetSpec {
    /// Constructs a new target specification starting in [`OperationalState::Disconnected`].
    #[must_use]
    pub fn new(id: TargetId, display_name: impl Into<String>, transport: TransportKind) -> Self {
        Self {
            id,
            display_name: display_name.into(),
            transport,
            initial_state: OperationalState::Disconnected,
            hardware_metadata: HardwareMetadata::default(),
            capabilities: CapabilitySet::new(),
            config_attributes: BTreeMap::new(),
        }
    }

    /// Sets the initial operational state.
    #[must_use]
    pub const fn with_initial_state(mut self, state: OperationalState) -> Self {
        self.initial_state = state;
        self
    }

    /// Attaches hardware metadata.
    #[must_use]
    pub fn with_hardware_metadata(mut self, metadata: HardwareMetadata) -> Self {
        self.hardware_metadata = metadata;
        self
    }

    /// Sets supported capabilities.
    #[must_use]
    pub fn with_capabilities(mut self, capabilities: CapabilitySet) -> Self {
        self.capabilities = capabilities;
        self
    }

    /// Inserts a target configuration attribute.
    #[must_use]
    pub fn with_attribute(mut self, key: impl Into<String>, value: impl Into<ConfigValue>) -> Self {
        self.config_attributes.insert(key.into(), value.into());
        self
    }
}

/// Cumulative execution telemetry counters tracked per hardware target.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetStats {
    /// Total execution attempts finalized against this target.
    pub total_runs: u64,
    /// Number of runs ending in `Completed`.
    pub successful_runs: u64,
    /// Number of runs ending in `Failed`, `Cancelled`, or `TimedOut`.
    pub failed_runs: u64,
    /// Cumulative wall-clock execution duration in milliseconds.
    pub total_duration_ms: u64,
    /// Timestamp of the most recently completed or aborted run.
    pub last_run_at: Option<DateTime<Utc>>,
}

/// Immutable point-in-time snapshot of a target's full state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TargetSnapshot {
    /// Unique target identifier.
    pub id: TargetId,
    /// Human-readable display name.
    pub display_name: String,
    /// Transport classification.
    pub transport: TransportKind,
    /// Connection state.
    pub connection_state: ConnectionState,
    /// Operational state.
    pub operational_state: OperationalState,
    /// Hardware metadata.
    pub hardware_metadata: HardwareMetadata,
    /// Declared capabilities.
    pub capabilities: CapabilitySet,
    /// Target configuration attributes.
    pub config_attributes: BTreeMap<String, ConfigValue>,
    /// Last recorded diagnostic state.
    pub last_diagnostic: Option<DiagnosticSnapshot>,
    /// Cumulative execution telemetry counters.
    pub stats: TargetStats,
    /// Timestamp of last state or metadata modification.
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug)]
struct TargetInner {
    display_name: String,
    connection_state: ConnectionState,
    operational_state: OperationalState,
    hardware_metadata: HardwareMetadata,
    capabilities: CapabilitySet,
    config_attributes: BTreeMap<String, ConfigValue>,
    last_diagnostic: Option<DiagnosticSnapshot>,
    stats: TargetStats,
    updated_at: DateTime<Utc>,
}

#[derive(Debug)]
struct TargetEntry {
    id: TargetId,
    transport: TransportKind,
    inner: RwLock<TargetInner>,
    execution_semaphore: Arc<Semaphore>,
    events: Option<EventBus>,
}

/// Shared, thread-safe handle to a registered hardware target.
///
/// Cloning a [`TargetHandle`] is cheap (atomic reference-counted pointer) and
/// provides controlled access to target state, capabilities, and diagnostics
/// without exposing internal registry structures.
#[derive(Debug, Clone)]
pub struct TargetHandle {
    entry: Arc<TargetEntry>,
}

impl TargetHandle {
    fn from_spec(spec: TargetSpec, events: Option<EventBus>) -> Result<Self> {
        if matches!(spec.initial_state, OperationalState::Busy) {
            return Err(TargetError::InvalidStateTransition {
                target_id: spec.id.to_string(),
                from: OperationalState::Disconnected.to_string(),
                to: OperationalState::Busy.to_string(),
            }
            .into());
        }

        let connection_state = match spec.initial_state {
            OperationalState::Disconnected
            | OperationalState::Faulted
            | OperationalState::Unknown => ConnectionState::Disconnected,
            OperationalState::Connected | OperationalState::Ready | OperationalState::Busy => {
                ConnectionState::Connected
            }
        };

        let inner = TargetInner {
            display_name: spec.display_name,
            connection_state,
            operational_state: spec.initial_state,
            hardware_metadata: spec.hardware_metadata,
            capabilities: spec.capabilities,
            config_attributes: spec.config_attributes,
            last_diagnostic: None,
            stats: TargetStats::default(),
            updated_at: Utc::now(),
        };

        Ok(Self {
            entry: Arc::new(TargetEntry {
                id: spec.id,
                transport: spec.transport,
                inner: RwLock::new(inner),
                execution_semaphore: Arc::new(Semaphore::new(1)),
                events,
            }),
        })
    }

    /// Returns the target's immutable identifier.
    #[must_use]
    pub fn id(&self) -> &TargetId {
        &self.entry.id
    }

    /// Returns the target's immutable transport kind.
    #[must_use]
    pub fn transport(&self) -> &TransportKind {
        &self.entry.transport
    }

    /// Captures a consistent, point-in-time [`TargetSnapshot`].
    pub fn snapshot(&self) -> Result<TargetSnapshot> {
        let guard = self
            .entry
            .inner
            .read()
            .map_err(|_| EngineError::from(TargetError::LockPoisoned))?;

        Ok(TargetSnapshot {
            id: self.entry.id.clone(),
            display_name: guard.display_name.clone(),
            transport: self.entry.transport.clone(),
            connection_state: guard.connection_state,
            operational_state: guard.operational_state,
            hardware_metadata: guard.hardware_metadata.clone(),
            capabilities: guard.capabilities.clone(),
            config_attributes: guard.config_attributes.clone(),
            last_diagnostic: guard.last_diagnostic.clone(),
            stats: guard.stats.clone(),
            updated_at: guard.updated_at,
        })
    }

    /// Returns the current [`OperationalState`] without cloning metadata.
    pub fn operational_state(&self) -> Result<OperationalState> {
        let guard = self
            .entry
            .inner
            .read()
            .map_err(|_| EngineError::from(TargetError::LockPoisoned))?;
        Ok(guard.operational_state)
    }

    /// Returns the current [`ConnectionState`].
    pub fn connection_state(&self) -> Result<ConnectionState> {
        let guard = self
            .entry
            .inner
            .read()
            .map_err(|_| EngineError::from(TargetError::LockPoisoned))?;
        Ok(guard.connection_state)
    }

    /// Verifies that this target declares all capabilities in `required`.
    pub fn check_capabilities(&self, required: &CapabilitySet) -> Result<()> {
        let guard = self
            .entry
            .inner
            .read()
            .map_err(|_| EngineError::from(TargetError::LockPoisoned))?;
        let missing = required.missing_from(&guard.capabilities);
        if !missing.is_empty() {
            return Err(crate::error::CapabilityError::MissingCapabilities {
                target_id: self.entry.id.to_string(),
                missing: missing.into_iter().map(|c| c.to_string()).collect(),
            }
            .into());
        }
        Ok(())
    }

    /// Reads a target configuration attribute by key.
    pub fn get_attribute(&self, key: &str) -> Result<Option<ConfigValue>> {
        let guard = self
            .entry
            .inner
            .read()
            .map_err(|_| EngineError::from(TargetError::LockPoisoned))?;
        Ok(guard.config_attributes.get(key).cloned())
    }

    /// Updates or inserts a target configuration attribute.
    pub fn set_attribute(
        &self,
        key: impl Into<String>,
        value: impl Into<ConfigValue>,
    ) -> Result<()> {
        let mut guard = self
            .entry
            .inner
            .write()
            .map_err(|_| EngineError::from(TargetError::LockPoisoned))?;
        guard.config_attributes.insert(key.into(), value.into());
        guard.updated_at = Utc::now();
        Ok(())
    }

    /// Records the latest diagnostic snapshot on the target.
    pub fn record_diagnostic(&self, snapshot: DiagnosticSnapshot) -> Result<()> {
        let mut guard = self
            .entry
            .inner
            .write()
            .map_err(|_| EngineError::from(TargetError::LockPoisoned))?;
        guard.last_diagnostic = Some(snapshot);
        guard.updated_at = Utc::now();
        Ok(())
    }

    /// Updates cumulative execution telemetry counters for this target.
    pub fn record_execution_outcome(&self, succeeded: bool, duration_ms: u64) -> Result<()> {
        let mut guard = self
            .entry
            .inner
            .write()
            .map_err(|_| EngineError::from(TargetError::LockPoisoned))?;
        guard.stats.total_runs = guard.stats.total_runs.saturating_add(1);
        if succeeded {
            guard.stats.successful_runs = guard.stats.successful_runs.saturating_add(1);
        } else {
            guard.stats.failed_runs = guard.stats.failed_runs.saturating_add(1);
        }
        guard.stats.total_duration_ms = guard.stats.total_duration_ms.saturating_add(duration_ms);
        guard.stats.last_run_at = Some(Utc::now());
        guard.updated_at = Utc::now();
        Ok(())
    }

    /// Updates hardware metadata discovered after initial registration.
    pub fn update_hardware_metadata<F>(&self, updater: F) -> Result<()>
    where
        F: FnOnce(&mut HardwareMetadata),
    {
        let mut guard = self
            .entry
            .inner
            .write()
            .map_err(|_| EngineError::from(TargetError::LockPoisoned))?;
        updater(&mut guard.hardware_metadata);
        guard.updated_at = Utc::now();
        Ok(())
    }

    /// Performs a validated operational state transition and emits a change event.
    pub fn transition_to(&self, next: OperationalState, reason: impl Into<String>) -> Result<()> {
        let reason_str = reason.into();
        let (from, to) = {
            let mut guard = self
                .entry
                .inner
                .write()
                .map_err(|_| EngineError::from(TargetError::LockPoisoned))?;

            let from = guard.operational_state;
            if !from.can_transition_to(next) {
                return Err(TargetError::InvalidStateTransition {
                    target_id: self.entry.id.to_string(),
                    from: from.to_string(),
                    to: next.to_string(),
                }
                .into());
            }

            guard.operational_state = next;
            guard.connection_state = next.implied_connection_state(guard.connection_state);
            guard.updated_at = Utc::now();
            (from, next)
        };

        if let Some(bus) = &self.entry.events {
            bus.publish(EngineEvent::TargetStateChanged {
                target_id: self.entry.id.clone(),
                from,
                to,
                reason: reason_str,
                timestamp: Utc::now(),
            });
        }
        Ok(())
    }

    /// Acquires an exclusive execution lease on the target, transitioning `Ready -> Busy`.
    ///
    /// If the target is not `Ready` or is already `Busy`, returns a typed [`TargetError`]
    /// without blocking. When the returned [`TargetExecutionLease`] is dropped (for example
    /// on error, cancellation, or timeout), it deterministically restores the target from
    /// `Busy` back to `Ready` unless explicitly transitioned to `Faulted` or completed.
    pub fn acquire_execution_lease(&self, run_id: Uuid) -> Result<TargetExecutionLease> {
        let permit = self
            .entry
            .execution_semaphore
            .clone()
            .try_acquire_owned()
            .map_err(|_| {
                EngineError::from(TargetError::TargetBusy {
                    target_id: self.entry.id.to_string(),
                })
            })?;

        let current = self.operational_state()?;
        match current {
            OperationalState::Ready => {}
            OperationalState::Busy => {
                drop(permit);
                return Err(TargetError::TargetBusy {
                    target_id: self.entry.id.to_string(),
                }
                .into());
            }
            OperationalState::Disconnected => {
                drop(permit);
                return Err(TargetError::TargetDisconnected {
                    target_id: self.entry.id.to_string(),
                }
                .into());
            }
            OperationalState::Faulted => {
                let detail = self
                    .snapshot()?
                    .last_diagnostic
                    .map_or_else(|| "unspecified fault".to_owned(), |d| d.summary);
                drop(permit);
                return Err(TargetError::TargetFaulted {
                    target_id: self.entry.id.to_string(),
                    reason: detail,
                }
                .into());
            }
            OperationalState::Connected | OperationalState::Unknown => {
                drop(permit);
                return Err(TargetError::NotReady {
                    target_id: self.entry.id.to_string(),
                    state: current.to_string(),
                }
                .into());
            }
        }

        self.transition_to(
            OperationalState::Busy,
            format!("acquired by execution run {run_id}"),
        )?;

        Ok(TargetExecutionLease {
            target: self.clone(),
            run_id,
            permit: Some(permit),
            finalized: false,
        })
    }
}

/// RAII lease guarding exclusive target execution (`Ready -> Busy -> Ready/Faulted`).
///
/// Guarantees that a target cannot remain stuck in [`OperationalState::Busy`] if
/// an operation fails, times out, or its async future is cancelled and dropped.
#[derive(Debug)]
pub struct TargetExecutionLease {
    target: TargetHandle,
    run_id: Uuid,
    permit: Option<OwnedSemaphorePermit>,
    finalized: bool,
}

impl TargetExecutionLease {
    /// Marks execution complete and transitions `Busy -> Ready`.
    pub fn release_ready(mut self) -> Result<()> {
        self.finalized = true;
        let state = self.target.operational_state()?;
        if state == OperationalState::Busy {
            self.target.transition_to(
                OperationalState::Ready,
                format!("released by execution run {}", self.run_id),
            )?;
        }
        drop(self.permit.take());
        Ok(())
    }

    /// Marks the target as faulted (`Busy -> Faulted`) and records a diagnostic fault snapshot.
    pub fn release_faulted(
        mut self,
        reason: impl Into<String>,
        error_code: Option<String>,
    ) -> Result<()> {
        self.finalized = true;
        let reason_str = reason.into();
        let _ = self
            .target
            .record_diagnostic(DiagnosticSnapshot::faulted(reason_str.clone(), error_code));
        let state = self.target.operational_state()?;
        if state == OperationalState::Busy {
            self.target
                .transition_to(OperationalState::Faulted, reason_str)?;
        }
        drop(self.permit.take());
        Ok(())
    }
}

impl Drop for TargetExecutionLease {
    fn drop(&mut self) {
        if !self.finalized {
            if let Ok(OperationalState::Busy) = self.target.operational_state() {
                let _ = self.target.transition_to(
                    OperationalState::Ready,
                    format!(
                        "automatic cleanup after aborted/cancelled run {}",
                        self.run_id
                    ),
                );
            }
            drop(self.permit.take());
        }
    }
}

/// Thread-safe registry managing multiple simultaneously registered hardware targets.
#[derive(Debug, Clone)]
pub struct TargetManager {
    targets: Arc<RwLock<BTreeMap<TargetId, TargetHandle>>>,
    events: EventBus,
}

impl TargetManager {
    /// Creates a new [`TargetManager`] wired to `events`.
    #[must_use]
    pub fn new(events: EventBus) -> Self {
        Self {
            targets: Arc::new(RwLock::new(BTreeMap::new())),
            events,
        }
    }

    /// Registers a new hardware target. Rejects duplicate [`TargetId`] values.
    pub fn register(&self, spec: TargetSpec) -> Result<TargetHandle> {
        let id = spec.id.clone();
        let transport = spec.transport.clone();
        let handle = TargetHandle::from_spec(spec, Some(self.events.clone()))?;

        {
            let mut guard = self
                .targets
                .write()
                .map_err(|_| EngineError::from(TargetError::LockPoisoned))?;
            if guard.contains_key(&id) {
                return Err(TargetError::DuplicateTarget { id: id.to_string() }.into());
            }
            guard.insert(id.clone(), handle.clone());
        }

        self.events.publish(EngineEvent::TargetRegistered {
            target_id: id,
            transport,
            timestamp: Utc::now(),
        });

        Ok(handle)
    }

    /// Unregisters a target, returning its final [`TargetSnapshot`].
    ///
    /// Refuses removal while the target is actively [`OperationalState::Busy`].
    pub fn unregister(&self, id: &TargetId) -> Result<TargetSnapshot> {
        let mut guard = self
            .targets
            .write()
            .map_err(|_| EngineError::from(TargetError::LockPoisoned))?;

        let Some(existing) = guard.get(id) else {
            return Err(TargetError::TargetNotFound { id: id.to_string() }.into());
        };

        if existing.operational_state()? == OperationalState::Busy {
            return Err(TargetError::TargetBusy {
                target_id: id.to_string(),
            }
            .into());
        }

        let removed = guard
            .remove(id)
            .ok_or_else(|| TargetError::TargetNotFound { id: id.to_string() })?;
        let snapshot = removed.snapshot()?;
        drop(guard);

        self.events.publish(EngineEvent::TargetUnregistered {
            target_id: id.clone(),
            timestamp: Utc::now(),
        });

        Ok(snapshot)
    }

    /// Retrieves a handle to a registered target by ID.
    pub fn get(&self, id: &TargetId) -> Result<TargetHandle> {
        let guard = self
            .targets
            .read()
            .map_err(|_| EngineError::from(TargetError::LockPoisoned))?;
        guard
            .get(id)
            .cloned()
            .ok_or_else(|| TargetError::TargetNotFound { id: id.to_string() }.into())
    }

    /// Returns `true` if `id` is currently registered.
    pub fn contains(&self, id: &TargetId) -> Result<bool> {
        let guard = self
            .targets
            .read()
            .map_err(|_| EngineError::from(TargetError::LockPoisoned))?;
        Ok(guard.contains_key(id))
    }

    /// Lists deterministic snapshots of all registered targets ordered by [`TargetId`].
    pub fn list(&self) -> Result<Vec<TargetSnapshot>> {
        let handles: Vec<TargetHandle> = {
            let guard = self
                .targets
                .read()
                .map_err(|_| EngineError::from(TargetError::LockPoisoned))?;
            guard.values().cloned().collect()
        };

        let mut snapshots = Vec::with_capacity(handles.len());
        for handle in handles {
            snapshots.push(handle.snapshot()?);
        }
        Ok(snapshots)
    }

    /// Transitions a target to [`OperationalState::Connected`].
    pub fn connect(&self, id: &TargetId) -> Result<()> {
        let handle = self.get(id)?;
        handle.transition_to(OperationalState::Connected, "target connected")
    }

    /// Transitions a target to [`OperationalState::Ready`].
    pub fn mark_ready(&self, id: &TargetId) -> Result<()> {
        let handle = self.get(id)?;
        handle.transition_to(OperationalState::Ready, "target ready")
    }

    /// Transitions a target to [`OperationalState::Disconnected`].
    pub fn disconnect(&self, id: &TargetId) -> Result<()> {
        let handle = self.get(id)?;
        handle.transition_to(OperationalState::Disconnected, "target disconnected")
    }

    /// Transitions a target to [`OperationalState::Faulted`] and records a fault snapshot.
    pub fn mark_faulted(&self, id: &TargetId, reason: impl Into<String>) -> Result<()> {
        let handle = self.get(id)?;
        let reason_str = reason.into();
        handle.record_diagnostic(DiagnosticSnapshot::faulted(reason_str.clone(), None))?;
        handle.transition_to(OperationalState::Faulted, reason_str)
    }

    /// Explicitly recovers a `Faulted` or `Unknown` target back to `Ready` via `Connected`.
    pub fn recover_ready(&self, id: &TargetId, reason: impl Into<String>) -> Result<()> {
        let handle = self.get(id)?;
        let reason_str = reason.into();
        let current = handle.operational_state()?;
        match current {
            OperationalState::Ready => Ok(()),
            OperationalState::Faulted | OperationalState::Unknown => {
                handle.transition_to(OperationalState::Connected, reason_str.clone())?;
                handle.transition_to(OperationalState::Ready, reason_str)
            }
            OperationalState::Connected => {
                handle.transition_to(OperationalState::Ready, reason_str)
            }
            OperationalState::Disconnected | OperationalState::Busy => {
                Err(TargetError::InvalidStateTransition {
                    target_id: id.to_string(),
                    from: current.to_string(),
                    to: OperationalState::Ready.to_string(),
                }
                .into())
            }
        }
    }
}

impl Default for TargetManager {
    fn default() -> Self {
        Self::new(EventBus::default())
    }
}
