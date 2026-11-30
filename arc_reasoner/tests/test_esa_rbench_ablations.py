import json
from arc_reasoner.esa_rbench import runner
from arc_reasoner.esa_rbench.scenarios import PUBLIC_SEEDS, SEALED_HIDDEN_SEEDS


def test_computed_ablations_reproducible_and_no_hidden_seed_leak():
    res1 = runner.run_ablations(quick=True, include_hidden=False)
    res2 = runner.run_ablations(quick=True, include_hidden=False)

    assert res1["suite_name"] == "ESA-RBench-Ablations"
    assert res1["seed_classification"] == "public"
    assert res1["public_seeds"] == [PUBLIC_SEEDS[0]]
    assert res1["hidden_seed_count"] == 0
    assert res1["planned_episodes"] == res1["completed_episodes"]
    assert res1["failed_episodes"] == 0
    assert res1["git_commit_sha"]

    # Deterministic seed reproducibility across equal scenario conditions
    a1 = {a["name"]: a for a in res1["ablations"]}
    a2 = {a["name"]: a for a in res2["ablations"]}
    assert list(a1.keys()) == list(a2.keys())
    for name in a1:
        assert a1[name]["planned_episodes"] == a2[name]["planned_episodes"]
        assert a1[name]["sample_count"] == a2[name]["sample_count"]
        assert a1[name]["avg_time_above_sla_s"] == a2[name]["avg_time_above_sla_s"]
        assert a1[name]["avg_p95_latency_ms"] == a2[name]["avg_p95_latency_ms"]
        assert a1[name]["unsafe"] == a2[name]["unsafe"]

    # Real computed deltas reflect actual controller behavior (no static placeholders)
    assert a1["Full_ESA"]["unsafe"] == 0
    assert a1["ESA_no_SafetyGate"]["delta_p95"] > 0
    assert a1["B0_StaticRules"]["delta_sla"] > 0


def test_hidden_seeds_are_redacted_when_included():
    res = runner.run_ablations(quick=True, include_hidden=True)
    assert res["seed_classification"] == "mixed"
    assert res["hidden_seed_count"] == 1
    for s in SEALED_HIDDEN_SEEDS:
        assert s not in res["public_seeds"]
    hidden_eps = [ep for ep in res["raw_episodes"] if ep["is_hidden_seed"]]
    assert len(hidden_eps) > 0
    assert all(ep["seed"] is None for ep in hidden_eps)


def test_failed_rollout_is_recorded_explicitly(monkeypatch):
    orig = runner.run_single_rollout

    def flaky_rollout(controller, scenario, seed, is_hidden):
        if controller.name == "B0_StaticRules":
            raise RuntimeError("injected simulator fault")
        return orig(controller, scenario, seed, is_hidden)

    monkeypatch.setattr(runner, "run_single_rollout", flaky_rollout)
    res = runner.run_ablations(quick=True, include_hidden=False)
    assert res["failed_episodes"] > 0
    b0 = next(a for a in res["ablations"] if a["name"] == "B0_StaticRules")
    assert b0["status"] == "failed"
    assert b0["sample_count"] == 0
    assert b0["avg_time_above_sla_s"] is None
    assert len(b0["failures"]) == b0["planned_episodes"]


def test_ablation_json_export_contains_provenance_and_no_hidden_seeds(tmp_path):
    out_file = tmp_path / "esa_rbench_ablations.json"
    res = runner.run_ablations(quick=True, include_hidden=True, output_path=str(out_file))
    assert out_file.exists()
    raw_text = out_file.read_text()
    for hs in SEALED_HIDDEN_SEEDS:
        assert str(hs) not in raw_text
    parsed = json.loads(raw_text)
    assert parsed["run_id"] == res["run_id"]
    assert parsed["git_commit_sha"]
    assert len(parsed["raw_episodes"]) == parsed["planned_episodes"]

