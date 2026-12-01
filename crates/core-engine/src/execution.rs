//! Execution request, structured report, bounded history, active run tracking,
//! and lifecycle-enforcing orchestration.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::context::{
    DiagnosticEntry, DiagnosticSink, ExecutionContext, ExecutionMetadata,
    DEFAULT_MAX_DIAGNOSTICS_PER_RUN,
};
use crate::error::{EngineError, ErrorSubsystem, ExecutionError, Result};
use crate::events::{EngineEvent, EventBus, EventLevel};
use crate::lifecycle::{ExecutionLifecycle, ExecutionOutcomeKind, LifecycleStage};
use crate::metadata::{ModuleConfig, ModuleId};
use crate::module::{DynHardwareModule, ExecutionOutput};
use crate::target::{TargetExecutionLease, TargetHandle, TargetId, TargetManager};

/// Default bounded capacity for retained [`ExecutionReport`] records.
pub const DEFAULT_EXECUTION_HISTORY_CAPACITY: usize = 1024;

/// Request parameters for executing a registered [`crate::HardwareModule`] against a target.
#[derive(Debug, Clone)]
pub struct ExecutionRequest {
    /// Identifier of the module to execute.
    pub module_id: ModuleId,
    /// Identifier of the target device to assess.
    pub target_id: TargetId,
    /// Caller-provided module configuration options.
    pub config: ModuleConfig,
    /// Optional execution timeout.
    pub timeout: Option<Duration>,
    /// Cancellation token used to abort execution cooperatively or preemptively.
    pub cancellation: CancellationToken,
    /// Execution correlation metadata.
    pub metadata: ExecutionMetadata,
}

impl ExecutionRequest {
    /// Creates a new [`ExecutionRequest`] with default configuration and no timeout.
    #[must_use]
    pub fn new(module_id: ModuleId, target_id: TargetId) -> Self {
        Self {
            module_id,
            target_id,
            config: ModuleConfig::new(),
            timeout: None,
            cancellation: CancellationToken::new(),
            metadata: ExecutionMetadata::default(),
        }
    }

    /// Attaches module configuration options.
    #[must_use]
    pub fn with_config(mut self, config: ModuleConfig) -> Self {
        self.config = config;
        self
    }

    /// Sets an execution timeout.
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self.metadata.timeout = Some(timeout);
        self
    }

    /// Sets a custom cancellation token.
    #[must_use]
    pub fn with_cancellation(mut self, token: CancellationToken) -> Self {
        self.cancellation = token;
        self
    }

    /// Sets execution metadata.
    #[must_use]
    pub fn with_metadata(mut self, metadata: ExecutionMetadata) -> Self {
        let timeout = self.timeout;
        self.metadata = metadata;
        if self.metadata.timeout.is_none() {
            self.metadata.timeout = timeout;
        }
        self
    }
}

/// Comprehensive, serializable report produced for every orchestrated module execution.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExecutionReport {
    /// Unique execution run identifier.
    pub run_id: Uuid,
    /// Executed module identifier.
    pub module_id: ModuleId,
    /// Target identifier.
    pub target_id: TargetId,
    /// Terminal outcome classification.
    pub outcome: ExecutionOutcomeKind,
    /// Complete lifecycle stage history.
    pub lifecycle: ExecutionLifecycle,
    /// Structured module output when execution succeeded.
    pub output: Option<ExecutionOutput>,
    /// Originating error subsystem when execution failed.
    pub error_subsystem: Option<ErrorSubsystem>,
    /// Stable machine-readable error code when execution failed.
    pub error_code: Option<String>,
    /// Human-readable error message when execution failed.
    pub error_message: Option<String>,
    /// Structured diagnostics recorded during the run.
    pub diagnostics: Vec<DiagnosticEntry>,
    /// UTC timestamp when the orchestration began.
    pub started_at: DateTime<Utc>,
    /// UTC timestamp when the orchestration completed.
    pub finished_at: DateTime<Utc>,
    /// Wall-clock duration in milliseconds.
    pub duration_ms: u64,
}

/// Boxed failure payload combining the partial [`ExecutionReport`] and typed [`EngineError`].
pub type TrackedExecutionError = Box<(ExecutionReport, EngineError)>;

/// Metadata snapshot of a currently in-flight execution run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveRunInfo {
    /// Unique execution run identifier.
    pub run_id: Uuid,
    /// Module currently executing.
    pub module_id: ModuleId,
    /// Target currently leased.
    pub target_id: TargetId,
    /// Initiator label from [`ExecutionMetadata`].
    pub initiator: String,
    /// UTC timestamp when the run began.
    pub started_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
