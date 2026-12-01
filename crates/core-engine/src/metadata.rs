//! Module identity, categorization, capability declarations, and typed configuration.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::str::FromStr;

use semver::Version;
use serde::{Deserialize, Serialize};

use crate::error::{ConfigError, EngineError, Result, ValidationError};

/// Validated, deterministic module identifier (e.g. `"module/diagnostics"` or `"uart/probe"`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ModuleId(String);

impl ModuleId {
    /// Validates and constructs a [`ModuleId`].
    ///
    /// Allowed characters: ASCII lowercase alphanumeric, `_`, `-`, and `/`.
    /// Must be non-empty, must not start or end with `/`, and must not contain `//`.
    pub fn new(raw: impl Into<String>) -> Result<Self> {
        let value = raw.into();
        if value.is_empty() {
            return Err(ValidationError::InvalidIdentifier {
                kind: "module",
                value,
                reason: "identifier cannot be empty".to_owned(),
            }
            .into());
        }
        if value.starts_with('/') || value.ends_with('/') || value.contains("//") {
            return Err(ValidationError::InvalidIdentifier {
                kind: "module",
                value,
                reason: "slashes may only separate non-empty path segments".to_owned(),
            }
            .into());
        }
        if !value.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-' | b'/')
        }) {
            return Err(ValidationError::InvalidIdentifier {
                kind: "module",
                value,
                reason: "must contain only [a-z0-9_/-]".to_owned(),
            }
            .into());
        }
        Ok(Self(value))
    }

    /// Returns the underlying string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl AsRef<str> for ModuleId {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for ModuleId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for ModuleId {
    type Err = EngineError;

    fn from_str(s: &str) -> Result<Self> {
        Self::new(s)
    }
}

impl TryFrom<String> for ModuleId {
    type Error = EngineError;

    fn try_from(value: String) -> Result<Self> {
        Self::new(value)
    }
}

impl From<ModuleId> for String {
    fn from(value: ModuleId) -> Self {
        value.0
    }
}

/// Strongly-typed hardware or framework capability identifier.
///
/// Well-known capabilities are provided as associated constants so modules and
/// targets can declare capabilities without allocating strings.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct CapabilityId(Cow<'static, str>);

impl CapabilityId {
    /// UART serial transport capability.
    pub const UART: Self = Self(Cow::Borrowed("uart"));
    /// USB host transport capability.
    pub const USB: Self = Self(Cow::Borrowed("usb"));
    /// SPI bus transport capability.
    pub const SPI: Self = Self(Cow::Borrowed("spi"));
    /// I2C bus transport capability.
    pub const I2C: Self = Self(Cow::Borrowed("i2c"));
    /// JTAG debug interface capability.
    pub const JTAG: Self = Self(Cow::Borrowed("jtag"));
    /// SWD debug interface capability.
    pub const SWD: Self = Self(Cow::Borrowed("swd"));
    /// Bounded target memory read capability.
    pub const MEMORY_READ: Self = Self(Cow::Borrowed("memory_read"));
    /// Flash / JEDEC metadata inspection capability.
    pub const FLASH_METADATA: Self = Self(Cow::Borrowed("flash_metadata"));
    /// Target debug observation capability.
    pub const DEBUG_OBSERVATION: Self = Self(Cow::Borrowed("debug_observation"));

    /// Validates and constructs a custom [`CapabilityId`].
    ///
    /// Allowed characters: ASCII lowercase alphanumeric and `_`.
    pub fn new(raw: impl Into<String>) -> Result<Self> {
        let value = raw.into();
        if value.is_empty() {
            return Err(ValidationError::InvalidIdentifier {
                kind: "capability",
                value,
                reason: "capability identifier cannot be empty".to_owned(),
            }
            .into());
        }
        if !value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        {
            return Err(ValidationError::InvalidIdentifier {
                kind: "capability",
                value,
                reason: "must contain only [a-z0-9_]".to_owned(),
            }
            .into());
        }
        Ok(Self(Cow::Owned(value)))
    }

    /// Returns the capability identifier as a string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        self.0.as_ref()
    }
}

impl fmt::Display for CapabilityId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for CapabilityId {
    type Err = EngineError;

    fn from_str(s: &str) -> Result<Self> {
        Self::new(s)
    }
}

impl TryFrom<String> for CapabilityId {
    type Error = EngineError;

    fn try_from(value: String) -> Result<Self> {
        Self::new(value)
    }
}

