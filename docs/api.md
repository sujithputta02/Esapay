# ESA API

HTTP API served by `esa-api` (Cloud: `https://esapay-api.onrender.com`, Local: `http://localhost:8080`). WebSocket telemetry: `GET /ws/telemetry`.

---

## 🔐 Authentication & API Keys

All programmatic requests to protected endpoints require an ESA API key passed via standard headers:

```http
Authorization: Bearer esa_live_xxxxxxxxxxxxxxxxxxxxxxxx
```
*or*
```http
X-API-Key: esa_live_xxxxxxxxxxxxxxxxxxxxxxxx
```

### Key Environments

| Key Prefix | Environment | Purpose |
|---|---|---|
| `esa_live_` | **Live Production** | Routes to active payment corridors with real transactions |
| `esa_test_` | **Sandbox / Test** | Simulated bank rails & deterministic corridor fault injections |

### Environment Variables Configuration

Both SDKs (Node/TypeScript & Python), the CLI, and the web frontend automatically resolve credentials from standard environment variables:

| Environment Variable | Target / Mode | Sample Value | Description |
|---|---|---|---|
| `ESA_LIVE_API_KEY` | **Live Production** | `esa_live_sec_...` | Production secret key for live corridors |
| `ESA_TEST_API_KEY` | **Sandbox / Test** | `esa_test_demo_...` | Sandbox evaluation key for simulated rails |
| `ESA_API_KEY` | **Universal** | `esa_live_...` or `esa_test_...` | Standard fallback API key |
| `ESA_API_URL` | **Control Plane** | `https://esapay-api.onrender.com` | Base URL of the ESA Control Plane |
| `VITE_ESA_LIVE_API_KEY` | **Frontend (Live)** | `esa_live_sec_...` | Web Command Center Live Mode key |
| `VITE_ESA_TEST_API_KEY` | **Frontend (Test)** | `esa_test_demo_...` | Web Command Center Sandbox Mode key |


### Key Provisioning & Expiration Schedules

API keys can be generated from the **ESA Command Center** with configurable lifespans:
- **`7d`** — 7-Day Temporary Integration Key
- **`30d`** — 30-Day Monthly Development Key
- **`90d`** — 90-Day Quarterly Staging Key
- **`365d`** — 1-Year Production Key
- **`custom`** — Arbitrary duration (1 to 730 days)
- **`forever`** — Never-expiring Enterprise Key

A request without a valid key gets status `401`, and a key without the required scope gets `403`. Most routes return the reason in `error`:
```json
{
  "error": "Authentication required for audit trail: missing authorization header or token"
}
```

The checkout and gateway toggle routes return a code and a message instead:
```json
{
  "error": "unauthorized",
  "message": "Authentication required for checkout: missing authorization header or token"
}
```

### Access and versioned paths

Each route below has an **Access** line. "Simulation enabled" means that the server runs with `ESA_ENABLE_SIMULATED_CHECKOUT=true` or `ESA_PAYMENT_MODE=sandbox`; otherwise these routes return `403`.

Routes under `/api/...` are also available under `/api/v1/...`, except the PayU callbacks and the `/api/payments/cashfree/...` and `/api/payments/payu/...` aliases.

---

### `GET /health`

**Access:** none.

**Purpose:** Liveness check. `/healthz` and `/livez` are aliases.

**Response:** `200`

```json
{ "status": "healthy", "service": "esa-api" }
```

### `GET /ready`

**Access:** none.

**Purpose:** Readiness check, including the database. `/readyz` and `/api/ready` are aliases.

**Response:** `200` when ready, `503` when the database check fails.

---

## Workloads

### `GET /api/workloads`

**Access:** administrator key.

**Purpose:** List all workloads in `StateFabric`.

### `GET /api/workloads/:id`

**Access:** administrator key.

**Purpose:** Single workload by ID.

### `POST /api/workloads`

**Access:** administrator key.

**Purpose:** Create workload (JSON body per `Workload` schema).

---

## Payment & Razorpay

### `POST /api/events/payment`

**Access:** API key.

**Purpose:** Ingest synthetic payment event → workload metrics update.

### `POST /api/razorpay/webhook`

**Access:** no API key; the provider calls this route.

**Purpose:** Razorpay webhook receiver (signature verified when secret configured).

### `GET /api/razorpay/status`

**Access:** none; without a live key the answer is for the sandbox.

**Purpose:** Whether Razorpay adapter is configured and active.

### `POST /api/razorpay/orders`

**Access:** API key with the `payments:write` scope.

**Purpose:** Create Test Mode order for checkout.

### `POST /api/razorpay/verify`

**Access:** API key.

**Purpose:** Validate API key pair against Razorpay.

### `POST /api/razorpay/confirm`

**Access:** API key with the `payments:write` scope.

**Purpose:** Confirm payment after checkout success.

---

## Gateways & checkout

