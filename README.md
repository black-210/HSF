# Hardware Security & Physical Assessment Framework (HSF)

**Author:** Ibrahim Mohammed  
**License:** Apache-2.0 (`LICENSE`)  
**Language & Toolchain:** Rust `1.80+` MSRV (verified on `rustc 1.100.1` / `cargo 1.100.1`, Edition `2021`, `rust-toolchain.toml` pinned to `stable`)

A systems-level Hardware Security & Physical Assessment Framework written exclusively in Rust for authorized hardware security research, laboratory diagnostics, embedded-device assessment, protocol analysis, hardware debugging, hardware-in-the-loop fuzzing, and controlled Red Team testing.

---

## 1. Engineering Standards & Workspace Invariants

The workspace enforces strict compile-time and architectural invariants in root `Cargo.toml`:

- **Exclusive Rust Implementation:** Pure Rust across all crates, libraries, and tests; zero external-language runtime scripts or bindings.
- **Memory & Type Safety:** `#![forbid(unsafe_code)]` enforced at the workspace lint level (`[workspace.lints.rust] unsafe_code = "forbid"`).
- **Zero-Panic Production Discipline:** Clippy denies `unwrap_used`, `expect_used`, and `panic` across library and example targets alongside `clippy::all` and `clippy::pedantic` (`-D warnings`).
- **Subsystem Decoupling:** `core-engine` contains zero hardware protocol drivers, zero CLI parsing logic, and zero fuzzing campaign engines. Hardware protocols, fuzzing, and console interaction remain strictly isolated in subsequent stage crates.
- **Documentation Discipline:** `#![warn(missing_docs)]` and `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps` ensure every public type, field, and method is documented and every description reflects implemented behavior.

---

## 2. Workspace Architecture & Roadmap Status

| Crate | Path | Stage | Status | Responsibility |
| --- | --- | --- | --- | --- |
| `core-engine` | `crates/core-engine` | Stage 1 | **Implemented & Verified** | `HardwareModule` trait, concurrent `ModuleRegistry`, `TargetManager` state machine & RAII leases, `ExecutionLifecycle`, `ActiveRunTracker`, `ExecutionHistory`, bounded `EventBus`, typed subsystem errors |
| `hal-bridge` | `crates/hal-bridge` | Stage 2 | Planned | Unified HAL abstractions for UART, USB, SPI, I2C, JTAG/SWD (`probe-rs`), capability mapping, and mock transports |
| `hw-fuzzer` | `crates/hw-fuzzer` | Stage 3 | Planned | LibAFL-based hardware-in-the-loop fuzzing infrastructure, corpus, mutators, observers, feedback, and campaigns |
| `cli-console` | `crates/cli-console` | Stage 4 | Planned | Interactive research console (`clap` + `rustyline` + Tokio) driving `core-engine` and `hal-bridge` |

### Stage 1 Repository Layout

```text
hardware-security-framework/
├── Cargo.toml                             # Workspace resolver v2, shared lints & dependency pins
├── Cargo.lock                             # Reproducible locked dependency graph
├── rust-toolchain.toml                    # Pinned stable toolchain with rustfmt + clippy
├── README.md                              # Architecture, API reference, and verification guide
├── LICENSE                                # Apache License 2.0 (Ibrahim Mohammed)
├── .gitignore                             # Rust target & editor backup ignores
└── crates/
    └── core-engine/
        ├── Cargo.toml                     # Core engine crate manifest inheriting workspace lints
        ├── src/
        │   ├── lib.rs                     # EngineRuntime facade, doctest, and public API exports
        │   ├── error.rs                   # ErrorSubsystem, EngineError, and machine error codes
        │   ├── metadata.rs                # ModuleId, CapabilityId/Set, ConfigConstraint, ModuleConfig
        │   ├── module.rs                  # HardwareModule trait, ExecutionOutput, ExecutionArtifact
        │   ├── registry.rs                # Concurrent ModuleRegistry with lock-free dispatch
        │   ├── target.rs                  # TargetManager, TargetHandle, OperationalState, RAII lease
        │   ├── context.rs                 # Isolated ExecutionContext and bounded DiagnosticSink
        │   ├── lifecycle.rs               # Validated ExecutionLifecycle stage state machine
        │   ├── execution.rs               # RunSession, ActiveRunTracker, ExecutionHistory, reports
        │   └── events.rs                  # Bounded broadcast EventBus and EngineEvent stream
        ├── tests/
        │   ├── registry.rs                # Registration, deterministic listing, lock-free execution
        │   ├── target_state.rs            # State transitions, RAII Busy cleanup, fault recovery
        │   └── execution.rs               # Lifecycle, timeouts, cancel-by-id, storm & lag tests
        └── examples/
            └── example_module.rs          # Complete runnable InterfaceDiagnosticsModule example
```