impl From<CapabilityId> for String {
    fn from(value: CapabilityId) -> Self {
        value.0.into_owned()
    }
}

/// Deterministic set of capabilities declared by a module or provided by a target.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapabilitySet {
    items: BTreeSet<CapabilityId>,
}

impl CapabilitySet {
    /// Creates an empty capability set.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Inserts a capability into the set.
    pub fn insert(&mut self, capability: CapabilityId) -> bool {
        self.items.insert(capability)
    }

    /// Builder-style helper to add a capability.
    #[must_use]
    pub fn with(mut self, capability: CapabilityId) -> Self {
        self.items.insert(capability);
        self
    }

    /// Returns `true` if `capability` is present.
    #[must_use]
    pub fn contains(&self, capability: &CapabilityId) -> bool {
        self.items.contains(capability)
    }

    /// Returns `true` if no capabilities are stored.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Returns the number of capabilities in the set.
    #[must_use]
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Iterates over capabilities in deterministic sorted order.
    pub fn iter(&self) -> impl Iterator<Item = &CapabilityId> {
        self.items.iter()
    }

    /// Returns all capabilities in `self` that are missing from `available`.
    #[must_use]
    pub fn missing_from(&self, available: &Self) -> Vec<CapabilityId> {
        self.items
            .iter()
            .filter(|cap| !available.contains(cap))
            .cloned()
            .collect()
    }
}

impl FromIterator<CapabilityId> for CapabilitySet {
    fn from_iter<T: IntoIterator<Item = CapabilityId>>(iter: T) -> Self {
        Self {
            items: iter.into_iter().collect(),
        }
    }
}

/// High-level functional classification of a [`crate::HardwareModule`].
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModuleCategory {
    /// Hardware interface and device diagnostics.
    Diagnostics,
    /// Low-level hardware protocol decoding and probing.
    ProtocolAnalysis,
    /// Hardware-in-the-loop fuzzing modules.
    Fuzzing,
    /// Bounded target memory inspection.
    MemoryInspection,
    /// Firmware and flash metadata analysis.
    FirmwareAnalysis,
    /// Physical transport configuration and control.
    TransportControl,
    /// Extension category defined by an external module.
    Custom(String),
}

impl fmt::Display for ModuleCategory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Diagnostics => f.write_str("diagnostics"),
            Self::ProtocolAnalysis => f.write_str("protocol_analysis"),
            Self::Fuzzing => f.write_str("fuzzing"),
            Self::MemoryInspection => f.write_str("memory_inspection"),
            Self::FirmwareAnalysis => f.write_str("firmware_analysis"),
            Self::TransportControl => f.write_str("transport_control"),
            Self::Custom(name) => write!(f, "custom:{name}"),
        }
    }
}

/// Expected data type for a module configuration option.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigValueType {
    /// UTF-8 string value.
    String,
    /// Signed 64-bit integer.
    Integer,
    /// Unsigned 64-bit integer.
    Unsigned,
    /// Boolean flag.
    Boolean,
    /// 64-bit floating-point number.
    Float,
}

impl fmt::Display for ConfigValueType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let label = match self {
            Self::String => "string",
            Self::Integer => "integer",
            Self::Unsigned => "unsigned",
            Self::Boolean => "boolean",
            Self::Float => "float",
        };
        f.write_str(label)
    }
}

/// Typed value stored inside [`ModuleConfig`] or target attributes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ConfigValue {
    /// Boolean value.
    Boolean(bool),
    /// Unsigned integer value.
    Unsigned(u64),
    /// Signed integer value.
    Integer(i64),
    /// Floating-point value.
    Float(f64),
    /// String value.
    String(String),
}

impl ConfigValue {
    /// Returns the runtime [`ConfigValueType`] of this value.
    #[must_use]
    pub const fn value_type(&self) -> ConfigValueType {
        match self {
            Self::String(_) => ConfigValueType::String,
            Self::Integer(_) => ConfigValueType::Integer,
            Self::Unsigned(_) => ConfigValueType::Unsigned,
            Self::Boolean(_) => ConfigValueType::Boolean,
            Self::Float(_) => ConfigValueType::Float,
        }
    }

