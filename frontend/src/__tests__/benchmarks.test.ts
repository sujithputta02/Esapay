import './env.d.ts';
import { describe, it, expect, mock } from 'bun:test';
import { ApiClient } from '../lib/api';
import {
  buildBenchmarkExportPayload,
  formatAblationVariantStatus,
  formatMetricCount,
  formatMetricMs,
  type BenchmarkRunDetail,
} from '../lib/benchmarks';

describe('Phase 5.2a Benchmark Integrity & Live API Integration', () => {
  it('ApiClient fetches latest benchmark, paginated runs, run detail, ablations, and safety report', async () => {
    const calls: string[] = [];
    const originalFetch = globalThis.fetch;
    globalThis.fetch = mock(async (url: string | URL | Request) => {
      calls.push(String(url));
      return new Response(JSON.stringify({ ok: true, runs: [] }), {
        status: 200,
        headers: { 'Content-Type': 'application/json' },
      });
    }) as unknown as typeof fetch;

    try {
      const client = new ApiClient('http://localhost:8080');
      await client.getLatestBenchmark();
      await client.getBenchmarkRuns(10, 0, 'comparison');
      await client.getBenchmarkRun('11111111-1111-1111-1111-111111111111');
      await client.getBenchmarkAblations();
      await client.getLatestSafetyReport();

      expect(calls).toEqual([
        'http://localhost:8080/api/v1/benchmark/latest',
        'http://localhost:8080/api/v1/benchmark/runs?limit=10&offset=0&kind=comparison',
        'http://localhost:8080/api/v1/benchmark/runs/11111111-1111-1111-1111-111111111111',
        'http://localhost:8080/api/v1/benchmark/ablations',
        'http://localhost:8080/api/v1/safety/latest',
      ]);
    } finally {
      globalThis.fetch = originalFetch;
    }
  });

  it('labels unavailable metrics as Unavailable instead of fabricating values', () => {
    expect(formatMetricMs(undefined)).toBe('Unavailable');
    expect(formatMetricMs(Number.NaN)).toBe('Unavailable');
    expect(formatMetricMs(142.36)).toBe('142.4 ms');
    expect(formatMetricCount(null)).toBe('Unavailable');
    expect(formatMetricCount(10)).toBe('10');
  });

  it('disables export for non-persisted results and exports exact selected persisted run without hidden seeds', () => {
    expect(buildBenchmarkExportPayload(null, true)).toBeNull();
    expect(buildBenchmarkExportPayload(null, false)).toBeNull();

    const detail: BenchmarkRunDetail = {
      run: {
        run_id: 'run-uuid-123',
        run_kind: 'comparison',
        status: 'completed',
        scenario: 'burst',
        suite_name: 'esa-rust-comparison',
        suite_version: '1.0.0',
        git_commit_sha: 'bb30d2b',
        repo_version: '0.1.0',
        seed_classification: 'public',
        public_seeds: [481923],
        controller_config: {},
        model_provider: null,
        model_revision: null,
        planned_episodes: 3,
        completed_episodes: 3,
        failed_episodes: 0,
        reproducibility_status: 'reproducible',
        aggregate_metrics: { esa_p95_ms: 141.2 },
        failure_reason: null,
        initiated_by: 'admin',
        started_at: '2026-11-30T00:00:00Z',
        completed_at: '2026-11-30T00:00:02Z',
      },
      raw_payload: { esa_p95_ms: 141.2 },
      episodes: [
        {
          episode_id: 'ep-1',
          scenario: 'L7',
          controller: 'B2_esa',
          seed: null,
          is_hidden_seed: true,
          status: 'completed',
          metrics_json: { p95_ms: 141.2 },
          failure_reason: null,
          created_at: '2026-11-30T00:00:02Z',
        },
      ],
      ablations: [],
    };

    // Non-persisted results must never be exported as persisted runs
    expect(buildBenchmarkExportPayload(detail, false)).toBeNull();

    const exported = buildBenchmarkExportPayload(detail, true);
    expect(exported).not.toBeNull();
    expect(exported!).not.toContain('991011');
    const parsed = JSON.parse(exported!);
    expect(parsed.run.run_id).toBe('run-uuid-123');
    expect(parsed.run.git_commit_sha).toBe('bb30d2b');
    expect(parsed.episodes[0].seed).toBeNull();
  });

  it('formats ablation variant status with explicit sample count and never labels not_implemented as completed', () => {
    expect(formatAblationVariantStatus({ status: 'completed', sample_count: 5 })).toBe('COMPLETED (n=5)');
    expect(formatAblationVariantStatus({ status: 'not_implemented', sample_count: 0 })).toBe(
      'NOT_IMPLEMENTED (n=0)',
    );
  });

  it('BenchmarksView contains no legacy hardcoded placeholder KPI numbers', async () => {
    const src = await Bun.file(new URL('../pages/BenchmarksView.tsx', import.meta.url)).text();
    expect(src).not.toContain('155 EVALUATED RUNS');
    expect(src).not.toContain('0 / 650');
    expect(src).not.toContain('156 ms');
    expect(src).toContain('getLatestBenchmark');
    expect(src).toContain('getBenchmarkRuns');
    expect(src).toContain('getLatestSafetyReport');
  });
});
