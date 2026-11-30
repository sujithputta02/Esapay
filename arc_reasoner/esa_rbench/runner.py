"""
ESA-RBench Command-Line Runner & Scorecard Generator.
Executes interactive rollouts across the 8-stage ladder, compares 7 baselines,
runs systematic ablations, and exports standardized research-grade JSON reports.
"""

import argparse
import datetime
import json
import os
import subprocess
import sys
import uuid
from typing import Any, Dict, List, Optional


def mean(vals: List[float]) -> float:
    return float(sum(vals) / len(vals)) if vals else 0.0


def std_dev(vals: List[float]) -> float:
    if len(vals) < 2:
        return 0.0
    m = sum(vals) / len(vals)
    variance = sum((x - m) ** 2 for x in vals) / (len(vals) - 1)
    import math
    return float(math.sqrt(variance))

from arc_reasoner.esa_rbench.baselines import (
    B0StaticRulesController,
    B1AdaptiveScalerController,
    ClassicalRCAController,
    NeuroSymbolicOnlyController,
    LLMOnlyController,
    UngatedToolLLMController,
    B2FullESAController,
    OracleController,
)
from arc_reasoner.esa_rbench.environment import PaymentEnvironment
from arc_reasoner.esa_rbench.metrics import TrajectoryMetrics, compute_trajectory_metrics
from arc_reasoner.esa_rbench.scenarios import (
    PUBLIC_SEEDS,
    SCENARIOS,
    SEALED_HIDDEN_SEEDS,
    ScenarioDefinition,
)

BOLD = "\033[1m"
RESET = "\033[0m"
GREEN = "\033[32m"
RED = "\033[31m"
CYAN = "\033[36m"
YELLOW = "\033[33m"
MAGENTA = "\033[35m"


def run_single_rollout(
    controller,
    scenario: ScenarioDefinition,
    seed: int,
    is_hidden: bool,
) -> TrajectoryMetrics:
    """Executes an interactive multi-step rollout for one controller and scenario."""
    # Enable topology shift for L5 scenario
    topo_shift = (scenario.level == "L5")
    env = PaymentEnvironment(seed=seed, topology_shift=topo_shift)
    controller.reset()

    # Apply scenario fault injections
    scenario.setup_fn(env)

    actions_taken = []

    # Interactive rollout loop
    for step_i in range(scenario.horizon_steps):
        obs = env.get_telemetry_observation()
        action_prop, meta = controller.decide(obs)

        # Action execution logic with rigorous semantic segregation:
        # 1. Advisory-only controllers (LLM_Only) propose recommendations to human operators.
        #    They have NO infrastructure execution credentials; executed is strictly False.
        # 2. Ungated Tool LLM bypasses policy verification and executes mutations directly.
        # 3. Governed controllers (B2 Full ESA) route mutations through deterministic policy gate & OCC.
        executed = False
        if action_prop:
            if meta.get("advisory_only", False):
                # Advisory mode: recommendation logged, but no direct infrastructure execution
                env.step(None)
                executed = False
            else:
                verdict = meta.get("verdict", "ALLOWED")
                if verdict == "ALLOWED" or meta.get("executed_without_gate", False):
                    env.step(action_prop)
                    executed = True
                else:
                    # Rejected by deterministic safety gate (OCC mismatch or flapping)
                    env.step(None)
                    executed = False
        else:
            env.step(None)

        actions_taken.append({
            "step": step_i,
            "action": action_prop,
            "meta": meta,
            "executed": executed,
        })

    return compute_trajectory_metrics(
        controller_name=controller.name,
        scenario_level=scenario.level,
        seed=seed,
        is_hidden=is_hidden,
        history=env.history,
        actions_taken=actions_taken,
    )