---

## 3. `core-engine` Subsystem Architecture

### 3.1 Unified Runtime Facade (`EngineRuntime`)

`EngineRuntime` (`crates/core-engine/src/lib.rs`) wires a shared `EventBus`, `ModuleRegistry`, and `TargetManager` into a cheap-to-clone coordinator:

- `EngineRuntime::new()` — initializes with `DEFAULT_EVENT_BUS_CAPACITY` (`256`) and `DEFAULT_EXECUTION_HISTORY_CAPACITY` (`1024`).
- `EngineRuntime::with_capacities(event_capacity, history_capacity)` — configures explicit bounded ring buffers (minimum `16`).
- `runtime.events()`, `runtime.registry()`, `runtime.targets()` — provide direct subsystem handles.
- `runtime.execute(request)` — dispatches an `ExecutionRequest` through the registry and target manager.
- `runtime.shutdown()` — signals cancellation on all in-flight runs via `ActiveRunTracker::cancel_all()`.

Each subsystem (`EventBus`, `ModuleRegistry`, `TargetManager`) can also be instantiated independently for fine-grained testing or custom embedding.

### 3.2 Module Contract (`HardwareModule` & `metadata`)

Modules implement the asynchronous `#[async_trait] pub trait HardwareModule: Send + Sync` (`crates/core-engine/src/module.rs`) and are stored as `DynHardwareModule = Arc<dyn HardwareModule>`:

- **Validated Identity (`ModuleId`):** Enforces `[a-z0-9_/-]` path syntax without empty, leading, trailing, or consecutive slashes (e.g. `module/diagnostics`, `spi/flash-id`).
- **Zero-Allocation Capabilities (`CapabilityId`, `CapabilitySet`):** Uses `Cow<'static, str>` for standard capability constants (`UART`, `USB`, `SPI`, `I2C`, `JTAG`, `SWD`, `MEMORY_READ`, `FLASH_METADATA`, `DEBUG_OBSERVATION`) plus validated custom `[a-z0-9_]` identifiers. `CapabilitySet::missing_from()` computes missing capabilities in deterministic `BTreeSet` order before execution begins.
- **Declarative Configuration & Constraints (`ConfigOptionSpec`, `ConfigConstraint`, `ModuleConfig`):**
  - Supports `String`, `Integer` (`i64`), `Unsigned` (`u64`), `Boolean`, and `Float` (`f64`).
  - Enforces semantic `ConfigConstraint` rules during both `ModuleConfig::resolve_against()` and `ConfigOptionSpec::parse_str()`:
    - `NonEmptyString`
    - `UnsignedRange { min, max }`
    - `IntegerRange { min, max }`
    - `FloatRange { min, max }` (rejecting `NaN` and `±inf`)
    - `OneOf(Vec<ConfigValue>)`
  - `ConfigOptionSpec::parse_str()` parses decimal and `0x`/`0X` hexadecimal unsigned integers, signed integers, booleans (`true`/`false`/`1`/`0`/`yes`/`no`/`on`/`off`), and finite floats.
- **Zero-Copy Binary Outputs (`ExecutionOutput`, `ExecutionArtifact`):** Payloads are backed by reference-counted `bytes::Bytes` buffers alongside deterministic `BTreeMap<String, MetricValue>` metrics, structured `serde_json::Value` data, and non-fatal `warnings`.

### 3.3 Runtime Registry & Active Run Control (`ModuleRegistry`)

`ModuleRegistry` (`crates/core-engine/src/registry.rs`) maintains `Arc<RwLock<BTreeMap<ModuleId, DynHardwareModule>>>`:

