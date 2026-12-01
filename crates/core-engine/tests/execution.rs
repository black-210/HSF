//! Integration tests for end-to-end execution lifecycle, capability matching,
//! timeouts, cancellation, error cleanup, and concurrent target isolation.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use core_engine::{
    CapabilityId, CapabilitySet, ConfigOptionSpec, ConfigValueType, EngineError, EventBus,
    ExecutionArtifact, ExecutionContext, ExecutionError, ExecutionOutcomeKind, ExecutionOutput,
    ExecutionRequest, HardwareModule, LifecycleStage, ModuleCategory, ModuleConfig, ModuleId,
    ModuleRegistry, OperationalState, Result, TargetId, TargetManager, TargetSpec, TransportKind,
};
use semver::Version;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

enum Behavior {
    Success,
    Fail,
    Sleep(Duration),
    WaitNotify(Arc<Notify>),
}

struct TestModule {
    id: ModuleId,
    version: Version,
    caps: CapabilitySet,
    options: Vec<ConfigOptionSpec>,
    behavior: Behavior,
}

impl TestModule {
    fn new(id: &str, caps: CapabilitySet, behavior: Behavior) -> Self {
        Self {
            id: ModuleId::new(id).unwrap(),
            version: Version::new(0, 1, 0),
            caps,
            options: vec![ConfigOptionSpec::optional(
                "TAG",
                "Optional execution tag",
                ConfigValueType::String,
                None,
            )],
            behavior,
        }
    }
}

#[async_trait]
impl HardwareModule for TestModule {
    fn id(&self) -> &ModuleId {
        &self.id
    }

    fn name(&self) -> &str {
        "Test Module"
    }

    fn description(&self) -> &str {
        "Configurable test module"
    }

    fn version(&self) -> &Version {
        &self.version
    }

    fn category(&self) -> ModuleCategory {
        ModuleCategory::ProtocolAnalysis
    }

    fn required_capabilities(&self) -> &CapabilitySet {
        &self.caps
    }

    fn options(&self) -> &[ConfigOptionSpec] {
        &self.options
    }

    async fn execute(&self, ctx: ExecutionContext) -> Result<ExecutionOutput> {
        ctx.info("test_module", "running execution body");
        match &self.behavior {
            Behavior::Success => Ok(ExecutionOutput::new("completed successfully")
                .with_metric("bytes_read", 64_u64)
                .with_artifact(ExecutionArtifact::new(
                    "capture.bin",
                    "application/octet-stream",
                    Bytes::from_static(&[0xDE, 0xAD, 0xBE, 0xEF]),
                ))),
            Behavior::Fail => Err(ExecutionError::module_failed(
                self.id.as_str(),
                "simulated protocol NAK",
            )
            .into()),
            Behavior::Sleep(dur) => {
                tokio::select! {
                    () = ctx.cancelled() => Err(ExecutionError::Cancelled { run_id: ctx.run_id() }.into()),
                    () = tokio::time::sleep(*dur) => Ok(ExecutionOutput::new("woke up")),
                }
            }
            Behavior::WaitNotify(notify) => {
                notify.notify_one();
                ctx.cancelled().await;
                Err(ExecutionError::Cancelled {
                    run_id: ctx.run_id(),
                }
                .into())
            }
        }
    }
}

fn setup_ready_target(manager: &TargetManager, id: &str, caps: CapabilitySet) -> TargetId {
    let tid = TargetId::new(id).unwrap();
    manager
        .register(TargetSpec::new(tid.clone(), id, TransportKind::Mock).with_capabilities(caps))
        .unwrap();
    manager.connect(&tid).unwrap();
    manager.mark_ready(&tid).unwrap();
    tid
}

#[tokio::test]
async fn complete_lifecycle_and_artifact_output() {
    let events = EventBus::default();
    let registry = ModuleRegistry::new(events.clone());
    let targets = TargetManager::new(events);

    let caps = CapabilitySet::new().with(CapabilityId::SPI);
    let module = Arc::new(TestModule::new(
        "spi/probe",
        caps.clone(),
        Behavior::Success,
    ));
    registry.register(module).unwrap();

    let tid = setup_ready_target(&targets, "spi-dut", caps);

    let req = ExecutionRequest::new(ModuleId::new("spi/probe").unwrap(), tid.clone())
        .with_config(ModuleConfig::new().with("TAG", "lab-run-1"));

    let report = registry.execute(req, &targets).await.unwrap();
    assert_eq!(report.outcome, ExecutionOutcomeKind::Completed);
    assert_eq!(report.lifecycle.current(), LifecycleStage::Completed);

    let stages: Vec<LifecycleStage> = report
        .lifecycle
        .transitions()
        .iter()
        .map(|t| t.to)
        .collect();
    assert_eq!(
        stages,
        vec![
            LifecycleStage::Selected,
            LifecycleStage::Configured,
            LifecycleStage::Validated,
            LifecycleStage::Executing,
            LifecycleStage::Completed,
        ]
    );

    let output = report.output.unwrap();
    assert_eq!(output.artifacts[0].data.as_ref(), &[0xDE, 0xAD, 0xBE, 0xEF]);
    assert_eq!(
        targets.get(&tid).unwrap().operational_state().unwrap(),
        OperationalState::Ready
    );
}