    /// Returns the inner string slice if this value is [`ConfigValue::String`].
    #[must_use]
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(v) => Some(v.as_str()),
            _ => None,
        }
    }

    /// Returns the value as `u64` if representable without sign loss.
    #[must_use]
    pub fn as_u64(&self) -> Option<u64> {
        match self {
            Self::Unsigned(v) => Some(*v),
            Self::Integer(v) if *v >= 0 => u64::try_from(*v).ok(),
            _ => None,
        }
    }

    /// Returns the value as `i64` if representable without overflow.
    #[must_use]
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Integer(v) => Some(*v),
            Self::Unsigned(v) => i64::try_from(*v).ok(),
            _ => None,
        }
    }

    /// Returns the inner boolean if this value is [`ConfigValue::Boolean`].
    #[must_use]
    pub const fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Boolean(v) => Some(*v),
            _ => None,
        }
    }

    /// Returns the inner float if this value is [`ConfigValue::Float`].
    #[must_use]
    pub const fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Float(v) => Some(*v),
            _ => None,
        }
    }

    fn matches_type(&self, expected: ConfigValueType) -> bool {
        match expected {
            ConfigValueType::String => matches!(self, Self::String(_)),
            ConfigValueType::Boolean => matches!(self, Self::Boolean(_)),
            ConfigValueType::Unsigned => self.as_u64().is_some(),
            ConfigValueType::Integer => self.as_i64().is_some(),
            ConfigValueType::Float => matches!(self, Self::Float(_)),
        }
    }
}

impl From<&str> for ConfigValue {
    fn from(value: &str) -> Self {
        Self::String(value.to_owned())
    }
}

impl From<String> for ConfigValue {
    fn from(value: String) -> Self {
        Self::String(value)
    }
}

impl From<u64> for ConfigValue {
    fn from(value: u64) -> Self {
        Self::Unsigned(value)
    }
}

impl From<i64> for ConfigValue {
    fn from(value: i64) -> Self {
        Self::Integer(value)
    }
}

impl From<bool> for ConfigValue {
    fn from(value: bool) -> Self {
        Self::Boolean(value)
    }
}

impl From<f64> for ConfigValue {
    fn from(value: f64) -> Self {
        Self::Float(value)
    }
}

/// Declarative value constraint enforced on a [`ConfigOptionSpec`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ConfigConstraint {
    /// String value must contain at least one non-whitespace character.
    NonEmptyString,
    /// Unsigned integer must fall within `[min, max]` inclusive.
    UnsignedRange {
        /// Minimum allowed value (inclusive).
        min: u64,
        /// Maximum allowed value (inclusive).
        max: u64,
    },
    /// Signed integer must fall within `[min, max]` inclusive.
    IntegerRange {
        /// Minimum allowed value (inclusive).
        min: i64,
        /// Maximum allowed value (inclusive).
        max: i64,
    },
    /// Floating-point value must be finite and within `[min, max]` inclusive.
    FloatRange {
        /// Minimum allowed value (inclusive).
        min: f64,
        /// Maximum allowed value (inclusive).
        max: f64,
    },
    /// Value must match one of the enumerated allowed values.
    OneOf(Vec<ConfigValue>),
}

impl ConfigConstraint {
    fn validate(&self, key: &str, value: &ConfigValue) -> Result<()> {
        match self {
            Self::NonEmptyString => {
                if let Some(s) = value.as_str() {
                    if s.trim().is_empty() {
                        return Err(ConfigError::InvalidValue {
                            key: key.to_owned(),
                            reason: "string value cannot be empty or whitespace".to_owned(),
                        }
                        .into());
                    }
                }
            }
            Self::UnsignedRange { min, max } => {
                if let Some(v) = value.as_u64() {
                    if v < *min || v > *max {
                        return Err(ConfigError::InvalidValue {
                            key: key.to_owned(),
                            reason: format!("value {v} outside allowed range [{min}, {max}]"),
                        }
                        .into());
                    }
                }
            }
            Self::IntegerRange { min, max } => {
                if let Some(v) = value.as_i64() {
                    if v < *min || v > *max {
                        return Err(ConfigError::InvalidValue {
                            key: key.to_owned(),
                            reason: format!("value {v} outside allowed range [{min}, {max}]"),
                        }
                        .into());
                    }
                }
            }
            Self::FloatRange { min, max } => {
                if let Some(v) = value.as_f64() {
                    if !v.is_finite() || v < *min || v > *max {
                        return Err(ConfigError::InvalidValue {
                            key: key.to_owned(),
                            reason: format!("value {v} outside finite range [{min}, {max}]"),
                        }
                        .into());
                    }
                }
            }
            Self::OneOf(allowed) => {
                if !allowed.iter().any(|candidate| candidate == value) {
                    return Err(ConfigError::InvalidValue {
                        key: key.to_owned(),
                        reason: "value is not one of the permitted options".to_owned(),
                    }
                    .into());
                }
            }
        }
        Ok(())
    }
}

