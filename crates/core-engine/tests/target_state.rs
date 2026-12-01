//! Integration tests for [`core_engine::TargetManager`], [`core_engine::TargetHandle`],
//! operational state transitions, and RAII [`core_engine::TargetExecutionLease`] cleanup.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use core_engine::{
    CapabilityId, CapabilitySet, DiagnosticSnapshot, EngineError, OperationalState, TargetError,
    TargetId, TargetManager, TargetSpec, TransportKind,
};
use uuid::Uuid;

#[test]
fn target_state_machine_enforces_valid_transitions() {
    let manager = TargetManager::default();
    let tid = TargetId::new("probe:swd-0").unwrap();
    let spec = TargetSpec::new(tid.clone(), "SWD Probe 0", TransportKind::Swd)
        .with_capabilities(CapabilitySet::new().with(CapabilityId::SWD));

    let handle = manager.register(spec).unwrap();
    assert_eq!(
        handle.operational_state().unwrap(),
        OperationalState::Disconnected
    );

    // Disconnected -> Ready directly is invalid.
    let err = manager.mark_ready(&tid).unwrap_err();
    assert_eq!(err.error_code(), "TGT_INVALID_TRANSITION");
    assert!(matches!(
        err,
        EngineError::Target(TargetError::InvalidStateTransition { .. })
    ));

    // Disconnected -> Busy directly is invalid.
    let lease_err = handle.acquire_execution_lease(Uuid::new_v4()).unwrap_err();
    assert_eq!(lease_err.error_code(), "TGT_DISCONNECTED");

    // Valid path: Disconnected -> Connected -> Ready.
    manager.connect(&tid).unwrap();
    assert_eq!(
        handle.operational_state().unwrap(),
        OperationalState::Connected
    );
    manager.mark_ready(&tid).unwrap();
    assert_eq!(handle.operational_state().unwrap(), OperationalState::Ready);

    // Fault and recovery.
    manager.mark_faulted(&tid, "SWD parity error").unwrap();
    assert_eq!(
        handle.operational_state().unwrap(),
        OperationalState::Faulted
    );
    let snap = handle.snapshot().unwrap();
    assert!(!snap.last_diagnostic.unwrap().healthy);

    manager.connect(&tid).unwrap();
    manager.mark_ready(&tid).unwrap();
    assert_eq!(handle.operational_state().unwrap(), OperationalState::Ready);
}

#[test]
fn execution_lease_automatically_restores_ready_when_dropped() {
    let manager = TargetManager::default();
    let tid = TargetId::new("uart-0").unwrap();
    let handle = manager
        .register(TargetSpec::new(tid.clone(), "UART 0", TransportKind::Uart))
        .unwrap();
    manager.connect(&tid).unwrap();
    manager.mark_ready(&tid).unwrap();

    {
        let _lease = handle.acquire_execution_lease(Uuid::new_v4()).unwrap();
        assert_eq!(handle.operational_state().unwrap(), OperationalState::Busy);

        // Concurrent lease attempt must be rejected as Busy.
        let busy_err = handle.acquire_execution_lease(Uuid::new_v4()).unwrap_err();
        assert_eq!(busy_err.error_code(), "TGT_BUSY");

        // Unregistering a Busy target must be refused.
        let unreg_err = manager.unregister(&tid).unwrap_err();
        assert_eq!(unreg_err.error_code(), "TGT_BUSY");
    }
    // Dropping `_lease` without calling `release_ready()` must restore `Ready`.
    assert_eq!(handle.operational_state().unwrap(), OperationalState::Ready);

    // Explicit fault release transitions `Busy -> Faulted`.
    let lease = handle.acquire_execution_lease(Uuid::new_v4()).unwrap();
    lease
        .release_faulted("target brownout detected", Some("HW_BROWNOUT".to_owned()))
        .unwrap();
    assert_eq!(
        handle.operational_state().unwrap(),
        OperationalState::Faulted
    );
    let diag = handle.snapshot().unwrap().last_diagnostic.unwrap();
    assert_eq!(diag.last_error_code.as_deref(), Some("HW_BROWNOUT"));
}

#[test]
fn multi_target_management_is_deterministic_and_isolated() {
    let manager = TargetManager::default();
    let t_b = TargetId::new("usb-1").unwrap();
    let t_a = TargetId::new("i2c-0").unwrap();

    manager
        .register(TargetSpec::new(
            t_b.clone(),
            "USB Target",
            TransportKind::Usb,
        ))
        .unwrap();
    manager
        .register(TargetSpec::new(
            t_a.clone(),
            "I2C Target",
            TransportKind::I2c,
        ))
        .unwrap();

    // Duplicate target rejected.
    let dup = manager
        .register(TargetSpec::new(t_a.clone(), "Dup", TransportKind::I2c))
        .unwrap_err();
    assert_eq!(dup.error_code(), "TGT_DUPLICATE_TARGET");

    let list = manager.list().unwrap();
    let ids: Vec<&str> = list.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(ids, vec!["i2c-0", "usb-1"]);

    manager.connect(&t_a).unwrap();
    manager.mark_ready(&t_a).unwrap();
    manager
        .get(&t_a)
        .unwrap()
        .record_diagnostic(DiagnosticSnapshot::healthy("ack ok"))
        .unwrap();

    assert_eq!(
        manager.get(&t_a).unwrap().operational_state().unwrap(),
        OperationalState::Ready
    );
    assert_eq!(
        manager.get(&t_b).unwrap().operational_state().unwrap(),
        OperationalState::Disconnected
    );
}

#[test]
fn target_recovery_transitions_work_for_faulted_and_unknown_only() {
    let manager = TargetManager::default();
    let tid = TargetId::new("swd-rec-0").unwrap();
    manager
        .register(TargetSpec::new(tid.clone(), "SWD Rec", TransportKind::Swd))
        .unwrap();

    // Disconnected target cannot jump straight to Ready via recover_ready.
    let disc_err = manager.recover_ready(&tid, "invalid").unwrap_err();
    assert_eq!(disc_err.error_code(), "TGT_INVALID_TRANSITION");

    manager.connect(&tid).unwrap();
    manager.mark_faulted(&tid, "clock glitch").unwrap();
    manager.recover_ready(&tid, "re-synchronized").unwrap();
    assert_eq!(
        manager.get(&tid).unwrap().operational_state().unwrap(),
        OperationalState::Ready
    );
}
