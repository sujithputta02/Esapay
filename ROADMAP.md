# ESAPay Roadmap

> **Scope:** ESAPay is an experimental research & infrastructure resilience prototype operating in **simulated workloads and sandbox mode only**.

## Now (Current Baseline)

- **Deterministic Safety Core:** `PolicyEngine`, `DecisionVerifier`, and `ActionGateway` with optimistic concurrency control (OCC), fail-closed snapshot creation, and verified rollback.
- **Phase 4 Digital Twin & Persistence:** PostgreSQL-backed benchmark, ablation, safety-run, webhook, and memory stores; real computed rollouts in `esa-api` and `arc_reasoner/esa_rbench`; hidden-seed redaction across API responses and exports.
- **Legacy Execution-Path Lockdown (WP-5.0):** `EsaOrchestrator` restricted to advisory/simulation modes with typed execution contexts on `ActionGateway`, ensuring unapproved operational mutations fail closed.
- **Open-Source Readiness:** Contributor onboarding (`CONTRIBUTING.md`), security disclosure policy (`SECURITY.md`), issue/PR templates, and good-first-issue onboarding (`#13`, `#14`, `#15`).

## Next (Governed Operations — Phase 5)

- **Policy & Verifier Hardening (WP-5.1):** Expanded deterministic invariants and adversarial regression coverage.
- **Durable Audit & State Reconciliation (WP-5.2):** PostgreSQL-backed append-only hash-chained audit ledger and `StateFabric` checkpoint/reconciliation against external infrastructure state.
- **Human Approval Engine (WP-5.3):** Immutable canonical proposal hashing (RFC 8785), server-derived caller/risk classification, separation-of-duties approval workflow, and expiry/replay protection.
- **Bounded Execution & Verification (WP-5.4):** `ActionGateway::execute_approved(...)` with execution-time policy/state revalidation, uncertain-outcome reconciliation, and post-execution verification.

## Later

- **Bounded Autonomy (L5):** Strictly allowlisted, reversible, low-risk infrastructure operations (never financial mutations) gated behind verified L1–L4 acceptance criteria.
- **Additional Sandbox Provider Adapters:** Extending `PaymentProvider` beyond Razorpay, Cashfree, and PayU test/sandbox adapters.
- **Controlled Outcome Learning:** Feeding verified operational outcomes back into episodic memory without allowing self-modification of safety policies.

## Explicitly Out of Scope

- **Real-Money Processing:** ESAPay is not a production payment processor and must not be used for live financial settlements.
- **PCI-DSS / Regulatory Scope:** ESAPay does not claim PCI-DSS certification, RBI regulatory authorization, or live cardholder data (CHD) storage/processing.
- **AI-Controlled Financial Mutations:** LLM/cognitive agents will never be granted authority to create, capture, refund, or settle payments, modify ledgers, or disable security controls.

## Maintainer Response Expectations

- **Issues & Pull Requests:** Best-effort triage and initial review within **3–5 business days**. Small, focused PRs with verified tests and honest scope notes are reviewed fastest.
- **Good First Issues:** Look for `good first issue` and `help wanted` labels (e.g., `#13`, `#14`, `#15`). Comment on the issue before starting if you want design feedback.
- **Security Reports:** Private advisories submitted via [SECURITY.md](SECURITY.md) are acknowledged within **72 hours**.