struct ActiveRunEntry {
    info: ActiveRunInfo,
    cancellation: CancellationToken,
}

/// Thread-safe tracker of currently executing runs, supporting live inspection and cancellation.
#[derive(Debug, Clone, Default)]
pub struct ActiveRunTracker {
    runs: Arc<RwLock<BTreeMap<Uuid, ActiveRunEntry>>>,
}

impl ActiveRunTracker {
    /// Creates an empty [`ActiveRunTracker`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub(crate) fn insert(
        &self,
        info: ActiveRunInfo,
        cancellation: CancellationToken,
    ) -> ActiveRunGuard {
        let run_id = info.run_id;
        if let Ok(mut guard) = self.runs.write() {
            guard.insert(run_id, ActiveRunEntry { info, cancellation });
        }
        ActiveRunGuard {
            tracker: self.clone(),
            run_id,
        }
    }

    /// Lists all currently active execution runs in deterministic [`Uuid`] order.
    #[must_use]
    pub fn list(&self) -> Vec<ActiveRunInfo> {
        self.runs.read().map_or_else(
            |_| Vec::new(),
            |guard| guard.values().map(|entry| entry.info.clone()).collect(),
        )
    }

    /// Returns the number of currently active runs.
    #[must_use]
    pub fn len(&self) -> usize {
        self.runs.read().map_or(0, |guard| guard.len())
    }

    /// Returns `true` if no runs are currently active.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Cancels an active execution run by `run_id`.
    pub fn cancel(&self, run_id: Uuid) -> Result<()> {
        let token = {
            let guard = self.runs.read().map_err(|_| {
                EngineError::from(ExecutionError::InternalInvariant {
                    message: "active run tracker lock poisoned".to_owned(),
                })
            })?;
            guard
                .get(&run_id)
                .map(|entry| entry.cancellation.clone())
                .ok_or(ExecutionError::RunNotFound { run_id })?
        };
        token.cancel();
        Ok(())
    }

    /// Signals cancellation for all active execution runs and returns how many were signalled.
    #[must_use]
    pub fn cancel_all(&self) -> usize {
        let tokens: Vec<CancellationToken> = self.runs.read().map_or_else(
            |_| Vec::new(),
            |guard| guard.values().map(|e| e.cancellation.clone()).collect(),
        );
        let count = tokens.len();
        for token in tokens {
            token.cancel();
        }
        count
    }
}

pub(crate) struct ActiveRunGuard {
    tracker: ActiveRunTracker,
    run_id: Uuid,
}

impl Drop for ActiveRunGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.tracker.runs.write() {
            guard.remove(&self.run_id);
        }
    }
}

/// Aggregate execution statistics maintained by [`ExecutionHistory`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionStats {
    /// Total number of recorded execution runs (including evicted historical runs).
    pub total_runs: u64,
    /// Total runs completed successfully.
    pub completed: u64,
    /// Total runs failed.
    pub failed: u64,
    /// Total runs cancelled.
    pub cancelled: u64,
    /// Total runs timed out.
    pub timed_out: u64,
    /// Cumulative duration in milliseconds across all recorded runs.
    pub total_duration_ms: u64,
    /// Maximum single-run duration observed in milliseconds.
    pub max_duration_ms: u64,
}

impl ExecutionStats {
    /// Mean run duration in milliseconds (`0` when `total_runs == 0`).
    #[must_use]
    pub const fn avg_duration_ms(&self) -> u64 {
        match self.total_duration_ms.checked_div(self.total_runs) {
            Some(avg) => avg,
            None => 0,
        }
    }
}

#[derive(Debug)]
struct HistoryInner {
    capacity: usize,
    reports: VecDeque<ExecutionReport>,
    stats: ExecutionStats,
}

/// Bounded, thread-safe in-memory store of recent [`ExecutionReport`]s and aggregate statistics.
#[derive(Debug, Clone)]
pub struct ExecutionHistory {
    inner: Arc<RwLock<HistoryInner>>,
}