| Route | Purpose | Access |
|---|---|---|
| `GET /api/gateways` | List the payment gateways | API key with the `gateways:read` or `gateways:toggle` scope |
| `POST /api/gateways/:name/toggle` | Turn a gateway on or off | Administrator key, or `gateways:toggle` or `gateways:admin` scope |
| `POST /api/payments/checkout` | Create a checkout through a gateway | API key with the `payments:write` scope |

---

## Cashfree & PayU

These routes are also available under `/api/payments/cashfree/...` and `/api/payments/payu/...`.

| Route | Purpose | Access |
|---|---|---|
| `POST /api/cashfree/webhook` | Cashfree webhook receiver | No API key; the provider calls it |
| `GET /api/cashfree/status` | Adapter status | None |
| `POST /api/cashfree/confirm` | Confirm a payment | API key with the `payments:write` scope |
| `GET /api/cashfree/orders/:order_id` | One order of the calling merchant | API key |
| `POST /api/cashfree/refunds` | Create a refund | API key with the `payments:write` scope |
| `POST /api/payu/webhook` | PayU webhook receiver | No API key; the provider calls it |
| `GET /api/payu/status` | Adapter status | None |
| `POST /api/payu/callback/success`, `/failure`, `/cancel` | Return from the PayU payment page | No API key |
| `POST /api/payu/verify` | Verify a transaction of the calling merchant | API key |
| `POST /api/payu/refunds` | Create a refund | API key with the `payments:write` scope |

---

## Payment intelligence

| Route | Purpose | Access |
|---|---|---|
| `GET /api/intelligence/payments/summary` | Payment summary | API key with the `payments:read` scope |
| `POST /api/intelligence/payments/investigate` | Investigate a payment | API key with the `payments:read` scope |
| `GET /api/intelligence/payments/providers/health` | Provider health | API key with the `payments:read` scope |
| `GET /api/intelligence/memory/recent` | Recent memory entries | API key with the `payments:read` scope |
| `GET /api/intelligence/resolutions` | List resolutions | API key with the `payments:read` scope |
| `GET /api/intelligence/resolutions/:resolution_id` | One resolution | API key with the `payments:read` scope |
| `POST /api/intelligence/resolutions/:resolution_id/verify` | Verify a resolution | API key with the `payments:write` scope |
| `GET /api/intelligence/webhooks/deliveries` | List webhook deliveries | API key with the `payments:read` scope |

---

## API keys & identity

| Route | Purpose | Access |
|---|---|---|
| `POST /api/keys/generate-sandbox` | Create a sandbox key that expires after 24 hours; disabled in production | None |
| `POST /api/keys/validate` | Check a key sent in the body | None |
| `POST /api/keys/revoke` | Revoke a key | Administrator key |
| `GET /api/auth/me` | Identity of the caller | API key |

---

## Vitals & telemetry

### `GET /api/vitals/history`

**Access:** API key with the `telemetry:admin` or `diagnostics:read` scope.

**Purpose:** Recent aggregated vitals snapshots for Command Center charts.

### `GET /ws/telemetry`

**Access:** in production, an administrator key or the `telemetry:admin` scope; keys in the URL are refused.

**Purpose:** WebSocket stream (agent activity, conditions, actions, vitals).

---

## Demo scenarios

### `POST /api/demo/seed`

**Access:** administrator key, and simulation enabled on the server.

**Purpose:** Seed three payment workloads with baseline metrics.

### `POST /api/demo/trigger-spike`

**Access:** administrator key, and simulation enabled on the server.

**Purpose:** Legacy spike trigger (similar to burst).

### `POST /api/demo/scenario/:scenario`

**Access:** administrator key, and simulation enabled on the server.

**Purpose:** Named scenario injection.

**Scenarios:** `healthy-baseline`, `burst-spike`, `stale-state`, `constraint-violation`, `regional-skew`, `rollback-demo`

**Request (optional):**

```json
{ "intensity": 1.0 }
```

**Example:**

```bash
curl -X POST http://localhost:8080/api/demo/scenario/burst-spike \
  -H "Authorization: Bearer $ESA_API_KEY" \
  -H 'Content-Type: application/json' \
  -d '{"intensity": 1.0}'
```

---

## Agents

### `GET /api/agents/status`

**Access:** API key with the `telemetry:admin` or `diagnostics:read` scope.

**Purpose:** Current agent task labels from orchestrator cycle.

### `GET /api/agents/activity`

**Access:** API key with the `audit:read` scope.

**Purpose:** Recent agent activity feed.

### `GET /api/agents/fluid-reasoner/status`

**Access:** API key with the `telemetry:admin` or `diagnostics:read` scope.

**Purpose:** Status of the fluid reasoner.

---

## Actions & verdicts

### `GET /api/actions/recent`

**Access:** API key with the `audit:read` scope.

**Purpose:** Recent executed / proposed actions.

### `GET /api/verdicts/recent`

**Access:** API key with the `audit:read` scope.

**Purpose:** Recent policy verdicts.

### `GET /api/verdicts/stats`