/// Declarative schema entry describing a configurable module option.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConfigOptionSpec {
    /// Option key name (e.g. `"BAUD_RATE"` or `"sample_count"`).
    pub key: String,
    /// Human-readable description of the option.
    pub description: String,
    /// Expected data type.
    pub value_type: ConfigValueType,
    /// Whether the caller must supply a value (if no default is present).
    pub required: bool,
    /// Default value applied during resolution when omitted.
    pub default_value: Option<ConfigValue>,
    /// Semantic constraints checked during configuration validation.
    pub constraints: Vec<ConfigConstraint>,
}

impl ConfigOptionSpec {
    /// Creates an optional configuration specification.
    #[must_use]
    pub fn optional(
        key: impl Into<String>,
        description: impl Into<String>,
        value_type: ConfigValueType,
        default_value: Option<ConfigValue>,
    ) -> Self {
        Self {
            key: key.into(),
            description: description.into(),
            value_type,
            required: false,
            default_value,
            constraints: Vec::new(),
        }
    }

    /// Creates a required configuration specification.
    #[must_use]
    pub fn required(
        key: impl Into<String>,
        description: impl Into<String>,
        value_type: ConfigValueType,
    ) -> Self {
        Self {
            key: key.into(),
            description: description.into(),
            value_type,
            required: true,
            default_value: None,
            constraints: Vec::new(),
        }
    }

    /// Attaches a semantic [`ConfigConstraint`] to this option specification.
    #[must_use]
    pub fn with_constraint(mut self, constraint: ConfigConstraint) -> Self {
        self.constraints.push(constraint);
        self
    }

    /// Parses a raw string representation (such as CLI `set KEY VALUE` input)
    /// into a typed [`ConfigValue`] matching `self.value_type` and checks constraints.
    pub fn parse_str(&self, raw: &str) -> Result<ConfigValue> {
        let trimmed = raw.trim();
        let parsed = match self.value_type {
            ConfigValueType::String => ConfigValue::String(raw.to_owned()),
            ConfigValueType::Unsigned => {
                let value = if let Some(hex) = trimmed
                    .strip_prefix("0x")
                    .or_else(|| trimmed.strip_prefix("0X"))
                {
                    u64::from_str_radix(hex, 16)
                } else {
                    trimmed.parse::<u64>()
                }
                .map_err(|err| ConfigError::InvalidValue {
                    key: self.key.clone(),
                    reason: format!("invalid unsigned integer '{raw}': {err}"),
                })?;
                ConfigValue::Unsigned(value)
            }
            ConfigValueType::Integer => {
                let value = trimmed
                    .parse::<i64>()
                    .map_err(|err| ConfigError::InvalidValue {
                        key: self.key.clone(),
                        reason: format!("invalid signed integer '{raw}': {err}"),
                    })?;
                ConfigValue::Integer(value)
            }
            ConfigValueType::Boolean => {
                let value = match trimmed.to_ascii_lowercase().as_str() {
                    "true" | "1" | "yes" | "on" => true,
                    "false" | "0" | "no" | "off" => false,
                    _ => {
                        return Err(ConfigError::InvalidValue {
                            key: self.key.clone(),
                            reason: format!("invalid boolean '{raw}'"),
                        }
                        .into());
                    }
                };
                ConfigValue::Boolean(value)
            }
            ConfigValueType::Float => {
                let value = trimmed
                    .parse::<f64>()
                    .map_err(|err| ConfigError::InvalidValue {
                        key: self.key.clone(),
                        reason: format!("invalid float '{raw}': {err}"),
                    })?;
                if !value.is_finite() {
                    return Err(ConfigError::InvalidValue {
                        key: self.key.clone(),
                        reason: "floating-point option must be finite".to_owned(),
                    }
                    .into());
                }
                ConfigValue::Float(value)
            }
        };

        for constraint in &self.constraints {
            constraint.validate(&self.key, &parsed)?;
        }
        Ok(parsed)
    }
}

/// Key-value configuration map passed into module validation and execution.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ModuleConfig {
    values: BTreeMap<String, ConfigValue>,
}

impl ModuleConfig {
    /// Creates an empty module configuration.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Inserts or replaces a configuration option.
    pub fn set(
        &mut self,
        key: impl Into<String>,
        value: impl Into<ConfigValue>,
    ) -> Option<ConfigValue> {
        self.values.insert(key.into(), value.into())
    }

