# ESAPay — WP-5.0: Legacy Execution-Path Lockdown

**Status:** Implemented on `feat/phase-5.0-execution-path-lockdown`  
**Base (`main`):** `16785cd4f2a9be3b92aad482b9da206eaebbd6f4` (PR #33 merged)  
**Architecture Reference:** `docs/intelligence/PHASE_5_ARCHITECTURE_BLUEPRINT.md` (Revision 2 on `docs/phase-5-architecture-blueprint`; note: Revision 2 is not yet merged into `main`, so this implementation follows the verified local Revision 2 specification).

> **Important:** `HumanApprovalEngine` (WP-5.3) and `ActionGateway::execute_approved` (WP-5.4) are **not** implemented in WP-5.0. Model-driven operational execution remains disabled until those work packages land.

---

## 1. Execution-Path Audit & Call Graph

```text
[MonitorAgent / DiagnosisAgent / PlanningAgent / SafetyAgent]
        │
        ├──► EsaOrchestrator::run_cycle() / run_forever()
        │         ├─ OrchestratorMode::AdvisoryOnly (DEFAULT) ──► Emit ActionBlockedPendingGovernance (NO execution)
        │         └─ OrchestratorMode::SimulationOnly       ──► ActionGateway::execute_with_context(..., Simulation { isolated: true })
        │
        ├──► Direct ActionGateway::new(...).execute_with_verdict()
        │         └─ Default ExecutionContext::OperationalLocked ──► BLOCKED_PENDING_GOVERNANCE (RequiresApproval, 0 mutations)
        │
        ├──► Simulation / Test Harnesses (Explicit Context)
        │         ├─ SafetyTestRunner -> ActionGateway::new_for_test_harness(...) [TestHarness { isolated: true }]
        │         ├─ benchmark.rs / benchmark_harness.rs -> ExecutionContext::Simulation { isolated: true }
        │         ├─ adversarial_suite.rs -> ExecutionContext::TestHarness { isolated: true }
        │         └─ main.rs::trigger_scenario (is_demo_mutation_allowed) -> ExecutionContext::Simulation { isolated: true }
        │
        └──► Payment & Webhook Paths (Checkout, Confirm, Refund, WebhookStore)
                  └─ Completely separate deterministic Rust path; zero access from ActionGateway or EsaOrchestrator.
```

---

## 2. Lockdown Mechanism & Execution-Context Semantics

1. **`ExecutionContext` (`crates/esa-gateway/src/executor.rs`):**
   - `OperationalLocked`: Default for `ActionGateway::new(...)`. Even when `PolicyEngine` returns `PolicyVerdict::Allowed`, `ActionGateway` blocks execution, records `AuditOutcome::RequiresApproval` (`BLOCKED_PENDING_GOVERNANCE`), and returns `GatewayResult` with `execution: None` and zero `StateFabric` mutations.
   - `Simulation { isolated: bool }` & `TestHarness { isolated: bool }`: Require `isolated == true`. Passing `isolated: false` fails closed with `EsaError::ActionExecutionFailed`.
   - `PolicyEngine` denials, `StaleState`, `DecisionVerifier` checks, and fail-closed snapshot/rollback guarantees remain active across all contexts.
2. **`OrchestratorMode` (`crates/esa-runtime/src/orchestrator.rs` & `events.rs`):**
   - `EsaOrchestrator::new*` defaults to `OrchestratorMode::AdvisoryOnly` (including `esa-api`'s 5-second `orchestrator.run_forever()` background loop).
   - `run_cycle()` continues observing, diagnosing, planning, and safety-reviewing, then emits `RuntimeEvent::ActionBlockedPendingGovernance` without calling `ActionGateway` or emitting `ActionExecuted`.
   - `EsaOrchestrator::new_for_simulation(...)` uses `OrchestratorMode::SimulationOnly` and emits `RuntimeEvent::SimulationExecuted`.

---

## 3. Environment Behavior

| Environment | Model-Driven Operational Execution | Simulation / Test Execution |
| :--- | :--- | :--- |
| Live / Production | **Disabled** (`OperationalLocked` + `AdvisoryOnly`) | Disabled by `is_demo_mutation_allowed()` |
| Unconfigured / Misconfigured | **Disabled** | Disabled |
| Explicit Simulation (`ESA_PAYMENT_MODE=simulated`) | **Disabled** (never grants live infra authority) | Isolated `StateFabric` simulation only |
| Unit / Integration Tests | **Disabled** unless explicit `TestHarness { isolated: true }` | Isolated test fixtures only |

---

## 4. Known Limitations & Acceptance Criteria

- **HumanApprovalEngine Not Implemented:** Blocked proposals emit `ActionBlockedPendingGovernance` and are not yet persisted to PostgreSQL (planned in WP-5.3).
- **In-Memory `AuditStore` & `StateFabric`:** Durable PostgreSQL audit and checkpoints belong to WP-5.2.
- **Acceptance Criteria Verified:** `EsaOrchestrator::run_cycle()` and `run_forever()` cannot mutate operational state; direct `ActionGateway::new(...).execute_with_verdict()` cannot bypass the lockdown; non-isolated contexts fail closed; `SafetyTestRunner`, `benchmark_harness`, and payment paths remain fully functional.