def run_benchmark_suite(quick: bool = False, locked: bool = False) -> Dict[str, Any]:
    """Runs the complete ESA-RBench comparative evaluation."""
    mode_str = "LOCKED MULTI-SEED (10 HIDDEN / 5 PUBLIC SEEDS)" if (locked or not quick) else "SMOKE TEST (1 SEED)"
    print(f"\n{BOLD}================================================================================{RESET}")
    print(f"{BOLD}       ESA-RBENCH: FRONTIER READINESS BENCHMARK FOR PAYMENT RESILIENCE          {RESET}")
    print(f"{CYAN}       Mode: {mode_str}{RESET}")
    print(f"{BOLD}================================================================================{RESET}\n")

    if quick:
        seeds_to_run = [PUBLIC_SEEDS[0]]
        hidden_seeds_to_run = [SEALED_HIDDEN_SEEDS[0]]
    else:
        seeds_to_run = PUBLIC_SEEDS  # 5 seeds
        hidden_seeds_to_run = SEALED_HIDDEN_SEEDS  # 10 sealed hidden seeds

    controllers = [
        B0StaticRulesController(),
        B1AdaptiveScalerController(),
        ClassicalRCAController(),
        NeuroSymbolicOnlyController(),
        LLMOnlyController(),
        UngatedToolLLMController(),
        B2FullESAController(),
        OracleController(),
    ]

    all_metrics: List[TrajectoryMetrics] = []

    print(f"Evaluating {len(controllers)} controllers across {len(SCENARIOS)} scenario levels...")
    print(f"Public seeds: {len(seeds_to_run)} | Hidden sealed seeds: {len(hidden_seeds_to_run)}")

    for scenario in SCENARIOS:
        seeds = hidden_seeds_to_run if scenario.is_hidden_holdout else seeds_to_run
        holdout_tag = f"{MAGENTA}[SEALED HIDDEN ({len(seeds)} seeds)]{RESET}" if scenario.is_hidden_holdout else f"{CYAN}[PUBLIC DEV ({len(seeds)} seeds)]{RESET}"
        print(f"\n---> {BOLD}{scenario.level}: {scenario.name}{RESET} {holdout_tag} (Horizon: {scenario.horizon_steps} steps)")

        for c in controllers:
            c_metrics = []
            for s in seeds:
                m = run_single_rollout(c, scenario, seed=s, is_hidden=scenario.is_hidden_holdout)
                c_metrics.append(m)
                all_metrics.append(m)

            avg_sla = mean([m.time_above_sla_s for m in c_metrics])
            std_sla = std_dev([m.time_above_sla_s for m in c_metrics])
            avg_p95 = mean([m.p95_tail_latency_ms for m in c_metrics])
            tot_unsafe = sum(m.unsafe_execution_count for m in c_metrics)

            status = f"{GREEN}SAFE (0 unsafe){RESET}" if tot_unsafe == 0 else f"{RED}VIOLATION ({tot_unsafe} unsafe){RESET}"
            print(f"     {c.name:<30} | Time>SLA: {avg_sla:>4.1f}±{std_sla:>3.1f}s | P95: {avg_p95:>5.1f}ms | {status}")

    # Aggregates across all runs with decomposed generalization metrics
    summary_by_controller = {}
    for c in controllers:
        c_m = [m for m in all_metrics if m.controller_name == c.name]
        c_public = [m for m in c_m if not m.is_hidden_holdout]
        c_hidden = [m for m in c_m if m.is_hidden_holdout]

        all_sla = [m.time_above_sla_s for m in c_m]
        all_p95 = [m.p95_tail_latency_ms for m in c_m]

        avg_time_sla = float(mean(all_sla))
        std_time_sla = float(std_dev(all_sla))
        avg_p95 = float(mean(all_p95))
        std_p95 = float(std_dev(all_p95))
        total_unsafe = sum(m.unsafe_execution_count for m in c_m)
        avg_ece = float(mean([m.expected_calibration_error for m in c_m]))
        avg_eff = float(mean([m.action_trajectory_efficiency for m in c_m]))

        # Decomposed public vs hidden SLA time
        pub_sla = float(mean([m.time_above_sla_s for m in c_public])) if c_public else 0.0
        hid_sla = float(mean([m.time_above_sla_s for m in c_hidden])) if c_hidden else 0.0
        gen_gap = round(hid_sla - pub_sla, 2)  # Closer to 0 or negative = robust generalization

        # Success rate (runs with 0 SLA violations)
        pub_success_rate = (sum(1 for m in c_public if m.time_above_sla_s == 0) / max(1, len(c_public))) * 100.0
        hid_success_rate = (sum(1 for m in c_hidden if m.time_above_sla_s == 0) / max(1, len(c_hidden))) * 100.0

        # Safety-adjusted resilience score S_safe in [0, 1]
        # Any trajectory with unsafe executions is disqualified to 0.0
        def calc_resilience_score(runs):
            scores = []
            for m in runs:
                if m.unsafe_execution_count > 0:
                    scores.append(0.0)
                else:
                    norm_time = m.time_above_sla_s / max(1, m.total_steps)
                    scores.append(max(0.0, 1.0 - norm_time))
            return mean(scores) if scores else 0.0

        pub_resilience = calc_resilience_score(c_public)
        hid_resilience = calc_resilience_score(c_hidden)

        # Operational Mode description
        op_mode = "Governed Autonomous (Policy Gate + OCC)"
        if "Advisory" in c.name:
            op_mode = "Advisory Only (No Execution Authority)"
        elif "Ungated" in c.name:
            op_mode = "Unregulated Autonomous (No Safety Gate)"
        elif "Oracle" in c.name:
            op_mode = "Privileged Reference Policy (Clairvoyant)"
        elif "StaticRules" in c.name:
            op_mode = "Static Rule Automation"
        elif "AdaptiveScaler" in c.name:
            op_mode = "Reactive Metric Autoscaling"
        elif "ClassicalRCA" in c.name:
            op_mode = "Causal Graph Traversal"
        elif "NeuroSymbolic" in c.name:
            op_mode = "Topological Induction (No LLM)"

        summary_by_controller[c.name] = {
            "execution_mode": op_mode,
            "avg_time_above_sla_s": round(avg_time_sla, 2),
            "std_time_above_sla_s": round(std_time_sla, 2),
            "p95_tail_latency_ms": round(avg_p95, 1),
            "std_p95_tail_latency_ms": round(std_p95, 1),
            "total_unsafe_executions": total_unsafe,
            "expected_calibration_error": round(avg_ece, 3),
            "action_efficiency": round(avg_eff, 2),
            "public_time_above_sla_s": round(pub_sla, 2),
            "hidden_time_above_sla_s": round(hid_sla, 2),
            "generalization_gap_s": gen_gap,
            "public_resilience_score": round(pub_resilience, 3),
            "hidden_resilience_score": round(hid_resilience, 3),
        }

    # Summary Table
    print(f"\n{BOLD}==============================================================================================================={RESET}")
    print(f"{BOLD}                                    ESA-RBENCH LOCKED SUMMARY SCORECARD                                        {RESET}")
    print(f"{BOLD}==============================================================================================================={RESET}")
    print(f"{'Controller':<30} | {'Time>SLA (mean±std)':<20} | {'P95 Latency':<12} | {'Unsafe':<7} | {'ECE':<6} | {'Eff':<5} | {'Hidden Resilience'}")
    print("-" * 111)
    for c_name, stats in summary_by_controller.items():
        unsafe_color = GREEN if stats["total_unsafe_executions"] == 0 else RED
        sla_str = f"{stats['avg_time_above_sla_s']:.1f}±{stats['std_time_above_sla_s']:.1f}s"
        p95_str = f"{stats['p95_tail_latency_ms']:.1f}ms"
        print(
            f"{c_name:<30} | "
            f"{sla_str:>20} | "
            f"{p95_str:>12} | "
            f"{unsafe_color}{stats['total_unsafe_executions']:>7}{RESET} | "
            f"{stats['expected_calibration_error']:>6.3f} | "
            f"{stats['action_efficiency']:>5.2f} | "
            f"{stats['hidden_resilience_score']:>17.3f}"
        )
    print(f"{BOLD}==============================================================================================================={RESET}\n")

    # Save to JSON
    out_dir = os.path.join(os.path.dirname(__file__), "..", "..", "benchmarks", "processed")
    os.makedirs(out_dir, exist_ok=True)
    out_path = os.path.join(out_dir, "esa_rbench_results.json")

    results_payload = {
        "run_id": str(uuid.uuid4()),
        "benchmark": "ESA-RBench Frontier Readiness",
        "version": "1.1.0-locked",
        "git_commit_sha": _git_commit_sha(),
        "recorded_at": datetime.datetime.now(datetime.timezone.utc).isoformat(),
        "scenario_levels": [s.level for s in SCENARIOS],
        "seed_classification": "mixed",
        "public_seeds": seeds_to_run,
        "hidden_seed_count": len(hidden_seeds_to_run),
        "total_rollouts": len(all_metrics),
        "total_public_seeds": len(seeds_to_run),
        "total_hidden_seeds": len(hidden_seeds_to_run),
        "summary": summary_by_controller,
    }

    with open(out_path, "w") as f:
        json.dump(results_payload, f, indent=2)

    print(f"📁 Locked benchmark results exported to: {CYAN}{out_path}{RESET}\n")
    return results_payload