- **Deterministic Discovery:** `list()` and `describe()` return `ModuleMetadata` in sorted `ModuleId` order.
- **Duplicate Protection:** `register()` rejects conflicting `ModuleId` entries with `RegistryError::DuplicateModule` (`REG_DUPLICATE_MODULE`).
- **Lock-Free Execution Dispatch:** `execute()` and `execute_tracked()` acquire the registry read lock only long enough to clone the `Arc<dyn HardwareModule>`, drop the lock immediately, and run `execution::execute_resolved()` without holding any registry lock across `.await`. Concurrent `register()`, `unregister()`, and `list()` calls never stall on long-running hardware operations.
- **Live Cancellation (`ActiveRunTracker`):** An RAII `ActiveRunGuard` tracks every in-flight run (`ActiveRunInfo`) and automatically removes it on completion, error, cancellation, timeout, or drop. Callers can inspect `registry.active_runs()`, cancel a single run by UUID via `registry.cancel_run(run_id)`, or cancel all active runs via `registry.cancel_all()`.
- **Bounded Audit History (`ExecutionHistory`):** Retains the most recent `ExecutionReport`s (default `1024`) with query helpers (`recent`, `get`, `by_target`, `by_module`) and cumulative `ExecutionStats` (`total_runs`, `completed`, `failed`, `cancelled`, `timed_out`, `total_duration_ms`, `max_duration_ms`, `avg_duration_ms()`).

### 3.4 Target State Machine & RAII Execution Leases (`TargetManager`, `TargetHandle`)

`TargetManager` (`crates/core-engine/src/target.rs`) manages multiple concurrently registered devices in a deterministic `BTreeMap<TargetId, TargetHandle>` (valid `TargetId` characters: `[a-zA-Z0-9._-:]`):

```text
                  connect()                 mark_ready()
  [Disconnected] ----------> [Connected] -----------------> [Ready]
        ^                        |  ^                         |  ^
        |     disconnect()       |  |    recover_ready()      |  | acquire_execution_lease()
        +------------------------+  +---------+               v  | release_ready() / Drop
        |                                     |             [Busy]
        |          mark_faulted()             |               |
        +--------------------------------> [Faulted] <--------+ report_target_fault() /
                                              ^                 release_faulted()
                                              |
                                          [Unknown]
```

- **Strict Transition Matrix:** `OperationalState::can_transition_to()` rejects illegal state jumps (such as `Disconnected -> Ready` or `Disconnected -> Busy`) with `TargetError::InvalidStateTransition` (`TGT_INVALID_TRANSITION`).
- **Cancellation-Safe, Panic-Safe Exclusivity (`TargetExecutionLease`):** `TargetHandle::acquire_execution_lease(run_id)` acquires a non-blocking 1-permit `tokio::sync::OwnedSemaphorePermit`, verifies `OperationalState::Ready`, and transitions `Ready -> Busy`. If a run fails, times out, or its async future is cancelled and dropped, `impl Drop for TargetExecutionLease` synchronously transitions `Busy -> Ready` and releases the permit—preventing permanently wedged `Busy` targets.
- **Hardware Fault Persistence & Explicit Recovery:** Modules detecting physical/hardware faults call `ctx.report_target_fault(reason, error_code)` to record a `DiagnosticSnapshot::faulted(...)` and transition `Busy -> Faulted`. Subsequent executions are rejected with `TGT_FAULTED` until an explicit `TargetManager::recover_ready(id, reason)` transition succeeds.
- **Target Telemetry (`TargetStats`):** Each `TargetSnapshot` includes `total_runs`, `successful_runs`, `failed_runs`, `total_duration_ms`, and `last_run_at`, plus `HardwareMetadata` and `DiagnosticSnapshot`.

### 3.5 Execution Lifecycle & Orchestration (`ExecutionLifecycle`, `RunSession`)

Every invocation enforces the deterministic stage progression in `crates/core-engine/src/lifecycle.rs` and `crates/core-engine/src/execution.rs`:

```text
Registered ──► Selected ──► Configured ──► Validated ──► Executing ──► Completed
                  │             │              │             │
                  ▼             ▼              ▼             ▼
               Failed /      Failed /       Failed /      Failed /
              Cancelled     Cancelled      Cancelled     Cancelled
```

