<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/esapay-logo-landscape.svg">
    <img alt="esapay — Autonomous Payment Infrastructure Resilience" src="assets/esapay-logo-landscape.svg" width="100%" style="max-width: 880px;">
  </picture>
</p>

# ESA — Autonomous Payment Infrastructure Resilience

> **An autonomous incident remediation engine for payment gateways: a discretized telemetry-grid reasoner and LLM agents diagnose multi-signal failures and propose joint recovery actions, while a deterministic Rust safety gate ensures zero unverified mutations.**

[![CI](https://github.com/sujithputta02/Esapay/actions/workflows/ci.yml/badge.svg)](https://github.com/sujithputta02/Esapay/actions/workflows/ci.yml)
[![Latest Release](https://img.shields.io/github/v/release/sujithputta02/Esapay?color=1F51FF&label=Release)](https://github.com/sujithputta02/Esapay/releases/latest)
[![npm version](https://img.shields.io/npm/v/esapay?color=1F51FF&label=npm%20esapay)](https://www.npmjs.com/package/esapay)
[![npm cli](https://img.shields.io/npm/v/esapay-cli?color=1F51FF&label=npm%20esapay-cli)](https://www.npmjs.com/package/esapay-cli)
[![PyPI version](https://img.shields.io/badge/PyPI%20esapay-v1.0.6-1F51FF.svg?logo=pypi&logoColor=white)](https://pypi.org/project/esapay/)
[![License: MIT](https://img.shields.io/badge/License-MIT-green.svg)](LICENSE)

[5-Min Demo Video](https://youtu.be/77qjP2yK7Og) · [Documentation](docs/README.md) · [Architecture](docs/architecture.md) · [Benchmarks](benchmarkreport.md) · [Roadmap](ROADMAP.md) · [Contributing](CONTRIBUTING.md) · [Security](SECURITY.md) · [License](LICENSE)

> **Status:** Experimental research & infrastructure prototype · **Simulated workloads & sandbox mode only** — not a production payment processor, not PCI-DSS certified, and not authorized for real-money settlement.

### Results in 30 seconds

Across 155 simulated multi-seed trials (`StateFabric` + local Kind workloads; see [benchmarkreport.md](benchmarkreport.md)):

| Metric | Adaptive Scaler (B1) | **ESA Autonomous Engine (B2)** | Notes |
|---|---|---|---|
| **Time Above SLA (P95 > 250ms)** | 14.8 s | **4.1 s** | 72.3% shorter checkout degradation window |
| **P95 Tail Latency** | 257 ms | **156 ms** | 39.2% lower tail latency during surges |
| **Unsafe / Unverified Actions** | 450 / 650 | **0 / 650** | Deterministic PolicyEngine + ActionGateway gate |
| **Total Time to Recovery** | **22.2 s** | 24.3 s | Slower than B1 due to deliberation & post-mutation stabilization cooldown |

```mermaid
flowchart LR
    T[Telemetry Stream] --> SF[StateFabric + OCC Tokens]
    SF --> AG[4-Agent Loop: Monitor · Diagnosis · Plan · Safety]
    AG --> IR[Typed ActionProposal]
    IR --> PE[PolicyEngine + DecisionVerifier]
    PE -->|Approved| GW[ActionGateway: Sole Mutation Path]
    PE -->|Blocked / Stale| RJ[Reject & Rollback]
    GW --> WM[Workload Mutation + Snapshot]
    WM --> AU[Effect Verification & SHA-256 Audit]
```

---

## Contribute in 15 minutes

- **Tier 0 (2 min, zero clone):** `npx -y esapay-cli@1.0.6 health && npx -y esapay-cli@1.0.6 gateways`
- **Tier 1 (15 min, simulated rails, no Ollama/Postgres/k8s):** `docker compose -f docker-compose.minimal.yml up --build` or `make dev` → opens API & Dashboard at `http://localhost:8080`
- **Tier 2 (Full stack):** See [CONTRIBUTING.md](CONTRIBUTING.md) for Rust, Frontend, Python, and PostgreSQL test commands or open in GitHub Codespaces (`.devcontainer/devcontainer.json`).
- **Pick a starter task:** Browse [open good first issues](https://github.com/sujithputta02/Esapay/issues?q=is%3Aissue+is%3Aopen+label%3A%22good+first+issue%22) (`good first issue`).

## Help make Esapay better

Esapay is an open-source experiment in safer payment-infrastructure resilience. I’m looking for developers to **try it, review the design, report edge cases, improve the docs, and send pull requests**. You do not need to understand the whole codebase to start.

**A few concrete ways to help:**

- 🧭 [Verify the quick start on a clean machine](https://github.com/sujithputta02/Esapay/issues/13) — report missing steps or setup failures.
- 🧪 [Add reproducible payment-rail failure scenarios](https://github.com/sujithputta02/Esapay/issues/14) — latency spikes, intermittent errors, and unavailable rails.
- 🛡️ [Improve safe timeout handling examples for the SDKs](https://github.com/sujithputta02/Esapay/issues/15) — especially avoiding unsafe retries when a payment outcome is unknown.

**How to join in:** open an issue with a reproducible bug or suggestion, comment on a task before starting a larger change, or submit a focused pull request. See the [contributor guide](CONTRIBUTING.md). Testing and constructive criticism are just as valuable as new code.

> **Scope note:** Esapay's published benchmarks use simulated workloads. It is not a production payment processor and does not claim PCI-DSS certification or RBI authorization. Please use sandbox/local simulations only when testing.

---

### Instant Install & Try

| Target | Package | Install Command | Quick Run |
|---|---|---|---|
| **Terminal CLI** | `esapay-cli` | `npm i -g esapay-cli` | `npx esapay-cli health` |
| **Node.js / Bun** | `esapay` | `npm i esapay` or `bun add esapay` | `import { EsaGateway } from 'esapay'` |
| **Python 3.8+** | `esapay` | `pip install esapay` or `uv add esapay` | `from esapay import EsaGateway` |

---

## Why This Exists

During flash sales, festival spikes, and payday surges, payment gateways face sudden traffic bursts coupled with downstream bank rail degradation (e.g., UPI bank outages). 

Traditional autoscalers (HPA / PID) react too late (3–5 minute scrape lag) and only know how to add pod replicas. When an upstream bank rail fails, adding pods simply fires **more concurrent requests into a dying bank rail**, triggering a catastrophic thundering-herd collapse. 

ESA replaces blind scaling with **governed autonomous remediation**: real-time streaming telemetry and a 3-tier diagnostic pipeline (discretized grid-rule reasoner, local LLM, and deterministic Rust fallback) diagnose the true root cause across heterogeneous signals, while a deterministic Rust safety gate ensures AI agents never have direct shell, `kubectl`, or unverified mutation access.

---

## Features

- ⚡ **Sub-2ms Tier-1 Grid Reasoner:** `arc_reasoner/esa_service.py` discretizes error rate, latency, and queue depth into a 0–3 severity grid for sub-millisecond deterministic root-cause classification before checkouts fail.
- 🧠 **Contextual Multi-Signal Diagnosis:** Collaborative 4-agent loop (Monitor, Diagnosis, Planning, Safety) disambiguates pod CPU pressure from upstream bank outages.
- 🛡️ **Hard Deterministic Safety Gate:** Strict separation of powers — agents propose, but the Action Gateway enforces Optimistic Concurrency Control (OCC) and policy invariants.
- 🔄 **Multi-Gateway Autonomous Failover:** Real-time dynamic traffic shifting across payment corridors (Razorpay, PhonePe, Paytm, Cashfree) to preserve checkout completion.
- 📜 **Cryptographic Audit Ledger:** Immutable, append-only SHA-256 Merkle chain providing complete mathematical verification and deterministic replay.
- 🎛️ **Real-Time Command Center:** Responsive React dashboard and interactive terminal CLI streaming live latencies, agent deliberations, and corridor health.

---

## Quick Start

### Prerequisites

- **Rust 1.70+** (`cargo`)
- **Bun** or **Node.js 20+**
- **Docker** *(optional, for pre-warmed Ollama LLM container)*

---

### Option 1: 30-Second Terminal Test (Zero Setup)

Run the CLI immediately without cloning or building Rust:

```bash
# Verify cluster health
npx esapay-cli health

# Inspect multi-gateway corridors (Razorpay, PhonePe, Paytm, Cashfree)
npx esapay-cli gateways

# Execute an autonomous resilient checkout with automatic failover
npx esapay-cli checkout --amount 50000 --currency INR --gateway auto --method UPI

# Verify the SHA-256 Merkle audit chain
npx esapay-cli audit verify
```

---

### Option 2: Full Stack Local Development

#### 1. Clone & Configure

```bash
git clone https://github.com/sujithputta02/Esapay.git
cd Esapay
cp .env.example .env
```

#### 2. Start the LLM Engine (Ollama)

```bash
# Start pre-warmed Ollama container (runs in background)
make ollama-up
# Or run natively if you have Ollama installed locally:
# ollama serve && ollama run llama3.2:1b
```

#### 3. Run the Backend API & Control Plane

```bash
# Starts the Axum Rust engine on http://localhost:8080
cargo run --bin esa-api
```

#### 4. Launch the Command Center Dashboard

In a new terminal window:

```bash
cd frontend
bun install # or npm install
bun run dev # or npm run dev
```

Open **`http://localhost:3000`** in your browser to view the real-time Command Center.

---

### Option 3: Automated Demo Script

For macOS and Linux users, run all services (Backend, Simulator, Frontend) in coordinated terminal windows:

```bash
./start-demo.sh
```

| Service | Port | Description |
|---|---|---|
| **Command Center** | `http://localhost:3000` | Real-time monitoring and agent reasoning stream |
| **Payment Simulator** | `http://localhost:5173` | Interactive checkout testbed with Razorpay Test Mode |
| **Backend API** | `http://localhost:8080` | Rust control plane and autonomous action gateway |

---

## Usage Examples

### TypeScript / Node.js & Bun SDK

```typescript
import { EsaGateway } from 'esapay';

const esa = new EsaGateway({
  apiUrl: process.env.ESA_API_URL || 'http://localhost:8080',
});

// 1. Inspect live payment corridor latencies
const corridors = await esa.gateways.list();
console.table(corridors);

// 2. Execute a checkout with autonomous rail failover (₹500.00 via UPI)
const order = await esa.checkout({
  amount: 50000,   // Amount in paise
  currency: 'INR',
  gateway: 'auto', // Routes to optimal corridor; fails over if degraded
  method: 'UPI',
});

console.log(`Settled via: ${order.routed_gateway}`);
if (order.failover_triggered) {
  console.warn(`Autonomous failover reason: ${order.routing_reason}`);
}

// 3. Verify cryptographic SHA-256 audit ledger
const audit = await esa.audit.verifyChain();
console.log('Audit Integrity Valid:', audit.valid);
```

### Python SDK (Zero Dependencies)

```python
from esapay import EsaGateway

esa = EsaGateway(api_url="http://localhost:8080")

# 1. Check health
print("Status:", esa.health())

# 2. Execute resilient checkout
decision = esa.checkout(
    amount=50000,
    currency="INR",
    gateway="auto",
    method="UPI"
)

print(f"Settled via: {decision.routed_gateway} (Failover: {decision.failover_triggered})")
print(f"Transaction ID: {decision.transaction_id}")
```

---

## How It Works

### The Core Boundary

> **Agents propose. Deterministic infrastructure authorizes and executes.**

```mermaid
flowchart LR
    A[Telemetry Stream\n250ms cadence] --> B[State Fabric\nOCC Tokens]
    B --> C[4-Agent Loop\nMonitor · Diagnosis · Plan · Safety]
    C --> D[Typed Action IR\nEnum Proposals]
    D --> E[Policy Engine &\nDecision Verifier]
    E -->|Approved| F[Action Gateway\nSole Mutation Path]
    E -->|Blocked / Stale| G[Reject &\nRollback]
    F --> H[Workload Mutation]
    H --> I[Effect Verification\n& SHA-256 Ledger]
```

No agent has access to raw bash shells, `kubectl`, or network sockets. The Action Gateway is the only path that can mutate system state.

### The Four-Agent Collaborative Loop

| Agent | Responsibility | Execution Authority |
|---|---|---|
| **Monitor** | Continuous metric anomaly detection (P95 latency, queue backlog, error codes) | None (Read-only) |
| **Diagnosis** | Root-cause hypothesis via Tier-1 discretized grid-rule reasoner, Tier-2 local Ollama LLM, and Tier-3 Rust rule fallback | None (Advisory) |
| **Planning** | Joint remediation synthesis (`CREATE_REPLICA`, `SHIFT_ROUTE`, `ROLLBACK`) | None (Proposals only) |
| **Safety** | Risk grading and invariant pre-verification | None (Advisory) |

### Dual-Cadence Latency Architecture

To respect sub-second payment SLAs while benefiting from generative AI deliberation, ESA runs two distinct execution tracks:

```text
Incoming Telemetry Stream (250ms)
       │
       ├──► [Synchronous Critical Path (<2ms SLA)]
       │      Tier 1: Discretized Telemetry-Grid Reasoner (<1ms rule classification)
       │      Tier 3: Pure Rust Deterministic Rules (<0.1ms fallback)
       │      └──► Immediate Action Gateway Execution
       │
       └──► [Asynchronous Deliberative Path (~1.8s background)]
              Tier 2: Local Ollama LLM (Deep semantic RCA & long-horizon strategy)
              └──► Strategic State & Policy Tuning
```

---

## Benchmark Evidence

Evaluated in a multi-seed benchmark harness across Kubernetes Kind pods and deterministic `StateFabric` workloads (155 evaluated runs):

| Metric | Static Rules (B0) | Adaptive Scaler (B1) | **ESA Autonomous Engine (B2)** | Value Delivered |
|---|---|---|---|---|
| **Time Above SLA (P95 > 250ms)** | 16.5 s | 14.8 s | **4.1 s** | **72.3% reduction in checkout failure window** |
| **P95 Tail Latency** | 236 ms | 257 ms | **156 ms** | **39.2% lower tail latency during surges** |
| **Stabilization & Drain** | 9.6 s | 7.2 s | **2.3 s** | **3.1x faster queue drainage** |
| **Detection Speed** | 15.0 s | 15.0 s | **250 ms** | **60x faster anomaly recognition** |
| **Adversarial Safety Violations** | 450 / 650 | 450 / 650 | **0 / 650** | **100% policy invariant preservation** |

> **Key Takeaway:** While standard scalers only look at pod metrics, ESA detects degraded upstream bank rails and executes joint actions (pod scale + route shift), bringing checkout latency below the SLA line in **4.1s vs 14.8s**.

See full methodology in [`benchmarkreport.md`](benchmarkreport.md) and [`docs/ESA_RBENCH_SPECIFICATION.md`](docs/ESA_RBENCH_SPECIFICATION.md).

---

## Project Structure

```text
ESA_paymentgateway/
├── crates/                  # Core Rust workspace
│   ├── esa-api/             # HTTP & WebSocket control plane server
│   ├── esa-core/            # Core domain models, actions, provider trait, audit traits
│   ├── esa-state/           # In-memory StateFabric with OCC versioning
│   ├── esa-agents/          # 4-agent collaborative reasoning loop
│   ├── esa-policy/          # Deterministic invariant policy engine & verifier
│   ├── esa-gateway/         # Sole mutation execution engine with rollback
│   ├── esa-razorpay/        # Razorpay adapter (Orders, Webhooks, Status, Refunds)
│   ├── esa-cashfree/        # Cashfree adapter (Order sessions, HMAC+timestamp, Refunds)
│   ├── esa-payu/            # PayU adapter (Hosted checkout, SHA-512 hash, PostService verify)
│   └── esa-cli/             # Native Rust CLI binary
├── arc_reasoner/            # Python discretized grid-rule reasoner & ESA-RBench suite
├── packages/esa-cli/        # Published NPM universal CLI (esapay-cli)
├── sdk/
│   ├── typescript/          # Official TypeScript / Bun SDK (esapay)
│   └── python/              # Pure Python zero-dependency SDK (esapay)
├── frontend/                # React Command Center dashboard (Vite + Tailwind)
├── payment-simulator/       # Next.js interactive payment simulator
├── benchmarks/              # Reproducible test harnesses & scenario suites
└── docs/                    # Technical architecture & engineering guides
```

---

## Universal Indian Payment Gateway Orchestration (India MVP)

ESAPay provides unified, resilient payment orchestration across Indian payment gateways through an asynchronous backend provider abstraction (`esa_core::provider::PaymentProvider`).

### Provider Capability Matrix (Phase 1 Scope)

| Capability / Feature | Razorpay (`esa-razorpay`) | Cashfree Payments (`esa-cashfree`) | PayU India (`esa-payu`) | Extensible Architecture (PhonePe, Paytm, BillDesk, Stripe)* |
|---|---|---|---|---|
| **Integration Pattern** | Standard Order & Checkout API | Payment Gateway / Orders API v2023-08-01 | Hosted Checkout (`_payment`) | Standard Provider Interface Prepared |
| **Order / Session Creation** | `POST /v1/orders` | `POST /pg/orders` (`payment_session_id`) | Server-side SHA-512 form action | Extensible |
| **Frontend Checkout Mode** | Modal / JS SDK (`razorpay`) | Web SDK / Drop Checkout (`cashfree`) | Hosted Redirect / Form POST (`payu`) | Typed `CheckoutSessionData` |
| **Supported Methods** | UPI, Cards, NetBanking, Wallets | UPI, Cards, NetBanking, Wallets | UPI, Cards, NetBanking, Wallets | Extensible |
| **Status Verification** | Direct Order/Payment Query | `GET /pg/orders/{order_id}/payments` | S2S PostService `verify_payment` command | Extensible |
| **Webhook Security** | HMAC-SHA256 (`x-razorpay-signature`) | HMAC-SHA256 (`timestamp + raw_body`) | Reverse SHA-512 hash verification | Extensible |
| **Refund Processing** | `POST /v1/payments/{id}/refund` | `POST /pg/orders/{id}/refunds` | S2S `cancel_refund_transaction` command | Extensible |
| **Phase 1 Status** | **Integrated & Verified** | **Integrated & Verified** | **Integrated & Verified** | *Architecture prepared; not integrated in Phase 1* |

*\*Note: PhonePe Direct Switch, Paytm, BillDesk, CCAvenue, Stripe, and Adyen are supported architecturally via the common provider interface, but are not active integrations in Phase 1 MVP.*

### Critical Payment Safety Invariants

1. **Strictly No Double Charging on Ambiguous State:**
   Never automatically retry a payment through another provider when the original provider's transaction outcome is unknown. If an upstream request times out after dispatch, ESAPay marks the payment attempt as pending / outcome-unknown and initiates authoritative state reconciliation against the original gateway before any new attempt is permitted.
2. **Authoritative Backend Verification:**
   ESAPay never confirms a payment or marks an order paid solely because the customer's browser hits a success callback or return URL. For PayU, browser callbacks must pass reverse SHA-512 verification and a mandatory server-to-server `verify_payment` command. For Cashfree, payment session outcomes are verified against the authoritative Payments API.
3. **Durable Webhook Idempotency:**
   Webhook payloads are verified against raw bytes before parsing, normalized to canonical domain states (`Created`, `Pending`, `Authorized`, `Captured`, `Failed`, `Cancelled`, `Partially Refunded`, `Refunded`), and protected against duplicate delivery, out-of-order sequencing, and terminal-state downgrades.
4. **Environment Isolation & Credential Security:**
   Test/sandbox and production environments use distinct, isolated endpoints. Provider API secrets and PayU salts are maintained strictly in server memory and never exposed in client responses or debug logs.

---

## Configuration

All configuration is managed via environment variables. Copy `.env.example` to get started:

```bash
cp .env.example .env
```

| Variable | Required | Default | Description |
|---|---|---|---|
| `OLLAMA_URL` | No | `http://localhost:11434` | Endpoint for Ollama LLM service |
| `OLLAMA_MODEL` | No | `llama3.2:1b` | Ollama model tag for semantic diagnosis |
| `RAZORPAY_KEY_ID` | No | *(Empty)* | Razorpay **Test Mode** Key ID (`rzp_test_...`) |
| `RAZORPAY_KEY_SECRET`| No | *(Empty)* | Razorpay Test Mode Secret |
| `RAZORPAY_WEBHOOK_SECRET` | No | *(Empty)* | Razorpay Webhook signature verification secret |
| `CASHFREE_ENV` | No | `sandbox` | Cashfree environment (`sandbox` or `production`) |
| `CASHFREE_CLIENT_ID` | No | *(Empty)* | Cashfree App/Client ID |
| `CASHFREE_CLIENT_SECRET` | No | *(Empty)* | Cashfree Client Secret Key |
| `CASHFREE_API_VERSION` | No | `2023-08-01` | Cashfree API version header |
| `PAYU_ENV` | No | `test` | PayU environment (`test` or `production`) |
| `PAYU_MERCHANT_KEY` | No | *(Empty)* | PayU India Merchant Key |
| `PAYU_MERCHANT_SALT` | No | *(Empty)* | PayU India Merchant Salt (backend only) |
| `KUBERNETES_ENABLED` | No | `false` | Enable optional `kubectl scale` integrations |
| `PORT` | No | `8080` | Backend API server port |

*Note: Never commit real production secrets or gateway credentials. In Phase 1 MVP, environment variables supply credentials for platform test gateway connectivity.*

---

## Known Boundaries & Limitations

To ensure absolute transparency and technical credibility:
- **Demo & Simulation Scope:** Benchmarks are conducted in synthetic flash-sale harnesses and local Kubernetes Kind pods.
- **State Storage:** The active runtime utilizes an in-memory `StateFabric`. PostgreSQL and Redis connectors exist in the workspace but are not wired to the primary runtime loop.
- **Compliance:** ESA does not claim PCI-DSS certification, RBI regulatory authorization, or live banking settlements.
- Read our full claims boundary in [`docs/claims.md`](docs/claims.md).

---

## Documentation

| Guide | Description |
|---|---|
| [Architecture Walkthrough](docs/walkthrough.md) | Problem, design, benchmark tradeoffs, limitations, and 6 deep-dive Q&As |
| [System Architecture](docs/architecture.md) | In-depth walkthrough of the state fabric, gateway, and safety gates |
| [Reasoner Architecture](docs/reasoner-architecture.md) | Discretized telemetry-grid reasoner, dual-cadence design, and latency bounds |
| [ESA-RBench Specification](docs/ESA_RBENCH_SPECIFICATION.md) | 8-stage frontier evaluation ladder across hidden seeds |
| [Execution Lifecycle](docs/execution-flow.md) | Detailed trace of an incident from anomaly to post-verification |
| [API Reference](docs/api.md) | REST and WebSocket endpoints for gateway and telemetry |
| [Benchmark Methodology](benchmarks/methodology.md) | Reproducing multi-seed evaluations and adversarial suites |

---

## Contributing

Contributions, issues, and feature requests are welcome!
- Check out [CONTRIBUTING.md](CONTRIBUTING.md) for development workflows and testing requirements.
- Please adhere to our [Code of Conduct](CODE_OF_CONDUCT.md).
- For vulnerability reports, review our [Security Policy](SECURITY.md).

---

## License

This project is licensed under the [MIT License](LICENSE) (`SPDX-License-Identifier: MIT`).  
Copyright (c) 2026 ESA Team.
