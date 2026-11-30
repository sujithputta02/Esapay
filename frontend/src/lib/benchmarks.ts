export interface BenchmarkRunSummary {
  run_id: string;
  run_kind: string;
  status: string;
  scenario: string;
  suite_name: string;
  suite_version: string;
  git_commit_sha: string;
  repo_version: string;
  seed_classification: string;
  public_seeds: number[];
  controller_config: Record<string, any>;
  model_provider: string | null;
  model_revision: string | null;
  planned_episodes: number;
  completed_episodes: number;
  failed_episodes: number;
  reproducibility_status: string;
  aggregate_metrics: Record<string, any>;
  failure_reason: string | null;
  initiated_by: string | null;
  started_at: string;
  completed_at: string | null;
}

export interface BenchmarkRunDetail {
  run: BenchmarkRunSummary;
  raw_payload: Record<string, any>;
  episodes: Array<{
    episode_id: string;
    scenario: string;
    controller: string;
    seed: number | null;
    is_hidden_seed: boolean;
    status: string;
    metrics_json: Record<string, any>;
    failure_reason: string | null;
    created_at: string;
  }>;
  ablations: Array<{
    ablation_id: string;
    variant: string;
    description: string;
    status: string;
    sample_count: number;
    metrics_json: Record<string, any>;
    failure_reason: string | null;
    created_at: string;
  }>;
}

export function formatMetricMs(val: unknown): string {
  return typeof val === 'number' && Number.isFinite(val) ? `${val.toFixed(1)} ms` : 'Unavailable';
}

export function formatMetricCount(val: unknown): string {
  return typeof val === 'number' && Number.isFinite(val) ? `${val}` : 'Unavailable';
}

export function formatTimestamp(ts: string | null | undefined): string {
  if (!ts) return 'Unavailable';
  const d = new Date(ts);
  return Number.isNaN(d.getTime()) ? ts : d.toISOString().replace('T', ' ').slice(0, 19) + ' UTC';
}

export function buildBenchmarkExportPayload(
  selectedDetail: BenchmarkRunDetail | null,
  isPersisted: boolean,
): string | null {
  if (!isPersisted || !selectedDetail) {
    return null;
  }
  return JSON.stringify(selectedDetail, null, 2);
}

export function formatAblationVariantStatus(variant: {
  status?: string;
  sample_count?: number;
  failure_reason?: string | null;
}): string {
  const status = variant.status || 'unknown';
  const n = typeof variant.sample_count === 'number' ? variant.sample_count : 0;
  return `${status.toUpperCase()} (n=${n})`;
}