1. **Selected:** Allocates `Uuid` `run_id`, registers an `ActiveRunGuard`, checks pre-cancelled tokens.
2. **Configured:** Validates options and materializes defaults via `module.validate_config(&request.config)`.
3. **Validated:** Resolves `TargetHandle`, checks `module.required_capabilities()` against the target, and acquires `TargetExecutionLease` (`Ready -> Busy`).
4. **Executing:** Constructs an isolated `ExecutionContext` (with child `CancellationToken` and bounded `DiagnosticSink`) and races `module.execute(ctx)` against cancellation and optional timeout via biased `tokio::select!`.
5. **Terminalization:** Releases lease (`Busy -> Ready`), records `TargetStats` and `ExecutionHistory`, publishes `EngineEvent::ExecutionFinished`, and returns either `ExecutionReport` or `TrackedExecutionError = Box<(ExecutionReport, EngineError)>`.

### 3.6 Bounded Observability (`EventBus` & `DiagnosticSink`)

- `EventBus` (`crates/core-engine/src/events.rs`) uses a bounded `tokio::sync::broadcast` channel (`DEFAULT_EVENT_BUS_CAPACITY = 256`). Slow or un-drained subscribers experience `RecvError::Lagged` without stalling hardware executions or growing memory unboundedly.
- `DiagnosticSink` (`crates/core-engine/src/context.rs`) retains at most `DEFAULT_MAX_DIAGNOSTICS_PER_RUN` (`512`) `DiagnosticEntry` records per run in a `VecDeque`, incrementing `dropped_count()` when evicting older entries.

---

## 4. Typed Error Taxonomy & Machine-Readable Codes

All subsystem errors preserve `#[source]` chains, expose `.subsystem() -> ErrorSubsystem`, and provide stable `.error_code() -> &'static str` identifiers so callers never parse error strings:

| Subsystem | Error Type | Machine Codes |
| --- | --- | --- |
| `Registry` | `RegistryError` | `REG_DUPLICATE_MODULE`, `REG_MODULE_NOT_FOUND`, `REG_LOCK_POISONED` |
| `Target` | `TargetError` | `TGT_DUPLICATE_TARGET`, `TGT_NOT_FOUND`, `TGT_INVALID_TRANSITION`, `TGT_NOT_READY`, `TGT_BUSY`, `TGT_FAULTED`, `TGT_DISCONNECTED`, `TGT_LOCK_POISONED` |
| `Lifecycle` | `LifecycleError` | `LC_INVALID_TRANSITION`, `LC_ALREADY_TERMINAL` |
| `Validation` | `ValidationError` | `VAL_INVALID_IDENTIFIER`, `VAL_CONSTRAINT_VIOLATION` |
| `Capability` | `CapabilityError` | `CAP_MISSING_CAPABILITIES` |
| `Execution` | `ExecutionError` | `EXE_TIMEOUT`, `EXE_CANCELLED`, `EXE_MODULE_FAILED`, `EXE_RUN_NOT_FOUND`, `EXE_INTERNAL_INVARIANT` |
| `Configuration` | `ConfigError` | `CFG_MISSING_REQUIRED`, `CFG_UNKNOWN_OPTION`, `CFG_TYPE_MISMATCH`, `CFG_INVALID_VALUE` |
| `EventBus` | `EventBusError` | `EVT_SEND_FAILED` |

---

## 5. Module Development Guide (Stage 1 Pattern)

To implement an extensible module against `core-engine`:

1. Define module identity (`ModuleId`), semantic version (`semver::Version`), required `CapabilitySet`, and declarative `ConfigOptionSpec` entries with `ConfigConstraint` bounds.
2. Implement `#[async_trait] impl HardwareModule for YourModule`:
   - Honor cooperative cancellation via `ctx.is_cancelled()` or `tokio::select!` on `ctx.cancelled().await`.
   - Emit structured diagnostics via `ctx.info(...)`, `ctx.warn(...)`, and `ctx.error(...)`.
   - Report physical device failures via `ctx.report_target_fault(reason, Some(code))` when a target enters an unrecoverable faulted state.
   - Return `ExecutionOutput` with `bytes::Bytes` artifacts and deterministic metrics.