impl ExecutionHistory {
    /// Creates a new [`ExecutionHistory`] retaining up to `capacity` recent reports (minimum 16).
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        let bounded = capacity.max(16);
        Self {
            inner: Arc::new(RwLock::new(HistoryInner {
                capacity: bounded,
                reports: VecDeque::with_capacity(bounded.min(128)),
                stats: ExecutionStats::default(),
            })),
        }
    }

    /// Records a finalized [`ExecutionReport`] and updates aggregate counters.
    pub fn record(&self, report: ExecutionReport) {
        if let Ok(mut guard) = self.inner.write() {
            guard.stats.total_runs = guard.stats.total_runs.saturating_add(1);
            match report.outcome {
                ExecutionOutcomeKind::Completed => {
                    guard.stats.completed = guard.stats.completed.saturating_add(1);
                }
                ExecutionOutcomeKind::Failed => {
                    guard.stats.failed = guard.stats.failed.saturating_add(1);
                }
                ExecutionOutcomeKind::Cancelled => {
                    guard.stats.cancelled = guard.stats.cancelled.saturating_add(1);
                }
                ExecutionOutcomeKind::TimedOut => {
                    guard.stats.timed_out = guard.stats.timed_out.saturating_add(1);
                }
            }
            guard.stats.total_duration_ms = guard
                .stats
                .total_duration_ms
                .saturating_add(report.duration_ms);
            guard.stats.max_duration_ms = guard.stats.max_duration_ms.max(report.duration_ms);

            if guard.reports.len() >= guard.capacity {
                guard.reports.pop_front();
            }
            guard.reports.push_back(report);
        }
    }

    /// Returns up to `limit` most recent reports in reverse chronological order.
    #[must_use]
    pub fn recent(&self, limit: usize) -> Vec<ExecutionReport> {
        self.inner.read().map_or_else(
            |_| Vec::new(),
            |guard| guard.reports.iter().rev().take(limit).cloned().collect(),
        )
    }

    /// Retrieves a retained report by `run_id`.
    #[must_use]
    pub fn get(&self, run_id: Uuid) -> Option<ExecutionReport> {
        self.inner.read().ok().and_then(|guard| {
            guard
                .reports
                .iter()
                .rev()
                .find(|report| report.run_id == run_id)
                .cloned()
        })
    }

    /// Returns retained reports targeting `target_id` in reverse chronological order.
    #[must_use]
    pub fn by_target(&self, target_id: &TargetId) -> Vec<ExecutionReport> {
        self.inner.read().map_or_else(
            |_| Vec::new(),
            |guard| {
                guard
                    .reports
                    .iter()
                    .rev()
                    .filter(|r| &r.target_id == target_id)
                    .cloned()
                    .collect()
            },
        )
    }

    /// Returns retained reports produced by `module_id` in reverse chronological order.
    #[must_use]
    pub fn by_module(&self, module_id: &ModuleId) -> Vec<ExecutionReport> {
        self.inner.read().map_or_else(
            |_| Vec::new(),
            |guard| {
                guard
                    .reports
                    .iter()
                    .rev()
                    .filter(|r| &r.module_id == module_id)
                    .cloned()
                    .collect()
            },
        )
    }

    /// Returns cumulative execution statistics.
    #[must_use]
    pub fn stats(&self) -> ExecutionStats {
        self.inner
            .read()
            .map_or_else(|_| ExecutionStats::default(), |guard| guard.stats.clone())
    }

    /// Returns the number of currently retained reports.
    #[must_use]
    pub fn len(&self) -> usize {
        self.inner.read().map_or(0, |guard| guard.reports.len())
    }

    /// Returns `true` if no reports are currently retained.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Clears retained reports and resets statistics.
    pub fn clear(&self) {
        if let Ok(mut guard) = self.inner.write() {
            guard.reports.clear();
            guard.stats = ExecutionStats::default();
        }
    }
}

impl Default for ExecutionHistory {
    fn default() -> Self {
        Self::new(DEFAULT_EXECUTION_HISTORY_CAPACITY)
    }
}

enum RaceResult {
    Finished(Result<ExecutionOutput>),
    Cancelled,
    TimedOut(u64),
}

struct PreparedExecution {
    target: TargetHandle,
    lease: TargetExecutionLease,
    config: Arc<ModuleConfig>,
}

struct RunSession<'a> {
    run_id: Uuid,
    request: ExecutionRequest,
    lifecycle: ExecutionLifecycle,
    diagnostics: DiagnosticSink,
    events: &'a EventBus,
    history: &'a ExecutionHistory,
    target_handle: Option<TargetHandle>,
    started_at: DateTime<Utc>,
    monotonic_start: Instant,
}

impl<'a> RunSession<'a> {
    fn new(request: ExecutionRequest, events: &'a EventBus, history: &'a ExecutionHistory) -> Self {
        let run_id = Uuid::new_v4();
        let diagnostics = DiagnosticSink::new(
            run_id,
            DEFAULT_MAX_DIAGNOSTICS_PER_RUN,
            Some(events.clone()),
        );
        Self {
            run_id,
            request,
            lifecycle: ExecutionLifecycle::new(),
            diagnostics,
            events,
            history,
            target_handle: None,
            started_at: Utc::now(),
            monotonic_start: Instant::now(),
        }
    }