**Access:** API key with the `audit:read` scope.

**Purpose:** Aggregated verdict counts.

---

## Audit & replay

### `GET /api/audit/trail`

**Access:** API key with the `audit:read` scope.

**Purpose:** Last 50 audit records.

### `GET /api/audit/verify-chain`

**Access:** API key with the `audit:read` scope.

**Purpose:** SHA-256 chain integrity check.

**Example:**

```bash
curl http://localhost:8080/api/audit/verify-chain \
  -H "Authorization: Bearer $ESA_API_KEY"
```

### `GET /api/audit/decision/:decision_id`

**Access:** API key with the `audit:read` scope.

**Purpose:** Single decision detail.

### `GET /api/audit/replay/:decision_id`

**Access:** API key with the `audit:replay` scope.

**Purpose:** Deterministic replay metadata (no LLM).

### `POST /api/audit/replay/:decision_id`

**Access:** API key with the `audit:replay` scope.

**Purpose:** Trigger replay for decision ID.

---

## Effects

### `GET /api/effects/measurements`

**Access:** API key with the `audit:read` scope.

**Purpose:** All effect measurements from audit executions.

### `GET /api/effects/recent`

**Access:** API key with the `audit:read` scope.

**Purpose:** Recent effect measurement summaries.

---

## Intent

### `GET /api/intent/active`

**Access:** API key with the `telemetry:admin` or `diagnostics:read` scope.

**Purpose:** Active intent constraints.

### `GET /api/intent/violations`

**Access:** API key with the `telemetry:admin` or `diagnostics:read` scope.

**Purpose:** Constraint violation records.

---

## Costs

### `GET /api/costs/ai`

**Access:** API key with the `telemetry:admin` or `diagnostics:read` scope.

**Purpose:** Token / AI cost aggregates (when tracked).

### `GET /api/costs/per-agent`

**Access:** API key with the `telemetry:admin` or `diagnostics:read` scope.

**Purpose:** Per-agent cost breakdown.

---

## Benchmarks

### `POST /api/benchmark/run`

**Access:** administrator key or `telemetry:admin` scope, and simulation enabled on the server.

**Purpose:** Run legacy inline benchmark controller comparison.

### `POST /api/benchmark/harness`

**Access:** administrator key or `telemetry:admin` scope, and simulation enabled on the server.

**Purpose:** Run full harness subset via API (same logic as `esa-benchmark`).

### `GET /api/benchmark/latest`

**Access:** API key with the `telemetry:admin` or `diagnostics:read` scope.

**Purpose:** Last harness result cached in API process.

### `POST /api/benchmark/ablations`

**Access:** administrator key or `telemetry:admin` scope, and simulation enabled on the server.

**Purpose:** Run the ablation study. It returns seven variants:

- **3 executed controller variants:** `B1_adaptive`, `ESA_no_agents` and `Full_ESA`, measured over 5 public seeds.
- **4 component toggles that are not implemented:** `ESA_single_agent`, `ESA_no_versioning`, `ESA_no_effect_verification` and `ESA_no_rollback`. They have `status: "not_implemented"` and no metrics.

### `GET /api/benchmark/ablations`

**Access:** API key with the `telemetry:admin` or `diagnostics:read` scope.

**Purpose:** Return the latest stored ablation result: from PostgreSQL if it is configured, otherwise from the cache of the API process. It never runs a benchmark. If there is no result, it returns `available: false` and `status: "not_available"`.

### `GET /api/benchmark/runs`

**Access:** API key with the `telemetry:admin` or `diagnostics:read` scope.

**Purpose:** List stored benchmark runs. `GET /api/benchmark/runs/:run_id` returns one.

---

## Safety

| Route | Purpose | Access |
|---|---|---|
| `POST /api/safety/run` | Run the safety tests | Administrator key |
| `GET /api/safety/latest` | Last safety report | API key with the `telemetry:admin` or `diagnostics:read` scope |

---

## Metrics

### `GET /api/metrics/tokens`

**Access:** API key with the `telemetry:admin` or `diagnostics:read` scope.

**Purpose:** LLM token usage metrics.

**Note:** There is no `GET /metrics` Prometheus scrape endpoint on the API today.

---

## Official Client SDKs & CLI

ESA provides officially maintained client packages for TypeScript/JavaScript, Python, and the Terminal CLI:

| Package | Ecosystem | Registry | Install Command |
|---|---|---|---|
| **`esapay`** | TypeScript / Node.js / Bun | [npm](https://www.npmjs.com/package/esapay) | `npm i esapay` or `bun add esapay` |
| **`esapay-cli`** | Command Line Tool | [npm](https://www.npmjs.com/package/esapay-cli) | `npm i -g esapay-cli` or `npx esapay-cli` |
| **`esapay`** | Python 3.8+ | [PyPI](https://pypi.org/project/esapay/) | `pip install esapay` or `uv add esapay` |

---

## Source

Route registration: `crates/esa-api/src/main.rs`.