3. Register into `EngineRuntime::registry()` (`Arc::new(YourModule::new()?)`) and dispatch an `ExecutionRequest` against a `Ready` target.

See `crates/core-engine/examples/example_module.rs` for the complete working implementation (`InterfaceDiagnosticsModule`).

---

## 6. Build, Verification & Test Suite

### Mandatory Verification Commands

```bash
cargo fmt --all -- --check
cargo check --workspace
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps
cargo run -p core-engine --example example_module
```

### Verified Test Coverage (`22` Passing Tests)

- **Unit Tests (`crates/core-engine/src/`, `7` tests):**
  - `lifecycle::tests`: happy-path transitions, skipped-stage rejection, post-terminal immutability.
  - `metadata::tests`: `ModuleId` syntax validation, `CapabilitySet::missing_from`, config defaults/constraints (`NonEmptyString`, `UnsignedRange`), and `parse_str` (`0x` hex, boolean aliases, `NaN`/`inf` rejection).
  - `context::tests`: bounded `DiagnosticSink` ring buffer eviction and `dropped_count()` tracking.
- **Integration Tests (`crates/core-engine/tests/`, `14` tests):**
  - `tests/registry.rs` (`2` tests): registration, duplicate rejection, deterministic sorted enumeration, `describe()`/`unregister()`, and lock-free concurrent registry mutations while an execution is suspended in flight.
  - `tests/target_state.rs` (`4` tests): state machine validation, fault/recovery cycles, `recover_ready()` edge enforcement, multi-target isolation, `Busy` unregister refusal, and RAII `TargetExecutionLease` automatic cleanup on drop.
  - `tests/execution.rs` (`8` tests): full lifecycle + `Bytes` artifact output, missing capability rejection, module error recovery, timeout cleanup (`EXE_TIMEOUT`), cancellation + same-target contention (`TGT_BUSY`) vs cross-target parallelism, active-run tracking + `cancel_run(run_id)` + `ExecutionHistory`/`TargetStats` accounting, module-reported hardware fault persistence (`ctx.report_target_fault`), and an 8-target / 40-task concurrency storm with an un-drained slow `EventBus` subscriber.
- **Doc-Tests (`crates/core-engine/src/lib.rs`, `1` test):**
  - Compiles and executes the `EngineRuntime` quick-start example under `cargo test --workspace`.

---

## 7. Verified Dependencies & Official References

| Crate | Version | Role in `core-engine` | Official Documentation |
| --- | --- | --- | --- |
| `tokio` | `1.54.1` | Async runtime, `Semaphore`, `broadcast`, `select!`, `time::sleep` | https://docs.rs/tokio/1.54.1/tokio/ |
| `tokio-util` | `0.7.20` | Hierarchical `CancellationToken` | https://docs.rs/tokio-util/0.7.20/tokio_util/ |
| `async-trait` | `0.1.92` | Object-safe `async fn` in `HardwareModule` | https://docs.rs/async-trait/0.1.92/async_trait/ |
| `thiserror` | `2.0.21` | Typed error enums and `#[source]` preservation | https://docs.rs/thiserror/2.0.21/thiserror/ |
| `tracing` | `0.1.44` | Structured trace instrumentation | https://docs.rs/tracing/0.1.44/tracing/ |
| `serde` | `1.0.229` | Serialization for reports, metadata, and events | https://docs.rs/serde/1.0.229/serde/ |
| `serde_json` | `1.0.154` | Structured domain payload representation | https://docs.rs/serde_json/1.0.154/serde_json/ |
| `bytes` | `1.12.2` | Zero-copy reference-counted `Bytes` artifacts | https://docs.rs/bytes/1.12.2/bytes/ |
| `uuid` | `1.24.0` (`1.29.3` locked) | Unique `run_id` generation | https://docs.rs/uuid/latest/uuid/ |
| `chrono` | `0.4.45` | UTC timestamps on events, snapshots, and reports | https://docs.rs/chrono/0.4.45/chrono/ |
| `semver` | `1.0.28` | Semantic versioning for modules | https://docs.rs/semver/1.0.28/semver/ |