    fn elapsed_ms(&self) -> u64 {
        u64::try_from(self.monotonic_start.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    fn advance(&mut self, stage: LifecycleStage, note: Option<String>) -> Result<()> {
        self.lifecycle.transition_to(stage, note)?;
        self.events.publish(EngineEvent::LifecycleStageChanged {
            run_id: self.run_id,
            module_id: self.request.module_id.clone(),
            target_id: self.request.target_id.clone(),
            stage,
            timestamp: Utc::now(),
        });
        Ok(())
    }

    fn fail(
        mut self,
        outcome: ExecutionOutcomeKind,
        terminal_stage: LifecycleStage,
        err: EngineError,
        note: String,
    ) -> TrackedExecutionError {
        let _ = self.advance(terminal_stage, Some(note));
        let finished_at = Utc::now();
        let duration_ms = self.elapsed_ms();
        if let Some(target) = &self.target_handle {
            let _ = target.record_execution_outcome(false, duration_ms);
        }
        let report = ExecutionReport {
            run_id: self.run_id,
            module_id: self.request.module_id,
            target_id: self.request.target_id,
            outcome,
            lifecycle: self.lifecycle,
            output: None,
            error_subsystem: Some(err.subsystem()),
            error_code: Some(err.error_code().to_owned()),
            error_message: Some(err.to_string()),
            diagnostics: self.diagnostics.snapshot(),
            started_at: self.started_at,
            finished_at,
            duration_ms,
        };
        self.history.record(report.clone());
        publish_finished(self.events, &report);
        Box::new((report, err))
    }

    fn fail_with_err(self, err: EngineError) -> TrackedExecutionError {
        let note = err.to_string();
        self.fail(
            ExecutionOutcomeKind::Failed,
            LifecycleStage::Failed,
            err,
            note,
        )
    }

    fn complete(mut self, output: ExecutionOutput) -> ExecutionReport {
        let _ = self.advance(LifecycleStage::Completed, None);
        let finished_at = Utc::now();
        let duration_ms = self.elapsed_ms();
        if let Some(target) = &self.target_handle {
            let _ = target.record_execution_outcome(true, duration_ms);
        }
        let report = ExecutionReport {
            run_id: self.run_id,
            module_id: self.request.module_id,
            target_id: self.request.target_id,
            outcome: ExecutionOutcomeKind::Completed,
            lifecycle: self.lifecycle,
            output: Some(output),
            error_subsystem: None,
            error_code: None,
            error_message: None,
            diagnostics: self.diagnostics.snapshot(),
            started_at: self.started_at,
            finished_at,
            duration_ms,
        };
        self.history.record(report.clone());
        publish_finished(self.events, &report);
        report
    }
}

fn prepare_run(
    session: &mut RunSession<'_>,
    module: &DynHardwareModule,
    targets: &TargetManager,
) -> std::result::Result<PreparedExecution, EngineError> {
    if session.request.cancellation.is_cancelled() {
        return Err(ExecutionError::Cancelled {
            run_id: session.run_id,
        }
        .into());
    }

    let resolved_config = module
        .validate_config(&session.request.config)
        .inspect_err(|err| {
            session
                .diagnostics
                .record(EventLevel::Error, "configuration", err.to_string());
        })?;
    session.advance(LifecycleStage::Configured, None)?;

    let target = targets.get(&session.request.target_id).inspect_err(|err| {
        session
            .diagnostics
            .record(EventLevel::Error, "target", err.to_string());
    })?;
    session.target_handle = Some(target.clone());

    target
        .check_capabilities(module.required_capabilities())
        .inspect_err(|err| {
            session
                .diagnostics
                .record(EventLevel::Error, "capability", err.to_string());
        })?;

    let lease = target
        .acquire_execution_lease(session.run_id)
        .inspect_err(|err| {
            session
                .diagnostics
                .record(EventLevel::Error, "target", err.to_string());
        })?;

    if let Err(err) = session.advance(LifecycleStage::Validated, None) {
        drop(lease);
        return Err(err);
    }

    Ok(PreparedExecution {
        target,
        lease,
        config: Arc::new(resolved_config),
    })
}

async fn run_bounded(
    module: DynHardwareModule,
    ctx: ExecutionContext,
    cancel: &CancellationToken,
    child_cancel: &CancellationToken,
    timeout: Option<Duration>,
) -> RaceResult {
    let module_future = module.execute(ctx);
    match timeout {
        Some(limit) => {
            let duration_ms = u64::try_from(limit.as_millis()).unwrap_or(u64::MAX);
            tokio::select! {
                biased;
                () = cancel.cancelled() => RaceResult::Cancelled,
                () = tokio::time::sleep(limit) => {
                    child_cancel.cancel();
                    RaceResult::TimedOut(duration_ms)
                }
                res = module_future => RaceResult::Finished(res),
            }
        }
        None => {
            tokio::select! {
                biased;
                () = cancel.cancelled() => RaceResult::Cancelled,
                res = module_future => RaceResult::Finished(res),
            }
        }
    }
}

/// Runs a resolved module through the full execution lifecycle without holding
/// any lock on [`crate::ModuleRegistry`].
pub(crate) async fn execute_resolved(
    module: DynHardwareModule,
    request: ExecutionRequest,
    targets: &TargetManager,
    events: &EventBus,
    active_runs: &ActiveRunTracker,
    history: &ExecutionHistory,
) -> std::result::Result<ExecutionReport, TrackedExecutionError> {
    let mut session = RunSession::new(request, events, history);
    let _active_guard = active_runs.insert(
        ActiveRunInfo {
            run_id: session.run_id,
            module_id: session.request.module_id.clone(),
            target_id: session.request.target_id.clone(),
            initiator: session.request.metadata.initiator.clone(),
            started_at: session.started_at,
        },
        session.request.cancellation.clone(),
    );

    if let Err(err) = session.advance(LifecycleStage::Selected, None) {
        return Err(session.fail_with_err(err));
    }

    let prepared = match prepare_run(&mut session, &module, targets) {
        Ok(prepared) => prepared,
        Err(err) => {
            if matches!(
                err,
                EngineError::Execution(ExecutionError::Cancelled { .. })
            ) {
                return Err(session.fail(
                    ExecutionOutcomeKind::Cancelled,
                    LifecycleStage::Cancelled,
                    err,
                    "cancelled prior to configuration".to_owned(),
                ));
            }
            return Err(session.fail_with_err(err));
        }
    };

    if let Err(err) = session.advance(LifecycleStage::Executing, None) {
        drop(prepared.lease);
        return Err(session.fail_with_err(err));
    }

    let child_cancel = session.request.cancellation.child_token();
    let ctx = ExecutionContext::new(
        session.run_id,
        prepared.target,
        prepared.config,
        session.request.metadata.clone(),
        child_cancel.clone(),
        session.started_at,
        session.diagnostics.clone(),
    );

    let race = run_bounded(
        module,
        ctx,
        &session.request.cancellation,
        &child_cancel,
        session.request.timeout,
    )
    .await;

    finalize_run(session, prepared.lease, race)
}

fn finalize_run(
    session: RunSession<'_>,
    lease: TargetExecutionLease,
    race: RaceResult,
) -> std::result::Result<ExecutionReport, TrackedExecutionError> {
    match race {
        RaceResult::Finished(Ok(output)) => {
            if let Err(err) = lease.release_ready() {
                return Err(session.fail_with_err(err));
            }
            Ok(session.complete(output))
        }
        RaceResult::Finished(Err(err)) => {
            let _ = lease.release_ready();
            session.diagnostics.record(
                EventLevel::Error,
                err.subsystem().to_string(),
                err.to_string(),
            );
            Err(session.fail_with_err(err))
        }
        RaceResult::Cancelled => {
            drop(lease);
            let err: EngineError = ExecutionError::Cancelled {
                run_id: session.run_id,
            }
            .into();
            session
                .diagnostics
                .record(EventLevel::Warn, "execution", err.to_string());
            Err(session.fail(
                ExecutionOutcomeKind::Cancelled,
                LifecycleStage::Cancelled,
                err,
                "cancelled during execution".to_owned(),
            ))
        }
        RaceResult::TimedOut(limit_ms) => {
            drop(lease);
            let err: EngineError = ExecutionError::Timeout {
                run_id: session.run_id,
                duration_ms: limit_ms,
            }
            .into();
            session
                .diagnostics
                .record(EventLevel::Error, "execution", err.to_string());
            Err(session.fail(
                ExecutionOutcomeKind::TimedOut,
                LifecycleStage::Failed,
                err,
                format!("timed out after {limit_ms} ms"),
            ))
        }
    }
}

fn publish_finished(events: &EventBus, report: &ExecutionReport) {
    events.publish(EngineEvent::ExecutionFinished {
        run_id: report.run_id,
        module_id: report.module_id.clone(),
        target_id: report.target_id.clone(),
        outcome: report.outcome,
        duration_ms: report.duration_ms,
        timestamp: report.finished_at,
    });
}
