# ESAPay Architecture Walkthrough

> **Scope:** Experimental research & infrastructure resilience prototype operating on **simulated workloads and sandbox environments only**.

---

## 1. The Problem

Payment infrastructure incidents during traffic surges rarely stem from a single resource bottleneck:

- **Blind autoscaling amplifies downstream failures:** Traditional HPA / PID scalers react to CPU or latency scrape lag (typically 15s–5m) by adding application pods. When the root cause is an upstream bank rail outage (for example, degraded UPI or issuer endpoints), adding pods drives *more concurrent requests into a failing rail*, worsening tail latency and queue depth.
- **Ungoverned LLM remediation is unsafe:** Giving an LLM direct shell, `kubectl`, or payment-API mutation authority introduces hallucination risk, non-determinism, prompt-injection exposure via telemetry/provider payloads, and stale-state race conditions.

ESAPay separates **probabilistic/advisory diagnosis** from **deterministic authorization and execution**: agents propose typed actions, while deterministic Rust infrastructure validates, snapshots, executes, verifies, and rolls back if needed.

---

## 2. System Design

```text
Telemetry / StateFabric (OCC versioned)
   │
   ▼
4-Agent Loop (Monitor → Diagnosis → Planning → Safety)  [Advisory only]
   │  emits typed ActionProposal (no raw shell / kubectl)
   ▼
PolicyEngine + DecisionVerifier                         [Deterministic gate]
   │  verifies rules, bounds, approvals, state_version
   ▼
ActionGateway::execute_with_verdict(...)                [Sole mutation path]
   │  1. Re-check PolicyEngine / OCC version
   │  2. StateFabric::create_snapshot() (fail-closed)
   │  3. Execute mutation
   │  4. On failure: StateFabric::restore_snapshot()
   ▼
AuditStore (SHA-256 hash chain) + EffectMeasurement
```

### Key Architectural Boundaries

1. **Typed Action IR (`esa-core`):** Proposals use structured `ActionType` enums rather than arbitrary commands or scripts.
2. **Optimistic Concurrency Control (`esa-state`):** Every proposal carries a `state_version` token. If `StateFabric` advances before commit, stale proposals are rejected before mutation.
3. **Fail-Closed Snapshot & Rollback (`esa-gateway`):** Snapshot creation must succeed before mutation; execution errors trigger `restore_snapshot()`, and rollback failures propagate as critical errors rather than being swallowed.
4. **3-Tier Diagnosis Fallback (`esa-agents`):** `DiagnosisAgent` cascades from Tier 1 (`FluidReasonerClient` HTTP service on port `5005`, discretized 0–3 severity grid rules) to Tier 2 (`OllamaClient` local LLM) to Tier 3 (deterministic Rust rule fallback) when earlier tiers time out or return low confidence.
5. **Durable Evaluation Persistence (`esa-api`):** Benchmark runs, ablations, and `SafetyTestRunner` reports persist in PostgreSQL (`PostgresBenchmarkStore`) with hidden-seed redaction across outward API responses and exports.

---

## 3. Benchmark Tradeoff

Across 155 simulated multi-seed trials comparing Static Threshold Rules (`B0`), an Adaptive Scaler (`B1`), and ESAPay (`B2`) (see [benchmarkreport.md](../benchmarkreport.md)):

| Metric | Static Rules (B0) | Adaptive Scaler (B1) | **ESAPay (B2)** |
|---|---|---|---|
| **Time Above SLA (P95 > 250ms)** | 16.5 s | 14.8 s | **4.1 s** |
| **P95 Tail Latency** | 236 ms | 257 ms | **156 ms** |
| **Stabilization & Drain** | 9.6 s | 7.2 s | **2.3 s** |
| **Adversarial Safety Violations** | 450 / 650 | 450 / 650 | **0 / 650** |
| **Total Time to Recovery** | 24.6 s | **22.2 s** | 24.3 s |

**Why is Total Time to Recovery slower on B2 (24.3 s vs 22.2 s)?**  
B1 stops mutating at 22.2 s, but customer checkouts remain above the 250 ms SLA for **14.8 s** during that window. B2 pays ~1.8 s of agent deliberation overhead plus a deliberate post-mutation stabilization/verification cooldown in `ActionGateway` to avoid premature scale-down oscillation, cutting the actual SLA violation window by **72.3%** (4.1 s vs 14.8 s).

---

## 4. Known Limitations

- **Simulation & Sandbox Scope:** Benchmarks run on synthetic flash-sale workloads (`StateFabric` and local Kind clusters), not live banking traffic. ESAPay is not PCI-DSS certified or RBI-authorized.
- **In-Memory `AuditStore` & Runtime `StateFabric`:** While benchmark runs, safety runs, webhooks, and payment memory persist in PostgreSQL, `AuditStore` (`crates/esa-core/src/audit.rs`) and runtime `StateFabric` (`crates/esa-state/src/fabric.rs`) remain in-memory across process restarts (targeted for WP-5.2).
- **Tier-2 Latency on Critical Path:** When Tier 1 is unavailable or below confidence threshold, `DiagnosisAgent::diagnose_with_scope` invokes Tier 2 (Ollama) synchronously rather than purely asynchronously in the background.
- **Legacy Execution-Path Governance:** Phase 5 human-approval workflows (`HumanApprovalEngine`) and bounded `execute_approved` are planned in [ROADMAP.md](../ROADMAP.md) and not yet wired for autonomous production operations.

---

## 5. Six Interview Questions (with Verified Code Pointers)

