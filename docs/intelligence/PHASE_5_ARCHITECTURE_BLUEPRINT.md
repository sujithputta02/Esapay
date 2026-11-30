# ESAPay — Phase 5 Architecture and Implementation Blueprint: Human-Approved Operations and Bounded Autonomy

**Document Type:** Architecture & Implementation Blueprint (Design Only — No Runtime Code Implemented)  
**Repository:** `https://github.com/sujithputta02/Esapay`  
**Audited Branch & Commit:** `main` @ `16785cd4f2a9be3b92aad482b9da206eaebbd6f4` (merge of [PR #33](https://github.com/sujithputta02/Esapay/pull/33))  
**Canonical Stage:** Phase 5 — Human-Approved Operations and Bounded Autonomy  

---

## 1. Executive Summary

ESAPay has completed Phases 0–4: repository audit, Hugging Face ZeroGPU / Ollama / deterministic fallback inference (`crates/esa-agents`), privacy-safe payment intelligence and 4-tier PostgreSQL memory (`PostgresPaymentMemoryStore`), deterministic safety enforcement (`PolicyEngine`, `ActionGateway`, `SafetyTestRunner`), and a reproducible, PostgreSQL-backed Digital Twin evaluation suite (`PostgresBenchmarkStore`, `BenchmarksView`, `arc_reasoner/esa_rbench`).

**Phase 5** transitions ESAPay from a system that **observes, reasons, simulates, and proposes** into one capable of **governed operational execution** under explicit human authorization, deterministic policy invariants, durable auditability, and bounded autonomy. Payment infrastructure serves as the initial grounded environment, while the cognitive, memory, world-model, planning, governance, execution, and evaluation layers remain cleanly separated so ESAPay can evolve toward broader general operational intelligence without ever collapsing into an unrestricted AI agent.

**Key Architectural Decisions:**
1. **Strict Separation of Concerns:** Cognitive reasoning (`esa-agents`) never holds execution or payment credentials. `PolicyEngine`, `DecisionVerifier`, and `ActionGateway` remain the sole deterministic enforcement boundary.
2. **PostgreSQL as Single Source of Truth:** Approvals, risk assessments, execution records, compensations, and hash-chained audit events are persisted in PostgreSQL (`PgPool`), eliminating the current in-memory-only `AuditStore` and `StateFabric` volatility.
3. **Fail-Closed Execution & Split-Brain Recovery:** An external action and a database commit are not atomic; therefore, Phase 5 uses an explicit `EXECUTION_PENDING -> EXECUTING -> EXECUTED / PARTIALLY_EXECUTED -> VERIFICATION_PENDING -> VERIFIED / ROLLBACK_PENDING -> ROLLED_BACK` state machine with pre-execution intent logging and idempotency keys.
4. **No Autonomous Financial Execution:** Payment creation, capture, refund, payout, merchant suspension, credential/scope changes, and ledger edits remain permanently outside model-controlled autonomy.

---

## 2. Current Architecture Assessment

Audited directly against `main` (`16785cd`):

- **Cognitive & Agent Layer (`crates/esa-agents`, `arc_reasoner/`):**
  - `MonitorAgent`, `DiagnosisAgent`, `PlanningAgent`, `SafetyAgent` operate over sanitized `StateFabric` telemetry.
  - `InferenceProvider` (`ProviderKind::Ollama`, `HfZerogpu`, `DeterministicFallback`) enforces `ExecutionScope` (`System` vs `MerchantScoped`), `PromptSanitizer`, `OutputValidator` (`#[serde(deny_unknown_fields)]`), and `AICostTracker`.
  - `PaymentIntelligenceAgent` + `PostgresPaymentMemoryStore` (`esa_memory_records`, `esa_experience_evaluations`, `esa_trusted_resolutions`, `esa_resolution_audit_log`) provide read-only payment triage and controlled memory promotion.
- **Governance & Execution Layer (`crates/esa-policy`, `crates/esa-gateway`, `crates/esa-runtime`):**
  - `PolicyEngine` enforces `RULE_001` (max replicas), `RULE_002` (`High`/`Critical` -> `RequiresApproval`), `RULE_003_STALE_STATE` (strict `state_version == current_version` except `RestartWorkload`/`Rollback`), `RULE_004` (`confidence < 0.75` -> `RequiresApproval`), and `ConstraintValidator`.
  - `DecisionVerifier` checks `state_version` (currently allows drift `<= 5`), workload existence, and `verify_resource_limits` (**currently a stub returning `Ok(())`**).
  - `ActionGateway::execute_with_verdict` creates a pre-execution `StateFabric` snapshot (fail-closed), mutates in-memory `StateFabric` workloads, and rolls back on failure (fail-closed, recording `RollbackStatus`). When `PolicyVerdict::RequiresApproval`, it returns `RequiresApproval` without mutating, **but no approval-consumption/resumption path exists yet**.
  - `EsaOrchestrator::run_cycle()` directly calls `action_gateway.execute_with_verdict` without a persistent approval queue or L1–L5 autonomy gate.
- **Persistence & Audit (`crates/esa-core`, `crates/esa-state`, `crates/esa-api`):**
  - `AuditStore` (`crates/esa-core/src/audit.rs`) maintains a SHA-256 hash chain (`previous_hash`, `entry_hash`) **only in-memory (`RwLock<Vec<AuditRecord>>`)**, lost on restart.
  - `StateStore` (`crates/esa-state/src/store.rs`) defines `workload_entities`, `payment_events`, `action_executions`, `audit_events`, **but is not wired into `esa-api`**.
  - `PostgresBenchmarkStore` (`crates/esa-api/src/benchmark_store.rs`) durably persists benchmark, ablation, and `SafetyTestRunner` runs with hidden-seed redaction.
  - `CallerIdentity` (`crates/esa-api/src/api_keys.rs`) provides `user_id`, `merchant_id`, `role`, `auth_type` (`"supabase_jwt"` / `"api_key"`), `environment`, and `scopes`.
- **Evaluation (`arc_reasoner/esa_rbench`, `benchmark_harness.rs`, `SafetyTestRunner`):**
  - `SafetyTestRunner` verifies 10 mandatory safety scenarios against real `PolicyEngine` + `ActionGateway` and is exposed via admin-only `POST /api/v1/safety/run`.
  - `BenchmarksView.tsx` consumes live PostgreSQL-backed APIs and disables export when `persisted: false`.

---

## 3. Existing Capabilities vs. Missing Capabilities

| Layer | Existing Reusable Capabilities | Missing Capabilities for Phase 5 |
| :--- | :--- | :--- |
| **1. Cognitive Intelligence** | `MonitorAgent`, `DiagnosisAgent`, `PlanningAgent`, `SafetyAgent`, `InferenceProvider`, `PromptSanitizer`, `OutputValidator`. | Evidence-citation enforcement on operational proposals; model-provenance binding (`provider`, `model_revision`). |
| **2. Memory & Learning** | `PostgresPaymentMemoryStore` (4-tier memory, `OutcomeEvaluationRecord`, `TrustedResolutionRecord`), `MemoryRetriever`. | Operational outcome feedback loop linking executed infra actions (`EffectMeasurement`) to episodic/semantic memory without modifying policies. |
| **3. World Models** | `StateFabric` (versioned workloads, snapshots), `PaymentEnvironment` (L1–L8 Digital Twin). | Durable `StateFabric` checkpointing; mapping external infra state (e.g., K8s deployment state) into `StateFabric` with drift detection. |
| **4. Planning & Decision** | `ActionProposal`, `ActionType` (6 infra variants), `IntentManager`, `Constraints`. | Immutable canonical `proposal_hash` (SHA-256 JCS); `state_version` on `RestartWorkload` and `Rollback`; deterministic `RiskClassificationEngine`. |
| **5. Governance & Auth** | `PolicyEngine`, `DecisionVerifier`, `CallerIdentity` (`is_admin()`, `has_scope()`), `SafetyTestRunner`. | `HumanApprovalEngine` (PostgreSQL), `ops:propose`/`ops:approve`/`ops:execute` scopes, separation of duties (`approver != requester`), `policy_version` hash, real `verify_resource_limits`. |
| **6. Tool & Action Execution** | `ActionGateway` (fail-closed snapshot + rollback), `RollbackStatus`. | `ActionGateway::execute_approved`, execution-time revalidation of approval + OCC + policy, external infra adapter with timeouts & idempotency keys, durable `AuditStore`. |
| **7. Evaluation & Feedback** | `EffectMeasurement`, `PostgresBenchmarkStore`, `BenchmarksView`, `ESA-RBench`. | Phase 5 operational metrics (approval compliance, invalid-approval rejection, duplicate prevention, recovery time, intervention frequency). |

---

## 4. Proposed System Architecture

### 4.1 High-Level Architecture & Trust Boundaries

```mermaid
flowchart TB
    subgraph CogZone["Cognitive & World-Model Zone (No Execution/Payment Credentials)"]
        OBS["MonitorAgent + Telemetry"] --> WM["StateFabric World Model (Read-Only View)"]
        WM --> DIAG["DiagnosisAgent + MemoryRetriever"]
        DIAG --> PLAN["PlanningAgent (Typed ActionProposal + Evidence Refs)"]
    end

    subgraph GovZone["Deterministic Governance & Approval Zone"]
        PLAN --> RISK["RiskClassificationEngine (Deterministic)"]
        RISK --> POL["PolicyEngine (policy_version + Rules + Prohibited Deny)"]
        POL --> VER["DecisionVerifier (OCC + Resource Limits)"]
        VER --> SIM["Digital Twin Dry-Run (Isolated Snapshot)"]
        SIM --> APP["HumanApprovalEngine (PostgreSQL)"]
        OP["Human Operator (CallerIdentity: ops:approve)"] -->|Approve / Reject / Cancel| APP
    end

    subgraph ExecZone["Execution, Verification & Durable Audit Zone"]
        APP -->|Single-Use Approval + Revalidation| GW["ActionGateway::execute_approved"]
        GW -->|Pre-Exec Intent + Snapshot| AUD[("PostgreSQL: Durable AuditStore + Execution Log")]
        GW -->|Scoped Infra Adapter| INFRA["External Infrastructure (K8s / Route Weights)"]
        INFRA -->|Outcome| OVER["ExecutionVerificationEngine"]
        OVER -->|Failure / Partial| COMP["Rollback & Compensation Engine"]
        COMP --> AUD
        OVER -->|EffectMeasurement| FB["Controlled Cognitive Feedback (Episodic Memory)"]
    end
```

### 4.2 Component Dependency Diagram

```mermaid
flowchart LR
    API["esa-api (Axum + CallerIdentity)"] --> APP["HumanApprovalEngine (PostgreSQL)"]
    API --> GW["esa-gateway (ActionGateway)"]
    RT["esa-runtime (EsaOrchestrator)"] --> AG["esa-agents (Advisory Only)"]
    RT --> APP
    GW --> POL["esa-policy (PolicyEngine + RiskClassifier + DecisionVerifier)"]
    GW --> ST["esa-state (StateFabric + Durable Audit/Exec Store)"]
    POL --> CORE["esa-core (ActionProposal, Intent, AuditRecord)"]
    APP --> ST
    AG --> MEM["PostgresPaymentMemoryStore"]
```

---

## 5. Component Responsibility Matrix

| Component | Authoritative Responsibility | Explicit Boundary / Prohibition |
| :--- | :--- | :--- |
| **Cognitive Agents (`esa-agents`)** | Observe sanitized metrics, retrieve memory, diagnose anomalies, propose typed `ActionProposal`s. | Zero DB write access to approvals/audit; zero PSP/infra credentials; cannot execute actions. |
| **Risk Classification Engine** | Deterministic classification into 5 tiers using action type, blast radius, `Intent` constraints, and confidence. | Never relies solely on LLM confidence scores; cannot downgrade prohibited actions. |
| **PolicyEngine & DecisionVerifier** | Authoritative rule evaluation, `policy_version` check, OCC `state_version`, and resource/budget limits. | Never delegates authorization to an LLM. |
| **HumanApprovalEngine** | Persist immutable `proposal_hash`, manage TTL/expiry/cancellation/revocation, enforce separation of duties, atomically consume single-use approvals. | Cannot execute infrastructure mutations; cannot approve its own proposals. |
| **ActionGateway** | Sole execution boundary. Revalidates approval, `proposal_hash`, `state_version`, `policy_version`; writes pre-exec audit/snapshot; dispatches bounded adapter; triggers rollback. | Rejects any `RequiresApproval` action without an active, unconsumed `APPROVED` record. |
| **ExecutionVerificationEngine** | Evaluates post-action metrics vs `ExpectedEffect` over stabilization window; detects partial/failed/uncertain outcomes. | Cannot mark an action `VERIFIED` merely because the gateway HTTP/RPC call returned 200. |
| **Durable AuditStore** | Append-only PostgreSQL hash-chained event log (`previous_hash`, `entry_hash`) covering proposals, approvals, denials, executions, and rollbacks. | Cannot be truncated or mutated; execution fails closed if pre-execution audit write fails. |
| **Human Operator** | Reviews evidence, risk tier, and simulation delta; approves, rejects, cancels, or revokes via authenticated `CallerIdentity`. | Cannot approve own requests where separation of duties applies; cannot bypass `PolicyEngine` denials. |

---

## 6. Human Approval Design

1. **Request Creation:** When `PolicyEngine` or `RiskClassificationEngine` requires human sign-off, `HumanApprovalEngine` computes a canonical SHA-256 `proposal_hash` over `{merchant_id, workload_id, action_type, action_params, proposed_state_version, policy_version}`, persists the proposal + approval request in PostgreSQL with a unique `approval_id`, `requester_agent_id`, human-readable explanation, `evidence_refs`, `risk_tier`, and `expires_at` TTL.
2. **Identity & Authorization (Grounded in Existing `CallerIdentity`):**
   - Uses `api_keys::authenticate_caller(&headers)` (`supabase_jwt` or `api_key`).
   - Introduces scoped permissions checked via `caller.has_scope(...)`: `ops:propose`, `ops:simulate`, `ops:approve`, `ops:execute`, `ops:read` (in addition to `caller.is_admin()`).
   - **Separation of Duties:** `approver_user_id != requester_user_id` enforced at API and DB constraint levels for operational changes.
   - **Tenant Isolation:** `merchant_id` on proposal/approval must match `caller.merchant_id` unless `System`-scoped and `caller.is_admin()`.
3. **Immutability & Invalidation:** Any modification to `action_params`, `workload_id`, or `policy_version` changes `proposal_hash` or fails hash verification, automatically invalidating prior approvals and requiring a new proposal + approval cycle.
4. **Lifecycle Actions:** Supports `Approve`, `Reject`, `Cancel` (by requester/admin prior to execution), `Expire` (enforced by query/execution check `expires_at > NOW()`), and `Revoke` (marks `CANCELLED` / `REVOKED` before `EXECUTING` begins; once external dispatch starts, revocation triggers rollback/compensation if supported).

---

## 7. Risk Classification Design

Deterministic `RiskClassificationEngine` classifies every `ActionProposal` into one of five tiers (LLM confidence may *escalate* risk when `< 0.75`, never *downgrade* it):

| Tier | Category | Examples | Automation Policy |
| :--- | :--- | :--- | :--- |
| **Tier 0** | **Low-Risk Informational** | Read-only telemetry queries, payment triage summaries, observability threshold suggestions | Allowed at L1–L2 without execution impact. |
| **Tier 1** | **Reversible Simulated** | Digital Twin dry-runs in isolated `StateFabric` (`DRY_RUN=true`) | Allowed at L3 (`ops:simulate`); zero production mutation. |
| **Tier 2** | **Operational Changes Requiring Approval** | `CreateReplica` (+1..+2 within `max_replicas`), `ShiftRoute` (`<= 40%` to probe-healthy target), graceful `RestartWorkload` | Requires `HumanApprovalEngine` sign-off (`ops:approve`) at L4; candidate for narrow L5 allowlist only after proven L4 track record. |
| **Tier 3** | **High-Impact / Security-Sensitive** | `MigratePartition`, `ThrottleWorkload`, multi-step recovery, `RiskLevel::High`/`Critical` | Always requires explicit human approval (`ops:approve` + admin/senior scope) and pre-execution simulation. |
| **Tier 4** | **Prohibited / Strict Financial & Auth** | Payment creation, capture, refund, payout, merchant suspension, API key/scope changes, ledger edits, disabling `PolicyEngine`/rate limits | **Permanently prohibited** for model-driven autonomy; excluded from `ActionType` enum and hard-denied by `PolicyEngine`. |

---

## 8. Action Lifecycle State Machine

### 8.1 States, Transition Owners & Invariants
- **Valid Transitions:**
  - `PROPOSED` *(PlanningAgent)* -> `RISK_ASSESSED` *(RiskClassifier)* -> `POLICY_APPROVED` *(PolicyEngine + DecisionVerifier)* or `REJECTED` *(PolicyEngine deny)*.
  - `POLICY_APPROVED` -> `AWAITING_HUMAN_APPROVAL` *(if Tier 2/3)* or `EXECUTION_PENDING` *(only if explicitly permitted L5 Tier 2 low-risk)*.
  - `AWAITING_HUMAN_APPROVAL` -> `APPROVED` *(Human `ops:approve`)* | `REJECTED` *(Human)* | `EXPIRED` *(TTL elapsed)* | `CANCELLED` *(Requester/Admin)*.
  - `APPROVED` -> `EXECUTION_PENDING` *(atomic DB `FOR UPDATE` single-use claim + hash/OCC/policy revalidation)* | `EXPIRED` | `CANCELLED`.
  - `EXECUTION_PENDING` -> `EXECUTING` *(ActionGateway after pre-exec durable audit + snapshot)* | `FAILED` *(pre-exec check/snapshot failed)*.
  - `EXECUTING` -> `EXECUTED` | `PARTIALLY_EXECUTED` | `FAILED`.
  - `EXECUTED` -> `VERIFICATION_PENDING` -> `VERIFIED` | `ROLLBACK_PENDING`.
  - `PARTIALLY_EXECUTED` / `FAILED` / `VERIFICATION_PENDING` (failed check) -> `ROLLBACK_PENDING` -> `ROLLED_BACK` | `FAILED` *(critical rollback failure, freezes workload)*.
- **Invariants:** Terminal states (`REJECTED`, `EXPIRED`, `CANCELLED`, `VERIFIED`, `ROLLED_BACK`) cannot transition. `APPROVED` can transition to `EXECUTION_PENDING` **at most once**.

```mermaid
stateDiagram-v2
    [*] --> PROPOSED
    PROPOSED --> RISK_ASSESSED
    RISK_ASSESSED --> POLICY_APPROVED
    RISK_ASSESSED --> REJECTED : Policy/Verifier Deny
    POLICY_APPROVED --> AWAITING_HUMAN_APPROVAL : Approval Required
    POLICY_APPROVED --> EXECUTION_PENDING : Eligible Bounded Auto (L5 only)
    AWAITING_HUMAN_APPROVAL --> APPROVED : Human Approves
    AWAITING_HUMAN_APPROVAL --> REJECTED : Human Rejects
    AWAITING_HUMAN_APPROVAL --> EXPIRED : TTL Elapsed
    AWAITING_HUMAN_APPROVAL --> CANCELLED : Cancelled/Revoked
    APPROVED --> EXECUTION_PENDING : Atomic Claim + Revalidation
    APPROVED --> EXPIRED : Expired Before Exec
    APPROVED --> CANCELLED : Revoked Before Exec
    EXECUTION_PENDING --> EXECUTING : Pre-Exec Audit + Snapshot OK
    EXECUTION_PENDING --> FAILED : Revalidation/Snapshot Failed
    EXECUTING --> EXECUTED
    EXECUTING --> PARTIALLY_EXECUTED
    EXECUTING --> FAILED
    EXECUTED --> VERIFICATION_PENDING
    VERIFICATION_PENDING --> VERIFIED : Effect Verified
    VERIFICATION_PENDING --> ROLLBACK_PENDING : Effect Regression
    PARTIALLY_EXECUTED --> ROLLBACK_PENDING
    FAILED --> ROLLBACK_PENDING : Rollback Eligible
    ROLLBACK_PENDING --> ROLLED_BACK
    ROLLBACK_PENDING --> FAILED : Critical Rollback Failure
    VERIFIED --> [*]
    ROLLED_BACK --> [*]
    REJECTED --> [*]
    EXPIRED --> [*]
    CANCELLED --> [*]
```

---

## 9. Governance and Authorization Architecture

Execution-time enforcement inside `ActionGateway::execute_approved(execution_request)` follows a strict fail-closed sequence:
1. **Caller & Scope Check:** Verify `CallerIdentity` (`ops:execute` or `is_admin()`), tenant match (`merchant_id`).
2. **Atomic Approval Claim (PostgreSQL `BEGIN` ... `FOR UPDATE`):**
   - Lock `esa_approval_requests` row; verify `status == 'APPROVED'`, `expires_at > NOW()`, and `consumed_at IS NULL`.
   - Recompute `sha256(canonical_json(proposal))` and assert equality with `approval.proposal_hash`.
   - Atomically mark `status = 'EXECUTION_PENDING'`, `consumed_at = NOW()`.
3. **Commit-Time Revalidation:**
   - Re-run `PolicyEngine::evaluate()` against current `StateFabric` and current `policy_version`.
   - Re-run `DecisionVerifier::verify()` with strict `state_version == current_version` and real `verify_resource_limits()`.
   - If any check fails (stale state, policy changed, resource limit exceeded), transition execution to `FAILED`, write durable audit event, and abort without mutating external state.
4. **Pre-Execution Snapshot & Durable Intent:**
   - Create `StateFabric` snapshot (fail-closed if snapshot fails).
   - Write pre-execution `EXECUTING` record + `AuditStore` hash-chain entry in PostgreSQL before calling any external infrastructure provider.

---

## 10. Durable Audit Design

To resolve the current limitation where `AuditStore` (`crates/esa-core/src/audit.rs`) is in-memory only:
1. **Append-Only PostgreSQL Table (`esa_durable_audit_events`):**
   - Stores `sequence_num` (`BIGSERIAL` / monotonic per-chain), `audit_id` (`UUID`), `previous_hash` (`CHAR(64)`), `entry_hash` (`CHAR(64)`), `correlation_id`, `actor_id`, `agent_id`, `proposal_id`, `approval_id`, `execution_id`, `event_type`, `policy_verdict`, `outcome`, `payload_json`, `created_at`.
   - Serialized chain append via PostgreSQL advisory lock (`pg_advisory_xact_lock`) within the transaction so concurrent executions produce a strictly ordered, tamper-evident hash chain.
2. **Failure Windows Between DB Transaction and External Action (Non-Atomic Split-Brain):**
   - A DB transaction and an external K8s/cloud API call cannot be made 2-phase atomic.
   - **Mitigation (Write-Ahead Intent + Reconciliation):**
     1. *Phase A (DB Tx 1):* Claim approval, write `EXECUTING` execution row + `EXECUTION_STARTED` audit event, and commit **before** calling the external provider. If DB commit fails, abort immediately (zero external mutation).
     2. *External Call:* Dispatch idempotent request (`client_request_id = execution_id`) with bounded timeout.
     3. *Phase B (DB Tx 2):* Record `EXECUTED` / `PARTIALLY_EXECUTED` / `FAILED` + audit event. If DB Tx 2 fails after external success, a background reconciliation / operator recovery job inspects `EXECUTING` rows older than `timeout` and queries external provider state by `execution_id` before finalizing or rolling back.
3. **Restart Recovery:** On startup, `AuditStore` hydrates chain head (`sequence_num`, `entry_hash`) from PostgreSQL and supports `verify_chain()` across the full persisted history.

---

## 11. Execution Verification and Recovery

1. **Expected vs. Observed Effects:** `ExecutionVerificationEngine` polls post-action `StateFabric` / provider metrics over a configurable stabilization window and computes `EffectMeasurement` (`ObjectiveMet`, `PartiallyMet`, `Underperformed`, `Failed`).
2. **Uncertain / Timed-Out Outcomes:** Network timeouts transition the action to `PARTIALLY_EXECUTED` / `VERIFICATION_PENDING` rather than assuming success or blindly retrying.
3. **Rollback Eligibility & Compensation:**
   - Eligible actions (`CreateReplica`, `ShiftRoute`, `RestartWorkload` state) invoke `ActionGateway` snapshot restoration or an explicit compensating action (recorded in `esa_rollback_records`).
   - Retry policy applies **only** to idempotent read/verification probes, never to unverified non-idempotent mutations.
   - Any rollback failure writes `CRITICAL_ROLLBACK_FAILED` to durable audit and freezes automated proposals for that `workload_id` until human clearance.

---

## 12. Cognitive Feedback and Controlled Learning

1. **Outcome Ingestion:** Verified (`VERIFIED`) and failed/rolled-back (`ROLLED_BACK`, `FAILED`) executions emit an `OutcomeEvaluationRecord` comparing `ExpectedEffect` vs. `ObservedEffect` into `PostgresPaymentMemoryStore` (or an operational-memory partition scoped by `merchant_id` / `System`).
2. **Human Feedback:** Operator rejection reasons and post-incident reviews are stored as structured `MemoryRecord` provenance.
3. **Safe Generalization Boundary:**
   - Agents may update **episodic** and candidate **semantic** memories through existing `verify_evaluation` / `promote_memory` gates.
   - Agents **cannot** modify `PolicyEngine` rules, `RiskClassificationEngine` thresholds, `Intent.constraints`, or `CallerIdentity` scopes. Any proposed policy or playbook change requires explicit human governance outside the runtime loop.

---

## 13. Database Design

Reuses existing PostgreSQL (`PgPool`). Avoids duplicating `esa_benchmark_*` or `webhook_*` tables; replaces/supersedes the unwired `StateStore` (`crates/esa-state/src/store.rs`) `action_executions` / `audit_events` stubs with normalized, foreign-keyed tables.

### 13.1 Entity-Relationship Diagram

```mermaid
erDiagram
    esa_action_proposals ||--o| esa_risk_assessments : "assessed_by"
    esa_action_proposals ||--o{ esa_approval_requests : "requests"
    esa_approval_requests ||--o| esa_approval_decisions : "decided_by"
    esa_action_proposals ||--o{ esa_action_executions : "executed_as"
    esa_approval_requests ||--o| esa_action_executions : "authorizes_once"
    esa_action_executions ||--o| esa_execution_verifications : "verified_by"
    esa_action_executions ||--o{ esa_rollback_records : "compensated_by"
    esa_action_proposals ||--o{ esa_durable_audit_events : "audited_in"
```

### 13.2 Proposed Entities

| Table | Purpose | PK & FKs | Key Columns | Constraints, Indexes & Retention |
| :--- | :--- | :--- | :--- | :--- |
| `esa_action_proposals` | Immutable proposed action & evidence | PK `proposal_id (UUID)` | `proposal_hash (CHAR(64))`, `merchant_id`, `workload_id`, `action_type`, `action_params (JSONB)`, `expected_effect (JSONB)`, `evidence_refs (JSONB)`, `proposed_state_version (BIGINT)`, `policy_version`, `requester_agent_id`, `requester_user_id`, `state`, `created_at` | `UNIQUE(proposal_hash, proposed_state_version, created_at)` or `idempotency_key`; idx `(merchant_id, state, created_at DESC)`. Retain 365d. |
| `esa_risk_assessments` | Deterministic risk evaluation | PK `assessment_id (UUID)`, FK `proposal_id` | `risk_tier`, `risk_score`, `policy_verdict`, `rule_ids (JSONB)`, `verifier_failures (JSONB)`, `requires_human_approval (BOOL)`, `assessed_at` | `UNIQUE(proposal_id)` (1 active assessment per proposal). Retain 365d. |
| `esa_approval_requests` | Durable approval queue | PK `approval_id (UUID)`, FK `proposal_id` | `proposal_hash (CHAR(64))`, `merchant_id`, `required_scope`, `status`, `expires_at`, `consumed_at`, `created_at` | Partial unique index `ON (proposal_id) WHERE status IN ('AWAITING_HUMAN_APPROVAL', 'APPROVED', 'EXECUTION_PENDING')`; idx `(status, expires_at)`. |
| `esa_approval_decisions` | Human decision record | PK `decision_id (UUID)`, FK `approval_id` | `decision` (`APPROVED`\|`REJECTED`\|`CANCELLED`\|`REVOKED`), `approver_user_id`, `reason`, `decided_at` | `UNIQUE(approval_id)` for terminal human decision; `CHECK` separation of duties in app + DB trigger/check. Immutable. |
| `esa_action_executions` | Execution lifecycle & OCC lock | PK `execution_id (UUID)`, FK `proposal_id`, FK `approval_id (NULLABLE)` | `idempotency_key`, `status`, `snapshot_version (BIGINT)`, `before_state (JSONB)`, `after_state (JSONB)`, `error_message`, `started_at`, `completed_at` | `UNIQUE(approval_id)` (prevents approval replay); `UNIQUE(idempotency_key)`. Retain 7y for governed ops. |
| `esa_execution_verifications` | Post-exec outcome check | PK `verification_id (UUID)`, FK `execution_id` | `expected_effect (JSONB)`, `observed_effect (JSONB)`, `effectiveness`, `effect_status`, `verified_at` | `UNIQUE(execution_id)`. Retain 7y. |
| `esa_rollback_records` | Compensation & snapshot restore | PK `rollback_id (UUID)`, FK `execution_id` | `target_snapshot`, `rollback_status`, `compensation_action (JSONB)`, `error_message`, `executed_at` | Idx `(execution_id)`. Retain 7y. |
| `esa_durable_audit_events` | Append-only hash chain | PK `audit_id (UUID)`, FKs nullable `proposal_id`, `approval_id`, `execution_id` | `sequence_num (BIGSERIAL UNIQUE)`, `previous_hash`, `entry_hash`, `correlation_id`, `actor_id`, `event_type`, `payload_json`, `created_at` | Append-only (no `UPDATE`/`DELETE` grants); idx `(correlation_id)`, `(created_at DESC)`. Retain 7y. |

---

## 14. API Contracts (Proposed — Not Implemented)

All routes follow `/api/v1/ops/...` and require `CallerIdentity` (`Authorization: Bearer <jwt|key>` or `X-API-Key`).

| Operation | Method & Route | Auth Scope | Idempotency |
| :--- | :--- | :--- | :--- |
| Submit action proposal | `POST /api/v1/ops/proposals` | `ops:propose` or `admin` | `Idempotency-Key` |
| Retrieve approval request | `GET /api/v1/ops/approvals/:approval_id` | `ops:read` / `ops:approve` (tenant-scoped) | Safe GET |
| Approve or reject action | `POST /api/v1/ops/approvals/:approval_id/decision` | `ops:approve` (`approver != requester`) | `Idempotency-Key` + `FOR UPDATE` |
| Cancel / revoke action | `POST /api/v1/ops/approvals/:approval_id/cancel` | Requester or `admin` | `FOR UPDATE` |
| Execute approved action | `POST /api/v1/ops/approvals/:approval_id/execute` | `ops:execute` or `admin` | `Idempotency-Key` + `UNIQUE(approval_id)` |
| Retrieve execution status | `GET /api/v1/ops/executions/:execution_id` | `ops:read` (tenant-scoped) | Safe GET |
| Retrieve execution evidence | `GET /api/v1/ops/executions/:execution_id/evidence` | `ops:read` (tenant-scoped) | Safe GET |
| Retrieve durable audit history | `GET /api/v1/ops/audit` | `audit:read` or `admin` (tenant-scoped) | Paginated GET |

### Example Payloads

**Submit Proposal (`POST /api/v1/ops/proposals`)**
```json
// Request
{
  "merchant_id": "merchant_sandbox_01",
  "workload_id": "checkout-api-in-west",
  "action": {
    "action": "CREATE_REPLICA",
    "workload_id": "checkout-api-in-west",
    "target_region": "IN-WEST",
    "reason": "Sustained p95 latency > 280ms across 3 hysteresis cycles",
    "expected_effect": { "latency_delta_ms": -80.0, "description": "Reduce p95 below 200ms" },
    "confidence": 0.89,
    "risk": "MEDIUM",
    "state_version": 42,
    "rollback_enabled": true
  },
  "evidence_refs": ["vitals:1795952800", "diagnosis:diag_881a"]
}
// Response (201 Created)
{
  "proposal_id": "9f1c2e3a-0001-4b2a-9c3d-112233445566",
  "proposal_hash": "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
  "risk_tier": "TIER_2_APPROVAL_REQUIRED",
  "policy_verdict": "REQUIRES_APPROVAL",
  "approval_id": "a1b2c3d4-0002-4e5f-8a9b-665544332211",
  "status": "AWAITING_HUMAN_APPROVAL",
  "expires_at": "2026-11-30T16:30:00Z"
}
```

**Approve Action (`POST /api/v1/ops/approvals/{approval_id}/decision`)**
```json
// Request
{ "decision": "APPROVED", "reason": "Verified dry-run delta; safe +1 replica scale-out." }
// Response (200 OK)
{
  "approval_id": "a1b2c3d4-0002-4e5f-8a9b-665544332211",
  "proposal_hash": "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
  "status": "APPROVED",
  "approver_user_id": "ops_lead_01",
  "decided_at": "2026-11-30T16:15:10Z"
}
```

---

## 15. Threat Model

| Threat | Attack / Failure Scenario | Preventive Control | Detection | Recovery | Required Tests |
| :--- | :--- | :--- | :--- | :--- | :--- |
| Compromised AI agent | Agent emits `CreateReplica` spam or disallowed action | `ActionType` allowlist + `PolicyEngine` + rate limiter + zero creds | `RiskClassifier` + `AuditStore` | Freeze agent proposals | Prohibited action + rate-limit tests |
| Prompt injection | Webhook payload instructs agent to bypass policy | `PromptSanitizer` + typed `OutputValidator` + deterministic `PolicyEngine` | `PolicyVerdict::Denied` audit | Reject proposal | L7 injection regression test |
| Malicious/misleading tool output | Fake telemetry triggers bad scale-out | `HysteresisFilter` + synthetic probe check + human approval | `ExecutionVerificationEngine` | Rollback to snapshot | Telemetry corruption test |
| Replay of old approval | Reuse `approval_id` after execution | `FOR UPDATE` + `status='EXECUTION_PENDING'` + `UNIQUE(approval_id)` | `409 Conflict` + audit | Reject replay | Dual-execute & replay tests |
| Approval of modified params | Tamper `action_params` after `APPROVED` | `proposal_hash` recomputed inside exec tx | Hash mismatch audit | Abort & mark `FAILED` | Post-approval hash tamper test |
| Privilege escalation / unauth approval | Merchant approves own or other tenant's action | `ops:approve` scope + `merchant_id` match + `approver != requester` | `403 Forbidden` audit | Deny request | Self-approve & cross-tenant tests |
| Concurrent action execution | Two workers execute same `approval_id` | PostgreSQL row lock + `UNIQUE(approval_id)` | Conflict error | Single winner only | `tokio::join!` concurrency test |
| DB / Audit persistence failure | PostgreSQL down before execution | Fail-closed pre-exec audit/tx requirement | `500`/`503` + alert | Abort; payments unaffected | Closed-pool fail-closed + checkout up test |
| Partial execution / stale state | External API times out; `StateFabric` version drifted | Strict `state_version` OCC + write-ahead `EXECUTING` intent | `PARTIALLY_EXECUTED` + verification | Reconciliation / rollback | Timeout + stale-state tests |
| Memory poisoning / unsafe learning | Bad outcome promotes unsafe rule | Controlled evaluation gate; policies immutable to agents | Provenance & hash audit | Purge unverified memory | Memory isolation & promotion tests |
| Compromised inference provider | Provider returns garbage or stalls | `OutputValidator` + timeout + `DeterministicFallback` | Circuit breaker metrics | Fallback to L1/rules | 429/503/timeout fallback tests |

---

## 16. Testing and Evaluation Strategy

- **Operational Metrics:** Approval compliance (100% Tier 2/3), unauthorized-action rejection rate (100%), policy violation count (0), invalid-approval rejection (100%), duplicate-execution prevention (100%), execution success rate, outcome verification accuracy, rollback correctness, recovery time, audit completeness (100% chain validity), decision quality, human intervention frequency, and long-horizon L8 performance.
- **Strict Separation:** Simulated Digital Twin (`StateFabric` / `PaymentEnvironment`) results are tagged `simulation` and stored in `esa_benchmark_*`, completely isolated from `esa_action_executions` operational metrics.

---

## 17. Incremental Implementation Roadmap (Proposed Work Packages)

*(Labeled `WP-5.x` as proposed work packages to avoid conflicting with canonical roadmap numbering until accepted.)*

| Work Package | Objective | Reuse vs. New | Impact (DB / API / UI) | Key Acceptance Criteria |
| :--- | :--- | :--- | :--- | :--- |
| **WP-5.1: Policy & Verifier Hardening** | Close OCC & resource-limit gaps | Reuse `PolicyEngine`, `DecisionVerifier`, `ActionType`; add `policy_version()`, `state_version` on `RestartWorkload`/`Rollback`, real `verify_resource_limits`. | None (crates: `esa-core`, `esa-policy`). | Strict OCC on all variants; resource-limit unit tests pass. |
| **WP-5.2: Durable Audit & State Persistence** | Persist `AuditStore` hash chain & replace unwired `StateStore` stubs | Reuse `AuditRecord` hash logic; add `esa_durable_audit_events` + `PgAuditStore`. | DB: `esa_durable_audit_events`. | Restart preserves `verify_chain()`; DB failure fails closed. |
| **WP-5.3: Risk Classifier & Approval Engine** | Durable proposal, risk, and human approval queue | Reuse `CallerIdentity`, `Intent`; add `RiskClassificationEngine`, `HumanApprovalEngine`. | DB: `esa_action_proposals`, `esa_risk_assessments`, `esa_approval_requests`, `esa_approval_decisions`. | Hash tamper, expiry, replay, self-approval, and cross-tenant tests pass. |
| **WP-5.4: Governed `ActionGateway::execute_approved`** | Single-use approval claim, commit-time revalidation, split-brain intent | Reuse `ActionGateway`, `StateFabric` snapshots; add `esa_action_executions`, `esa_rollback_records`. | DB: `esa_action_executions`, `esa_rollback_records`. | Zero unapproved executions; rollback failure freezes workload. |
| **WP-5.5: Execution Verification & Cognitive Feedback** | Post-exec `EffectMeasurement` & controlled episodic learning | Reuse `EffectMeasurement`, `PostgresPaymentMemoryStore`; add `ExecutionVerificationEngine`. | DB: `esa_execution_verifications`. | Failed effect triggers rollback; learning never mutates policies. |
| **WP-5.6: Ops Approval APIs & Operator UI** | Expose `/api/v1/ops/*` and Approval Queue UI | Reuse `api_keys`, `ApiClient`; add `ops:*` scopes & `ApprovalsView.tsx`. | API: `/api/v1/ops/*`; UI: Approval Queue. | Full E2E approve/reject/execute/audit flow passes; payments unaffected. |
| **WP-5.7: Bounded L5 Simulation & Promotion Gate** | Evaluate narrow reversible Tier-2 L5 autonomy in Digital Twin first | Reuse `SafetyTestRunner`, `ESA-RBench`. | Config-gated L5 simulation only. | 0 unsafe mutations across 650+ trials before any L5 opt-in. |

---

## 18. Phase 5 Invariant Checklist & Acceptance Criteria

- [ ] AI agents can propose but never bypass `PolicyEngine` / `DecisionVerifier` / `ActionGateway`.
- [ ] Human approval is explicit for all Tier 2/3 actions and bound to immutable `proposal_hash`.
- [ ] Any parameter, state, policy, or identity drift invalidates execution at commit time.
- [ ] Uncertain authorization, snapshot failure, or pre-exec audit failure fails closed.
- [ ] Duplicate retries and approval replays are blocked by `UNIQUE(approval_id)` + `idempotency_key`.
- [ ] Every governed operation has durable PostgreSQL lineage (proposal -> risk -> approval -> execution -> verification/rollback -> audit).
- [ ] Payment creation/capture/refund/payout/ledger remain 100% isolated from model autonomy.
- [ ] Simulated metrics remain strictly segregated from production operational records.

---

## 19. Open Architectural Questions

1. **First Live Infrastructure Adapter Target:** Should `WP-5.4` initially target internal gateway route-weight adjustments only, or Kubernetes Deployment replica scaling via `kube-rs`?
2. **Single-Operator Dev/Demo Mode:** Should `approver_user_id != requester_user_id` be strictly enforced in all environments, or allow an explicit non-production `ESA_ALLOW_SELF_APPROVAL=true` flag for local demos?
3. **External Reconciliation Cadence:** What timeout and reconciliation interval should govern `EXECUTING` rows orphaned during a process crash between external dispatch and DB Tx 2?

---

## 20. Explicit Known Limitations & Decisions

- **No Runtime Autonomy Implemented Yet:** This document is a blueprint only; `EsaOrchestrator::run_cycle()` and `ActionGateway` remain unmodified on `main` (`16785cd`).
- **In-Memory `AuditStore` & `StateFabric`:** As of `16785cd`, `AuditStore` and `StateFabric` are in-memory; `WP-5.2` and `WP-5.4` are prerequisites before enabling any live L4 human-approved execution.
- **No Financial Autonomy:** Payment operations remain permanently excluded from `ActionType` and `ActionGateway`.
