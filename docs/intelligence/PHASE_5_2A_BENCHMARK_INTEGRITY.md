# ESAPay — Phase 5.2a Implementation Report: Digital Twin Benchmark Integrity, Reproducibility & Persistence

**Branch:** `feat/phase-5.2a-benchmark-integrity`  
**Base:** `origin/main` (`bb30d2bbd4d44932bba824a589d4529049584eb9`)  
**Status:** Implemented & Verified

---

## 1. Gap-to-Fix Summary

| Phase 4 Blocker / Review Finding | Resolution | Implementation Files |
| :--- | :--- | :--- |
| Hardcoded KPIs & JSON export in `BenchmarksView` | Replaced all static numbers and fabricated exports with live `ApiClient` queries (`/api/v1/benchmark/latest`, `/api/v1/benchmark/runs`, `/api/v1/benchmark/ablations`, `/api/v1/safety/latest`), explicit loading/empty/error states, `"Unavailable"` labels, and `persisted: false` export gating. | `frontend/src/pages/BenchmarksView.tsx`, `frontend/src/lib/api.ts`, `frontend/src/lib/benchmarks.ts` |
| Modeled offsets in Rust `run_ablation_study()` | Removed all fixed-offset synthetic metrics (`+ 15.0`, `+ 42.0`, `+ 28.0`, `+ 35.0`). Executed genuine multi-seed (`DEFAULT_SEEDS`, 5 seeds) rollouts for `B1_adaptive`, `ESA_no_agents`, and `Full_ESA` with computed mean, std, and p95. Marked unimplemented component-level toggles (`ESA_single_agent`, `ESA_no_versioning`, `ESA_no_effect_verification`, `ESA_no_rollback`) explicitly as `not_implemented` (`sample_count: 0`, `avg_p95_ms: None`). | `crates/esa-api/src/benchmark_harness.rs`, `crates/esa-api/src/bin/esa-benchmark.rs`, `crates/esa-api/src/main.rs` |
| Static Python ablation list & discarded CLI output | Replaced static 7-dict list with `AblatedB2Controller` + real `run_single_rollout()` episodes, explicit failure tracking, mean/std/p95 dispersion, and CLI JSON export (`benchmarks/processed/esa_rbench_ablations.json`). | `arc_reasoner/esa_rbench/runner.py` |
| Volatile in-memory `last_benchmark` / `last_ablation` | Added `PostgresBenchmarkStore` with versioned tables (`esa_benchmark_schema_migrations`, `esa_benchmark_runs`, `esa_benchmark_episodes`, `esa_benchmark_ablations`), transactional finalization, pagination, and fail-closed DB persistence. | `crates/esa-api/src/benchmark_store.rs`, `crates/esa-api/src/main.rs` |
| Hidden-seed leakage risk in `raw_payload` | Added centralized recursive `redact_hidden_seeds()` scrubbing `raw_payload`, `episodes[].metrics_json`, `ablations[].metrics_json`, `public_seeds`, `controller_config`, `aggregate_metrics`, and `failure_reason`. | `crates/esa-api/src/benchmark_store.rs` |
| `pkg-<version>` masquerading as Git SHA | Added `crates/esa-api/build.rs` to embed `GIT_COMMIT_SHA` from `git rev-parse HEAD` at build time; `BenchmarkMetadata::from_git_sha` sets `git_commit_sha = "unknown"` and `reproducibility_status = "partial"` if unavailable, keeping `repo_version` separate. | `crates/esa-api/build.rs`, `crates/esa-api/src/benchmark_store.rs` |
| Missing `SafetyTestRunner` execution surface | Implemented **Option B (Protected Admin Endpoint)**: `POST /api/v1/safety/run` and `GET /api/v1/safety/latest` requiring `caller.is_admin()`, concurrency lock (`benchmark_running`), 30s timeout, `AuditStore` logging, and PostgreSQL persistence. | `crates/esa-api/src/main.rs` |

---

## 2. Python vs. Rust Ablation Suites (Distinction)

- **Rust API Ablation Suite (`POST /api/v1/benchmark/ablations` -> `benchmark_harness::run_ablation_study`):** Consumed by the dashboard (`BenchmarksView.tsx`). Executes multi-seed (5 public seeds) controller evaluations on `BENCH-02` against `StateFabric` + `EsaOrchestrator` for `B1_adaptive`, `ESA_no_agents`, and `Full_ESA`, while explicitly marking unimplemented component toggles as `not_implemented`.
- **Python ESA-RBench Ablation Suite (`python3 -m arc_reasoner.esa_rbench.runner --ablations`):** Runs simulated component-level ablations (`Full_ESA`, `ESA_no_Hysteresis`, `ESA_no_ProbeCheck`, `ESA_no_Cap`, `ESA_no_OCC`, `ESA_no_SafetyGate`, `NeuroSymbolic_Only`, `B0_StaticRules`) across L1–L8 scenarios in `PaymentEnvironment` and exports to `benchmarks/processed/esa_rbench_ablations.json`. The dashboard does not claim to display Python-computed ablations.

---

## 3. Persistence, Reproducibility & Audit Limitations

- **PostgreSQL Durability:** `esa_benchmark_runs`, `esa_benchmark_episodes`, and `esa_benchmark_ablations` are durable in PostgreSQL. When `benchmark_store` is configured, `create_run` and `finalize_run` fail closed on DB errors.
- **In-Memory Fallback Limitation:** In non-PostgreSQL unit-test configurations (`benchmark_store: None`), `GET /api/v1/benchmark/latest`, `GET /api/v1/benchmark/ablations`, and `GET /api/v1/safety/latest` explicitly return `"persisted": false`, and `BenchmarksView.tsx` disables persisted-run JSON export.
- **AuditStore Durability Limitation:** `POST /api/v1/safety/run` persists the full `SafetyTestRunner` report durably in `esa_benchmark_runs` (`run_kind = 'safety'`), but the hash-chained `AuditRecord` appended to `crates/esa-core/src/audit.rs` (`AuditStore`) remains in-memory (`"audit_durable": false` in the API response) until Phase 5.2c adds durable PostgreSQL audit-chain persistence.
