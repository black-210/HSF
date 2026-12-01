//! Concurrent runtime module registry, active run control, and execution dispatch.
//!
//! Modules are stored as `Arc<dyn HardwareModule>` in a deterministic `BTreeMap`.
//! Read locks are never held across module execution: [`ModuleRegistry::execute`]
//! clones the module `Arc`, drops the registry lock immediately, and delegates to
//! the lifecycle orchestrator.

use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};

use chrono::Utc;
use uuid::Uuid;

use crate::error::{EngineError, RegistryError, Result};
use crate::events::{EngineEvent, EventBus};
use crate::execution::{
    execute_resolved, ActiveRunInfo, ActiveRunTracker, ExecutionHistory, ExecutionReport,
    ExecutionRequest, TrackedExecutionError, DEFAULT_EXECUTION_HISTORY_CAPACITY,
};
use crate::metadata::{ModuleId, ModuleMetadata};
use crate::module::DynHardwareModule;
use crate::target::TargetManager;

/// Thread-safe runtime registry for heterogeneous [`crate::HardwareModule`] instances.
#[derive(Clone)]
pub struct ModuleRegistry {
    modules: Arc<RwLock<BTreeMap<ModuleId, DynHardwareModule>>>,
    events: EventBus,
    active_runs: ActiveRunTracker,
    history: ExecutionHistory,
}

impl std::fmt::Debug for ModuleRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let count = self.modules.read().map_or(0, |g| g.len());
        f.debug_struct("ModuleRegistry")
            .field("module_count", &count)
            .field("active_runs", &self.active_runs.len())
            .field("history_len", &self.history.len())
            .finish_non_exhaustive()
    }
}

impl ModuleRegistry {
    /// Creates an empty [`ModuleRegistry`] wired to `events` with default bounded history.
    #[must_use]
    pub fn new(events: EventBus) -> Self {
        Self::with_history_capacity(events, DEFAULT_EXECUTION_HISTORY_CAPACITY)
    }

    /// Creates an empty [`ModuleRegistry`] with an explicit [`ExecutionHistory`] capacity.
    #[must_use]
    pub fn with_history_capacity(events: EventBus, history_capacity: usize) -> Self {
        Self {
            modules: Arc::new(RwLock::new(BTreeMap::new())),
            events,
            active_runs: ActiveRunTracker::new(),
            history: ExecutionHistory::new(history_capacity),
        }
    }

    /// Returns a reference to the registry's [`EventBus`].
    #[must_use]
    pub const fn events(&self) -> &EventBus {
        &self.events
    }

    /// Returns a reference to the bounded [`ExecutionHistory`].
    #[must_use]
    pub const fn history(&self) -> &ExecutionHistory {
        &self.history
    }

    /// Returns snapshots of all currently executing runs.
    #[must_use]
    pub fn active_runs(&self) -> Vec<ActiveRunInfo> {
        self.active_runs.list()
    }

    /// Requests cancellation of an in-flight execution run by its `run_id`.
    pub fn cancel_run(&self, run_id: Uuid) -> Result<()> {
        self.active_runs.cancel(run_id)
    }

    /// Requests cancellation of all in-flight execution runs, returning the count signalled.
    #[must_use]
    pub fn cancel_all(&self) -> usize {
        self.active_runs.cancel_all()
    }

    /// Registers a module trait object at runtime.
    ///
    /// Rejects duplicate [`ModuleId`] registrations with [`RegistryError::DuplicateModule`].
    pub fn register(&self, module: DynHardwareModule) -> Result<()> {
        let id = module.id().clone();
        let version = module.version().clone();

        {
            let mut guard = self
                .modules
                .write()
                .map_err(|_| EngineError::from(RegistryError::LockPoisoned))?;
            if guard.contains_key(&id) {
                return Err(RegistryError::DuplicateModule { id: id.to_string() }.into());
            }
            guard.insert(id.clone(), module);
        }

        self.events.publish(EngineEvent::ModuleRegistered {
            module_id: id,
            version,
            timestamp: Utc::now(),
        });

        Ok(())
    }

    /// Unregisters and returns a module by identifier.
    pub fn unregister(&self, id: &ModuleId) -> Result<DynHardwareModule> {
        let removed = {
            let mut guard = self
                .modules
                .write()
                .map_err(|_| EngineError::from(RegistryError::LockPoisoned))?;
            guard
                .remove(id)
                .ok_or_else(|| RegistryError::ModuleNotFound { id: id.to_string() })?
        };

        self.events.publish(EngineEvent::ModuleUnregistered {
            module_id: id.clone(),
            timestamp: Utc::now(),
        });

        Ok(removed)
    }

    /// Returns `true` if a module with `id` is currently registered.
    pub fn contains(&self, id: &ModuleId) -> Result<bool> {
        let guard = self
            .modules
            .read()
            .map_err(|_| EngineError::from(RegistryError::LockPoisoned))?;
        Ok(guard.contains_key(id))
    }

    /// Retrieves a reference-counted handle to a registered module.
    pub fn get(&self, id: &ModuleId) -> Result<DynHardwareModule> {
        let guard = self
            .modules
            .read()
            .map_err(|_| EngineError::from(RegistryError::LockPoisoned))?;
        guard
            .get(id)
            .cloned()
            .ok_or_else(|| RegistryError::ModuleNotFound { id: id.to_string() }.into())
    }

    /// Lists metadata for all registered modules in deterministic [`ModuleId`] order.
    pub fn list(&self) -> Result<Vec<ModuleMetadata>> {
        let guard = self
            .modules
            .read()
            .map_err(|_| EngineError::from(RegistryError::LockPoisoned))?;
        Ok(guard.values().map(|m| m.metadata()).collect())
    }

    /// Returns complete [`ModuleMetadata`] for a single registered module.
    pub fn describe(&self, id: &ModuleId) -> Result<ModuleMetadata> {
        let module = self.get(id)?;
        Ok(module.metadata())
    }

    /// Returns the number of registered modules.
    pub fn len(&self) -> Result<usize> {
        let guard = self
            .modules
            .read()
            .map_err(|_| EngineError::from(RegistryError::LockPoisoned))?;
        Ok(guard.len())
    }

    /// Returns `true` if no modules are registered.
    pub fn is_empty(&self) -> Result<bool> {
        Ok(self.len()? == 0)
    }

    /// Executes a registered module against a target managed by `targets`.
    ///
    /// Registry locks are released immediately after cloning the module handle,
    /// allowing concurrent executions and runtime registrations to proceed without
    /// lock contention.
    pub async fn execute(
        &self,
        request: ExecutionRequest,
        targets: &TargetManager,
    ) -> Result<ExecutionReport> {
        let module = self.get(&request.module_id)?;
        match execute_resolved(
            module,
            request,
            targets,
            &self.events,
            &self.active_runs,
            &self.history,
        )
        .await
        {
            Ok(report) => Ok(report),
            Err(boxed) => Err(boxed.1),
        }
    }

    /// Executes a registered module and returns the full [`ExecutionReport`] even on
    /// runtime failure, cancellation, or timeout (after module lookup succeeds).
    pub async fn execute_tracked(
        &self,
        request: ExecutionRequest,
        targets: &TargetManager,
    ) -> Result<std::result::Result<ExecutionReport, TrackedExecutionError>> {
        let module = self.get(&request.module_id)?;
        Ok(execute_resolved(
            module,
            request,
            targets,
            &self.events,
            &self.active_runs,
            &self.history,
        )
        .await)
    }
}

impl Default for ModuleRegistry {
    fn default() -> Self {
        Self::new(EventBus::default())
    }
}