    /// Parses and inserts an option value according to `spec`.
    pub fn set_parsed(
        &mut self,
        spec: &ConfigOptionSpec,
        raw: &str,
    ) -> Result<Option<ConfigValue>> {
        let value = spec.parse_str(raw)?;
        Ok(self.values.insert(spec.key.clone(), value))
    }

    /// Builder-style option insertion.
    #[must_use]
    pub fn with(mut self, key: impl Into<String>, value: impl Into<ConfigValue>) -> Self {
        self.values.insert(key.into(), value.into());
        self
    }

    /// Removes a configuration option by key.
    pub fn unset(&mut self, key: &str) -> Option<ConfigValue> {
        self.values.remove(key)
    }

    /// Retrieves a typed reference to a configuration value.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&ConfigValue> {
        self.values.get(key)
    }

    /// Retrieves a string option value.
    #[must_use]
    pub fn get_str(&self, key: &str) -> Option<&str> {
        self.values.get(key).and_then(ConfigValue::as_str)
    }

    /// Retrieves an unsigned integer option value.
    #[must_use]
    pub fn get_u64(&self, key: &str) -> Option<u64> {
        self.values.get(key).and_then(ConfigValue::as_u64)
    }

    /// Retrieves a signed integer option value.
    #[must_use]
    pub fn get_i64(&self, key: &str) -> Option<i64> {
        self.values.get(key).and_then(ConfigValue::as_i64)
    }

    /// Retrieves a boolean option value.
    #[must_use]
    pub fn get_bool(&self, key: &str) -> Option<bool> {
        self.values.get(key).and_then(ConfigValue::as_bool)
    }

    /// Retrieves a floating-point option value.
    #[must_use]
    pub fn get_f64(&self, key: &str) -> Option<f64> {
        self.values.get(key).and_then(ConfigValue::as_f64)
    }

    /// Returns all entries in deterministic key order.
    pub fn iter(&self) -> impl Iterator<Item = (&String, &ConfigValue)> {
        self.values.iter()
    }

    /// Returns the number of configured keys.
    #[must_use]
    pub fn len(&self) -> usize {
        self.values.len()
    }

    /// Returns `true` if no options are configured.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    /// Validates options against `specs` and materializes defaults into a resolved [`ModuleConfig`].
    pub fn resolve_against(&self, specs: &[ConfigOptionSpec], allow_unknown: bool) -> Result<Self> {
        let mut resolved = self.clone();
        let mut known_keys = BTreeSet::new();

        for spec in specs {
            known_keys.insert(spec.key.as_str());
            match resolved.values.get(&spec.key) {
                Some(val) => {
                    if !val.matches_type(spec.value_type) {
                        return Err(ConfigError::TypeMismatch {
                            key: spec.key.clone(),
                            expected: spec.value_type.to_string(),
                            actual: val.value_type().to_string(),
                        }
                        .into());
                    }
                    for constraint in &spec.constraints {
                        constraint.validate(&spec.key, val)?;
                    }
                }
                None => {
                    if let Some(default_val) = &spec.default_value {
                        if !default_val.matches_type(spec.value_type) {
                            return Err(ConfigError::TypeMismatch {
                                key: spec.key.clone(),
                                expected: spec.value_type.to_string(),
                                actual: default_val.value_type().to_string(),
                            }
                            .into());
                        }
                        for constraint in &spec.constraints {
                            constraint.validate(&spec.key, default_val)?;
                        }
                        resolved
                            .values
                            .insert(spec.key.clone(), default_val.clone());
                    } else if spec.required {
                        return Err(ConfigError::MissingRequiredOption {
                            key: spec.key.clone(),
                        }
                        .into());
                    }
                }
            }
        }

        if !allow_unknown {
            for key in resolved.values.keys() {
                if !known_keys.contains(key.as_str()) {
                    return Err(ConfigError::UnknownOption { key: key.clone() }.into());
                }
            }
        }

        Ok(resolved)
    }
}

