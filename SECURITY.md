# Security

## Secrets

- **Never commit** Razorpay live keys, webhook secrets, or production credentials.
- Use `.env` locally (not committed). Template: `.env.example`.
- Test Mode keys only for this repository (`rzp_test_…`).

## Razorpay

- Webhook signature verification when `RAZORPAY_WEBHOOK_SECRET` is set.
- Test cards / UPI IDs only in Test Mode checkout (see payment simulator UI).

## Agent execution restrictions

- Agents **cannot** invoke shell, `kubectl`, or arbitrary infrastructure APIs directly.
- All mutations go through **typed `ActionType`** proposals and the **Action Gateway**.
- High/Critical risk actions require approval verdict (`RequiresApproval`).

## Data minimization (demo scope)

- No raw card numbers stored in state fabric or agent prompts.
- Payment simulator uses Razorpay Checkout; ESA ingests aggregated workload metrics and payment events.

## Kubernetes (optional)

- Kubernetes infrastructure mutation is **disabled by default** (`KUBERNETES_ENABLED=false`).
- When explicitly enabled (`KUBERNETES_ENABLED=true`), gateway may run `kubectl scale` for mapped deployments in `esa-workloads`.
- Requires local cluster access; not used when kubectl/namespace is unavailable (in-memory state still updates).

## Docker

- Compose services expose Postgres, Redis, NATS on localhost — suitable for development only.
- Do not expose Ollama or API without authentication in untrusted networks.

## Supported Versions

Only the latest `v1.0.x` release line (`main`) receives security fixes:

| Version | Supported | Notes |
|---|---|---|
| `v1.0.x` (latest: `v1.0.5`) / `main` | Yes | Active security fixes |
| `< v1.0.0` | No | Unsupported pre-release milestones |

## Reporting a Vulnerability

**Please do not report security vulnerabilities through public GitHub issues, discussions, or pull requests.**

Report vulnerabilities privately using GitHub Security Advisories:

- **Private Advisory (Preferred):** [Open a private security advisory](https://github.com/sujithputta02/Esapay/security/advisories/new) on `sujithputta02/Esapay`.

When submitting a report, please include:
- A clear description of the vulnerability and affected crate/component.
- Reproduction steps, proof-of-concept request/payload, or failing test.
- Potential impact (e.g., policy bypass, credential leak, state corruption, cross-tenant access).
- Any suggested remediation or patch if available.

### What to Expect

- **Acknowledgment:** Within 72 hours of submission.
- **Triage & Updates:** Status updates on severity assessment and remediation progress.
- **Coordinated Disclosure:** Please allow time for a fix and release before public disclosure. Credit will be given to reporters upon request.