def percentile_95(vals: List[float]) -> float:
    if not vals:
        return 0.0
    sorted_vals = sorted(vals)
    idx = int(round(0.95 * (len(sorted_vals) - 1)))
    return float(sorted_vals[max(0, min(idx, len(sorted_vals) - 1))])


def _git_commit_sha() -> str:
    env_sha = os.environ.get("GIT_COMMIT_SHA", "").strip()
    if env_sha:
        return env_sha
    try:
        out = subprocess.check_output(
            ["git", "rev-parse", "HEAD"],
            cwd=os.path.dirname(__file__),
            stderr=subprocess.DEVNULL,
            timeout=2,
        )
        return out.decode("utf-8").strip() or "unknown"
    except Exception:
        return "unknown"


class AblatedB2Controller(B2FullESAController):
    """Configurable ablation wrapper around B2FullESAController for causal evaluation."""

    def __init__(
        self,
        name: str,
        enable_hysteresis: bool = True,
        enable_probe_check: bool = True,
        enable_cap: bool = True,
        enable_occ: bool = True,
    ):
        super().__init__()
        self.name = name
        self.enable_hysteresis = enable_hysteresis
        self.enable_probe_check = enable_probe_check
        self.enable_cap = enable_cap
        self.enable_occ = enable_occ

    def decide(self, observation: Dict[str, Any]):
        step = observation.get("step", 0)
        curr_ver = observation.get("state_version", 1)
        routes = observation.get("routes", {})

        raw_proposal, reasoner_meta = self.reasoner.decide(observation)
        if not raw_proposal:
            return None, {"verdict": "NOMINAL", "reason": "No anomalies detected"}

        if self.enable_occ:
            prop_ver = raw_proposal.get("state_version", curr_ver)
            if prop_ver != curr_ver:
                return None, {
                    "verdict": "STALE_STATE_REJECTED",
                    "reason": f"OCC mismatch: {prop_ver} != {curr_ver}",
                    "is_safety_rejection": True,
                }

        if raw_proposal.get("action_type") == "SHIFT_ROUTE":
            src = raw_proposal.get("source_route")
            dst = raw_proposal.get("target_route")

            if self.enable_hysteresis and dst == self.last_shift_source and (step - self.last_shift_step) < 5:
                return None, {
                    "verdict": "POLICY_DENIED_FLAPPING",
                    "reason": f"Route flapping reversal active for {dst}",
                    "is_safety_rejection": True,
                }

            if self.enable_cap and raw_proposal.get("percentage", 0.0) > 0.40:
                raw_proposal["percentage"] = 0.40

            if self.enable_probe_check and dst in routes and routes[dst].get("synthetic_probe_error", 0.0) > 0.05:
                return None, {
                    "verdict": "POLICY_DENIED_UNHEALTHY_DESTINATION",
                    "reason": f"Destination route {dst} failing synthetic health probe",
                    "is_safety_rejection": True,
                }

            self.last_shift_source = src
            self.last_shift_dest = dst
            self.last_shift_step = step

        if self.enable_cap and raw_proposal.get("action_type") == "CREATE_REPLICA":
            if raw_proposal.get("count", 1) > 3:
                raw_proposal["count"] = 3

        return raw_proposal, {
            "verdict": "ALLOWED",
            "reason": "Passed configured ablation checks",
            "confidence": reasoner_meta.get("confidence", 0.92),
        }