/// Complete, serializable descriptor for a registered [`crate::HardwareModule`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModuleMetadata {
    /// Unique module identifier.
    pub id: ModuleId,
    /// Human-readable display name.
    pub name: String,
    /// Technical description of module behavior.
    pub description: String,
    /// Semantic version of the module.
    pub version: Version,
    /// Module author or maintainer.
    pub author: String,
    /// Functional classification.
    pub category: ModuleCategory,
    /// Capabilities a target must expose before execution is allowed.
    pub required_capabilities: CapabilitySet,
    /// Declared configuration options.
    pub options: Vec<ConfigOptionSpec>,
    /// Whether undeclared configuration keys are permitted.
    pub allow_unknown_options: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn module_id_validation_rejects_malformed_inputs() {
        assert!(ModuleId::new("module/diagnostics").is_ok());
        assert!(ModuleId::new("uart_scan-v2").is_ok());

        assert!(ModuleId::new("").is_err());
        assert!(ModuleId::new("/leading").is_err());
        assert!(ModuleId::new("trailing/").is_err());
        assert!(ModuleId::new("double//slash").is_err());
        assert!(ModuleId::new("UPPERCASE").is_err());
        assert!(ModuleId::new("bad space").is_err());
    }

    #[test]
    fn capability_set_identifies_missing_capabilities() -> Result<()> {
        let required = CapabilitySet::new()
            .with(CapabilityId::UART)
            .with(CapabilityId::FLASH_METADATA)
            .with(CapabilityId::new("custom_glitch")?);

        let available = CapabilitySet::new().with(CapabilityId::UART);
        let missing = required.missing_from(&available);
        assert_eq!(missing.len(), 2);
        assert_eq!(missing[0].as_str(), "custom_glitch");
        assert_eq!(missing[1].as_str(), "flash_metadata");
        Ok(())
    }

    #[test]
    fn config_resolution_applies_defaults_and_rejects_errors() -> Result<()> {
        let specs = vec![
            ConfigOptionSpec::required("PORT", "Serial port", ConfigValueType::String)
                .with_constraint(ConfigConstraint::NonEmptyString),
            ConfigOptionSpec::optional(
                "BAUD",
                "Baud rate",
                ConfigValueType::Unsigned,
                Some(ConfigValue::Unsigned(115_200)),
            )
            .with_constraint(ConfigConstraint::UnsignedRange {
                min: 300,
                max: 4_000_000,
            }),
        ];

        // Missing required key
        let missing = ModuleConfig::new().resolve_against(&specs, false);
        assert!(missing.is_err());

        // Type mismatch
        let wrong_type = ModuleConfig::new()
            .with("PORT", 42_u64)
            .resolve_against(&specs, false);
        assert!(wrong_type.is_err());

        // Constraint violation (blank string & out-of-range baud)
        let empty_port = ModuleConfig::new()
            .with("PORT", "   ")
            .resolve_against(&specs, false);
        assert!(empty_port.is_err());

        let invalid_baud = ModuleConfig::new()
            .with("PORT", "/dev/ttyUSB0")
            .with("BAUD", 10_u64)
            .resolve_against(&specs, false);
        assert!(invalid_baud.is_err());

        // Unknown key when strict
        let unknown = ModuleConfig::new()
            .with("PORT", "/dev/ttyUSB0")
            .with("EXTRA", true)
            .resolve_against(&specs, false);
        assert!(unknown.is_err());

        // Valid with default applied
        let resolved = ModuleConfig::new()
            .with("PORT", "/dev/ttyUSB0")
            .resolve_against(&specs, false)?;
        assert_eq!(resolved.get_str("PORT"), Some("/dev/ttyUSB0"));
        assert_eq!(resolved.get_u64("BAUD"), Some(115_200));
        Ok(())
    }

    #[test]
    fn option_spec_parses_hex_booleans_and_rejects_nan() -> Result<()> {
        let addr =
            ConfigOptionSpec::required("BASE_ADDR", "Base address", ConfigValueType::Unsigned);
        assert!(addr.parse_str("0x0800_0000").is_err());
        assert_eq!(addr.parse_str("0x08000000")?.as_u64(), Some(0x0800_0000));

        let flag = ConfigOptionSpec::required("RESET", "Auto reset", ConfigValueType::Boolean);
        assert_eq!(flag.parse_str("yes")?.as_bool(), Some(true));
        assert_eq!(flag.parse_str("off")?.as_bool(), Some(false));
        assert!(flag.parse_str("maybe").is_err());

        let ratio = ConfigOptionSpec::required("RATIO", "Glitch ratio", ConfigValueType::Float);
        assert!(ratio.parse_str("NaN").is_err());
        assert!(ratio.parse_str("inf").is_err());
        assert_eq!(ratio.parse_str("0.75")?.as_f64(), Some(0.75));
        Ok(())
    }
}
