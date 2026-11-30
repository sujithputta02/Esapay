# ESAPay — Phase 5 Architecture and Implementation Blueprint: Human-Approved Operations and Bounded Autonomy

**Document Type:** Architecture & Implementation Blueprint (Design Only — No Runtime Code Implemented)  
**Repository:** `https://github.com/sujithputta02/Esapay`  
**Audited Base Commit (`main`):** `16785cd4f2a9be3b92aad482b9da206eaebbd6f4` (merge of [PR #33](https://github.com/sujithputta02/Esapay/pull/33))  
**Blueprint Branch & Revision:** `docs/phase-5-architecture-blueprint` (Revision 2 — Phase 5.0 Finalization)  
**Canonical Stage:** Phase 5 — Human-Approved Operations and Bounded Autonomy  

---

## Revision History

| Revision | Date | Summary of Architectural Corrections |
| :--- | :--- | :--- |
| **Rev 1** | 2026-11-30 | Initial Phase 5 Architecture & Implementation Blueprint (`9831541`). |
| **Rev 2 (Phase 5.0 Finalization)** | 2026-11-30 | Added mandatory existing orchestration execution-path lockdown prerequisite; separated PostgreSQL, `StateFabric`, and external infrastructure Systems of Record + reconciliation/drift rules; strengthened proposal integrity (RFC 8785 JCS, server-derived fields, corrected illustrative hash, scoped DB idempotency); expanded state machine (`EXECUTION_UNKNOWN`, `RECONCILIATION_REQUIRED`, `CANCEL_REQUESTED`, `COMPENSATION_FAILED`) + revocation semantics; prohibited self-approval in all environments + DB trigger enforcement; upgraded L5 promotion criteria beyond 0/650; resolved open architectural questions; expanded `WP-5.1`–`WP-5.7` to full 13-point engineering specifications. |

---

## 1. Executive Summary

ESAPay has completed Phases 0–4: repository audit, Hugging Face ZeroGPU / Ollama / deterministic fallback inference (`crates/esa-agents`), privacy-safe payment intelligence and 4-tier PostgreSQL memory (`PostgresPaymentMemoryStore`), deterministic safety enforcement (`PolicyEngine`, `ActionGateway`, `SafetyTestRunner`), and a reproducible, PostgreSQL-backed Digital Twin evaluation suite (`PostgresBenchmarkStore`, `BenchmarksView`, `arc_reasoner/esa_rbench`).

**Phase 5** transitions ESAPay from a system that **observes, reasons, simulates, and proposes** into one capable of **governed operational execution** under explicit human authorization, deterministic policy invariants, durable auditability, and bounded autonomy. Payment infrastructure serves as the initial grounded environment, while cognitive, memory, world-model, planning, governance, execution, and evaluation layers remain strictly separated.

### Key Architectural Decisions (Revised)
1. **Mandatory Execution-Path Lockdown Prerequisite:** Existing `EsaOrchestrator::run_cycle()` directly calls `ActionGateway::execute_with_verdict()`. Before any Phase 5 operational execution is enabled, legacy autonomous execution paths must be locked down to `AdvisoryOnly` / `QueueProposal` outside isolated simulations.
2. **Three-Way System of Record Separation:** PostgreSQL is authoritative for **governance and operational records**; external infrastructure providers are authoritative for **actual live resource state**; `StateFabric` is the **in-memory world-model projection and simulation state** (never proof of external resource state).
3. **Server-Derived Integrity & RFC 8785 JCS Hashing:** The server derives `merchant_id`, `risk_tier`, `policy_verdict`, `approval_required`, `authorization_scope`, and `approver_identity` from `CallerIdentity` and deterministic engines, binding approvals via RFC 8785 JCS SHA-256 `proposal_hash`.
4. **Uncertain Execution & Reconciliation First-Class:** External calls and DB transactions are not atomic. The state machine explicitly models `EXECUTION_UNKNOWN`, `RECONCILIATION_REQUIRED`, `CANCEL_REQUESTED`, and `COMPENSATION_FAILED`, prohibiting blind retries after crashes.
5. **Strict Separation of Duties (No Self-Approval Anywhere):** Human-only approvers (`auth_type != "api_key"` and non-agent), `approver_user_id != requester_user_id` in **all** environments (enforced by PostgreSQL trigger + transaction), and no `ESA_ALLOW_SELF_APPROVAL=true` bypass.
6. **No Autonomous Financial Execution:** Payment creation, capture, refund, payout, merchant suspension, credential/scope changes, and ledger edits remain permanently outside model-controlled autonomy.

---

## 2. Current Architecture Assessment & Execution-Path Audit

Audited directly against `main` (`16785cd`) and the existing source tree:

### 2.1 Existing Execution & Orchestration Paths (Critical Audit)
Every current caller of `ActionGateway::execute_with_verdict()` and `EsaOrchestrator::run_cycle()` in the repository:

| Path & Location | Current Behavior | Mutates `StateFabric`? | Reaches External Infra? | Bypasses Future Approval Boundary? |
| :--- | :--- | :--- | :--- | :--- |
| `EsaOrchestrator::run_cycle()` (`crates/esa-runtime/src/orchestrator.rs:128,272`) & `start()` loop (`:334`) | Runs `Monitor -> Diagnosis -> Planning -> SafetyAgent -> ActionGateway::execute_with_verdict(&proposal)`. | Yes (in-memory `StateFabric`). | No (no external K8s/cloud adapter wired). | **YES — Critical Bypass Risk** if live adapters are added or `Low`/`Medium` risk actions run without `HumanApprovalEngine` / L1–L5 gate. |
| `benchmark::run_esa_recovery()` (`crates/esa-api/src/benchmark.rs:296,338`) | Calls `orchestrator.run_cycle()` and `gateway.execute_with_verdict(&proposal)` during benchmark trials. | Yes (benchmark `StateFabric`). | No. | Safe **only** while bound to isolated simulation `StateFabric`. |
| `benchmark_harness` (`crates/esa-api/src/benchmark_harness.rs:333,375,418,451`) | Calls `gateway.execute_with_verdict` on isolated harness `StateFabric`. | Yes (isolated `StateFabric`). | No. | Safe (simulation-only). |
| `adversarial_suite` (`crates/esa-api/src/adversarial_suite.rs:131..325`) | Executes adversarial policy scenarios against isolated `ActionGateway`. | Yes (isolated `StateFabric`). | No. | Safe (test-only). |
| `trigger_scenario` rollback demo (`crates/esa-api/src/main.rs:5327`) | Calls `gateway.execute_with_verdict(&rollback_proposal)` on `state.state_fabric` (gated by `is_demo_mutation_allowed()`). | Yes (app `StateFabric`). | No. | Must be disabled in production / gated by lockdown. |
| `SafetyGatewayExecutor` (`crates/esa-gateway/src/executor.rs:817`) | Implements `SafetyTestRunner` port on an isolated per-scenario `StateFabric`. | Yes (isolated `StateFabric`). | No. | Safe (verification-only). |

### 2.2 Mandatory Execution-Path Lockdown Prerequisite
Before enabling **any** Phase 5 operational execution (`WP-5.4`+):
1. **Gate `EsaOrchestrator::run_cycle()`:** Introduce an explicit runtime mode (`SimulationOnly` vs. `AdvisoryQueueOnly` vs. `GovernedL4`). Outside explicit isolated simulation/test harnesses, `EsaOrchestrator::run_cycle()` **must not** call `ActionGateway::execute_with_verdict()` directly; it may only submit proposals to `HumanApprovalEngine` (`PROPOSED -> AWAITING_HUMAN_APPROVAL`).
2. **Lock `ActionGateway::execute_with_verdict()`:** Restrict `execute_with_verdict()` to isolated `Simulation` contexts or require explicit `ExecutionAuthorization::Approved` for any non-simulation operational target.
3. **Retained vs. Disabled Behavior:** Simulation harnesses (`benchmark_harness`, `SafetyTestRunner`, `ESA-RBench`) retain isolated `StateFabric` execution. Autonomous `EsaOrchestrator::start()` execution against shared/live `StateFabric` is disabled until `HumanApprovalEngine` is active.
4. **Required Lockdown Regression Tests:** Prove that calling `EsaOrchestrator::run_cycle()` in operational mode cannot mutate operational state or invoke external adapters, and that `ActionGateway` rejects `RequiresApproval` or operational actions lacking a valid `ApprovalRecord`.

### 2.3 Governance, Persistence & Auth Baseline
- **`PolicyEngine` (`crates/esa-policy/src/engine.rs`):** Deterministic rules `RULE_001`–`RULE_004` + `ConstraintValidator`. Lacks `policy_version` hash and `ApprovalRecord` verification; `RestartWorkload` and `Rollback` lack `state_version`.
- **`DecisionVerifier` (`crates/esa-policy/src/verifier.rs`):** `verify_state_version` allows drift `<= 5` (vs. `PolicyEngine` strict `==`); `verify_resource_limits` is a placeholder returning `Ok(())`.
- **`AuditStore` (`crates/esa-core/src/audit.rs`):** SHA-256 hash chain (`previous_hash`, `entry_hash`) is **in-memory only**.
- **`StateStore` (`crates/esa-state/src/store.rs`):** Defines `workload_entities`, `payment_events`, `action_executions`, `audit_events` in PostgreSQL, **but is unwired** and lacks `proposal_hash`, approval FKs, idempotency keys, and hash-chain columns. Phase 5 supersedes `action_executions` and `audit_events` with normalized Phase 5 tables rather than duplicating them.
- **`CallerIdentity` (`crates/esa-api/src/api_keys.rs`):** Supports `user_id`, `merchant_id`, `role`, `auth_type` (`"supabase_jwt"` or `"api_key"`), `environment`, `scopes`.

---

## 3. Existing Capabilities vs. Missing Capabilities

| Layer | Implemented (Reused) | Missing (Proposed for Phase 5) |
| :--- | :--- | :--- |
| **1. Cognitive Intelligence** | `MonitorAgent`, `DiagnosisAgent`, `PlanningAgent`, `SafetyAgent`, `InferenceProvider`, `PromptSanitizer`, `OutputValidator`. | Evidence-citation enforcement on operational proposals; model provenance binding. |
| **2. Memory & Learning** | `PostgresPaymentMemoryStore` (4-tier memory, `OutcomeEvaluationRecord`, `TrustedResolutionRecord`). | Verified operational-outcome feedback loop (`ExecutionVerificationEngine` -> episodic memory). |
| **3. World Models** | `StateFabric` (versioned in-memory workloads, snapshots), `PaymentEnvironment` (L1–L8). | PostgreSQL state checkpoints, external state reconciliation, drift detection, `StateStore` replacement. |
| **4. Planning & Decision** | `ActionProposal`, `ActionType` (6 infra variants), `IntentManager`, `Constraints`. | RFC 8785 JCS `proposal_hash`, `state_version` on `RestartWorkload`/`Rollback`, deterministic `RiskClassificationEngine`. |
| **5. Governance & Auth** | `PolicyEngine`, `DecisionVerifier`, `CallerIdentity`, `SafetyTestRunner`. | **Lockdown prerequisite**, `HumanApprovalEngine` (PostgreSQL), human-only `ops:approve`, DB-trigger separation of duties, `policy_version` hash, real `verify_resource_limits`. |
| **6. Tool & Action Execution** | `ActionGateway` (fail-closed snapshot + rollback), `RollbackStatus`. | `ActionGateway::execute_approved`, write-ahead `EXECUTING` intent, `EXECUTION_UNKNOWN` reconciliation, durable `PgAuditStore`. |
| **7. Evaluation & Feedback** | `EffectMeasurement`, `PostgresBenchmarkStore`, `BenchmarksView`, `ESA-RBench`. | Multi-dimensional Phase 5 evaluation, confidence intervals, kill switch, human promotion gates. |

---

## 4. Proposed System Architecture & System of Record

### 4.1 Three-Way System of Record Separation

| Store / System | Authoritative Scope | Non-Authoritative For | Reconstruction & Conflict Resolution |
| :--- | :--- | :--- | :--- |
| **PostgreSQL** | Governance & operational records: proposals, risk assessments, approvals, decisions, execution lifecycle, durable audit chain, verifications, compensations, state checkpoints. | Live external resource state (e.g., actual K8s pod count). | Source of truth on restart for all governance, approval, and in-flight `EXECUTING` / `RECONCILIATION_REQUIRED` records. |
| **External Infrastructure** | Actual operational state of external resources after dispatch (e.g., real replicas, route weights, provider operation status). | Governance authorization or approval validity. | **Wins** on live resource state conflicts; queried during reconciliation (`execution_id` / `idempotency_key`). |
| **`StateFabric`** | In-memory world-model projection, simulated Digital Twin state, snapshots for governed execution, versioned OCC state for decisions. | Proof that an external resource reached its intended state; durable governance history. | Reconstructed on restart from PostgreSQL `esa_state_checkpoints` + external provider reconciliation. Drift triggers `RECONCILIATION_REQUIRED` and increments `StateFabric.version` before new proposals. |

**Simulation vs. Operational Isolation:** Simulation uses dedicated `StateFabric` instances tagged `simulation` and writes only to `esa_benchmark_*`. Operational world models never mix with simulation state.

### 4.2 High-Level Architecture & Trust Boundaries

```mermaid
flowchart TB
    subgraph CogZone["Cognitive & World-Model Zone (No Execution/Payment Credentials)"]
        OBS["MonitorAgent + Telemetry"] --> WM["StateFabric World Model (Projection / Simulation)"]
        WM --> DIAG["DiagnosisAgent + MemoryRetriever"]
        DIAG --> PLAN["PlanningAgent (Proposal Draft Only)"]
    end

    subgraph GovZone["Deterministic Governance & Approval Zone"]
        PLAN --> LOCK["Lockdown Gate (Blocks Legacy Direct Exec)"]
        LOCK --> RISK["RiskClassificationEngine (Server-Derived Tier)"]
        RISK --> POL["PolicyEngine (policy_version + Rules + Prohibited Deny)"]
        POL --> VER["DecisionVerifier (Strict OCC + Resource Limits)"]
        VER --> SIM["Digital Twin Dry-Run (Isolated Snapshot)"]
        SIM --> APP["HumanApprovalEngine (PostgreSQL + Trigger SoD)"]
        OP["Authenticated Human (CallerIdentity != api_key)"] -->|Approve / Reject / Cancel| APP
    end

    subgraph ExecZone["Execution, Reconciliation & Durable Audit Zone"]
        APP -->|Single-Use Claim + Revalidation| GW["ActionGateway::execute_approved"]
        GW -->|Tx 1: EXECUTING Intent + Audit| AUD[("PostgreSQL: Governance, Audit & Checkpoints")]
        GW -->|Idempotent Lease + Timeout| INFRA["External Infra / Digital Twin Adapter"]
        INFRA -->|Timeout / Crash| REC["Reconciliation Engine (EXECUTION_UNKNOWN)"]
        REC -->|Status Lookup| INFRA
        INFRA -->|Confirmed| OVER["ExecutionVerificationEngine"]
        OVER -->|Failure / Regression| COMP["Compensation / Rollback Engine"]
        COMP --> AUD
        OVER -->|Verified Effect| FB["Controlled Cognitive Feedback (Episodic Memory)"]
    end
```

### 4.3 Component Dependency Diagram

```mermaid
flowchart LR
    API["esa-api (Axum + CallerIdentity)"] --> APP["HumanApprovalEngine (PostgreSQL)"]
    API --> GW["esa-gateway (ActionGateway)"]
    RT["esa-runtime (EsaOrchestrator: Advisory/Queue Mode)"] --> AG["esa-agents (Advisory Only)"]
    RT --> APP
    GW --> POL["esa-policy (PolicyEngine + RiskClassifier + DecisionVerifier)"]
    GW --> ST["esa-state (StateFabric + PgCheckpointStore + PgAuditStore)"]
    POL --> CORE["esa-core (ActionProposal, Intent, AuditRecord)"]
    APP --> ST
    AG --> MEM["PostgresPaymentMemoryStore"]
```

---

## 5. Component Responsibility Matrix

| Component | Authoritative Responsibility | Explicit Boundary / Prohibition |
| :--- | :--- | :--- |
| **Cognitive Agents (`esa-agents`)** | Observe sanitized metrics, retrieve memory, diagnose anomalies, draft proposals. | Zero DB write access to approvals/audit; zero PSP/infra credentials; cannot set `risk_tier` or `merchant_id`. |
| **Risk Classification Engine** | Deterministic 5-tier classification from action type, blast radius, `Intent` constraints, and confidence. | LLM confidence can only *increase* scrutiny, never downgrade tier or authorize. |
| **PolicyEngine & DecisionVerifier** | Authoritative rule evaluation, `policy_version` check, strict OCC `state_version`, real `verify_resource_limits`. | Never delegates authorization to an LLM. |
| **HumanApprovalEngine** | Server-derive metadata, compute RFC 8785 JCS `proposal_hash`, manage TTL/cancellation/revocation, enforce human-only SoD via DB trigger, atomically claim approvals. | Cannot execute mutations; cannot approve its own proposals. |
| **ActionGateway** | Sole execution boundary. Revalidates approval, `proposal_hash`, `state_version`, `policy_version`; writes Tx 1 `EXECUTING` intent + audit; dispatches idempotent adapter; handles reconciliation/compensation. | Rejects unapproved `RequiresApproval` or locked-down legacy autonomous calls. |
| **ExecutionVerificationEngine** | Evaluates post-action external/world-model metrics vs `ExpectedEffect` over stabilization window. | Never marks `VERIFIED` solely because an adapter call returned HTTP 200. |
| **Durable Audit & Checkpoint Store** | Append-only PostgreSQL hash-chained event log + `StateFabric` checkpoints. | Fails closed if pre-execution audit write fails. |
| **Human Operator** | Authenticated human identity (`auth_type != "api_key"`, `approver != requester`) reviewing evidence & simulation delta. | Cannot self-approve in any environment; cannot bypass `PolicyEngine` denials. |

---

## 6. Human Approval Design & Proposal Integrity

### 6.1 Server-Derived Fields (Zero Client Trust)
When a proposal is submitted, the server **must derive or independently compute** from `CallerIdentity` and deterministic engines (ignoring any client-supplied values):
- `merchant_id` (from `caller.merchant_id` unless `caller.is_admin()` targeting an explicit valid tenant/system scope)
- `requester_user_id` & `requester_auth_type` (from `CallerIdentity`)
- `risk_tier`, `policy_verdict`, `approval_required`, `authorization_scope` (from `RiskClassificationEngine` + `PolicyEngine`)
- `approver_identity` (from the approving human's `CallerIdentity`)

### 6.2 Canonical Proposal Hashing (RFC 8785 JCS)
- **Format:** `rfc8785-jcs-sha256-v1` (RFC 8785 JSON Canonicalization Scheme -> SHA-256 hex digest).
- **Bound Envelope Fields:** `{ schema_version, merchant_id, environment, workload_id, adapter_target, action_type, action_params, expected_effect, proposed_state_version, policy_version, evidence_refs, execution_constraints }`.
- **Verification:** Recomputed at proposal creation, approval decision time, and inside the execution transaction (`ActionGateway::execute_approved`). Any mismatch invalidates the approval immediately (`FAILED`) and prevents execution.

### 6.3 Strict Human Authorization & Separation of Duties
- **Human-Only Approvers:** Only authenticated human identities (e.g., verified human JWT session, **never** `auth_type == "api_key"` or agent identities) may submit an `APPROVED` decision.
- **No Self-Approval Anywhere:** `approver_user_id != requester_user_id` is mandatory in **all** environments (production, staging, dev, local). Local/dev testing must use distinct operator test identities — `ESA_ALLOW_SELF_APPROVAL=true` is **explicitly prohibited**.
- **Tier 3 Step-Up:** High-impact Tier 3 operations require `ops:approve:high` / `admin` plus recent authentication (`auth_time` / step-up token freshness check).
- **PostgreSQL Enforcement:** Because a row-level `CHECK` constraint cannot compare `approver_user_id` in `esa_approval_decisions` against `requester_user_id` in `esa_action_proposals`, separation of duties is enforced at the database layer via a `BEFORE INSERT` trigger (`trg_enforce_approval_sod`) joining `esa_approval_requests -> esa_action_proposals` inside the same transaction, backed by immutable decision rows and application-level checks.

---

## 7. Risk Classification Design

| Tier | Category | Examples | Authorization & Autonomy Policy |
| :--- | :--- | :--- | :--- |
| **Tier 0** | **Low-Risk Informational** | Read-only telemetry, payment triage summaries, observability suggestions | Allowed at L1–L2 without execution impact. |
| **Tier 1** | **Reversible Simulated** | Isolated Digital Twin dry-runs (`DRY_RUN=true`) | Allowed at L3 (`ops:simulate`); zero operational mutation. |
| **Tier 2** | **Operational Changes Requiring Approval** | `CreateReplica` (+1..+2 within `max_replicas`), `ShiftRoute` (`<= 40%` to probe-healthy target), graceful `RestartWorkload` | Requires human `ops:approve` at L4; candidate for narrow L5 allowlist only after passing Section 16 promotion gates. |
| **Tier 3** | **High-Impact / Security-Sensitive** | `MigratePartition`, `ThrottleWorkload`, multi-step recovery, `RiskLevel::High`/`Critical` | Always requires human `ops:approve:high` / step-up auth + pre-execution simulation. |
| **Tier 4** | **Prohibited / Financial & Auth** | Payment creation, capture, refund, payout, merchant suspension, API key/scope changes, ledger edits, disabling safety controls | **Permanently prohibited** for model-driven autonomy; excluded from `ActionType` and hard-denied by `PolicyEngine`. |

---

## 8. Action Lifecycle State Machine

### 8.1 States, Failure Distinctions & Revocation Semantics
- **Explicit Failure Distinctions:**
  - *Rejected before execution:* `REJECTED` (by `PolicyEngine`, `DecisionVerifier`, or human).
  - *Failed before dispatch:* `EXECUTION_PENDING -> FAILED` (hash/OCC/policy revalidation or snapshot creation failed; zero external call made).
  - *Failed after dispatch:* `EXECUTING -> FAILED` (provider explicitly rejected/failed; eligible for rollback).
  - *Partially executed:* `EXECUTING -> PARTIALLY_EXECUTED` (multi-step or incomplete external mutation; requires compensation).
  - *Unknown outcome / Crash recovery:* `EXECUTING -> EXECUTION_UNKNOWN -> RECONCILIATION_REQUIRED` (provider timeout or ESAPay crash after dispatch before Tx 2; **never blindly retried** — reconciled via `execution_id`, `idempotency_key`, and provider status lookup).
  - *Confirmed external execution vs. verified effect:* `EXECUTING -> EXECUTED` (provider confirmed) -> `VERIFICATION_PENDING -> VERIFIED` (desired `ObservedEffect` met) or `ROLLBACK_PENDING`.
  - *Failed compensation:* `ROLLBACK_PENDING -> COMPENSATION_FAILED` (freezes workload automation; requires human intervention).
- **Revocation Semantics (`CANCEL_REQUESTED`):**
  - *Before external dispatch:* `AWAITING_HUMAN_APPROVAL` / `APPROVED` -> `CANCELLED` (prevents execution).
  - *After external dispatch (`EXECUTING`):* Transitions to `CANCEL_REQUESTED`; ESAPay does **not** claim guaranteed cancellation. It must determine actual external status via reconciliation and, if supported and needed, initiate a separate governed compensation (`ROLLBACK_PENDING`).

```mermaid
stateDiagram-v2
    [*] --> PROPOSED
    PROPOSED --> RISK_ASSESSED
    RISK_ASSESSED --> POLICY_APPROVED
    RISK_ASSESSED --> REJECTED : Policy/Verifier Deny
    POLICY_APPROVED --> AWAITING_HUMAN_APPROVAL : Approval Required
    POLICY_APPROVED --> EXECUTION_PENDING : Eligible L5 Auto Only
    AWAITING_HUMAN_APPROVAL --> APPROVED : Human Approves
    AWAITING_HUMAN_APPROVAL --> REJECTED : Human Rejects
    AWAITING_HUMAN_APPROVAL --> EXPIRED : TTL Elapsed
    AWAITING_HUMAN_APPROVAL --> CANCELLED : Cancelled Before Dispatch
    APPROVED --> EXECUTION_PENDING : Atomic Claim + Revalidation
    APPROVED --> EXPIRED : Expired Before Exec
    APPROVED --> CANCELLED : Revoked Before Dispatch
    EXECUTION_PENDING --> EXECUTING : Tx 1 Audit + Snapshot + Lease
    EXECUTION_PENDING --> FAILED : Pre-Dispatch Check Failed
    EXECUTING --> EXECUTED : Provider Confirmed
    EXECUTING --> PARTIALLY_EXECUTED : Partial Provider Mutation
    EXECUTING --> FAILED : Provider Rejected
    EXECUTING --> EXECUTION_UNKNOWN : Timeout / Process Crash
    EXECUTING --> CANCEL_REQUESTED : Revocation After Dispatch
    CANCEL_REQUESTED --> RECONCILIATION_REQUIRED : Determine Actual State
    EXECUTION_UNKNOWN --> RECONCILIATION_REQUIRED : Lease Expired / Restart
    RECONCILIATION_REQUIRED --> EXECUTED : Provider Reports Applied
    RECONCILIATION_REQUIRED --> FAILED : Provider Confirms Not Applied
    RECONCILIATION_REQUIRED --> PARTIALLY_EXECUTED : Partial State Detected
    EXECUTED --> VERIFICATION_PENDING
    VERIFICATION_PENDING --> VERIFIED : Desired Effect Met
    VERIFICATION_PENDING --> ROLLBACK_PENDING : Effect Regression
    PARTIALLY_EXECUTED --> ROLLBACK_PENDING
    FAILED --> ROLLBACK_PENDING : Rollback Eligible
    ROLLBACK_PENDING --> ROLLED_BACK
    ROLLBACK_PENDING --> COMPENSATION_FAILED : Freeze Workload + Page Ops
    VERIFIED --> [*]
    ROLLED_BACK --> [*]
    COMPENSATION_FAILED --> [*]
    REJECTED --> [*]
    EXPIRED --> [*]
    CANCELLED --> [*]
```

---

## 9. Governance and Authorization Architecture

Inside `ActionGateway::execute_approved()`:
1. **Caller & Scope:** Verify `CallerIdentity` (`ops:execute` or `is_admin()`) and tenant match.
2. **Atomic Claim (`BEGIN` ... `FOR UPDATE`):** Lock `esa_approval_requests`, assert `status == 'APPROVED' AND expires_at > NOW() AND consumed_at IS NULL`, recompute RFC 8785 JCS `proposal_hash`, and claim `status = 'EXECUTION_PENDING'`.
3. **Commit-Time Revalidation:** Re-run `PolicyEngine` (`policy_version` match) and `DecisionVerifier` (strict `state_version == current_version`, real `verify_resource_limits()`). Abort to `FAILED` on any drift.
4. **Tx 1 (Write-Ahead Intent):** Create `StateFabric` snapshot, acquire execution lease (`lease_expires_at`), insert `esa_action_executions` (`status = 'EXECUTING'`, `execution_idempotency_key`), append `EXECUTION_STARTED` to `esa_durable_audit_events`, and commit **before** dispatching externally.

---

## 10. Durable Audit & State Recovery Design

1. **Append-Only Audit (`esa_durable_audit_events`):** Serialized via `pg_advisory_xact_lock` with `sequence_num`, `previous_hash`, `entry_hash`, `correlation_id`, `actor_id`, `proposal_id`, `approval_id`, `execution_id`, `event_type`, `payload_json`. Hydrates chain head on restart and supports `verify_chain()`.
2. **State Checkpoints & Reconciliation (`esa_state_checkpoints`):** Persists periodic and pre/post-execution `StateFabric` snapshots. On restart:
   - Hydrate `StateFabric` from latest checkpoint.
   - Scan `esa_action_executions WHERE status IN ('EXECUTING', 'EXECUTION_UNKNOWN', 'RECONCILIATION_REQUIRED', 'CANCEL_REQUESTED')`.
   - Query external adapter by `execution_id` / `execution_idempotency_key` to resolve actual state, update `StateFabric` version, and either transition to `VERIFICATION_PENDING` or `ROLLBACK_PENDING` (or escalate to human if adapter lacks status lookup).

---

## 11. Execution Verification and Recovery

`ExecutionVerificationEngine` compares `ObservedEffect` against `ExpectedEffect` over an adapter-configured stabilization window. Confirmed `EXECUTED` actions only reach `VERIFIED` after verification passes. Failed or regressed actions enter `ROLLBACK_PENDING` (creating an explicit `esa_rollback_records` entry); `COMPENSATION_FAILED` freezes automation on the affected `workload_id` and pages operators.

---

## 12. Cognitive Feedback and Controlled Learning

`VERIFIED`, `ROLLED_BACK`, and `COMPENSATION_FAILED` outcomes emit `OutcomeEvaluationRecord`s into `PostgresPaymentMemoryStore` (scoped by `merchant_id` / `System`). Agents may update episodic/semantic memory only through governed verification gates and **never** modify `PolicyEngine`, `RiskClassificationEngine`, `Intent.constraints`, or `CallerIdentity` permissions.

---

## 13. Database Design

Supersedes the unwired `StateStore` (`crates/esa-state/src/store.rs`) `action_executions` and `audit_events` stubs.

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
    esa_state_checkpoints ||--o{ esa_action_executions : "anchors"
```

### Key Integrity Corrections
- **`esa_action_proposals`:** Uses `UNIQUE(merchant_id, proposal_idempotency_key)` (NOT NULL scoped key; avoids weak `(proposal_hash, state_version, created_at)` dedup and avoids PostgreSQL multi-NULL `UNIQUE` pitfalls).
- **`esa_approval_decisions`:** `BEFORE INSERT` trigger `trg_enforce_approval_sod` enforces `approver_user_id <> proposal.requester_user_id` and `approver_auth_type <> 'api_key'` across tables.
- **`esa_action_executions`:**
  - `approval_id UUID UNIQUE REFERENCES esa_approval_requests(approval_id)` prevents approval replay (note: PostgreSQL allows multiple `NULL`s for non-approval L5 paths).
  - `execution_idempotency_key VARCHAR(255) NOT NULL UNIQUE` guarantees idempotency for **both** L4 (human-approved) and future L5 (non-approval) execution paths!
  - `lease_expires_at TIMESTAMPTZ` enables deterministic crash/timeout reconciliation.
- **`esa_state_checkpoints`:** Stores `checkpoint_id`, `workload_id`, `state_version`, `state_json`, `source` (`'startup' | 'pre_exec' | 'reconciled'`), `created_at`.

---

## 14. API Contracts (Proposed — Not Implemented)

All routes under `/api/v1/ops/*` require `CallerIdentity`:
- `POST /api/v1/ops/proposals` (`ops:propose`, `Idempotency-Key`, server-derives `merchant_id`, `risk_tier`, `policy_verdict`, `proposal_hash`)
- `GET /api/v1/ops/approvals/:approval_id` (`ops:read` / `ops:approve`, tenant-scoped)
- `POST /api/v1/ops/approvals/:approval_id/decision` (`ops:approve`, human-only, SoD enforced, `Idempotency-Key`)
- `POST /api/v1/ops/approvals/:approval_id/cancel` (requester/admin; returns `CANCELLED` if pre-dispatch, or `CANCEL_REQUESTED` with reconciliation status if post-dispatch — never promises guaranteed reversal after dispatch)
- `POST /api/v1/ops/approvals/:approval_id/execute` (`ops:execute`, `Idempotency-Key`)
- `GET /api/v1/ops/executions/:execution_id` & `GET /api/v1/ops/executions/:execution_id/evidence` (`ops:read`, tenant-scoped)
- `GET /api/v1/ops/audit` (`audit:read` / `admin`, paginated, tenant-scoped)

### Corrected Example Payload
```json
// POST /api/v1/ops/proposals -> 201 Created
// Server-derived fields; proposal_hash uses RFC 8785 JCS SHA-256 over canonical envelope
{
  "proposal_id": "9f1c2e3a-0001-4b2a-9c3d-112233445566",
  "canonicalization": "rfc8785-jcs-sha256-v1",
  "proposal_hash": "sha256:EXAMPLE_RFC8785_CANONICAL_PROPOSAL_HASH_NOT_COMPUTED",
  "merchant_id": "merchant_sandbox_01",
  "risk_tier": "TIER_2_APPROVAL_REQUIRED",
  "policy_verdict": "REQUIRES_APPROVAL",
  "approval_id": "a1b2c3d4-0002-4e5f-8a9b-665544332211",
  "status": "AWAITING_HUMAN_APPROVAL",
  "expires_at": "2026-11-30T16:30:00Z"
}
```

---

## 15. Threat Model (Expanded)

Covers all Rev 1 threats plus:
- **Legacy Orchestrator Bypass:** `EsaOrchestrator::run_cycle()` calling `execute_with_verdict()` directly -> prevented by Lockdown Prerequisite & `ActionGateway` authorization gate.
- **Post-Dispatch Crash / Blind Retry:** Process crashes after external dispatch -> prevented by Tx 1 `EXECUTING` intent, `execution_idempotency_key`, and `EXECUTION_UNKNOWN -> RECONCILIATION_REQUIRED` status lookup.
- **API-Key / Self-Approval:** Compromised API key or same user approving own request -> prevented by human-only `auth_type` check + PostgreSQL `BEFORE INSERT` SoD trigger.
- **Client-Forged Risk/Merchant:** Client submits `risk: "LOW"` or another `merchant_id` -> prevented by server-derived fields from `CallerIdentity` + `RiskClassificationEngine`.

---

## 16. Testing and Bounded Autonomy Promotion Criteria

1. **Beyond 0/650:** Zero failures in 650 trials yields only a ~0.46% 95% upper bound (rule of three) and trials sharing scenarios/seeds are correlated.
2. **Multi-Dimensional Evaluation:** Require scenario-level breakdowns and confidence intervals across: scenario diversity (L1–L8), public vs. hidden seed separation, distribution shifts (L5), adversarial/corrupted telemetry (L6–L7), prompt injection, invalid approvals, stale state/policy drift, concurrent requests, provider timeouts, partial execution, rollback/reconciliation failures, and long-horizon cascades (L8), segmented by `ActionType` and `risk_tier`.
3. **No Auto-Promotion:** Passing simulation benchmarks never auto-enables live execution. Promotion to L5 requires explicit human sign-off, an operational **kill switch** (`ESA_AUTONOMY_KILL_SWITCH`), and a documented rollback-to-L4/safe-mode procedure. Quantitative thresholds requiring empirical calibration remain open decisions.

---

## 17. Incremental Implementation Roadmap (Proposed Work Packages)

**Mandatory Prerequisite (WP-5.0 Lockdown):** Gate `EsaOrchestrator::run_cycle()` and `ActionGateway::execute_with_verdict()` so legacy paths cannot bypass `HumanApprovalEngine` outside isolated simulations.

| WP | Objective | Dependencies | Reuse & New | DB / API Impact | Key Acceptance Criteria & Non-Goals |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **WP-5.1** | Policy & Verifier Hardening + Lockdown | **Prereq Lockdown** | Reuse `PolicyEngine`, `DecisionVerifier`, `ActionType`; add `policy_version()`, `state_version` on `RestartWorkload`/`Rollback`, real `verify_resource_limits`, RFC 8785 JCS hash. | None (crates: `esa-core`, `esa-policy`, `esa-runtime`). | Legacy `run_cycle()` blocked from live execution; strict OCC across all variants; unit/integration tests pass. *Non-goal:* no live infra adapter. |
| **WP-5.2** | Durable Audit, Checkpoints & State Recovery | `WP-5.1` | Reuse `AuditRecord` hash chain; supersede unwired `StateStore` (`store.rs`) with `esa_durable_audit_events` + `esa_state_checkpoints` + reconciliation scanner. | DB: `esa_durable_audit_events`, `esa_state_checkpoints`. | Restart preserves `verify_chain()`, reconstructs `StateFabric`, detects drift, fails closed on DB outage. *Non-goal:* no payment ledger changes. |
| **WP-5.3** | Risk Classifier & Human Approval Engine | `WP-5.1`, `WP-5.2` | Reuse `CallerIdentity`, `Intent`; add `RiskClassificationEngine`, `HumanApprovalEngine`, `trg_enforce_approval_sod` DB trigger. | DB: `esa_action_proposals`, `esa_risk_assessments`, `esa_approval_requests`, `esa_approval_decisions`. | Server-derived metadata, RFC 8785 hash binding, human-only SoD trigger, replay/expiry/tenant tests pass. *Non-goal:* no self-approval flag. |
| **WP-5.4** | Governed `ActionGateway::execute_approved` & Reconciliation | `WP-5.2`, `WP-5.3` | Reuse `ActionGateway`, `StateFabric` snapshots; add Digital Twin adapter, `esa_action_executions`, `esa_rollback_records`, `EXECUTION_UNKNOWN` reconciler. | DB: `esa_action_executions`, `esa_rollback_records`. | Single-use claim, commit-time revalidation, crash-after-dispatch reconciliation, `COMPENSATION_FAILED` workload freeze. *Non-goal:* no `kube-rs` live mutations. |
| **WP-5.5** | Execution Verification & Cognitive Feedback | `WP-5.4` | Reuse `EffectMeasurement`, `PostgresPaymentMemoryStore`; add `ExecutionVerificationEngine`. | DB: `esa_execution_verifications`. | Confirmed external execution requires observed effect verification; feedback never mutates policies. *Non-goal:* no auto-policy edits. |
| **WP-5.6** | Ops Approval APIs & Operator UI | `WP-5.3`, `WP-5.4`, `WP-5.5` | Reuse `api_keys`, `ApiClient`; add `/api/v1/ops/*` (`ops:*` scopes) & `ApprovalsView.tsx`. | API: `/api/v1/ops/*`; UI: Approval Queue. | Full E2E approve/reject/cancel/execute/reconcile/audit tests pass; checkout/payments unaffected. *Non-goal:* no financial ops. |
| **WP-5.7** | Bounded Autonomy Evaluation & Promotion Gate | `WP-5.5`, `WP-5.6` | Reuse `SafetyTestRunner`, `ESA-RBench`, `PostgresBenchmarkStore`. | Config: kill switch & L5 promotion gate. | Multi-dimensional CI evaluation per action/tier, kill-switch & rollback-to-L4 tests pass. *Non-goal:* no automatic L5 promotion. |

---

## 18. Phase 5 Invariant Checklist & Acceptance Criteria

- [ ] **Lockdown:** Legacy `EsaOrchestrator::run_cycle()` cannot bypass `HumanApprovalEngine` outside isolated simulations.
- [ ] **Server-Derived Integrity:** `merchant_id`, `risk_tier`, `policy_verdict`, and `proposal_hash` (RFC 8785 JCS) are server-computed and revalidated at execution time.
- [ ] **Human-Only SoD:** Only non-API-key human identities approve; `approver != requester` enforced in all environments via PostgreSQL trigger.
- [ ] **Uncertain Execution Safety:** Post-dispatch crashes/timeouts enter `EXECUTION_UNKNOWN -> RECONCILIATION_REQUIRED` and never blindly retry.
- [ ] **Revocation Honesty:** Post-dispatch cancellation enters `CANCEL_REQUESTED` + reconciliation, never claiming guaranteed reversal.
- [ ] **Durable Audit & Fail-Closed:** Pre-exec `EXECUTING` intent and `esa_durable_audit_events` commit before external dispatch; DB failure aborts with zero mutation.
- [ ] **Financial Isolation:** Payment creation/capture/refund/payout/ledger remain 100% excluded from model autonomy.

---

## 19. Resolved Architectural Decisions & Remaining Open Questions

### Resolved Decisions
1. **First Infrastructure Adapter (`WP-5.4`):** Start with an **isolated Digital Twin adapter** behind a trait boundary (`InfraAdapter`). Live Kubernetes (`kube-rs`) or production route-weight mutations remain a separately gated future extension that never exposes credentials to cognitive agents.
2. **Self-Approval:** **Prohibited in all environments.** Local/dev simulations use separate test operator identities; `ESA_ALLOW_SELF_APPROVAL=true` is rejected.
3. **Execution Reconciliation:** Uses **adapter-specific timeouts and execution leases** (`lease_expires_at`), provider idempotency keys (`execution_idempotency_key`), provider status lookup where supported, background reconciliation ownership, escalation to human operators for `EXECUTION_UNKNOWN` / providers lacking status lookup, and configuration-driven operational defaults.

### Remaining Open Questions
1. **Empirical Calibration Thresholds:** Exact per-scenario confidence interval bounds and acceptable human-intervention rates for L5 promotion require empirical calibration during `WP-5.7`.
2. **Step-Up Auth Mechanism:** Whether Tier 3 step-up authentication uses short-lived Supabase JWT `amr`/`auth_time` claims or a dedicated secondary confirmation challenge.

---

## 20. Explicit Known Limitations

- **No Runtime Autonomy Implemented Yet:** This document is a design blueprint only; `EsaOrchestrator::run_cycle()`, `PolicyEngine`, `DecisionVerifier`, and `ActionGateway` remain unmodified on `main` (`16785cd`).
- **In-Memory `AuditStore` & `StateFabric`:** Until `WP-5.2` lands, `AuditStore` and `StateFabric` remain in-memory.
- **No Financial Autonomy:** Payment operations remain permanently excluded from `ActionType` and `ActionGateway`.
