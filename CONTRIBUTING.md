# Contributing

Short guide for contributors and reviewers: **try in 2 minutes, run in 15 minutes, ship your first PR in one evening.**

## Onboarding Tiers

### Tier 0 — Try the CLI & Live Render API (~2 minutes, zero repo clone)

```bash
npx -y esapay-cli@1.0.6 health
npx -y esapay-cli@1.0.6 gateways
```

*(Note: `audit verify` and authenticated endpoints require an `ESA_API_KEY`; without one, `esapay-cli` fails closed rather than printing fabricated results.)*

### Tier 1 — Run API + Dashboard Locally with Simulated Rails (~15 minutes, no Ollama/Postgres/k8s required)

Option A — Docker Compose (minimal single-container stack):

```bash
docker compose -f docker-compose.minimal.yml up --build
```

Option B — Native Rust + Bun (`make dev`):

```bash
cp .env.example .env
make dev
```

Both options start `esa-api` with `ESA_ENABLE_SIMULATED_CHECKOUT=true`, `ESA_PAYMENT_MODE=sandbox`, and `KUBERNETES_ENABLED=false`, serving:
- **Command Center Dashboard:** `http://localhost:8080/`
- **Health Endpoint:** `http://localhost:8080/health` (`{"service":"esa-api","status":"healthy"}`)

Or open the repo in **GitHub Codespaces** using [`.devcontainer/devcontainer.json`](.devcontainer/devcontainer.json) (Rust, Node 20, Bun, Python 3.11 pre-configured).

### Tier 2 — Full Stack Verification (Postgres / Python / Frontend) (~20–30 minutes)

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cd frontend && bun install && bun test && bun run build && bun run lint
python3 -m pytest arc_reasoner/tests/ -q
```

> **Note:** Postgres-backed tests (`esa-api`, `esa-state`, `esa-agents`) skip or use in-memory fallbacks when `DATABASE_URL` is unset; set `DATABASE_URL=postgres://esa@localhost:5432/esa_db` to exercise real PostgreSQL persistence and migrations.

---

## Safe Areas for First PR vs. Maintainer Review Required

### Safe Areas for Your First PR
- **Failure & benchmark scenarios:** `benchmarks/scenarios/`, `arc_reasoner/esa_rbench/`
- **SDK examples & docs:** `sdk/typescript/examples/`, `sdk/python/examples/`, `docs/`
- **Frontend UI & tests:** `frontend/src/__tests__/`, `frontend/src/pages/`
- **CLI tests & UX:** `packages/esa-cli/test/`

### Maintainer Review Required (Safety-Critical Paths)
- **`crates/esa-policy/`** (`PolicyEngine`, `DecisionVerifier`, `SafetyTestRunner`)
- **`crates/esa-gateway/`** (`ActionGateway`, snapshot/rollback, OCC commit validation)
- **`crates/esa-core/`** (`AuditStore`, payment state transitions)
- **`crates/esa-runtime/`** (`EsaOrchestrator` execution-path lockdown)

Do not weaken safety invariants, bypass deterministic checks, or add real-money credentials.

---

## Crate Map & Good First Tasks

| Crate | What It Does | Good First Task | Test Command |
|---|---|---|---|
| `esa-core` | Domain types, typed `ActionType`, `PaymentProvider` trait, SHA-256 `AuditStore` | Add serialization or validation unit test | `cargo test -p esa-core` |
| `esa-state` | In-memory `StateFabric` with OCC versioning & Postgres webhook store | Add state-version / snapshot edge-case test | `cargo test -p esa-state` |
| `esa-policy` | Deterministic `PolicyEngine`, `DecisionVerifier`, `SafetyTestRunner` | *(Maintainer review)* Add negative boundary test | `cargo test -p esa-policy` |
| `esa-agents` | 4-agent loop, `FluidReasonerClient`, `OllamaClient`, privacy redaction | Add privacy redaction pattern test | `cargo test -p esa-agents` |
| `esa-gateway` | Sole mutation `ActionGateway` with fail-closed snapshot & rollback | *(Maintainer review)* Audit rollback edge cases | `cargo test -p esa-gateway` |
| `esa-runtime` | `EsaOrchestrator` advisory/simulation runtime loop | Add cycle-event observability test | `cargo test -p esa-runtime` |
| `esa-api` | Axum HTTP/WS server, `PostgresBenchmarkStore`, benchmark harness | Add scenario fixture or endpoint validation test | `cargo test -p esa-api` |
| `esa-razorpay` | Razorpay test-mode adapter & HMAC-SHA256 webhook verification | Add webhook payload normalization test | `cargo test -p esa-razorpay` |
| `esa-cashfree` | Cashfree sandbox adapter & timestamped webhook verification | Add status mapping unit test | `cargo test -p esa-cashfree` |
| `esa-payu` | PayU test adapter, SHA-512 form hash, PostService verification | Add reverse-hash verification test | `cargo test -p esa-payu` |
| `esa-telemetry` | Telemetry ingestion & metric structures | Add metric aggregation test | `cargo test -p esa-telemetry` |
| `esa-cli` | Native Rust CLI binary (`esa`) | Add CLI argument parsing test | `cargo test -p esa-cli` |

See [docs/architecture.md](docs/architecture.md) and [docs/walkthrough.md](docs/walkthrough.md).

---

## Starter Issues & Workflow

Browse open starter issues: [good first issues](https://github.com/sujithputta02/Esapay/issues?q=is%3Aissue+is%3Aopen+label%3A%22good+first+issue%22) (including `#13`, `#14`, `#15`).

1. Comment on the issue to claim it and share your intended approach.
2. Fork the repository and create a focused branch.
3. Keep the change small; include a test or reproduction steps.
4. Run the crate/frontend/CLI checks you touched and paste exact results in the PR.
5. Never commit secrets or test against live payment systems.

## Commit Style

Use [Conventional Commits](https://www.conventionalcommits.org/):
- `feat(scope): short summary`
- `fix(scope): short summary`
- `docs(scope): short summary`
- `chore(scope): short summary`

## Pull Request Checklist

- No secrets, API keys, or live payment credentials in commits
- Format and lint pass: `cargo fmt --all -- --check` and `cargo clippy --workspace --all-targets -- -D warnings`
- Workspace tests pass: `cargo test --workspace`
- Frontend checks pass if touched: `cd frontend && bun test && bun run build && bun run lint`
- Python tests pass if touched: `python3 -m pytest arc_reasoner/tests/ -q`
- No inflated production or compliance claims; update [docs/claims.md](docs/claims.md) when adding measurable claims

## Where to Ask Questions

- **Bug reports, scenarios, and docs fixes:** Open a [GitHub Issue](https://github.com/sujithputta02/Esapay/issues/new/choose).
- **Security vulnerabilities:** **Do not** open a public issue — follow [SECURITY.md](SECURITY.md) for private advisory reporting.

## GitHub Label Taxonomy

| Label | Purpose |
|---|---|
| `good first issue` | Self-contained starter tasks |
| `help wanted` | Community contributions welcome |
| `scenario` | New Digital Twin or ESA-RBench failure scenarios |
| `safety` | `PolicyEngine`, `DecisionVerifier`, `ActionGateway`, or `SafetyTestRunner` |
| `docs` | Documentation, setup guides, and claims alignment |
| `benchmark` | Benchmark harness, ablations, and reproducibility |
