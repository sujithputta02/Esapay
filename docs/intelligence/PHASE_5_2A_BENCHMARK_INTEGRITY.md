# ESAPay — Phase 5.2a Implementation Report: Digital Twin Benchmark Integrity, Reproducibility & Persistence

**Branch:** `feat/phase-5.2a-benchmark-integrity`  
**Base:** `origin/main` (`bb30d2bbd4d44932bba824a589d4529049584eb9`)  
**Status:** Implemented & Verified

---

## 1. Gap-to-Fix Summary

| Phase 4 Blocker | Resolution | Implementation Files |
| :--- | :--- | :--- |
| Hardcoded KPIs & JSON export in `BenchmarksView` | Replaced all static numbers and fabricated exports with live `ApiClient` queries (`/api/v1/benchmark/latest`, `/api/v1/benchmark/runs`, `/api/v1/benchmark/ablations`, `/api/v1/safety/latest`) plus loading/empty/error states and `"Unavailable"` labels. | `frontend/src/pages/BenchmarksView.tsx`, `frontend/src/lib/api.ts`, `frontend/src/lib/benchmarks.ts` |
| Static Python ablation list in `esa_rbench/runner.py` | Replaced hardcoded 7-dict list with `AblatedB2Controller` + real `run_single_rollout()` episodes across equivalent scenarios/seeds, explicit failure tracking, mean/std/p95 dispersion, and hidden-seed redaction. | `arc_reasoner/esa_rbench/runner.py` |
| Volatile in-memory `last_benchmark` / `last_ablation` | Added `PostgresBenchmarkStore` with versioned tables (`esa_benchmark_schema_migrations`, `esa_benchmark_runs`, `esa_benchmark_episodes`, `esa_benchmark_ablations`), transactional finalization, pagination, and fail-closed DB persistence. | `crates/esa-api/src/benchmark_store.rs`, `crates/esa-api/src/main.rs` |
| Missing `SafetyTestRunner` execution surface | Implemented **Option B (Protected Admin Endpoint)**: `POST /api/v1/safety/run` and `GET /api/v1/safety/latest` requiring `caller.is_admin()`, concurrency lock (`benchmark_running`), 30s timeout, `AuditStore` logging, and PostgreSQL persistence. | `crates/esa-api/src/main.rs` |

---

## 2. Persistence & Reproducibility Schema

- **`esa_benchmark_runs`**: Stores `run_id`, `run_kind` (`comparison` | `harness` | `ablation` | `safety`), `status` (`queued` | `running` | `completed` | `partial` | `failed` | `cancelled`), `scenario`, `suite_name`, `suite_version`, `git_commit_sha`, `repo_version`, `seed_classification`, `seeds_json` (public seeds only), `controller_config`, `model_provider`, `model_revision`, `planned_episodes`, `completed_episodes`, `failed_episodes`, `reproducibility_status`, `aggregate_metrics`, `raw_payload`, `failure_reason`, `initiated_by`, `started_at`, `completed_at`.
- **`esa_benchmark_episodes`**: Stores per-episode `scenario`, `controller`, `seed`, `is_hidden_seed`, `status`, `metrics_json`, `failure_reason`. API responses redact `seed` (`None`) whenever `is_hidden_seed == true`.
- **`esa_benchmark_ablations`**: Stores per-variant `variant`, `description`, `status`, `sample_count`, `metrics_json`, `failure_reason`.

---

## 3. SafetyTestRunner Execution Decision (Option B)

We chose **Option B (Protected Admin Endpoint)** over CI-only execution because ESAPay already provides `api_keys::authenticate_caller`, `caller.is_admin()`, `benchmark_running` `AtomicBool`, and `AuditStore`:
- `POST /api/v1/safety/run` rejects unauthenticated (`401`) and non-admin merchant callers (`403`).
- Concurrent runs return `409 Conflict`; execution is bounded by a 30-second timeout.
- Every run appends an `AuditRecord` (`SAFETY_VERIFICATION_RUN`) to `AuditStore` and persists the report to `esa_benchmark_runs` (`run_kind = 'safety'`).
- `SafetyTestRunner` executes exclusively against isolated in-memory `StateFabric` / `ActionGateway` instances and never touches payment ledger tables or live PSP adapters.

---

## 4. Known Limitations

- In unit-test configurations where PostgreSQL is not configured (`benchmark_store: None`), `GET /api/v1/benchmark/runs` returns an empty list and `POST /api/v1/benchmark/run` falls back to `last_benchmark` for non-DB test compatibility; in any PostgreSQL-configured deployment, all benchmark reads and writes are strictly PostgreSQL-backed and fail closed on DB errors.
- `run_benchmark_harness` continues to write optional local files under `benchmarks/` in addition to PostgreSQL persistence.
