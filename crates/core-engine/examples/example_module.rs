//! Example demonstrating a custom [`HardwareModule`] implementation, runtime
//! registration, target state lifecycle, event subscription, and execution.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use core_engine::{
    CapabilityId, CapabilitySet, ConfigOptionSpec, ConfigValue, ConfigValueType,
    DiagnosticSnapshot, EngineEvent, EventBus, ExecutionContext, ExecutionOutput, ExecutionRequest,
    HardwareMetadata, HardwareModule, ModuleCategory, ModuleConfig, ModuleId, ModuleRegistry,
    OperationalState, Result, TargetId, TargetManager, TargetSpec, TransportKind,
};
use semver::Version;

/// Diagnostic module verifying target readiness, capabilities, and sampling latency.
struct InterfaceDiagnosticsModule {
    id: ModuleId,
    version: Version,
    capabilities: CapabilitySet,
    options: Vec<ConfigOptionSpec>,
}

impl InterfaceDiagnosticsModule {
    fn new() -> Result<Self> {
        Ok(Self {
            id: ModuleId::new("module/diagnostics")?,
            version: Version::new(0, 1, 0),
            capabilities: CapabilitySet::new().with(CapabilityId::UART),
            options: vec![
                ConfigOptionSpec::required(
                    "PORT",
                    "Target transport port or device identifier",
                    ConfigValueType::String,
                ),
                ConfigOptionSpec::optional(
                    "SAMPLE_COUNT",
                    "Number of diagnostic probe cycles to run",
                    ConfigValueType::Unsigned,
                    Some(ConfigValue::Unsigned(3)),
                ),
            ],
        })
    }
}

#[async_trait]
impl HardwareModule for InterfaceDiagnosticsModule {
    fn id(&self) -> &ModuleId {
        &self.id
    }

    fn name(&self) -> &str {
        "Interface Diagnostics"
    }

    fn description(&self) -> &str {
        "Performs protocol-agnostic transport health checks and records diagnostic snapshots."
    }

    fn version(&self) -> &Version {
        &self.version
    }

    fn category(&self) -> ModuleCategory {
        ModuleCategory::Diagnostics
    }

    fn required_capabilities(&self) -> &CapabilitySet {
        &self.capabilities
    }

    fn options(&self) -> &[ConfigOptionSpec] {
        &self.options
    }

    async fn execute(&self, ctx: ExecutionContext) -> Result<ExecutionOutput> {
        let port = ctx
            .config()
            .get_str("PORT")
            .unwrap_or("unassigned")
            .to_owned();
        let samples = ctx.config().get_u64("SAMPLE_COUNT").unwrap_or(1);

        ctx.info(
            "diagnostics",
            format!(
                "starting {samples} diagnostic checks on target {} (port={port})",
                ctx.target().id()
            ),
        );

        for idx in 1..=samples {
            if ctx.is_cancelled() {
                ctx.warn("diagnostics", "aborted due to cancellation");
                break;
            }
            ctx.info("diagnostics", format!("probe cycle {idx}/{samples} passed"));
            tokio::time::sleep(Duration::from_millis(5)).await;
        }

        let mut snap = DiagnosticSnapshot::healthy(format!("interface healthy on {port}"));
        snap.latency_us = Some(420);
        snap.counters.insert("cycles_completed".to_owned(), samples);
        ctx.target().record_diagnostic(snap)?;

        Ok(
            ExecutionOutput::new(format!("Diagnostics passed on port {port}"))
                .with_metric("samples_completed", samples)
                .with_metric("estimated_latency_us", 420.0)
                .with_artifact(core_engine::ExecutionArtifact::new(
                    "probe_banner.bin",
                    "application/octet-stream",
                    Bytes::from_static(b"HSF-DIAG-OK\n"),
                ))
                .with_data(serde_json::json!({
                    "port": port,
                    "samples": samples,
                    "target_id": ctx.target().id().as_str(),
                })),
        )
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let events = EventBus::default();
    let mut subscriber = events.subscribe();

    let registry = ModuleRegistry::new(events.clone());
    let targets = TargetManager::new(events);

    let module = Arc::new(InterfaceDiagnosticsModule::new()?);
    registry.register(module)?;

    let target_id = TargetId::new("uart-bench-0")?;
    let spec = TargetSpec::new(target_id.clone(), "Bench UART Target", TransportKind::Uart)
        .with_capabilities(CapabilitySet::new().with(CapabilityId::UART))
        .with_hardware_metadata(HardwareMetadata {
            architecture: Some("ARM Cortex-M4".to_owned()),
            ..HardwareMetadata::default()
        });

    targets.register(spec)?;
    targets.connect(&target_id)?;
    targets.mark_ready(&target_id)?;

    let config = ModuleConfig::new()
        .with("PORT", "/dev/ttyUSB0")
        .with("SAMPLE_COUNT", 2_u64);

    let request = ExecutionRequest::new(ModuleId::new("module/diagnostics")?, target_id.clone())
        .with_config(config)
        .with_timeout(Duration::from_secs(5));

    let report = registry.execute(request, &targets).await?;
    println!(
        "Run {} finished with outcome={} in {} ms",
        report.run_id, report.outcome, report.duration_ms
    );
    if let Some(output) = &report.output {
        println!("Summary: {}", output.summary);
    }

    let final_state = targets.get(&target_id)?.operational_state()?;
    assert_eq!(final_state, OperationalState::Ready);

    let mut observed_events = 0_usize;
    while let Ok(evt) = subscriber.try_recv() {
        if matches!(evt, EngineEvent::ExecutionFinished { .. }) {
            observed_events += 1;
        }
    }
    println!("Observed ExecutionFinished events: {observed_events}");

    Ok(())
}
