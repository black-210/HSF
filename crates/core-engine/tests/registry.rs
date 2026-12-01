//! Integration tests for [`core_engine::ModuleRegistry`] covering registration,
//! duplicate rejection, deterministic discovery, and lock-free concurrent execution.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use async_trait::async_trait;
use core_engine::{
    CapabilitySet, EngineError, EventBus, ExecutionContext, ExecutionOutput, ExecutionRequest,
    HardwareModule, ModuleCategory, ModuleId, ModuleRegistry, RegistryError, Result, TargetId,
    TargetManager, TargetSpec, TransportKind,
};
use semver::Version;
use tokio::sync::Notify;

struct StubModule {
    id: ModuleId,
    name: String,
    version: Version,
    caps: CapabilitySet,
    started: Option<Arc<Notify>>,
    proceed: Option<Arc<Notify>>,
}

impl StubModule {
    fn simple(id: &str, name: &str) -> Self {
        Self {
            id: ModuleId::new(id).unwrap(),
            name: name.to_owned(),
            version: Version::new(1, 0, 0),
            caps: CapabilitySet::new(),
            started: None,
            proceed: None,
        }
    }
}

#[async_trait]
impl HardwareModule for StubModule {
    fn id(&self) -> &ModuleId {
        &self.id
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn description(&self) -> &str {
        "Stub module for registry tests"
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

    async fn execute(&self, _ctx: ExecutionContext) -> Result<ExecutionOutput> {
        if let Some(started) = &self.started {
            started.notify_one();
        }
        if let Some(proceed) = &self.proceed {
            proceed.notified().await;
        }
        Ok(ExecutionOutput::new("stub ok"))
    }
}

#[test]
fn register_list_describe_unregister_and_reject_duplicates() {
    let registry = ModuleRegistry::default();
    assert!(registry.is_empty().unwrap());

    let mod_b = Arc::new(StubModule::simple("uart/probe", "UART Probe"));
    let mod_a = Arc::new(StubModule::simple("diagnostics/basic", "Basic Diagnostics"));

    registry.register(mod_b).unwrap();
    registry.register(mod_a).unwrap();
    assert_eq!(registry.len().unwrap(), 2);

    // Duplicate ID must be rejected with typed RegistryError::DuplicateModule.
    let dup = Arc::new(StubModule::simple("uart/probe", "Duplicate"));
    let err = registry.register(dup).unwrap_err();
    assert_eq!(err.error_code(), "REG_DUPLICATE_MODULE");
    assert!(matches!(
        err,
        EngineError::Registry(RegistryError::DuplicateModule { .. })
    ));

    // Deterministic sorted listing regardless of insertion order.
    let list = registry.list().unwrap();
    let ids: Vec<&str> = list.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, vec!["diagnostics/basic", "uart/probe"]);

    let described = registry
        .describe(&ModuleId::new("uart/probe").unwrap())
        .unwrap();
    assert_eq!(described.name, "UART Probe");

    assert!(registry
        .contains(&ModuleId::new("uart/probe").unwrap())
        .unwrap());
    registry
        .unregister(&ModuleId::new("uart/probe").unwrap())
        .unwrap();
    assert!(!registry
        .contains(&ModuleId::new("uart/probe").unwrap())
        .unwrap());
    assert_eq!(registry.len().unwrap(), 1);
}

#[tokio::test]
async fn registry_locks_are_not_held_during_module_execution() {
    let events = EventBus::default();
    let registry = ModuleRegistry::new(events.clone());
    let targets = TargetManager::new(events);

    let started = Arc::new(Notify::new());
    let proceed = Arc::new(Notify::new());

    let blocking_mod = Arc::new(StubModule {
        id: ModuleId::new("test/blocking").unwrap(),
        name: "Blocking".to_owned(),
        version: Version::new(0, 1, 0),
        caps: CapabilitySet::new(),
        started: Some(started.clone()),
        proceed: Some(proceed.clone()),
    });
    registry.register(blocking_mod).unwrap();

    let tid = TargetId::new("mock-0").unwrap();
    targets
        .register(TargetSpec::new(tid.clone(), "Mock", TransportKind::Mock))
        .unwrap();
    targets.connect(&tid).unwrap();
    targets.mark_ready(&tid).unwrap();

    let reg_clone = registry.clone();
    let tgt_clone = targets.clone();
    let exec_task = tokio::spawn(async move {
        let req = ExecutionRequest::new(ModuleId::new("test/blocking").unwrap(), tid);
        reg_clone.execute(req, &tgt_clone).await
    });

    // Wait until the module is actively inside `execute()`.
    started.notified().await;

    // While execution is in flight, concurrent registry writes and reads must succeed immediately.
    registry
        .register(Arc::new(StubModule::simple(
            "test/concurrent",
            "Concurrent",
        )))
        .unwrap();
    assert_eq!(registry.list().unwrap().len(), 2);

    // Let the executing module complete.
    proceed.notify_one();
    let report = exec_task.await.unwrap().unwrap();
    assert_eq!(report.outcome, core_engine::ExecutionOutcomeKind::Completed);
}
