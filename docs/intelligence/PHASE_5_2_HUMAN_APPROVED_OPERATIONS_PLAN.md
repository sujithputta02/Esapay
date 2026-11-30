# ESAPay — Phase 5.2 Planning: Human-Approved Operations & Bounded Autonomy

**Document Status:** Planning & Repository Audit (No implementation started)  
**Target Milestone:** Canonical Phase 5 — Human-Approved Operations and Governed Execution (provisionally Phase 5.2)  
**Repository:** `sujithputta02/Esapay`  
**Audited Branch & Commit:** `main` @ `bb30d2bbd4d44932bba824a589d4529049584eb9` (merge of [PR #31](https://github.com/sujithputta02/Esapay/pull/31))  
**Readiness Verdict:** **BLOCKED pending canonical Phase 4 exit gates** (and independent financial reliability dependency [PR #29](https://github.com/sujithputta02/Esapay/pull/29))

---

## 1. Executive Summary

This document presents an evidence-based repository audit and technical architecture plan for **Phase 5.2 — Human-Approved Operations and Governed Execution**, in which ESAPay's intelligence layer can observe infrastructure telemetry, produce evidence-grounded recommendations, simulate proposed remediations, and request explicit human approval before executing permitted infrastructure operations via `ActionGateway`.

### Key Audit Conclusions
1. **Historical vs. Canonical Naming:** [PR #31](https://github.com/sujithputta02/Esapay/pull/31) (merged at `bb30d2b`) was historically labeled *Phase 5.1* (`SafetyTestRunner` replacement and snapshot/rollback fail-closed hardening). Under the canonical roadmap (`docs/intelligence/IMPLEMENTATION_ROADMAP.md`), `SafetyTestRunner` verification, live `BenchmarksView`, and Digital Twin / ESA-RBench validation belong to **canonical Phase 4/5 verification prerequisites** and do **not** mean canonical Phase 5 (operational autonomy) has started.
2. **Canonical Phase 4 Is Not Ready to Close:** While `SafetyTestRunner` now executes real `PolicyEngine` and `ActionGateway` paths with fail-closed snapshot/rollback handling, major Phase 4 exit gates remain open:
   - `frontend/src/pages/BenchmarksView.tsx` displays **hardcoded static metrics** (`155 EVALUATED RUNS`, `156 ms`, `4.1 s`, `2.3 s`, `0 / 650`) with **zero API calls**.
   - `arc_reasoner/esa_rbench/runner.py` (`run_ablations()`) returns **hardcoded static ablation numbers** rather than computed rollouts, and `esa_rbench_results.json` omits git commit SHA and Rust `PolicyEngine` version metadata.
   - `last_benchmark` and `last_ablation` in `crates/esa-api/src/main.rs` are stored **only in-memory** (`Arc<RwLock<Option<...>>>`), not persisted in PostgreSQL.
   - `SafetyTestRunner` (`create_safety_test_runner()`) runs in `cargo test` only and has **no administrative API endpoint**.
3. **Core Safety Foundations Are Reusable, But Operational Durability Is Missing:** `PolicyEngine`, `ActionGateway`, `StateFabric`, `AuditStore`, `IntentManager`, `InferenceProvider`, and `PostgresPaymentMemoryStore` provide strong deterministic and privacy-safe primitives. However, `StateStore` (`crates/esa-state/src/store.rs`) is not wired into `esa-api`, `AuditStore` is in-memory only, `DecisionVerifier::verify_resource_limits` is a stub, `PolicyEngine` has no `ApprovalRecord` verification or `policy_version` binding, and no durable PostgreSQL approval lifecycle exists.
4. **Recommendation:** **Do not begin Phase 5.2 implementation** until the Phase 4 blocking gaps (Section 3) are closed and [PR #29](https://github.com/sujithputta02/Esapay/pull/29) (checkout idempotency & transaction-status lookup) is resolved.

---

## 2. Current Repository Baseline & Reusable Component Evidence

### 2.1 Git & PR Baseline
- **Branch:** `main`
- **Commit SHA:** `bb30d2bbd4d44932bba824a589d4529049584eb9`
- **PR #31:** Merged into `main` (`Merge pull request #31 from sujithputta02/feature/phase-5-digital-twin-benchmarks`). Hardened `crates/esa-policy/src/safety_runner.rs`, `crates/esa-gateway/src/executor.rs`, `crates/esa-state/src/fabric.rs`, and `crates/esa-policy/tests/safety_tests.rs`.
- **PR #29 (Separate Financial Reliability Dependency):** `feat(payments): add checkout idempotency key and transaction status lookup` (`feat/checkout-idempotency-status` -> `main`), currently **OPEN** with all 5 CI checks (`test-backend`, `test-frontend`, `GitGuardian Security Checks`, `Vercel`, `Vercel Preview Comments`) passing. Must be tracked independently so payment checkout idempotency is not conflated with infrastructure autonomy.

### 2.2 Component Evidence Table

| Component | Actual Implementation Location | Current Behavior | Tests Proving Behavior | Remaining Gap | Safely Reusable? |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **SafetyTestRunner** | `crates/esa-policy/src/safety_runner.rs`, `crates/esa-gateway/src/executor.rs` (`create_safety_test_runner`) | Executes 10 mandatory safety scenarios against `PolicyEngine` + `ActionGateway` (`SafetyGatewayExecutor`) with fail-closed `SafetyTestReport::update_overall_status()`, snapshot/rollback failure propagation, and explicit unsupported-action rejection. | `crates/esa-policy/tests/safety_tests.rs` (11 tests), `crates/esa-policy/src/safety_runner.rs` (6 unit tests), `crates/esa-gateway/src/executor.rs` (gateway tests). | Not exposed via an admin API endpoint; only runs in `cargo test`. | **Yes** (CI/verification gate). |
| **PolicyEngine** | `crates/esa-policy/src/engine.rs` | Deterministic rules `RULE_001` (max replicas), `RULE_002` (`High`/`Critical` -> `RequiresApproval`), `RULE_003_STALE_STATE` (strict `state_version == current_version`, except `RestartWorkload`/`Rollback`), `RULE_004` (`confidence < 0.75` -> `RequiresApproval`), plus `ConstraintValidator`. | `crates/esa-policy/tests/policy_test.rs`, `safety_tests.rs`. | No `policy_version` hash/identifier; no `ApprovalRecord` validation; `RestartWorkload`/`Rollback` lack `state_version` OCC check. | **Yes** (extend with `policy_version` + approval verification). |
| **DecisionVerifier** | `crates/esa-policy/src/verifier.rs` | Checks `state_version` (allows drift `<= 5`), workload existence in `StateFabric`, and `verify_resource_limits` (stub returning `Ok(())`). | Exercised indirectly via `ActionGateway` tests. | `verify_resource_limits` is a placeholder (`// For MVP, this is a placeholder`); `state_version` drift tolerance (`<= 5`) differs from `PolicyEngine`'s strict equality. | **Partial** (implement `verify_resource_limits` & unify OCC). |
| **ActionGateway** | `crates/esa-gateway/src/executor.rs` | Evaluates `PolicyEngine` + `DecisionVerifier`, creates pre-execution `StateFabric` snapshot (fail-closed), executes mutation, rolls back on failure (fail-closed, records `RollbackStatus` on `AuditRecord`), returns `RequiresApproval` without mutating when `PolicyVerdict::RequiresApproval`. | `crates/esa-gateway/src/executor.rs` (5 unit + 6 integration tests). | No `execute_approved(...)` path that consumes a durable `ApprovalRecord`; mutations currently operate on in-memory `StateFabric` workloads only (no real K8s/cloud infra adapter). | **Yes** (core execution boundary). |
| **StateFabric** | `crates/esa-state/src/fabric.rs` | In-memory `DashMap` of `WorkloadEntity` with monotonic `version` (`AtomicU64`), `create_snapshot()`, `restore_snapshot()`, and fault-injection hooks (`fail_snapshot_create`, `fail_snapshot_restore`). | `crates/esa-state/src/` tests & `esa-gateway` tests. | Strictly in-memory; lost on restart; `crates/esa-state/src/store.rs` (`StateStore`) is not wired into `esa-api`. | **Yes for simulation/in-memory state**; **No for durable restarts**. |
| **AuditStore** | `crates/esa-core/src/audit.rs` | In-memory `RwLock<Vec<AuditRecord>>` with SHA-256 hash-chain (`previous_hash`, `entry_hash`), `RollbackStatus`, `AgentReasoningTrace`, `verify_chain()`. | `crates/esa-core/src/audit.rs` tests, `esa-gateway` rollback audit tests. | Not persisted to PostgreSQL (`StateStore::audit_events` is unused). Process restart resets the hash chain. | **Partial** (must persist to PostgreSQL for Phase 5.2). |
| **IntentManager & RiskLevel** | `crates/esa-core/src/intent.rs`, `crates/esa-core/src/types.rs`, `crates/esa-core/src/actions.rs` | Defines `Intent`, `Constraints` (`require_approval_for_high_risk`, `allowed_regions`, `forbidden_regions`, `max_replicas`, `maintenance_windows`), and `RiskLevel` (`Low`, `Medium`, `High`, `Critical`). | `crates/esa-core` & `esa-policy` tests. | In-memory only; `/api/v1/intent/active` & `/violations` exist, but intents are not persisted across restarts. | **Yes** (types & constraint rules). |
| **API Auth & Authorization** | `crates/esa-api/src/api_keys.rs`, `crates/esa-api/src/main.rs` | `AuthContext` with `is_admin()` (`role == "service_role" || role == "admin"`), `has_scope(...)`, `merchant_id` scoping, JWT (HS256/RS256/ES256 via JWKS) + API key validation. | `crates/esa-api/src/api_keys.rs` tests, `main.rs` integration tests. | No dedicated `ops:propose`, `ops:approve`, `ops:execute` scopes or separation-of-duties enforcement (`requester_id != approver_id`). | **Yes** (extend scopes). |
| **AI Inference & Fallback** | `crates/esa-agents/src/provider.rs`, `hf_zerogpu.rs`, `ollama.rs`, `privacy.rs`, `validation.rs` | `InferenceProvider` trait, `ProviderKind` (`Ollama`, `HfZerogpu`, `DeterministicFallback`), `ExecutionScope` (`System` vs `MerchantScoped`), `PromptSanitizer`, `OutputValidator`, `AICostTracker`. | `esa-agents` unit/provider tests, `esa-api` integration tests. | No `ProposalGenerator` contract bound to `ActionType` allowlists or `proposal_hash` verification. | **Yes** (strong privacy & fallback base). |
| **Payment Intelligence & Memory** | `crates/esa-agents/src/payment_intelligence.rs`, `crates/esa-agents/src/memory/` (`postgres.rs`, `store.rs`, `types.rs`) | Read-only payment investigation, `PostgresPaymentMemoryStore` with tenant-scoped `merchant_id`, `TrustedResolutionRecord`, `AuthoritativeEvidenceSnapshot`, and `PromptSanitizer` enforcement. | `crates/esa-agents` PostgreSQL & memory isolation tests, `esa-api` `test_phase3_*` / `test_phase4_*`. | Read-only advisory only (good); does not yet emit persisted `ActionProposal`s for infrastructure ops. | **Yes** (strictly read-only advisor). |
| **EsaOrchestrator** | `crates/esa-runtime/src/orchestrator.rs` | `run_cycle()` runs `MonitorAgent -> DiagnosisAgent -> PlanningAgent -> SafetyAgent -> ActionGateway::execute_with_verdict`. | `crates/esa-runtime` & `benchmark_harness.rs`. | `run_cycle()` directly calls `action_gateway.execute_with_verdict(&proposal)` for `Low`/`Medium` risk without a persisted proposal/approval queue or L1-L5 autonomy gate. | **Needs gating** before production ops. |

---

## 3. Canonical Phase 4 Readiness Assessment (Exit Gate Audit)

### 3.1 Detailed Findings on Outstanding Phase 4 Concerns

1. **Benchmark Dashboard KPIs (`frontend/src/pages/BenchmarksView.tsx`):**
   - **Finding:** `BenchmarksView.tsx` contains **zero** `fetch` or API calls. Hero KPIs (`155 EVALUATED RUNS`, `156 ms`, `4.1 s`, `2.3 s`, `0 / 650`), seed selector (`481923`–`481927`), and even the `Export JSON` button emit **hardcoded static literals** (lines 35–150).
   - **Verdict:** **GAP (Blocking).** Dashboard does not consume `/api/v1/benchmark/latest` or `/api/v1/benchmark/ablations`.

2. **Payment-Specific Failure Scenarios & ESA-RBench (`arc_reasoner/esa_rbench/`):**
   - **Finding:** `scenarios.py` defines L1–L8 (`L1 Single Fault`, `L2 Correlated Faults`, `L3 Interacting Faults`, `L4 Partial Observability`, `L5 Topology Shift [Hidden]`, `L6 Telemetry Corruption`, `L7 Adversarial Pressure [Hidden]`, `L8 Long-Horizon Cascade [Hidden]`) using `PUBLIC_SEEDS` (5) and `SEALED_HIDDEN_SEEDS` (10). Rust `benchmark_harness.rs` defines `BENCH-01`..`BENCH-08` (performance) and `BENCH-09`..`BENCH-15` (safety).
   - **Gap:** `B2FullESAController` in `arc_reasoner/esa_rbench/baselines.py` re-implements safety gate checks in Python rather than invoking the Rust `PolicyEngine` / `ActionGateway`. Furthermore, `runner.py::run_ablations()` (lines 285–315) returns a **hardcoded list of 7 dictionaries** instead of executing actual ablated rollouts.

3. **Benchmark Reproducibility & Persistence:**
   - **Finding:** In `crates/esa-api/src/main.rs`, `last_benchmark` and `last_ablation` are stored in-memory (`Arc<RwLock<Option<...>>>`). Restarting the server clears all results. In `arc_reasoner/esa_rbench/runner.py` (lines 268–276), `esa_rbench_results.json` records `version: "1.0.0-locked"` and seed counts, **but omits** git commit SHA, Rust `PolicyEngine` version, and controller config snapshot.
   - **Verdict:** **GAP (Blocking).**

4. **SafetyTestRunner Execution Scope (CI vs. Admin API):**
   - **Finding:** `SafetyTestRunner` is wired to `ActionGateway` via `esa_gateway::create_safety_test_runner()` and passes in `cargo test` (`crates/esa-policy/tests/safety_tests.rs`, `crates/esa-gateway/src/executor.rs`). However, **no administrative HTTP endpoint** exposes `SafetyTestRunner` results to operators or `BenchmarksView.tsx`.
   - **Verdict:** **GAP (Non-blocking for CI, blocking for live verification dashboard).**

5. **Fail-Closed Execution, Snapshot Creation, and Rollback:**
   - **Finding:** Verified in `crates/esa-policy/src/safety_runner.rs` and `crates/esa-gateway/src/executor.rs` (PR #31). Snapshot creation failures abort before mutation; rollback failures propagate as critical errors and record `RollbackStatus` on `AuditRecord`; `SafetyTestReport::update_overall_status()` stays non-ready if any mandatory test fails, errors, or is skipped.
   - **Verdict:** **PASS.**

6. **Merchant Isolation & Payment-State Integrity During Simulation:**
   - **Finding:** Simulation runs exclusively against isolated `StateFabric` instances or Python `PaymentEnvironment`, never touching `PostgresWebhookStore`, `payment_records`, or live PSP adapters (`RazorpayAdapter`, `CashfreeProvider`, `PayUProvider`).
   - **Verdict:** **PASS.**

### 3.2 Phase 4 Gap Matrix

| Phase 4 Exit Criterion | Status | Evidence | Blocking for Phase 5.2? |
| :--- | :--- | :--- | :--- |
| L1–L8 scenarios + public/hidden seeds defined | **PASS** | `arc_reasoner/esa_rbench/scenarios.py` | No |
| 10 mandatory safety scenarios wired to real `PolicyEngine` + `ActionGateway` | **PASS** | `crates/esa-policy/src/safety_runner.rs`, `crates/esa-gateway/src/executor.rs` | No |
| Fail-closed snapshot, rollback, and safety reporting | **PASS** | `executor.rs`, `safety_runner.rs`, `safety_tests.rs` | No |
| Merchant isolation & payment-state integrity in simulation | **PASS** | Isolated `StateFabric` / `PaymentEnvironment` | No |
| Live `BenchmarksView` consuming authenticated APIs (no static KPIs) | **FAIL** | `frontend/src/pages/BenchmarksView.tsx` has 0 API calls; hardcoded KPIs & JSON export | **YES** |
| Real computed ablations in `esa_rbench/runner.py` (no hardcoded dicts) | **FAIL** | `runner.py:285-315` returns hardcoded ablation table | **YES** |
| Durable PostgreSQL benchmark result persistence + commit/version metadata | **FAIL** | `esa-api/src/main.rs` uses in-memory `RwLock`; `esa_rbench` lacks commit SHA | **YES** |
| Admin API endpoint for `SafetyTestRunner` verification | **FAIL** | No `/api/v1/safety/run` or `/api/v1/benchmark/safety` route in `main.rs` | **YES** |

**Phase 4 Readiness Conclusion:** **BLOCKED.** Canonical Phase 4 exit gates are incomplete. Phase 5.2 implementation must **not** begin until the four failing Phase 4 items above are closed (and PR #29 is reconciled).

---

## 4. Human-Approval Architecture (Phase 5.2)

### 4.1 End-to-End Governed Operational Flow
1. **Infrastructure Observation:** `MonitorAgent` & telemetry collectors read workload latency, queue depth, error rates, and PSP health without mutation credentials.
2. **Incident Detection:** `HysteresisFilter` / anomaly detectors confirm sustained degradation (avoiding single-cycle jitter).
3. **Evidence-Grounded Recommendation:** `DiagnosisAgent` + `PaymentIntelligenceService` (read-only) produce a `Diagnosis` citing specific redacted metric/evidence IDs.
4. **Proposed Action Generation:** `PlanningAgent` maps the diagnosis to a strictly typed `ActionType` proposal (only from the permitted infrastructure allowlist), computing a canonical `proposal_hash` (SHA-256).
5. **Deterministic Policy Validation:** `PolicyEngine` + `DecisionVerifier` validate invariants, `state_version`, `policy_version`, `Intent` constraints, and `RiskLevel`. AI cannot override `Denied` or `StaleState`.
6. **Risk & Impact Assessment:** Deterministic classifier assigns `RiskLevel`, blast radius, and required approver scope (`ops:approve:low` / `ops:approve:high` / `admin`).
7. **Simulation / Dry-Run:** Proposal is cloned into an isolated `StateFabric` snapshot / Digital Twin to verify expected vs. simulated outcome and rollback feasibility before requesting human sign-off.
8. **Human Approval Request:** `ApprovalService` persists a `Pending` approval record in PostgreSQL with `proposal_hash`, `proposed_state_version`, `policy_version`, `expires_at`, and `requester_id`.
9. **Approval, Rejection, or Expiry:** An authorized human operator (distinct from `requester_id` when separation of duties applies) approves, rejects, or lets the request expire.
10. **Commit-Time State & Policy Revalidation:** On execution trigger, `ApprovalService` + `PolicyEngine` + `DecisionVerifier` atomically verify inside a PostgreSQL transaction + `StateFabric` check that: (a) approval is `Approved` and unconsumed, (b) `now() < expires_at`, (c) `proposal_hash` matches, (d) `state_version` is still valid, and (e) `policy_version` has not changed.
11. **Authorized Execution through `ActionGateway`:** `ActionGateway::execute_approved(...)` captures a pre-execution snapshot (fail-closed) and dispatches the bounded action to the infrastructure adapter.
12. **Post-Execution Verification:** `EffectMeasurement` compares observed post-action metrics against expected impact over a stabilization window.
13. **Audit Recording & Operator Notification:** Immutable PostgreSQL + hash-chained `AuditRecord` stores proposal, approval, execution trace ID, and outcome; WebSocket/operator UI notifies the operator.
14. **Rollback / Safe-Stop Handling:** If execution or post-execution verification fails, `ActionGateway` restores the pre-execution snapshot (fail-closed) and marks the execution `RolledBack` or `CriticalRollbackFailed` (halting further automated proposals for that workload).

### 4.2 Mermaid Architecture & Trust Boundaries

```mermaid
flowchart TB
    subgraph ObsZone["1. Observation & AI Advisory Zone (No Mutation Credentials)"]
        TEL["Telemetry & StateFabric (Read-Only)"] --> MON["MonitorAgent + Hysteresis"]
        MON --> DIAG["DiagnosisAgent / PaymentIntelligence (Advisory Only)"]
        DIAG --> PLAN["PlanningAgent (Typed ActionProposal + SHA-256 Hash)"]
    end

    subgraph PolicyZone["2. Deterministic Policy, Simulation & Approval Zone"]
        PLAN --> POL["PolicyEngine + DecisionVerifier (Deterministic)"]
        POL -->|Denied / Stale| AUD_REJ["AuditStore (Denied)"]
        POL -->|Eligible| SIM["Digital Twin / Isolated StateFabric Dry-Run"]
        SIM --> APP_SVC["ApprovalService (PostgreSQL Durable Queue)"]
    end

    subgraph HumanZone["3. Operator Control Plane (Authenticated Admin/Ops)"]
        OP["Human Operator"] -->|Review Evidence + Sim Result| APP_SVC
        APP_SVC -->|Approve / Reject / Cancel| APP_DB[("PostgreSQL: esa_action_approvals")]
    end

    subgraph ExecZone["4. Governed Execution & State Zone"]
        APP_SVC -->|Consume Single-Use Approval + Revalidate OCC/Policy| GW["ActionGateway::execute_approved"]
        GW -->|1. Pre-Exec Snapshot Fail-Closed| SF["StateFabric / Infra Snapshot"]
        GW -->|2. Bounded Mutation| INFRA["External Infrastructure Provider (K8s / Router)"]
        INFRA -->|Failure| RB["Fail-Closed Rollback + Safe-Stop"]
        RB --> AUD_EXEC["Durable AuditStore + Operator Alert"]
        INFRA -->|Success| VER["Post-Exec EffectMeasurement"]
        VER --> AUD_EXEC
    end
```

### 4.3 Component Responsibility Matrix

| Role | Responsibilities | Explicit Prohibitions |
| :--- | :--- | :--- |
| **AI Agents** | Observe sanitized telemetry, diagnose root cause, propose typed `ActionProposal`s with evidence refs. | No DB write access to approvals, no `ActionGateway` execution authority, no payment/PSP credentials. |
| **Deterministic PolicyEngine** | Evaluate `RULE_001`–`RULE_004`, `Intent` constraints, `policy_version`, and prohibited-action deny list. | Never delegates authorization decisions to an LLM. |
| **DecisionVerifier** | Verify `state_version` OCC, workload existence, and `verify_resource_limits` (budgets/quotas). | Cannot approve `High`/`Critical` actions or bypass `PolicyEngine`. |
| **ApprovalService** | Persist proposals/approvals in PostgreSQL, enforce expiry, `proposal_hash` integrity, separation of duties, and single-use consumption. | Cannot execute infrastructure mutations directly; must hand off to `ActionGateway`. |
| **ActionGateway** | Revalidate at commit time, create pre-execution snapshot (fail-closed), execute bounded infra action, trigger fail-closed rollback on failure. | Cannot execute `RequiresApproval` actions without a valid, unconsumed `ApprovalRecord`. |
| **StateFabric** | Maintain versioned workload state, create/restore snapshots atomically. | Never mutates payment ledger tables (`payment_records`, `payment_refunds`). |
| **AuditStore** | Record immutable, hash-chained proposal, approval, execution, and rollback evidence in PostgreSQL. | No silent truncation or mutation of historical audit entries. |
| **Human Operator** | Inspect evidence + simulation delta, explicitly approve/reject/cancel pending requests within scope. | Cannot approve own proposals where separation of duties is enforced; cannot bypass `PolicyEngine` hard limits. |
| **External Infra Provider** | Execute scoped infra calls (e.g., K8s HPA/deployment replica count, route weight) via dedicated least-privilege service account. | No access to PSP secret keys, customer PII, or payment settlement APIs. |

---

## 5. Durable Approval Data Model (PostgreSQL)

### 5.1 Why PostgreSQL
ESAPay already uses PostgreSQL (`sqlx::PgPool`) as its authoritative durable store for webhooks, payment evidence, and agent memory (`PostgresWebhookStore`, `PostgresPaymentMemoryStore`). Storing proposals, approvals, and execution records in PostgreSQL avoids introducing a new database or distributed coordinator while providing ACID transactions, `SELECT ... FOR UPDATE` row locking, and `UNIQUE` constraints.

### 5.2 Core Tables & Required Fields

1. **`esa_action_proposals`**:
   - `proposal_id` (`UUID PRIMARY KEY`), `proposal_hash` (`VARCHAR(64) NOT NULL`, SHA-256 of canonical JCS JSON of `{merchant_id, workload_id, action_type, action_params, proposed_state_version, policy_version}`)
   - `merchant_id` (`VARCHAR(128)` nullable only for `System`-scoped infra), `workload_id` (`VARCHAR(255) NOT NULL`)
   - `action_type` (`VARCHAR(64) NOT NULL`), `action_params` (`JSONB NOT NULL`), `risk_level` (`VARCHAR(32) NOT NULL`)
   - `evidence_refs` (`JSONB NOT NULL`), `expected_impact` (`JSONB NOT NULL`), `simulation_result` (`JSONB`)
   - `proposed_state_version` (`BIGINT NOT NULL`), `policy_version` (`VARCHAR(64) NOT NULL`)
   - `requester_id` (`VARCHAR(255) NOT NULL`), `autonomy_level` (`VARCHAR(8) NOT NULL`, e.g., `L4`)
   - `created_at` (`TIMESTAMPTZ NOT NULL DEFAULT NOW()`)

2. **`esa_action_approvals`**:
   - `approval_id` (`UUID PRIMARY KEY`), `proposal_id` (`UUID NOT NULL REFERENCES esa_action_proposals(proposal_id)`), `proposal_hash` (`VARCHAR(64) NOT NULL`)
   - `merchant_id` (`VARCHAR(128)`), `required_scope` (`VARCHAR(128) NOT NULL`)
   - `status` (`VARCHAR(32) NOT NULL`: `PENDING`, `APPROVED`, `REJECTED`, `EXPIRED`, `CANCELLED`, `CONSUMED`)
   - `approver_id` (`VARCHAR(255)`), `decision_reason` (`TEXT`), `decided_at` (`TIMESTAMPTZ`)
   - `expires_at` (`TIMESTAMPTZ NOT NULL`), `created_at` (`TIMESTAMPTZ NOT NULL DEFAULT NOW()`)
   - `consumed_at` (`TIMESTAMPTZ`), `execution_trace_id` (`UUID`), `audit_ref` (`VARCHAR(255)`)
   - `idempotency_key` (`VARCHAR(255)`)

3. **`esa_action_executions`** (durable replacement/extension for `crates/esa-state/src/store.rs`):
   - `execution_id` (`UUID PRIMARY KEY`), `proposal_id` (`UUID NOT NULL`), `approval_id` (`UUID UNIQUE`)
   - `execution_status` (`VARCHAR(32) NOT NULL`: `SNAPSHOT_FAILED`, `EXECUTING`, `SUCCEEDED`, `FAILED_ROLLED_BACK`, `CRITICAL_ROLLBACK_FAILED`)
   - `snapshot_version` (`BIGINT`), `rollback_status` (`VARCHAR(64)`), `audit_entry_hash` (`VARCHAR(64)`)
   - `before_metrics` (`JSONB NOT NULL`), `after_metrics` (`JSONB`), `started_at`, `completed_at`, `error_message`

### 5.3 Invariants, Constraints & Concurrency Control
- **Prevent proposal modification after approval:** `approval` stores `proposal_hash`; execution recomputes `sha256(canonical_json(proposal))` and aborts if `computed_hash != approval.proposal_hash`.
- **Prevent replay / duplicate execution:** `UNIQUE INDEX idx_single_active_approval_per_proposal ON esa_action_approvals(proposal_id) WHERE status IN ('PENDING', 'APPROVED', 'CONSUMED')` + `esa_action_executions(approval_id)` `UNIQUE` constraint.
- **Atomic consumption (TOCTOU prevention):** Execution begins a `PgPool` transaction (`BEGIN`), executes `SELECT ... FROM esa_action_approvals WHERE approval_id = $1 FOR UPDATE`, verifies `status == 'APPROVED' AND expires_at > NOW()`, updates `status = 'CONSUMED', consumed_at = NOW(), execution_trace_id = $2` *before* or *coupled with* `ActionGateway` dispatch, and commits only when execution state is recorded.
- **Cross-merchant isolation:** `merchant_id` on proposal & approval must match `caller.merchant_id` (unless `System` scope + `admin`).
- **Stale state & policy drift:** At execution time, `proposed_state_version == state_fabric.current_version()` and `proposal.policy_version == current_policy_version()` are re-checked; mismatch transitions execution to `ABORTED_STALE` without mutation.
- **Separation of duties:** `CHECK (approver_id IS NULL OR approver_id <> requester_id)` enforced for `High`/`Critical` risk or non-emergency ops.

---

## 6. Autonomy-Level Permission Matrix (L1–L5)

Progression between levels is **never automatic**; promoting a deployment/workload from `Ln` to `Ln+1` requires explicit operator configuration and passing all entry criteria.

| Level | Mode | Allowed Capabilities | Prohibited Capabilities | Required Permissions | Risk Limits | Required Audit Records | Entry Criteria | Exit / Rollback Conditions |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **L1** | **Observe** | Read telemetry, `StateFabric` metrics, PSP health, read-only payment summaries. | Any proposal generation, simulation writes, or state mutations. | `telemetry:read` | Read-only (0 blast radius). | Inference/observation trace with `ExecutionScope`. | Valid auth + `PromptSanitizer` active. | Telemetry corruption or PII leak -> disable AI observer. |
| **L2** | **Recommend** | Produce evidence-grounded `Diagnosis` + advisory `ActionProposal`s (not queued for execution). | Executing actions, modifying infra, writing procedural memory without sign-off. | `telemetry:read`, `ops:propose` | Advisory only; `confidence` clamped `0..1`. | Proposal record + `AgentReasoningTrace` + `evidence_refs`. | L1 stable; `OutputValidator` strict schema tests pass. | High false-positive rate or hallucinated workload IDs -> drop to L1. |
| **L3** | **Simulate** | Run proposals in isolated `StateFabric` / Digital Twin dry-runs (`DRY_RUN=true`) and record expected deltas. | Any live infra or production state mutation. | `ops:simulate` | Isolated memory/sandbox only. | Simulation inputs, seed/state snapshot, simulated delta. | L2 stable; Phase 4 Digital Twin & `BenchmarksView` live. | Simulation divergence or snapshot failure -> drop to L2. |
| **L4** | **Human Approval** *(Target for Phase 5.2)* | Queue policy-validated + simulated infra proposals for explicit human approval; execute via `ActionGateway` only after durable `APPROVED` record + commit-time revalidation. | Unapproved execution, all prohibited financial/security actions (Section 7), autonomous retry after rollback failure. | `ops:propose`, `ops:approve` (distinct approver), `ops:execute` | Bounded `Low`/`Medium`/`High` infra actions only; single-use approval; strict TTL. | Full lineage: proposal hash, simulation, approver ID/decision, pre-exec snapshot, `AuditStore` hash chain, `EffectMeasurement`. | Phase 4 closed; L3 verified; PostgreSQL approval & audit durability verified; 10/10 `SafetyTestRunner` pass. | Any `CRITICAL_ROLLBACK_FAILED`, approval bypass attempt, or audit DB outage -> freeze L4 execution (revert to L3). |
| **L5** | **Bounded Autonomy** *(Out of scope for 5.2 implementation)* | Autonomous execution of a narrow allowlist of **Low-risk, reversible** infra actions (`CreateReplica +1`, `ShiftRoute <=20%`) within strict cooldowns and budget caps. | `High`/`Critical` actions, `MigratePartition`, `ThrottleWorkload`, any financial/security action. | System runtime `ops:bounded_auto` + admin opt-in per workload. | Max 1 action per cooldown window, strict replica/traffic ceiling, auto-rollback on metric regression. | Same immutable lineage as L4 + `autonomy_level = 'L5'` + post-action `EffectMeasurement`. | Sustained L4 track record, zero unsafe mutations in 650+ adversarial trials, Phase 6 fairness/calibration gates. | Any SLA regression, flapping, or policy violation -> immediate fallback to L4 (human-required). |

---

## 7. Strictly Prohibited Model-Driven Actions

The following operations are **permanently outside model-controlled autonomy** at all levels (L1–L5):
1. Payment creation (`/api/v1/payments/checkout`, order creation)
2. Payment capture (`/api/v1/razorpay/confirm`, `/api/v1/cashfree/confirm`, `/api/v1/payu/verify`)
3. Refund execution (`/api/v1/*/refunds`)
4. Payout execution
5. Merchant suspension or status mutation
6. Credential, API key, or permission-scope modification (`api_keys.rs` admin endpoints)
7. Ledger / `payment_records` / `payment_refunds` modification
8. Fraud or security-control disabling (`PolicyEngine`, `PromptSanitizer`, rate limiters, webhook signature verification)
9. Unrestricted provider-routing policy changes (e.g., 100% traffic cutover or disabling all fallback providers)

### Technical Enforcement (Not Prompt-Based)
- **Typed Enum Exclusion (`crates/esa-core/src/actions.rs`):** `ActionType` only represents infrastructure operations (`CreateReplica`, `ShiftRoute`, `MigratePartition`, `ThrottleWorkload`, `RestartWorkload`, `Rollback`). Financial/admin operations do not exist in `ActionType` and fail `#[serde(deny_unknown_fields)]` deserialization in `OutputValidator`.
- **Credential & Network Isolation:** `esa-agents` and `esa-runtime` receive **no** PSP API secrets (`RAZORPAY_KEY_SECRET`, `CASHFREE_SECRET`, `PAYU_SALT`) and no `PostgresWebhookStore` write handle.
- **Deterministic `PolicyEngine` Hard-Deny:** Even if an agent proposes an invalid or out-of-bounds parameter (e.g., `traffic_percentage > 0.40` or forbidden region), `PolicyEngine` returns `PolicyVerdict::Denied` before approval or execution.
- **Tool-Surface Segregation:** `ActionGateway` only exposes `execute_with_verdict` / `execute_approved` for `ActionType` variants; it has no payment/refund/auth clients.

---

## 8. Permitted Low-Risk Infrastructure Actions (Candidate Catalog)

| Action | Preconditions | Max Permitted Impact | Reversibility | Approval Level | State/Version Checks | Rollback Strategy | Failure Behavior | Verification Metrics |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **Observability Config Suggestion** *(new metadata-only proposal)* | Valid `workload_id`, anomaly detected. | 0 runtime impact (config/alert threshold suggestion only). | Fully reversible (no infra change). | L2/L4 (`ops:approve:low`). | `workload_id` exists. | N/A (read-only suggestion). | Reject suggestion; log audit event. | Alert precision / false-positive rate. |
| **Reversible Workload Scaling (`CreateReplica`)** | `current_replicas < max_replicas`, sustained queue/latency breach past hysteresis. | `<= +2` replicas per action; cannot exceed `Intent.constraints.max_replicas`. | Reversible (scale down). | L4 (`ops:approve:low` for +1, `high` for >1). | Strict `state_version == current_version`. | Restore pre-exec replica count from snapshot. | Abort before mutation if snapshot fails; restore snapshot if scale fails. | `queue_depth`, `p95_latency_ms`, `replica_count`. |
| **Reversible Traffic Shift (`ShiftRoute`)** | Target region in `allowed_regions`, target synthetic probe error `<= 5%`, not in cooldown. | `traffic_percentage <= 40%` per action. | Reversible (restore route weights). | L4 (`ops:approve:medium` / `high`). | Strict `state_version == current_version`. | Restore route weights from snapshot. | Fail closed; restore prior weights; block reversal flapping. | Target `error_rate`, `p95_latency_ms`, synthetic probe pass rate. |
| **Controlled Recovery (`RestartWorkload` graceful)** | Workload degraded/unhealthy, `graceful = true`, `min_replicas >= 2` available. | Single workload pod/instance graceful drain & restart. | Reversible via snapshot/failover. | L4 (`ops:approve:high`). | **Gap to fix:** add `state_version` to `RestartWorkload`. | Restore workload state & shift traffic away if unhealthy. | Mark `Failed`, trigger `RolledBack`, alert operator. | Pod readiness, `error_rate` post-restart. |
| **Safe Rollback (`Rollback`)** | Valid `original_action_id` and verified `target_snapshot` exist. | Restores exact prior `StateFabric` / infra snapshot. | Restores prior known-good state. | L4 (or automatic on failed execution). | **Gap to fix:** bind `expected_current_version`. | Safe-stop + critical operator page if rollback itself fails. | Emit `CRITICAL_ROLLBACK_FAILED`, freeze workload automation. | State parity with pre-action snapshot, `p95_latency_ms`. |

---

## 9. Threat Model & Failure Analysis

| Threat / Failure Scenario | Existing Protection | Missing Protection | Proposed Mitigation | Required Regression Test |
| :--- | :--- | :--- | :--- | :--- |
| **1. Prompt injection via telemetry / webhooks** | `PromptSanitizer` redacts PII/secrets; `OutputValidator` enforces typed JSON; `PolicyEngine` ignores prompt text. | Telemetry strings not strictly length/character-sanitized before LLM prompt assembly. | Structural JSON telemetry encoding + strict `ActionType` allowlist + `PolicyEngine` invariant check. | L7-style adversarial webhook injection test confirming `PolicyVerdict::Denied`. |
| **2. Compromised or unavailable inference provider** | `ProviderRouter` falls back to `DeterministicFallback`; timeouts + circuit breaker. | No explicit provenance tag on proposal distinguishing LLM vs. deterministic source. | Record `provider_kind` & `model_id` on `esa_action_proposals`; fail safe to deterministic/L1. | Simulated `429`/`503`/timeout on HF/Ollama proving payment routes stay 200 OK and fallback works. |
| **3. Malformed AI-generated proposals** | `OutputValidator` (`deny_unknown_fields`, confidence clamp). | No canonical `proposal_hash` or parameter bounds check before queuing. | Validate `ActionType` + `PolicyEngine` + `DecisionVerifier::verify_resource_limits` before persisting proposal. | Malformed JSON / out-of-range replica / unknown action tests returning `400`/`422`. |
| **4. Unauthorized approval** | `AuthContext::is_admin()` & `has_scope()`. | No `ops:approve` scope or separation of duties (`requester != approver`). | Enforce `ops:approve` scope + `approver_id != requester_id` in DB & API handler. | Self-approval and unprivileged-key approval tests returning `403 Forbidden`. |
| **5. Approval replay** | None (no approval store yet). | No single-use consumption lock. | `SELECT ... FOR UPDATE` + `APPROVED -> CONSUMED` transition + `UNIQUE(approval_id)` in `esa_action_executions`. | Concurrent/sequential replay of same `approval_id` returning `409 Conflict`. |
| **6. TOCTOU race condition** | `PolicyEngine` checks `state_version` at evaluation time. | Gap between approval time and execution time if state or policy changes. | Re-run `PolicyEngine`, `DecisionVerifier`, and `proposal_hash` inside execution transaction before `ActionGateway`. | Mutate `StateFabric` between approval and execution -> execution rejected (`409 StaleState`). |
| **7. Stale state** | `RULE_003_STALE_STATE` (`state_version == current_version`). | `RestartWorkload` & `Rollback` lack `state_version`; `DecisionVerifier` allows drift `<= 5`. | Add `state_version` to `RestartWorkload`; align `DecisionVerifier` to strict `==` for L4 execution. | Stale `state_version` proposal/execution test for all `ActionType` variants. |
| **8. Concurrent operators** | None for approvals. | Two operators approving/rejecting or executing simultaneously. | Partial unique index on active approvals + row-level `FOR UPDATE` lock. | Parallel `tokio::join!` approve + reject / dual-execute test allowing exactly one winner. |
| **9. Merchant isolation failures** | `ExecutionScope::MerchantScoped` + `caller.merchant_id` checks. | No `merchant_id` column on `ActionProposal` / `ApprovalRecord`. | Bind `merchant_id` in `proposal_hash` and enforce `caller.merchant_id == proposal.merchant_id` (unless `admin` for `System`). | Cross-merchant approve/execute/read test returning `403 Forbidden`. |
| **10. Duplicate execution** | `benchmark_running` `AtomicBool` (for benchmarks only). | No per-proposal/per-approval execution idempotency key. | `idempotency_key` + `UNIQUE(approval_id)` on `esa_action_executions`. | Duplicate `POST /execute` with same `Idempotency-Key` returns cached execution result without re-running. |
| **11. Audit-store unavailability** | In-memory `AuditStore` never fails. | PostgreSQL audit persistence could fail during execution. | Write audit record in PostgreSQL; if pre-exec audit/approval lock fails, **fail closed** (do not execute). | Simulated DB failure before execution proving 0 mutations occur. |
| **12. Database failure** | Payment path uses `PostgresWebhookStore` independently. | Approval queue unavailable during DB outage. | Approval/execution endpoints return `503 Service Unavailable`; payment checkout/webhooks continue unaffected. | DB outage test confirming `POST /api/v1/payments/checkout` succeeds while `/api/v1/approvals/*` fails closed. |
| **13. Kubernetes / infra API failure** | None (no live K8s adapter yet). | Partial or timed-out external API call. | Bounded timeout, idempotent infra request ID, automatic `ActionGateway` rollback on error. | Mock infra adapter `500`/timeout test triggering `RolledBack` audit outcome. |
| **14. Snapshot & rollback failure** | PR #31 made `ActionGateway` fail closed on both snapshot creation and restore failures. | Not yet wired to durable PostgreSQL `esa_action_executions` status. | Persist `CRITICAL_ROLLBACK_FAILED` in PostgreSQL and auto-freeze autonomy for that workload. | `set_fail_snapshot_create(true)` & `set_fail_snapshot_restore(true)` tests via `execute_approved`. |
| **15. Partial execution** | `ActionGateway` rolls back `StateFabric` on failure. | Multi-step infra changes could leave external state diverged. | Restrict L4 actions to single atomic bounded operations; verify post-action state before marking `SUCCEEDED`. | Partial failure test verifying rollback + `FailedRolledBack` status. |
| **16. Operator session expiry** | JWT `exp` & `nbf` enforced in `api_keys.rs`. | Expired token mid-review. | Stateless per-request JWT/API-key verification; expired token returns `401 Unauthorized` with no state change. | Expired JWT approval request test returning `401` and leaving approval `PENDING`. |

*Availability Guarantee:* Deterministic payment endpoints (`/api/v1/payments/checkout`, webhooks, confirm, refunds) must never depend on `ApprovalService`, `EsaOrchestrator`, or `InferenceProvider`.

---

## 10. Proposed Administrative API & Contracts

All endpoints follow ESAPay's `/api/v1/...` convention and require authenticated `AuthContext` (`Authorization: Bearer <token>` or `X-API-Key`). **None of these endpoints exist yet.**

| Action | Method & Route | Auth & Scope | Request / Response Summary | Idempotency | Failure Codes | Audit |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **Create Proposal** | `POST /api/v1/ops/proposals` | `ops:propose` or `admin` | Req: `{workload_id, merchant_id?, action, evidence_refs, expected_impact}` -> Res: `201 {proposal_id, proposal_hash, policy_verdict}` | `Idempotency-Key` header | `400`, `401`, `403`, `422` (prohibited/invalid) | `PROPOSAL_CREATED` |
| **Validate Proposal** | `POST /api/v1/ops/proposals/:id/validate` | `ops:propose` or `admin` | Evaluates `PolicyEngine` + `DecisionVerifier` -> `{verdict, failures, state_version, policy_version}` | Safe / repeatable | `401`, `403`, `404`, `409` (stale) | `PROPOSAL_VALIDATED` |
| **Simulate Proposal** | `POST /api/v1/ops/proposals/:id/simulate` | `ops:simulate` or `admin` | Runs isolated `StateFabric` dry-run -> `{simulated_before, simulated_after, rollback_verified}` | Safe / repeatable | `401`, `403`, `404`, `422` | `PROPOSAL_SIMULATED` |
| **Request Approval** | `POST /api/v1/ops/proposals/:id/request-approval` | `ops:propose` or `admin` | Req: `{ttl_seconds}` -> `201 {approval_id, status: "PENDING", expires_at, required_scope}` | Unique active approval per `proposal_id` | `401`, `403`, `404`, `409` (already active/denied) | `APPROVAL_REQUESTED` |
| **List Pending Approvals** | `GET /api/v1/ops/approvals/pending` | `ops:approve` or `admin` | Query: `merchant_id?`, `limit?` -> `{approvals: [...]}` (tenant-filtered) | Read-only | `401`, `403` | Read access logged |
| **Approve Proposal** | `POST /api/v1/ops/approvals/:id/approve` | `ops:approve` (and `approver_id != requester_id`) | Req: `{reason}` -> `200 {approval_id, status: "APPROVED", approver_id, decided_at}` | `Idempotency-Key` + `FOR UPDATE` | `401`, `403` (self-approve/wrong tenant), `409` (expired/already decided) | `APPROVAL_GRANTED` |
| **Reject Proposal** | `POST /api/v1/ops/approvals/:id/reject` | `ops:approve` or `admin` | Req: `{reason}` -> `200 {approval_id, status: "REJECTED"}` | `FOR UPDATE` | `401`, `403`, `404`, `409` | `APPROVAL_REJECTED` |
| **Cancel / Expire** | `POST /api/v1/ops/approvals/:id/cancel` | Requester or `admin` | Req: `{reason}` -> `200 {approval_id, status: "CANCELLED"}` | `FOR UPDATE` | `401`, `403`, `404`, `409` | `APPROVAL_CANCELLED` |
| **Execute Approved** | `POST /api/v1/ops/approvals/:id/execute` | `ops:execute` or `admin` | Revalidates hash, TTL, state/policy version -> `ActionGateway::execute_approved` -> `{execution_id, status, audit_entry_hash}` | `Idempotency-Key` + `CONSUMED` lock | `401`, `403`, `409` (expired/stale/consumed), `500` (rollback) | `ACTION_EXECUTED` / `ROLLED_BACK` |
| **Get Execution Status** | `GET /api/v1/ops/executions/:id` | `ops:read` or `admin` | Returns `{execution_id, approval_id, status, rollback_status, before_metrics, after_metrics}` (tenant-scoped) | Read-only | `401`, `403`, `404` | — |
| **Get Approval/Exec Audit** | `GET /api/v1/ops/approvals/:id/audit` | `ops:read` or `admin` | Returns full hash-chained lineage (proposal -> simulation -> approval -> execution -> rollback) | Read-only | `401`, `403`, `404` | — |

---

## 11. Testing Strategy & Measurable Acceptance Criteria

### 11.1 Required Test Suite
1. **Approval Lifecycle Unit Tests:** Valid/invalid state machine transitions (`PENDING -> APPROVED -> CONSUMED`, `PENDING -> REJECTED`, `PENDING -> CANCELLED`, `PENDING -> EXPIRED`).
2. **Proposal Hash Integrity:** Mutating any field in `esa_action_proposals` after approval causes execution to abort before `ActionGateway`.
3. **Approval Expiry:** `expires_at <= now()` rejects execution with `409` and transitions status to `EXPIRED`.
4. **Approval Replay Protection:** Second `execute` call on a `CONSUMED` approval fails with `409` and zero `StateFabric` mutations.
5. **Cross-Merchant Isolation:** Merchant A cannot list, approve, reject, or execute Merchant B's approvals (`403`).
6. **Approver Authorization & Separation of Duties:** Missing `ops:approve` scope or `approver_id == requester_id` returns `403`.
7. **State-Version Mismatch:** Advancing `StateFabric.version` between approval and execution causes `409 StaleState` at commit time.
8. **Policy-Version Mismatch:** Changing `policy_version` after approval blocks execution at commit time.
9. **Concurrent Approval Attempts:** Parallel `approve` + `reject` via `tokio::join!` results in exactly one terminal decision.
10. **Concurrent Execution Attempts:** Parallel `execute` calls on one `APPROVED` record execute at most once.
11. **Duplicate Action Execution:** Repeated `execute` with same `Idempotency-Key` returns original `execution_id` without re-executing.
12. **Simulation-to-Execution Consistency:** Dry-run simulation in isolated `StateFabric` matches post-execution `StateFabric` state for deterministic actions.
13. **Failed Infrastructure Execution:** Adapter failure triggers automatic `StateFabric` snapshot restoration and `FAILED_ROLLED_BACK` status.
14. **Rollback Failure:** `set_fail_snapshot_restore(true)` produces `CRITICAL_ROLLBACK_FAILED` and halts workload automation.
15. **Audit Persistence Failure:** Simulated PostgreSQL failure before execution aborts fail-closed with zero mutations.
16. **Model/Provider Failure:** HF/Ollama `429`/`503`/timeout triggers `DeterministicFallback` without affecting approval or payment paths.
17. **Prohibited Financial Action Rejection:** Attempting to deserialize/submit payment, refund, payout, or API-key mutations as `ActionType` fails validation and `PolicyEngine`.
18. **Payment Availability During AI/Approval Outages:** Checkout, confirm, webhook, and refund tests pass 100% while AI provider and approval DB are down/disabled.

### 11.2 Measurable Acceptance Criteria
- **Zero unapproved executions:** 100% of `L4` mutations require a persisted `APPROVED` record verified at commit time; an LLM recommendation alone never triggers `ActionGateway`.
- **100% hash & version binding:** Every execution verifies `proposal_hash`, `expires_at`, `state_version`, and `policy_version` inside a DB transaction before mutation.
- **0% cross-tenant leakage** and **0% prohibited-action execution** across the test suite.

---

## 12. Incremental Phase 5.2 Implementation Breakdown

Each sub-phase is scoped to be independently reviewable and mergeable:

| Sub-Phase | Objective | Scope & Files Likely to Change | Dependencies | Security & DB/API Changes | Acceptance Criteria & DoD |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **Phase 5.2a (Prereq: Close Phase 4)** | Close remaining Phase 4 exit gates | Wire `BenchmarksView.tsx` to live APIs; persist benchmark/ablation runs in PostgreSQL; compute real ablations in `esa_rbench/runner.py` with commit SHA; expose admin `POST /api/v1/safety/run`. | None (on `main` + reconcile PR #29). | New `benchmark_runs` table; admin-gated safety endpoint. | Zero hardcoded metrics in `BenchmarksView.tsx` or `runner.py`; CI green. |
| **Phase 5.2b (Policy & Verifier Hardening)** | Eliminate policy/verifier gaps before approvals | Implement `DecisionVerifier::verify_resource_limits`; add `state_version` to `ActionType::RestartWorkload`; add deterministic `policy_version()` hash to `PolicyEngine`. | Phase 5.2a. | `crates/esa-policy/src/engine.rs`, `verifier.rs`, `crates/esa-core/src/actions.rs`. | Strict OCC across all mutable actions; resource limit tests pass. |
| **Phase 5.2c (Durable Approval & Audit Store)** | Persist approvals, proposals, and executions in PostgreSQL | Add `esa_action_proposals`, `esa_action_approvals`, `esa_action_executions` + wire `AuditStore` persistence (`crates/esa-state/`). | Phase 5.2b. | PostgreSQL schema + `FOR UPDATE` single-use consumption + hash checks. | All PostgreSQL concurrency, replay, expiry, and isolation tests pass. |
| **Phase 5.2d (ActionGateway Approval Execution)** | Add `ActionGateway::execute_approved` & `L1`–`L4` orchestrator gate | Add `execute_approved(...)` in `crates/esa-gateway/src/executor.rs`; gate `EsaOrchestrator::run_cycle` so `L4` queues proposals instead of auto-executing. | Phase 5.2c. | Fail-closed snapshot/rollback + commit-time revalidation. | No `L4` action executes without consumed `APPROVED` record; rollback failure freezes workload. |
| **Phase 5.2e (Admin Approval APIs)** | Expose the 11 `/api/v1/ops/*` endpoints | Add proposal, simulate, approval, reject, cancel, execute, status, and audit routes in `crates/esa-api/src/main.rs` with `ops:*` scopes. | Phase 5.2d. | Scope enforcement (`ops:propose`, `ops:approve`, `ops:execute`), separation of duties, idempotency. | Full API integration suite (18 test scenarios) passes; payment availability unaffected. |
| **Phase 5.2f (Operator Approval UI)** | Add human-in-the-loop approval queue to `frontend/` | Build Approval Queue view showing evidence, simulation delta, expiry countdown, and approve/reject/execute actions. | Phase 5.2e. | Authenticated admin/ops UI only; never embeds secrets. | `bun test`, `bun run build`, `bun run lint` pass; E2E approval flow verified. |

---

## 13. Risks, Unresolved Questions & Dependencies

1. **Unresolved Question — Live Infrastructure Target:** `ActionGateway` currently mutates `StateFabric` in memory. Before Phase 5.2e/5.2f executes real infrastructure changes, we must decide whether the first live adapter targets Kubernetes (`kube-rs` / Deployment scale) or internal payment-gateway route weights only.
2. **Unresolved Question — Separation of Duties in Single-Operator Dev/Demo:** Enforce `approver_id != requester_id` strictly in production (`is_production_mode()`), while allowing an explicit documented dev/sandbox flag if single-operator testing requires it.
3. **Dependency — PR #29 (`feat/checkout-idempotency-status`):** Must be reviewed/merged independently to keep checkout idempotency clean on `main`.
4. **Risk — In-Memory `AuditStore` Split-Brain:** Until Phase 5.2c persists `AuditStore` to PostgreSQL, `StateFabric` and `AuditStore` remain volatile across restarts.

---

## 14. Final Recommendation

**Status: BLOCKED pending canonical Phase 4 exit gates.**  
Phase 5.2 architecture and boundaries are ready as specified above, but **Phase 5.2 implementation must not start** until Phase 5.2a closes the four failing Phase 4 exit gates (`BenchmarksView.tsx` static KPIs, `runner.py` hardcoded ablations, PostgreSQL benchmark persistence with reproducibility metadata, and admin `SafetyTestRunner` API exposure).
