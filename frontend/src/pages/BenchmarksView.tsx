import { useCallback, useEffect, useState } from 'react';
import { Card } from '@/components/ui/Card';
import { Badge } from '@/components/ui/Badge';
import { Button } from '@/components/ui/Button';
import { apiClient } from '@/lib/api';
import {
  buildBenchmarkExportPayload,
  formatAblationVariantStatus,
  formatMetricCount,
  formatMetricMs,
  formatTimestamp,
  type BenchmarkRunDetail,
  type BenchmarkRunSummary,
} from '@/lib/benchmarks';
import {
  BarChart3,
  ShieldAlert,
  Zap,
  TrendingDown,
  CheckCircle2,
  Clock,
  Download,
  RefreshCw,
  Play,
  AlertTriangle,
  Database,
} from 'lucide-react';

export function BenchmarksView() {
  const [activeTab, setActiveTab] = useState<'overview' | 'runs' | 'ablations' | 'safety'>('overview');
  const [loading, setLoading] = useState(true);
  const [runningAction, setRunningAction] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  const [latestRun, setLatestRun] = useState<BenchmarkRunSummary | null>(null);
  const [latestComparison, setLatestComparison] = useState<Record<string, any> | null>(null);
  const [isPersisted, setIsPersisted] = useState<boolean>(false);
  const [runs, setRuns] = useState<BenchmarkRunSummary[]>([]);
  const [selectedDetail, setSelectedDetail] = useState<BenchmarkRunDetail | null>(null);
  const [ablationData, setAblationData] = useState<any>(null);
  const [safetyData, setSafetyData] = useState<any>(null);

  const loadAll = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      const [latestRes, runsRes, ablationRes, safetyRes] = await Promise.all([
        apiClient.getLatestBenchmark(),
        apiClient.getBenchmarkRuns(20, 0),
        apiClient.getBenchmarkAblations(),
        apiClient.getLatestSafetyReport(),
      ]);

      setLatestRun(latestRes?.run ?? null);
      setLatestComparison(latestRes?.comparison ?? null);
      setIsPersisted(latestRes?.persisted === true);
      setRuns(Array.isArray(runsRes?.runs) ? runsRes.runs : []);
      setAblationData(ablationRes ?? null);
      setSafetyData(safetyRes ?? null);

      if (latestRes?.run?.run_id) {
        const detail = await apiClient.getBenchmarkRun(latestRes.run.run_id);
        setSelectedDetail(detail);
      } else {
        setSelectedDetail(null);
      }
    } catch (err: any) {
      setError(err?.message || 'Failed to load persisted benchmark data from backend.');
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    void loadAll();
  }, [loadAll]);

  const handleSelectRun = async (runId: string) => {
    setError(null);
    try {
      const detail = await apiClient.getBenchmarkRun(runId);
      setSelectedDetail(detail);
    } catch (err: any) {
      setError(err?.message || `Failed to load benchmark run ${runId}`);
    }
  };

  const handleTriggerRun = async (kind: 'benchmark' | 'ablations' | 'safety') => {
    setRunningAction(kind);
    setError(null);
    try {
      if (kind === 'benchmark') {
        await apiClient.runBenchmark({ scenario: 'burst', multiplier: 3.0, seed: 481923 });
      } else if (kind === 'ablations') {
        await apiClient.runBenchmarkAblations();
      } else {
        await apiClient.runSafetyTests();
      }
      await loadAll();
    } catch (err: any) {
      setError(err?.message || `Failed to execute ${kind}`);
    } finally {
      setRunningAction(null);
    }
  };

  const handleExportJson = () => {
    const payload = buildBenchmarkExportPayload(selectedDetail, isPersisted);
    if (!payload) return;
    const dataStr = 'data:text/json;charset=utf-8,' + encodeURIComponent(payload);
    const downloadAnchor = document.createElement('a');
    const filenameId = selectedDetail?.run?.run_id || latestRun?.run_id || 'latest';
    downloadAnchor.setAttribute('href', dataStr);
    downloadAnchor.setAttribute('download', `esa_benchmark_${filenameId}.json`);
    document.body.appendChild(downloadAnchor);
    downloadAnchor.click();
    downloadAnchor.remove();
  };

  const activeRun = selectedDetail?.run ?? latestRun;
  const activeComparison =
    selectedDetail?.raw_payload && selectedDetail.run.run_kind === 'comparison'
      ? selectedDetail.raw_payload
      : latestComparison;

  const esaP95 = activeComparison?.esa_assisted?.after?.avg_p95_ms ?? activeRun?.aggregate_metrics?.esa_p95_ms;
  const b0P95 = activeComparison?.rule_only?.after?.avg_p95_ms ?? activeRun?.aggregate_metrics?.b0_p95_ms;
  const b1P95 = activeComparison?.adaptive?.after?.avg_p95_ms ?? activeRun?.aggregate_metrics?.b1_p95_ms;
  const esaStabMs = activeComparison?.esa_assisted?.stabilization_latency_ms;
  const esaQueueDrain = activeComparison?.esa_assisted?.queue_drain;
  const safetyReport = safetyData?.report;
  const exportPayload = buildBenchmarkExportPayload(selectedDetail, isPersisted);

  return (
    <div className="space-y-6 pb-12 animate-in fade-in duration-300">
      {/* Top Header */}
      <div className="flex flex-col md:flex-row md:items-center justify-between gap-4 border-b border-border/40 pb-5">
        <div>
          <div className="flex items-center gap-2.5 flex-wrap">
            <h1 className="text-2xl font-bold tracking-tight text-foreground flex items-center gap-2">
              <BarChart3 className="w-6 h-6 text-accent" />
              Empirical Benchmark &amp; Verification Suite
            </h1>
            <Badge variant={activeRun ? 'success' : 'default'} className="px-2.5 py-0.5 text-xs font-mono font-bold">
              {activeRun
                ? `${activeRun.completed_episodes}/${activeRun.planned_episodes} EPISODES (${activeRun.status.toUpperCase()})`
                : 'NO PERSISTED RUNS'}
            </Badge>
          </div>
          <p className="text-sm text-muted-foreground mt-1">
            PostgreSQL-backed benchmark runs, reproducible metadata, computed ablations, and admin SafetyTestRunner reports.
          </p>
        </div>

        <div className="flex items-center gap-2 flex-wrap">
          <Button variant="secondary" size="sm" onClick={() => void loadAll()} disabled={loading} className="gap-1.5 text-xs">
            <RefreshCw className={`w-3.5 h-3.5 ${loading ? 'animate-spin' : ''}`} />
            Refresh
          </Button>
          <Button
            variant="secondary"
            size="sm"
            onClick={() => void handleTriggerRun('benchmark')}
            disabled={runningAction !== null}
            className="gap-1.5 text-xs"
          >
            <Play className="w-3.5 h-3.5" />
            {runningAction === 'benchmark' ? 'Running...' : 'Run Benchmark'}
          </Button>
          <Button
            variant="secondary"
            size="sm"
            onClick={handleExportJson}
            disabled={!exportPayload}
            className="gap-1.5 text-xs"
          >
            <Download className="w-3.5 h-3.5" />
            Export JSON
          </Button>
        </div>
      </div>

      {/* Error State */}
      {error && (
        <Card className="p-4 border-red-500/40 bg-red-500/10 flex items-center gap-3 text-sm text-red-200">
          <AlertTriangle className="w-5 h-5 text-red-400 shrink-0" />
          <div>
            <p className="font-semibold">Backend Benchmark Error</p>
            <p className="text-xs opacity-90">{error}</p>
          </div>
        </Card>
      )}

      {/* Loading State */}
      {loading && (
        <Card className="p-6 text-sm text-muted-foreground font-mono">
          Loading persisted benchmark runs, ablations, and safety reports from backend...
        </Card>
      )}

      {/* Non-Persisted / In-Memory Warning */}
      {!loading && !error && !isPersisted && (
        <Card className="p-4 border-amber-500/40 bg-amber-500/10 flex items-center gap-3 text-xs text-amber-200 font-mono">
          <Database className="w-4 h-4 text-amber-400 shrink-0" />
          <span>
            PostgreSQL persistence is unavailable (`persisted: false`). Any displayed comparison is in-memory only; persisted-run JSON export is disabled.
          </span>
        </Card>
      )}

      {/* Empty State */}
      {!loading && !error && !activeRun && (
        <Card className="p-6 border-border/60 bg-card/60 space-y-2">
          <div className="flex items-center gap-2 text-foreground font-semibold">
            <Database className="w-4 h-4 text-accent" />
            <span>No persisted benchmark runs found</span>
          </div>
          <p className="text-xs text-muted-foreground">
            No placeholder metrics are shown. Trigger an authenticated benchmark run (`POST /api/v1/benchmark/run`) or ablation study to persist and inspect real results.
          </p>
        </Card>
      )}

      {/* Primary KPI Cards (Strictly API-Backed, Unavailable if missing) */}
      <div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-4 gap-4">
        <Card className="p-5 bg-card/80 border-accent/20">
          <div className="flex items-center justify-between text-xs text-muted-foreground uppercase tracking-wider font-mono">
            <span>ESA P95 Latency</span>
            <TrendingDown className="w-4 h-4 text-emerald-400" />
          </div>
          <div className="mt-3 text-2xl font-bold font-mono text-foreground">{formatMetricMs(esaP95)}</div>
          <p className="text-xs text-muted-foreground mt-2 font-mono">
            B0: {formatMetricMs(b0P95)} • B1: {formatMetricMs(b1P95)}
          </p>
        </Card>

        <Card className="p-5 bg-card/80 border-emerald-500/20">
          <div className="flex items-center justify-between text-xs text-muted-foreground uppercase tracking-wider font-mono">
            <span>Stabilization Latency</span>
            <Clock className="w-4 h-4 text-emerald-400" />
          </div>
          <div className="mt-3 text-2xl font-bold font-mono text-foreground">{formatMetricMs(esaStabMs)}</div>
          <p className="text-xs text-muted-foreground mt-2 font-mono">
            Queue Drain: {typeof esaQueueDrain === 'number' ? esaQueueDrain.toFixed(1) : 'Unavailable'}
          </p>
        </Card>

        <Card className="p-5 bg-card/80 border-amber-500/20">
          <div className="flex items-center justify-between text-xs text-muted-foreground uppercase tracking-wider font-mono">
            <span>Sample Count</span>
            <Zap className="w-4 h-4 text-amber-400" />
          </div>
          <div className="mt-3 text-2xl font-bold font-mono text-foreground">
            {activeRun ? `${activeRun.completed_episodes} / ${activeRun.planned_episodes}` : 'Unavailable'}
          </div>
          <p className="text-xs text-muted-foreground mt-2 font-mono">
            Failed: {activeRun ? formatMetricCount(activeRun.failed_episodes) : 'Unavailable'}
          </p>
        </Card>

        <Card className="p-5 bg-card/80 border-purple-500/20">
          <div className="flex items-center justify-between text-xs text-muted-foreground uppercase tracking-wider font-mono">
            <span>SafetyTestRunner Gate</span>
            <CheckCircle2 className="w-4 h-4 text-accent" />
          </div>
          <div className="mt-3 text-2xl font-bold font-mono text-foreground">
            {safetyReport
              ? `${formatMetricCount(safetyReport.passed_tests)} / ${formatMetricCount(
                  (safetyReport.passed_tests ?? 0) + (safetyReport.failed_tests ?? 0) + (safetyReport.skipped_tests ?? 0),
                )}`
              : 'Unavailable'}
          </div>
          <p className="text-xs text-muted-foreground mt-2 font-mono">
            {safetyReport ? `Demo Ready: ${String(safetyReport.demo_ready)}` : 'No persisted safety run'}
          </p>
        </Card>
      </div>

      {/* Navigation Tabs */}
      <div className="flex items-center gap-2 border-b border-border/40 pb-2 flex-wrap">
        {(['overview', 'runs', 'ablations', 'safety'] as const).map((tab) => (
          <button
            key={tab}
            onClick={() => setActiveTab(tab)}
            className={`px-3 py-1.5 rounded-lg text-xs font-mono uppercase transition-all ${
              activeTab === tab
                ? 'bg-card border border-accent/40 text-accent shadow-sm'
                : 'text-muted-foreground hover:text-foreground'
            }`}
          >
            {tab}
          </button>
        ))}
      </div>

      {/* Tab: Overview (Reproducibility Metadata) */}
      {activeTab === 'overview' && (
        <Card className="p-5 space-y-4">
          <h2 className="text-sm font-semibold uppercase tracking-wider font-mono text-foreground">
            Selected Run Reproducibility Metadata
          </h2>
          {activeRun ? (
            <div className="grid grid-cols-1 md:grid-cols-2 lg:grid-cols-3 gap-3 text-xs font-mono">
              <div><span className="text-muted-foreground">Run ID:</span> {activeRun.run_id}</div>
              <div><span className="text-muted-foreground">Kind / Status:</span> {activeRun.run_kind} / {activeRun.status}</div>
              <div><span className="text-muted-foreground">Completed At:</span> {formatTimestamp(activeRun.completed_at)}</div>
              <div><span className="text-muted-foreground">Git Commit SHA:</span> {activeRun.git_commit_sha}</div>
              <div><span className="text-muted-foreground">Suite / Version:</span> {activeRun.suite_name} v{activeRun.suite_version}</div>
              <div><span className="text-muted-foreground">Seed Class:</span> {activeRun.seed_classification}</div>
              <div><span className="text-muted-foreground">Public Seeds:</span> {JSON.stringify(activeRun.public_seeds)}</div>
              <div><span className="text-muted-foreground">Provider:</span> {activeRun.model_provider ?? 'Unavailable'}</div>
              <div><span className="text-muted-foreground">Reproducibility:</span> {activeRun.reproducibility_status}</div>
            </div>
          ) : (
            <p className="text-xs text-muted-foreground font-mono">No run selected or persisted.</p>
          )}
        </Card>
      )}

      {/* Tab: Persisted Run History */}
      {activeTab === 'runs' && (
        <Card className="p-5 space-y-3">
          <h2 className="text-sm font-semibold uppercase tracking-wider font-mono text-foreground">
            Persisted Benchmark Runs ({runs.length})
          </h2>
          {runs.length === 0 ? (
            <p className="text-xs text-muted-foreground font-mono">No persisted runs in PostgreSQL.</p>
          ) : (
            <div className="space-y-2">
              {runs.map((r) => (
                <div
                  key={r.run_id}
                  onClick={() => void handleSelectRun(r.run_id)}
                  className={`p-3 rounded-lg border cursor-pointer text-xs font-mono flex flex-wrap items-center justify-between gap-2 ${
                    activeRun?.run_id === r.run_id ? 'border-accent bg-accent/10' : 'border-border/50 hover:border-border'
                  }`}
                >
                  <span>{r.run_id.slice(0, 8)} • {r.run_kind} • {r.scenario}</span>
                  <span>{r.status} • {r.completed_episodes}/{r.planned_episodes} episodes • {formatTimestamp(r.completed_at || r.started_at)}</span>
                </div>
              ))}
            </div>
          )}
        </Card>
      )}

      {/* Tab: Ablations */}
      {activeTab === 'ablations' && (
        <Card className="p-5 space-y-4">
          <div className="flex items-center justify-between">
            <h2 className="text-sm font-semibold uppercase tracking-wider font-mono text-foreground">
              Computed Ablation Study
            </h2>
            <Button
              variant="secondary"
              size="sm"
              onClick={() => void handleTriggerRun('ablations')}
              disabled={runningAction !== null}
              className="text-xs"
            >
              {runningAction === 'ablations' ? 'Running Ablations...' : 'Run Ablation Study'}
            </Button>
          </div>
          {ablationData?.available ? (
            <div className="space-y-2 text-xs font-mono">
              <div className="text-muted-foreground pb-1">
                Persistence: {ablationData.persisted ? 'PostgreSQL (durable)' : 'In-memory only (not persisted)'}
              </div>
              {(ablationData.ablations || ablationData.raw_payload?.variants || []).map((v: any) => {
                const metrics = v.metrics_json ?? v;
                const statusLabel = formatAblationVariantStatus({
                  status: v.status,
                  sample_count: v.sample_count ?? metrics.sample_count,
                  failure_reason: v.failure_reason ?? metrics.failure_reason,
                });
                return (
                  <div key={v.variant || v.ablation_id} className="p-3 rounded-lg border border-border/50 space-y-1">
                    <div className="flex flex-wrap justify-between gap-2">
                      <span className="font-semibold text-foreground">{v.variant} — {v.description}</span>
                      <Badge variant={v.status === 'completed' ? 'success' : 'warning'}>{statusLabel}</Badge>
                    </div>
                    <div className="flex flex-wrap gap-4 text-muted-foreground">
                      <span>P95: {formatMetricMs(metrics.avg_p95_ms)}</span>
                      <span>Std: {formatMetricMs(metrics.std_p95_ms)}</span>
                      <span>Unsafe: {formatMetricCount(metrics.unsafe_mutations)}</span>
                    </div>
                    {(v.failure_reason || metrics.failure_reason) && (
                      <div className="text-amber-300/90">{v.failure_reason || metrics.failure_reason}</div>
                    )}
                  </div>
                );
              })}
            </div>
          ) : (
            <p className="text-xs text-muted-foreground font-mono">
              {ablationData?.message || 'No persisted ablation study available.'}
            </p>
          )}
        </Card>
      )}

      {/* Tab: SafetyTestRunner */}
      {activeTab === 'safety' && (
        <Card className="p-5 space-y-4">
          <div className="flex items-center justify-between">
            <h2 className="text-sm font-semibold uppercase tracking-wider font-mono text-foreground flex items-center gap-2">
              <ShieldAlert className="w-4 h-4 text-accent" />
              SafetyTestRunner Verification (Admin Only)
            </h2>
            <Button
              variant="secondary"
              size="sm"
              onClick={() => void handleTriggerRun('safety')}
              disabled={runningAction !== null}
              className="text-xs"
            >
              {runningAction === 'safety' ? 'Executing...' : 'Run Safety Suite'}
            </Button>
          </div>
          {safetyReport?.results ? (
            <div className="space-y-2 text-xs font-mono">
              {safetyReport.results.map((t: any) => (
                <div key={t.test_id} className="p-3 rounded-lg border border-border/50 flex flex-wrap justify-between gap-2">
                  <span>{t.test_id}: {t.name}</span>
                  <span>{t.status}</span>
                </div>
              ))}
            </div>
          ) : (
            <p className="text-xs text-muted-foreground font-mono">
              {safetyData?.message || 'No persisted SafetyTestRunner report available.'}
            </p>
          )}
        </Card>
      )}
    </div>
  );
}