#[tokio::test]
async fn missing_capabilities_rejected_before_executing() {
    let registry = ModuleRegistry::default();
    let targets = TargetManager::default();

    let required = CapabilitySet::new()
        .with(CapabilityId::JTAG)
        .with(CapabilityId::MEMORY_READ);
    registry
        .register(Arc::new(TestModule::new(
            "jtag/mem-dump",
            required,
            Behavior::Success,
        )))
        .unwrap();

    let tid = setup_ready_target(
        &targets,
        "uart-only",
        CapabilitySet::new().with(CapabilityId::UART),
    );

    let req = ExecutionRequest::new(ModuleId::new("jtag/mem-dump").unwrap(), tid.clone());
    let (report, err) = *registry
        .execute_tracked(req, &targets)
        .await
        .unwrap()
        .unwrap_err();

    assert_eq!(err.error_code(), "CAP_MISSING_CAPABILITIES");
    assert_eq!(report.lifecycle.current(), LifecycleStage::Failed);
    assert_eq!(
        targets.get(&tid).unwrap().operational_state().unwrap(),
        OperationalState::Ready
    );
}

#[tokio::test]
async fn module_failure_restores_target_ready_state() {
    let registry = ModuleRegistry::default();
    let targets = TargetManager::default();

    registry
        .register(Arc::new(TestModule::new(
            "test/fail",
            CapabilitySet::new(),
            Behavior::Fail,
        )))
        .unwrap();

    let tid = setup_ready_target(&targets, "dut-fail", CapabilitySet::new());
    let req = ExecutionRequest::new(ModuleId::new("test/fail").unwrap(), tid.clone());

    let (report, err) = *registry
        .execute_tracked(req, &targets)
        .await
        .unwrap()
        .unwrap_err();

    assert_eq!(err.error_code(), "EXE_MODULE_FAILED");
    assert_eq!(report.outcome, ExecutionOutcomeKind::Failed);
    assert_eq!(report.lifecycle.current(), LifecycleStage::Failed);
    // Crucial: target must NOT remain stuck in Busy after failure.
    assert_eq!(
        targets.get(&tid).unwrap().operational_state().unwrap(),
        OperationalState::Ready
    );
}

#[tokio::test]
async fn timeout_cancels_execution_and_releases_target() {
    let registry = ModuleRegistry::default();
    let targets = TargetManager::default();

    registry
        .register(Arc::new(TestModule::new(
            "test/slow",
            CapabilitySet::new(),
            Behavior::Sleep(Duration::from_secs(5)),
        )))
        .unwrap();

    let tid = setup_ready_target(&targets, "dut-slow", CapabilitySet::new());
    let req = ExecutionRequest::new(ModuleId::new("test/slow").unwrap(), tid.clone())
        .with_timeout(Duration::from_millis(30));

    let (report, err) = *registry
        .execute_tracked(req, &targets)
        .await
        .unwrap()
        .unwrap_err();

    assert_eq!(err.error_code(), "EXE_TIMEOUT");
    assert_eq!(report.outcome, ExecutionOutcomeKind::TimedOut);
    assert_eq!(report.lifecycle.current(), LifecycleStage::Failed);
    assert_eq!(
        targets.get(&tid).unwrap().operational_state().unwrap(),
        OperationalState::Ready
    );
}