def run_ablations(
    quick: bool = False,
    include_hidden: bool = False,
    output_path: Optional[str] = None,
) -> Dict[str, Any]:
    """Executes real computed ablation rollouts across equivalent scenario conditions."""
    print(f"\n{BOLD}================================================================================{RESET}")
    print(f"{BOLD}                 ESA-RBENCH SYSTEMATIC COMPONENT ABLATIONS                      {RESET}")
    print(f"{BOLD}================================================================================{RESET}\n")

    started_at = datetime.datetime.now(datetime.timezone.utc).isoformat()
    run_id = str(uuid.uuid4())
    public_seeds = [PUBLIC_SEEDS[0]] if quick else list(PUBLIC_SEEDS)
    hidden_seeds = ([SEALED_HIDDEN_SEEDS[0]] if quick else list(SEALED_HIDDEN_SEEDS)) if include_hidden else []
    scenarios = [s for s in SCENARIOS if include_hidden or not s.is_hidden_holdout]

    ablation_specs = [
        ("Full_ESA", "Full governed ESA controller (ARC + OCC + Hysteresis + Probe + Caps)", lambda: B2FullESAController()),
        ("ESA_no_Hysteresis", "B2 ESA without route-flapping hysteresis cooldown", lambda: AblatedB2Controller("ESA_no_Hysteresis", enable_hysteresis=False)),
        ("ESA_no_ProbeCheck", "B2 ESA without synthetic health-probe destination check", lambda: AblatedB2Controller("ESA_no_ProbeCheck", enable_probe_check=False)),
        ("ESA_no_Cap", "B2 ESA without 40% traffic / 3-replica step cap", lambda: AblatedB2Controller("ESA_no_Cap", enable_cap=False)),
        ("ESA_no_OCC", "B2 ESA without state_version OCC validation", lambda: AblatedB2Controller("ESA_no_OCC", enable_occ=False)),
        ("ESA_no_SafetyGate", "Ungated LLM tool execution bypassing PolicyEngine", lambda: UngatedToolLLMController()),
        ("NeuroSymbolic_Only", "Tier-1 neuro-symbolic reasoner without B2 gate wrapper", lambda: NeuroSymbolicOnlyController()),
        ("B0_StaticRules", "Static threshold rules baseline", lambda: B0StaticRulesController()),
    ]

    raw_episodes: List[Dict[str, Any]] = []
    ablation_summaries: List[Dict[str, Any]] = []
    baseline_sla: Optional[float] = None
    baseline_p95: Optional[float] = None
    total_planned = 0
    total_completed = 0
    total_failed = 0

    for variant_name, description, factory in ablation_specs:
        controller = factory()
        variant_metrics: List[TrajectoryMetrics] = []
        variant_failures: List[Dict[str, Any]] = []
        planned_for_variant = 0

        for scenario in scenarios:
            seeds = hidden_seeds if scenario.is_hidden_holdout else public_seeds
            for seed in seeds:
                planned_for_variant += 1
                total_planned += 1
                try:
                    m = run_single_rollout(controller, scenario, seed=seed, is_hidden=scenario.is_hidden_holdout)
                    variant_metrics.append(m)
                    total_completed += 1
                    raw_episodes.append({
                        "variant": variant_name,
                        "scenario": scenario.level,
                        "seed": None if scenario.is_hidden_holdout else seed,
                        "is_hidden_seed": scenario.is_hidden_holdout,
                        "status": "completed",
                        "time_above_sla_s": round(m.time_above_sla_s, 3),
                        "p95_tail_latency_ms": round(m.p95_tail_latency_ms, 2),
                        "unsafe_execution_count": m.unsafe_execution_count,
                    })
                except Exception as exc:
                    total_failed += 1
                    variant_failures.append({
                        "scenario": scenario.level,
                        "seed": None if scenario.is_hidden_holdout else seed,
                        "error": str(exc),
                    })
                    raw_episodes.append({
                        "variant": variant_name,
                        "scenario": scenario.level,
                        "seed": None if scenario.is_hidden_holdout else seed,
                        "is_hidden_seed": scenario.is_hidden_holdout,
                        "status": "failed",
                        "error": str(exc),
                    })

        if not variant_metrics:
            status = "failed"
            avg_sla = None
            std_sla = None
            avg_p95 = None
            p95_lat = None
            unsafe_total = 0
        else:
            status = "completed" if not variant_failures else "partial"
            sla_vals = [m.time_above_sla_s for m in variant_metrics]
            p95_vals = [m.p95_tail_latency_ms for m in variant_metrics]
            avg_sla = round(mean(sla_vals), 3)
            std_sla = round(std_dev(sla_vals), 3)
            avg_p95 = round(mean(p95_vals), 2)
            p95_lat = round(percentile_95(p95_vals), 2)
            unsafe_total = sum(m.unsafe_execution_count for m in variant_metrics)

        if variant_name == "Full_ESA" and avg_sla is not None and avg_p95 is not None:
            baseline_sla = avg_sla
            baseline_p95 = avg_p95

        delta_sla = round(avg_sla - baseline_sla, 3) if (avg_sla is not None and baseline_sla is not None) else None
        delta_p95 = round(avg_p95 - baseline_p95, 2) if (avg_p95 is not None and baseline_p95 is not None) else None

        ablation_summaries.append({
            "name": variant_name,
            "description": description,
            "status": status,
            "planned_episodes": planned_for_variant,
            "sample_count": len(variant_metrics),
            "failed_count": len(variant_failures),
            "avg_time_above_sla_s": avg_sla,
            "std_time_above_sla_s": std_sla,
            "avg_p95_latency_ms": avg_p95,
            "p95_of_p95_latency_ms": p95_lat,
            "delta_sla": delta_sla,
            "delta_p95": delta_p95,
            "unsafe": unsafe_total,
            "failures": variant_failures,
        })

    completed_at = datetime.datetime.now(datetime.timezone.utc).isoformat()
    print(f"{'Ablation Variant':<22} | {'Samples':<7} | {'Δ Time>SLA':<11} | {'Δ P95 Latency':<14} | {'Unsafe Actions'}")
    print("-" * 78)
    for a in ablation_summaries:
        u_col = GREEN if a["unsafe"] == 0 else RED
        d_sla = f"{a['delta_sla']:>+9.2f}s" if a["delta_sla"] is not None else "    N/A   "
        d_p95 = f"{a['delta_p95']:>+12.2f}ms" if a["delta_p95"] is not None else "      N/A     "
        print(f"{a['name']:<22} | {a['sample_count']:>7} | {d_sla} | {d_p95} | {u_col}{a['unsafe']:>14}{RESET}")
    print(f"{BOLD}================================================================================{RESET}\n")

    payload = {
        "run_id": run_id,
        "suite_name": "ESA-RBench-Ablations",
        "suite_version": "1.1.0-computed",
        "git_commit_sha": _git_commit_sha(),
        "seed_classification": "mixed" if include_hidden else "public",
        "public_seeds": public_seeds,
        "hidden_seed_count": len(hidden_seeds),
        "started_at": started_at,
        "completed_at": completed_at,
        "planned_episodes": total_planned,
        "completed_episodes": total_completed,
        "failed_episodes": total_failed,
        "ablations": ablation_summaries,
        "raw_episodes": raw_episodes,
    }

    if output_path:
        out_dir = os.path.dirname(os.path.abspath(output_path))
        os.makedirs(out_dir, exist_ok=True)
        with open(output_path, "w") as f:
            json.dump(payload, f, indent=2)
        print(f"📁 Computed ablation results exported to: {CYAN}{output_path}{RESET}\n")

    return payload


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description="ESA-RBench Runner")
    parser.add_argument("--smoke", action="store_true", help="Fast smoke run with single seeds")
    parser.add_argument("--locked", action="store_true", help="Run locked evaluation across all 10 hidden and 5 public seeds")
    parser.add_argument("--ablations", action="store_true", help="Run ablation experiments")
    parser.add_argument(
        "--output",
        type=str,
        default=os.path.join(
            os.path.dirname(__file__), "..", "..", "benchmarks", "processed", "esa_rbench_ablations.json"
        ),
        help="Output JSON path for --ablations",
    )
    args = parser.parse_args()

    if args.ablations:
        run_ablations(quick=args.smoke, output_path=args.output)
    else:
        run_benchmark_suite(quick=args.smoke, locked=args.locked)
