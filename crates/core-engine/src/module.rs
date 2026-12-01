//! Core [`HardwareModule`] trait and structured module execution output types.

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use bytes::Bytes;
use semver::Version;
use serde::{Deserialize, Serialize};

use crate::context::ExecutionContext;
use crate::error::Result;
use crate::metadata::{
    CapabilitySet, ConfigOptionSpec, ModuleCategory, ModuleConfig, ModuleId, ModuleMetadata,
};

/// Numeric or textual metric reported in [`ExecutionOutput`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum MetricValue {
    /// Unsigned integer counter or byte count.
    Counter(u64),
    /// Floating-point measurement (e.g. throughput or latency).
    Gauge(f64),
    /// Textual metric value.
    Text(String),
}

impl From<u64> for MetricValue {
    fn from(value: u64) -> Self {
        Self::Counter(value)
    }
}

impl From<f64> for MetricValue {
    fn from(value: f64) -> Self {
        Self::Gauge(value)
    }
}

impl From<String> for MetricValue {
    fn from(value: String) -> Self {
        Self::Text(value)
    }
}

impl From<&str> for MetricValue {
    fn from(value: &str) -> Self {
        Self::Text(value.to_owned())
    }
}

/// Zero-copy shareable binary artifact produced by a module execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionArtifact {
    /// Artifact name (e.g. `"uart_banner.bin"`, `"jedec_id.bin"`).
    pub name: String,
    /// Media or payload classification (e.g. `"application/octet-stream"`).
    pub media_type: String,
    /// Reference-counted immutable byte buffer avoiding unnecessary payload copies.
    pub data: Bytes,
}

impl ExecutionArtifact {
    /// Creates a new artifact backed by a reference-counted [`Bytes`] buffer.
    #[must_use]
    pub fn new(
        name: impl Into<String>,
        media_type: impl Into<String>,
        data: impl Into<Bytes>,
    ) -> Self {
        Self {
            name: name.into(),
            media_type: media_type.into(),
            data: data.into(),
        }
    }
}

/// Structured output returned by [`HardwareModule::execute`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExecutionOutput {
    /// Concise human-readable summary of what the module observed or accomplished.
    pub summary: String,
    /// Quantitative execution metrics in deterministic key order.
    pub metrics: BTreeMap<String, MetricValue>,
    /// Binary or captured artifacts backed by [`Bytes`].
    pub artifacts: Vec<ExecutionArtifact>,
    /// Structured JSON-compatible domain payload.
    pub data: serde_json::Value,
    /// Non-fatal warnings observed during execution.
    pub warnings: Vec<String>,
}

impl ExecutionOutput {
    /// Creates a new [`ExecutionOutput`] with a summary and empty metrics/artifacts.
    #[must_use]
    pub fn new(summary: impl Into<String>) -> Self {
        Self {
            summary: summary.into(),
            metrics: BTreeMap::new(),
            artifacts: Vec::new(),
            data: serde_json::Value::Null,
            warnings: Vec::new(),
        }
    }

    /// Inserts a metric entry.
    #[must_use]
    pub fn with_metric(mut self, key: impl Into<String>, value: impl Into<MetricValue>) -> Self {
        self.metrics.insert(key.into(), value.into());
        self
    }

    /// Attaches a binary artifact.
    #[must_use]
    pub fn with_artifact(mut self, artifact: ExecutionArtifact) -> Self {
        self.artifacts.push(artifact);
        self
    }

    /// Attaches structured JSON payload data.
    #[must_use]
    pub fn with_data(mut self, data: serde_json::Value) -> Self {
        self.data = data;
        self
    }

    /// Appends a non-fatal warning message.
    #[must_use]
    pub fn with_warning(mut self, warning: impl Into<String>) -> Self {
        self.warnings.push(warning.into());
        self
    }
}

/// Standardized asynchronous interface implemented by all framework modules.
///
/// Modules are registered as `Arc<dyn HardwareModule>` in [`crate::ModuleRegistry`]
/// and executed concurrently without requiring the core engine to understand
/// individual hardware protocols.
#[async_trait]
pub trait HardwareModule: Send + Sync {
    /// Unique identifier for this module.
    fn id(&self) -> &ModuleId;

    /// Human-readable display name.
    fn name(&self) -> &str;

    /// Technical description of the module's purpose and behavior.
    fn description(&self) -> &str;

    /// Semantic version of the module implementation.
    fn version(&self) -> &Version;

    /// High-level functional category.
    fn category(&self) -> ModuleCategory;

    /// Hardware capabilities a target must satisfy before execution starts.
    fn required_capabilities(&self) -> &CapabilitySet;

    /// Module author or maintainer string.
    #[allow(clippy::unnecessary_literal_bound)]
    fn author(&self) -> &str {
        "Ibrahim Mohammed"
    }

    /// Declarative schema describing configuration options accepted by this module.
    fn options(&self) -> &[ConfigOptionSpec] {
        &[]
    }

    /// Whether configuration keys absent from [`Self::options`] should be accepted.
    fn allow_unknown_options(&self) -> bool {
        false
    }

    /// Builds a complete [`ModuleMetadata`] descriptor for discovery and inspection.
    fn metadata(&self) -> ModuleMetadata {
        ModuleMetadata {
            id: self.id().clone(),
            name: self.name().to_owned(),
            description: self.description().to_owned(),
            version: self.version().clone(),
            author: self.author().to_owned(),
            category: self.category(),
            required_capabilities: self.required_capabilities().clone(),
            options: self.options().to_vec(),
            allow_unknown_options: self.allow_unknown_options(),
        }
    }

    /// Validates and resolves caller-supplied configuration against this module's schema.
    fn validate_config(&self, config: &ModuleConfig) -> Result<ModuleConfig> {
        config.resolve_against(self.options(), self.allow_unknown_options())
    }

    /// Executes the module asynchronously using the provided [`ExecutionContext`].
    async fn execute(&self, ctx: ExecutionContext) -> Result<ExecutionOutput>;
}

/// Type alias for runtime heterogeneous module trait objects.
pub type DynHardwareModule = Arc<dyn HardwareModule>;