#[tokio::test]
async fn cancellation_and_concurrent_target_contention_handled_cleanly() {
    let registry = ModuleRegistry::default();
    let targets = TargetManager::default();

    let entered = Arc::new(Notify::new());
    registry
        .register(Arc::new(TestModule::new(
            "test/wait",
            CapabilitySet::new(),
            Behavior::WaitNotify(entered.clone()),
        )))
        .unwrap();
    registry
        .register(Arc::new(TestModule::new(
            "test/fast",
            CapabilitySet::new(),
            Behavior::Success,
        )))
        .unwrap();

    let tid_a = setup_ready_target(&targets, "dut-a", CapabilitySet::new());
    let tid_b = setup_ready_target(&targets, "dut-b", CapabilitySet::new());

    let cancel = CancellationToken::new();
    let req_a = ExecutionRequest::new(ModuleId::new("test/wait").unwrap(), tid_a.clone())
        .with_cancellation(cancel.clone());

    let registry_a = registry.clone();
    let targets_a = targets.clone();
    let task_a = tokio::spawn(async move { registry_a.execute_tracked(req_a, &targets_a).await });

    entered.notified().await;
    assert_eq!(
        targets.get(&tid_a).unwrap().operational_state().unwrap(),
        OperationalState::Busy
    );

    // Concurrent attempt on the SAME target must fail cleanly with TGT_BUSY.
    let err_busy = registry
        .execute(
            ExecutionRequest::new(ModuleId::new("test/fast").unwrap(), tid_a.clone()),
            &targets,
        )
        .await
        .unwrap_err();
    assert_eq!(err_busy.error_code(), "TGT_BUSY");
    assert!(matches!(err_busy, EngineError::Target(_)));

    // Concurrent execution on a DIFFERENT target succeeds immediately.
    let report_b = registry
        .execute(
            ExecutionRequest::new(ModuleId::new("test/fast").unwrap(), tid_b.clone()),
            &targets,
        )
        .await
        .unwrap();
    assert_eq!(report_b.outcome, ExecutionOutcomeKind::Completed);

    // Cancel task A and ensure target A returns cleanly to Ready.
    cancel.cancel();
    let (report_a, err_cancel) = *task_a.await.unwrap().unwrap().unwrap_err();
    assert_eq!(err_cancel.error_code(), "EXE_CANCELLED");
    assert!(matches!(
        err_cancel,
        EngineError::Execution(ExecutionError::Cancelled { .. })
    ));
    assert_eq!(report_a.outcome, ExecutionOutcomeKind::Cancelled);
    assert_eq!(report_a.lifecycle.current(), LifecycleStage::Cancelled);
    assert_eq!(
        targets.get(&tid_a).unwrap().operational_state().unwrap(),
        OperationalState::Ready
    );
}

struct FaultingModule {
    id: ModuleId,
    version: Version,
    caps: CapabilitySet,
}

#[async_trait]
impl HardwareModule for FaultingModule {
    fn id(&self) -> &ModuleId {
        &self.id
    }

    fn name(&self) -> &str {
        "Faulting Module"
    }

    fn description(&self) -> &str {
        "Simulates a hardware fault detected during execution"
    }

    fn version(&self) -> &Version {
        &self.version
    }

    fn category(&self) -> ModuleCategory {
        ModuleCategory::Diagnostics
    }

    fn required_capabilities(&self) -> &CapabilitySet {
        &self.caps
    }

    async fn execute(&self, ctx: ExecutionContext) -> Result<ExecutionOutput> {
        ctx.report_target_fault("VCC rail collapse detected", Some("HW_VCC_DROP".to_owned()))?;
        Err(ExecutionError::module_failed(self.id.as_str(), "hardware fault").into())
    }
}

#[tokio::test]
async fn active_run_tracking_cancel_by_id_and_history_accounting() {
    let runtime = core_engine::EngineRuntime::with_capacities(16, 16);
    let entered = Arc::new(Notify::new());

    runtime
        .registry()
        .register(Arc::new(TestModule::new(
            "test/wait",
            CapabilitySet::new(),
            Behavior::WaitNotify(entered.clone()),
        )))
        .unwrap();
    runtime
        .registry()
        .register(Arc::new(TestModule::new(
            "test/fast",
            CapabilitySet::new(),
            Behavior::Success,
        )))
        .unwrap();

    let tid = setup_ready_target(runtime.targets(), "dut-active", CapabilitySet::new());

    let rt_clone = runtime.clone();
    let tid_clone = tid.clone();
    let handle = tokio::spawn(async move {
        rt_clone
            .execute(ExecutionRequest::new(
                ModuleId::new("test/wait").unwrap(),
                tid_clone,
            ))
            .await
    });

    entered.notified().await;
    let active = runtime.registry().active_runs();
    assert_eq!(active.len(), 1);
    let run_id = active[0].run_id;

    // Cancel directly via run_id without holding the original CancellationToken.
    runtime.registry().cancel_run(run_id).unwrap();
    let cancel_err = handle.await.unwrap().unwrap_err();
    assert_eq!(cancel_err.error_code(), "EXE_CANCELLED");

    assert_eq!(runtime.registry().active_runs(), []);
    let not_active = runtime.registry().cancel_run(run_id).unwrap_err();
    assert_eq!(not_active.error_code(), "EXE_RUN_NOT_FOUND");

    // Run a successful execution and verify history + target telemetry.
    let ok_report = runtime
        .execute(ExecutionRequest::new(
            ModuleId::new("test/fast").unwrap(),
            tid.clone(),
        ))
        .await
        .unwrap();

    let history = runtime.registry().history();
    assert_eq!(history.len(), 2);
    assert!(history.get(ok_report.run_id).is_some());
    assert_eq!(history.by_target(&tid).len(), 2);

    let stats = history.stats();
    assert_eq!(stats.total_runs, 2);
    assert_eq!(stats.cancelled, 1);
    assert_eq!(stats.completed, 1);

    let snap = runtime.targets().get(&tid).unwrap().snapshot().unwrap();
    assert_eq!(snap.stats.total_runs, 2);
    assert_eq!(snap.stats.successful_runs, 1);
    assert_eq!(snap.stats.failed_runs, 1);
}