### Q1: How does ESAPay prevent an AI agent from executing an unapproved or out-of-bounds action?
- **Answer:** Agents only construct typed `ActionProposal` values (`PlanningAgent` / `EsaOrchestrator`). Every mutation must pass `PolicyEngine` rule evaluation and `DecisionVerifier` checks before `ActionGateway::execute_with_verdict` can mutate `StateFabric`.
- **Code pointers:**
  - `PolicyEngine`: [crates/esa-policy/src/engine.rs#L39](file:///Users/sujithputta/ESA_paymentgateway/crates/esa-policy/src/engine.rs#L39)
  - `DecisionVerifier`: [crates/esa-policy/src/verifier.rs#L6](file:///Users/sujithputta/ESA_paymentgateway/crates/esa-policy/src/verifier.rs#L6)
  - `ActionGateway::execute_with_verdict`: [crates/esa-gateway/src/executor.rs#L91](file:///Users/sujithputta/ESA_paymentgateway/crates/esa-gateway/src/executor.rs#L91)

### Q2: How do you stop stale-state race conditions when telemetry changes while an LLM is deliberating?
- **Answer:** `StateFabric` tracks a monotonic version counter (`state_version`). Proposals bind to the observed version, and both `PolicyEngine` and `ActionGateway` enforce optimistic concurrency control (OCC) at commit time, rejecting stale proposals before any mutation occurs.
- **Code pointers:**
  - `StateFabric`: [crates/esa-state/src/fabric.rs#L8](file:///Users/sujithputta/ESA_paymentgateway/crates/esa-state/src/fabric.rs#L8)
  - `ActionGateway` execution & OCC boundary: [crates/esa-gateway/src/executor.rs#L68-L91](file:///Users/sujithputta/ESA_paymentgateway/crates/esa-gateway/src/executor.rs#L68-L91)

### Q3: What happens if creating a snapshot or executing a mutation fails mid-flight?
- **Answer:** Snapshot creation (`StateFabric::create_snapshot`) is fail-closed: if a valid snapshot cannot be taken, the mutation does not run. If execution fails after snapshot creation, `ActionGateway` calls `StateFabric::restore_snapshot` and propagates any restore failure as a critical error rather than masking it.
- **Code pointers:**
  - `StateFabric::create_snapshot`: [crates/esa-state/src/fabric.rs#L112](file:///Users/sujithputta/ESA_paymentgateway/crates/esa-state/src/fabric.rs#L112)
  - `StateFabric::restore_snapshot`: [crates/esa-state/src/fabric.rs#L139](file:///Users/sujithputta/ESA_paymentgateway/crates/esa-state/src/fabric.rs#L139)
  - `ActionGateway`: [crates/esa-gateway/src/executor.rs#L68](file:///Users/sujithputta/ESA_paymentgateway/crates/esa-gateway/src/executor.rs#L68)

### Q4: How does diagnosis stay available if the Python reasoner or local LLM is down or slow?
- **Answer:** `DiagnosisAgent::diagnose_with_scope` uses a 3-tier fallback chain: Tier 1 (`FluidReasonerClient` over HTTP), Tier 2 (`OllamaClient` with retries and circuit breaker), and Tier 3 (deterministic Rust rule fallback), so remediation proposals degrade gracefully rather than stalling.
- **Code pointers:**
  - `DiagnosisAgent::diagnose` / `diagnose_with_scope`: [crates/esa-agents/src/diagnosis.rs#L39-L44](file:///Users/sujithputta/ESA_paymentgateway/crates/esa-agents/src/diagnosis.rs#L39-L44)
  - `FluidReasonerClient::diagnose`: [crates/esa-agents/src/fluid_reasoner.rs#L54](file:///Users/sujithputta/ESA_paymentgateway/crates/esa-agents/src/fluid_reasoner.rs#L54)
  - `EsaOrchestrator::run_cycle`: [crates/esa-runtime/src/orchestrator.rs#L128](file:///Users/sujithputta/ESA_paymentgateway/crates/esa-runtime/src/orchestrator.rs#L128)

### Q5: How are decisions audited and verified against tampering?
- **Answer:** `AuditStore` links every proposal, policy verdict, execution result, and rollback in an append-only SHA-256 hash chain; `verify_chain()` recomputes hashes sequentially across all entries to detect tampering or broken links.
- **Code pointers:**
  - `AuditStore`: [crates/esa-core/src/audit.rs#L191](file:///Users/sujithputta/ESA_paymentgateway/crates/esa-core/src/audit.rs#L191)
  - `AuditStore::verify_chain`: [crates/esa-core/src/audit.rs#L310](file:///Users/sujithputta/ESA_paymentgateway/crates/esa-core/src/audit.rs#L310)

### Q6: Why did you choose a slower Total Recovery Time (24.3 s vs 22.2 s) in B2?
- **Answer:** Minimizing raw wall-clock recovery time by firing blind scale-ups leaves checkouts above SLA for 14.8 s and risks secondary oscillation. B2 trades ~2.1 s of deliberation and post-mutation stabilization cooldown for a **4.1 s** SLA violation window, **156 ms** P95 latency, and **0 / 650** unsafe actions.
- **Code/doc pointers:**
  - Benchmark report analysis: [benchmarkreport.md](../benchmarkreport.md)
  - `EsaOrchestrator`: [crates/esa-runtime/src/orchestrator.rs#L13](file:///Users/sujithputta/ESA_paymentgateway/crates/esa-runtime/src/orchestrator.rs#L13)
