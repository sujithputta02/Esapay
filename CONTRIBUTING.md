# Contributing
Short guide for contributors and reviewers.

## Your first contribution

You can contribute without understanding every subsystem. Choose one small, verifiable task:

- [Check whether the setup instructions work from a clean checkout](https://github.com/sujithputta02/Esapay/issues/13)
- [Add deterministic failure-injection coverage](https://github.com/sujithputta02/Esapay/issues/14)
- [Document safe SDK timeout handling](https://github.com/sujithputta02/Esapay/issues/15)

### Suggested workflow

1. Read the issue and comment with your intended approach, especially before changing payment or safety behavior.
2. Fork the repository and create a focused branch.
3. Keep the change small; include a test or clear reproduction steps when practical.
4. Run the relevant checks and state exactly what you ran in the pull request.
5. Explain limitations and unverified behavior honestly. Do not include credentials or run tests against live payment systems.

Found something unexpected? Open an issue with your OS, setup steps, expected behavior, actual behavior, and redacted logs. Feedback about usability, architecture, security boundaries, and benchmark reproducibility is welcome.

---

## Development setup (verified)

Prerequisites: Rust toolchain (edition 2021, MSRV 1.70+), [Bun](https://bun.sh/) (for `frontend/`), Python 3 with `pytest` (for `arc_reasoner/`), and optionally PostgreSQL (`DATABASE_URL`) for DB-backed integration tests and [Ollama](https://ollama.com/) for local LLM diagnosis.

1. `cp .env.example .env`
2. `cargo fmt --all -- --check`
3. `cargo clippy --workspace --all-targets -- -D warnings`
4. `cargo test --workspace`
5. `cargo run --bin esa-api` (starts control plane on `http://localhost:8080`)
6. Frontend dashboard:
   ```bash
   cd frontend
   bun install
   bun test && bun run build && bun run lint
   bun run dev
   ```
7. Python ESA-RBench suite:
   ```bash
   python3 -m pytest arc_reasoner/tests/ -q
   ```

> **Note:** Postgres-backed tests (`esa-api`, `esa-state`, `esa-agents`) skip or use in-memory fallbacks when `DATABASE_URL` is unset; set `DATABASE_URL=postgres://esa@localhost:5432/esa_db` to exercise real PostgreSQL persistence and migrations.

## Code structure & tests per crate

Rust workspace under `crates/`:

| Crate | Purpose | Targeted test command |
|---|---|---|
| `esa-core` | Domain types, actions, provider traits, audit chain | `cargo test -p esa-core` |
| `esa-state` | `StateFabric`, OCC versioning, webhook store | `cargo test -p esa-state` |
| `esa-policy` | `PolicyEngine`, `DecisionVerifier`, `SafetyTestRunner` | `cargo test -p esa-policy` |
| `esa-agents` | 4-agent loop, ZeroGPU client, memory & privacy | `cargo test -p esa-agents` |
| `esa-gateway` | `ActionGateway` execution & rollback | `cargo test -p esa-gateway` |
| `esa-runtime` | `EsaOrchestrator` runtime loop | `cargo test -p esa-runtime` |
| `esa-api` | HTTP/WS API, benchmark harness, Postgres store | `cargo test -p esa-api` |
| `esa-razorpay` | Razorpay test-mode adapter & webhooks | `cargo test -p esa-razorpay` |
| `esa-cashfree` | Cashfree sandbox adapter & webhooks | `cargo test -p esa-cashfree` |
| `esa-payu` | PayU test adapter & verification | `cargo test -p esa-payu` |
| `esa-telemetry` | Telemetry ingestion & metrics | `cargo test -p esa-telemetry` |
| `esa-cli` | Native CLI binary | `cargo test -p esa-cli` |

See [docs/architecture.md](docs/architecture.md).

## Commit style

Use [Conventional Commits](https://www.conventionalcommits.org/) matching the repository history:

- `feat(scope): short summary` (e.g., `feat(esa-policy): add stale-state regression test`)
- `fix(scope): short summary` (e.g., `fix(esa-api): redact nested hidden seeds`)
- `docs(scope): short summary`
- `chore(scope): short summary`

## Pull request checklist

- No secrets, API keys, or live payment credentials in commits
- Format and lint pass: `cargo fmt --all -- --check` and `cargo clippy --workspace --all-targets -- -D warnings`
- Workspace tests pass: `cargo test --workspace`
- Frontend checks pass if touched: `cd frontend && bun test && bun run build && bun run lint`
- Python tests pass if touched: `python3 -m pytest arc_reasoner/tests/ -q`
- No inflated production or compliance claims; update [docs/claims.md](docs/claims.md) when adding measurable claims

## Where to ask questions

- **Bug reports, scenarios, and docs fixes:** Open a [GitHub Issue](https://github.com/sujithputta02/Esapay/issues/new/choose) using the matching template.
- **Design questions & feedback:** Comment on an existing issue or open a question issue on `sujithputta02/Esapay`.
- **Security vulnerabilities:** **Do not** open a public issue — follow [SECURITY.md](SECURITY.md) for private advisory reporting.

## GitHub label taxonomy

| Label | Purpose |
|---|---|
| `good first issue` | Self-contained starter tasks (e.g. `#13`, `#14`, `#15`) |
| `help wanted` | Community contributions welcome |
| `scenario` | New Digital Twin or ESA-RBench failure scenarios |
| `safety` | PolicyEngine, DecisionVerifier, ActionGateway, or SafetyTestRunner |
| `docs` | Documentation, setup guides, and claims alignment |
| `benchmark` | Benchmark harness, ablations, and reproducibility |

## Running benchmarks

```bash
make benchmark-quick
make benchmark
```

Document results in `benchmarkreport.md` and raw JSON — keep [docs/claims.md](docs/claims.md) consistent.

## Adding scenarios

1. Add entry to `benchmarks/scenarios/taxonomy.yaml`
2. Implement applicator in `crates/esa-api/src/benchmark.rs`
3. Extend harness loop in `benchmark_harness.rs`
4. Document in `benchmarks/scenarios.md`

## Pull request expectations

- No secrets in commits
- No inflated production / compliance claims in README
- Update [claims.md](docs/claims.md) when adding measurable claims
- Tests pass: `cargo test --workspace`

## Documentation

Engineering docs live in `docs/` — see [docs/README.md](docs/README.md).