#[tokio::test]
async fn module_reported_hardware_fault_persists_until_recovered() {
    let runtime = core_engine::EngineRuntime::new();
    runtime
        .registry()
        .register(Arc::new(FaultingModule {
            id: ModuleId::new("diag/fault").unwrap(),
            version: Version::new(0, 1, 0),
            caps: CapabilitySet::new(),
        }))
        .unwrap();
    runtime
        .registry()
        .register(Arc::new(TestModule::new(
            "test/fast",
            CapabilitySet::new(),
            Behavior::Success,
        )))
        .unwrap();

    let tid = setup_ready_target(runtime.targets(), "dut-hw-fault", CapabilitySet::new());

    let err = runtime
        .execute(ExecutionRequest::new(
            ModuleId::new("diag/fault").unwrap(),
            tid.clone(),
        ))
        .await
        .unwrap_err();
    assert_eq!(err.error_code(), "EXE_MODULE_FAILED");

    assert_eq!(
        runtime
            .targets()
            .get(&tid)
            .unwrap()
            .operational_state()
            .unwrap(),
        OperationalState::Faulted
    );

    // Subsequent execution is blocked until explicit recovery.
    let blocked = runtime
        .execute(ExecutionRequest::new(
            ModuleId::new("test/fast").unwrap(),
            tid.clone(),
        ))
        .await
        .unwrap_err();
    assert_eq!(blocked.error_code(), "TGT_FAULTED");

    runtime
        .targets()
        .recover_ready(&tid, "bench power cycled")
        .unwrap();
    let ok = runtime
        .execute(ExecutionRequest::new(
            ModuleId::new("test/fast").unwrap(),
            tid.clone(),
        ))
        .await
        .unwrap();
    assert_eq!(ok.outcome, ExecutionOutcomeKind::Completed);
}

#[tokio::test]
async fn concurrent_multi_target_storm_and_event_bus_backpressure() {
    let runtime = core_engine::EngineRuntime::with_capacities(16, 256);

    // Deliberately keep a subscriber without draining it to exercise bounded EventBus lag.
    let _slow_subscriber = runtime.events().subscribe();

    runtime
        .registry()
        .register(Arc::new(TestModule::new(
            "storm/ok",
            CapabilitySet::new(),
            Behavior::Success,
        )))
        .unwrap();
    runtime
        .registry()
        .register(Arc::new(TestModule::new(
            "storm/fail",
            CapabilitySet::new(),
            Behavior::Fail,
        )))
        .unwrap();
    runtime
        .registry()
        .register(Arc::new(TestModule::new(
            "storm/slow",
            CapabilitySet::new(),
            Behavior::Sleep(Duration::from_millis(80)),
        )))
        .unwrap();

    let mut target_ids = Vec::new();
    for idx in 0..8_usize {
        target_ids.push(setup_ready_target(
            runtime.targets(),
            &format!("storm-dut-{idx}"),
            CapabilitySet::new(),
        ));
    }

    let mut handles = Vec::new();
    for step in 0..40_usize {
        let rt = runtime.clone();
        let tid = target_ids[step % target_ids.len()].clone();
        handles.push(tokio::spawn(async move {
            let req = match step % 3 {
                0 => ExecutionRequest::new(ModuleId::new("storm/ok").unwrap(), tid),
                1 => ExecutionRequest::new(ModuleId::new("storm/fail").unwrap(), tid),
                _ => ExecutionRequest::new(ModuleId::new("storm/slow").unwrap(), tid)
                    .with_timeout(Duration::from_millis(10)),
            };
            let _ = rt.execute(req).await;
        }));
    }

    for handle in handles {
        handle.await.unwrap();
    }

    // Zero active runs leaked and zero targets left stuck in Busy.
    assert_eq!(runtime.registry().active_runs(), []);
    for snap in runtime.targets().list().unwrap() {
        assert_eq!(snap.operational_state, OperationalState::Ready);
    }

    // Shutdown on idle runtime returns 0.
    assert_eq!(runtime.shutdown(), 0);
}
