//! Durable PostgreSQL persistence for Digital Twin benchmarks, ablations, and safety reports.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{PgPool, Row};
use uuid::Uuid;

pub const BENCHMARK_SCHEMA_VERSION: i32 = 1;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BenchmarkRunKind {
    Comparison,
    Harness,
    Ablation,
    Safety,
}

impl BenchmarkRunKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Comparison => "comparison",
            Self::Harness => "harness",
            Self::Ablation => "ablation",
            Self::Safety => "safety",
        }
    }

    pub fn from_str(s: &str) -> Option<Self> {
        match s {
            "comparison" => Some(Self::Comparison),
            "harness" => Some(Self::Harness),
            "ablation" => Some(Self::Ablation),
            "safety" => Some(Self::Safety),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BenchmarkRunStatus {
    Queued,
    Running,
    Completed,
    Partial,
    Failed,
    Cancelled,
}

impl BenchmarkRunStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Partial => "partial",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchmarkMetadata {
    pub git_commit_sha: String,
    pub repo_version: String,
    pub suite_name: String,
    pub suite_version: String,
    pub seed_classification: String,
    pub public_seeds: Vec<u64>,
    pub controller_config: serde_json::Value,
    pub model_provider: Option<String>,
    pub model_revision: Option<String>,
    pub reproducibility_status: String,
}

impl BenchmarkMetadata {
    pub fn from_git_sha(
        git_sha: Option<&str>,
        suite_name: impl Into<String>,
        suite_version: impl Into<String>,
        public_seeds: Vec<u64>,
        controller_config: serde_json::Value,
    ) -> Self {
        let valid_sha = git_sha
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "unknown" && !s.starts_with("pkg-"))
            .map(ToString::to_string);

        let (git_commit_sha, reproducibility_status) = match valid_sha {
            Some(sha) => (sha, "reproducible".to_string()),
            None => ("unknown".to_string(), "partial".to_string()),
        };

        Self {
            git_commit_sha,
            repo_version: env!("CARGO_PKG_VERSION").to_string(),
            suite_name: suite_name.into(),
            suite_version: suite_version.into(),
            seed_classification: "public".to_string(),
            public_seeds,
            controller_config,
            model_provider: std::env::var("AI_PROVIDER").ok(),
            model_revision: None,
            reproducibility_status,
        }
    }

    pub fn current(
        suite_name: impl Into<String>,
        suite_version: impl Into<String>,
        public_seeds: Vec<u64>,
        controller_config: serde_json::Value,
    ) -> Self {
        let runtime_sha = std::env::var("GIT_COMMIT_SHA").ok();
        let resolved_sha = option_env!("GIT_COMMIT_SHA")
            .filter(|s| !s.trim().is_empty())
            .or(runtime_sha.as_deref());

        Self::from_git_sha(
            resolved_sha,
            suite_name,
            suite_version,
            public_seeds,
            controller_config,
        )
    }
}

const SEALED_HIDDEN_SEEDS: &[i64] = &[
    991011, 991012, 991013, 991014, 991015, 991016, 991017, 991018, 991019, 991020,
];

/// Recursively redacts any sealed hidden seeds from outward-facing JSON values.
pub fn redact_hidden_seeds(value: &mut serde_json::Value, extra_hidden_seeds: &[i64]) {
    let mut hidden_set: Vec<i64> = SEALED_HIDDEN_SEEDS.to_vec();
    for &s in extra_hidden_seeds {
        if !hidden_set.contains(&s) {
            hidden_set.push(s);
        }
    }
    redact_value_recursive(value, &hidden_set);
}

fn redact_value_recursive(value: &mut serde_json::Value, hidden_seeds: &[i64]) {
    match value {
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                if hidden_seeds.contains(&i) {
                    *value = serde_json::Value::Null;
                }
            }
        }
        serde_json::Value::String(s) => {
            for &hs in hidden_seeds {
                let needle = hs.to_string();
                if s.contains(&needle) {
                    *s = s.replace(&needle, "[REDACTED_HIDDEN_SEED]");
                }
            }
        }
        serde_json::Value::Array(arr) => {
            for item in arr.iter_mut() {
                redact_value_recursive(item, hidden_seeds);
            }
        }
        serde_json::Value::Object(map) => {
            let is_hidden_obj = map
                .get("is_hidden_seed")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if is_hidden_obj && map.contains_key("seed") {
                map.insert("seed".to_string(), serde_json::Value::Null);
            }
            for (k, v) in map.iter_mut() {
                if k == "hidden_seeds" || k == "sealed_hidden_seeds" {
                    *v = serde_json::Value::String("[REDACTED_HIDDEN_SEEDS]".to_string());
                } else {
                    redact_value_recursive(v, hidden_seeds);
                }
            }
        }
        _ => {}
    }
}

fn redact_summary_hidden_seeds(summary: &mut BenchmarkRunSummary, hidden_seeds: &[i64]) {
    redact_hidden_seeds(&mut summary.public_seeds, hidden_seeds);
    redact_hidden_seeds(&mut summary.controller_config, hidden_seeds);
    redact_hidden_seeds(&mut summary.aggregate_metrics, hidden_seeds);
    if let Some(reason) = summary.failure_reason.as_mut() {
        let mut v = serde_json::Value::String(reason.clone());
        redact_hidden_seeds(&mut v, hidden_seeds);
        if let Some(s) = v.as_str() {
            *reason = s.to_string();
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewBenchmarkEpisode {
    pub scenario: String,
    pub controller: String,
    pub seed: i64,
    pub is_hidden_seed: bool,
    pub status: String,
    pub metrics_json: serde_json::Value,
    pub failure_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewBenchmarkAblation {
    pub variant: String,
    pub description: String,
    pub status: String,
    pub sample_count: i32,
    pub metrics_json: serde_json::Value,
    pub failure_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchmarkRunSummary {
    pub run_id: Uuid,
    pub run_kind: String,
    pub status: String,
    pub scenario: String,
    pub suite_name: String,
    pub suite_version: String,
    pub git_commit_sha: String,
    pub repo_version: String,
    pub seed_classification: String,
    pub public_seeds: serde_json::Value,
    pub controller_config: serde_json::Value,
    pub model_provider: Option<String>,
    pub model_revision: Option<String>,
    pub planned_episodes: i32,
    pub completed_episodes: i32,
    pub failed_episodes: i32,
    pub reproducibility_status: String,
    pub aggregate_metrics: serde_json::Value,
    pub failure_reason: Option<String>,
    pub initiated_by: Option<String>,
    pub started_at: DateTime<Utc>,
    pub completed_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchmarkEpisodeRecord {
    pub episode_id: Uuid,
    pub scenario: String,
    pub controller: String,
    pub seed: Option<i64>,
    pub is_hidden_seed: bool,
    pub status: String,
    pub metrics_json: serde_json::Value,
    pub failure_reason: Option<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchmarkAblationRecord {
    pub ablation_id: Uuid,
    pub variant: String,
    pub description: String,
    pub status: String,
    pub sample_count: i32,
    pub metrics_json: serde_json::Value,
    pub failure_reason: Option<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchmarkRunDetail {
    pub run: BenchmarkRunSummary,
    pub raw_payload: serde_json::Value,
    pub episodes: Vec<BenchmarkEpisodeRecord>,
    pub ablations: Vec<BenchmarkAblationRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PaginatedBenchmarkRuns {
    pub runs: Vec<BenchmarkRunSummary>,
    pub total: i64,
    pub limit: i64,
    pub offset: i64,
}

#[derive(Clone)]
pub struct PostgresBenchmarkStore {
    pool: PgPool,
}

impl PostgresBenchmarkStore {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn init_schema(&self) -> Result<(), sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock(918273645)")
            .execute(&mut *tx)
            .await?;

        sqlx::raw_sql(
            r#"
            CREATE TABLE IF NOT EXISTS esa_benchmark_schema_migrations (
                version INTEGER PRIMARY KEY,
                applied_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
            );

            CREATE TABLE IF NOT EXISTS esa_benchmark_runs (
                run_id UUID PRIMARY KEY,
                run_kind VARCHAR(32) NOT NULL,
                status VARCHAR(32) NOT NULL,
                scenario VARCHAR(128) NOT NULL,
                suite_name VARCHAR(128) NOT NULL,
                suite_version VARCHAR(64) NOT NULL,
                git_commit_sha VARCHAR(64) NOT NULL,
                repo_version VARCHAR(64) NOT NULL,
                seed_classification VARCHAR(32) NOT NULL,
                seeds_json JSONB NOT NULL DEFAULT '[]'::jsonb,
                controller_config JSONB NOT NULL DEFAULT '{}'::jsonb,
                model_provider VARCHAR(64),
                model_revision VARCHAR(128),
                planned_episodes INTEGER NOT NULL DEFAULT 0,
                completed_episodes INTEGER NOT NULL DEFAULT 0,
                failed_episodes INTEGER NOT NULL DEFAULT 0,
                reproducibility_status VARCHAR(32) NOT NULL,
                aggregate_metrics JSONB NOT NULL DEFAULT '{}'::jsonb,
                raw_payload JSONB NOT NULL DEFAULT '{}'::jsonb,
                failure_reason TEXT,
                initiated_by VARCHAR(255),
                started_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
                completed_at TIMESTAMPTZ,
                created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
            );

            CREATE TABLE IF NOT EXISTS esa_benchmark_episodes (
                episode_id UUID PRIMARY KEY,
                run_id UUID NOT NULL REFERENCES esa_benchmark_runs(run_id) ON DELETE CASCADE,
                scenario VARCHAR(64) NOT NULL,
                controller VARCHAR(64) NOT NULL,
                seed BIGINT NOT NULL,
                is_hidden_seed BOOLEAN NOT NULL DEFAULT FALSE,
                status VARCHAR(32) NOT NULL,
                metrics_json JSONB NOT NULL DEFAULT '{}'::jsonb,
                failure_reason TEXT,
                created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
            );

            CREATE TABLE IF NOT EXISTS esa_benchmark_ablations (
                ablation_id UUID PRIMARY KEY,
                run_id UUID NOT NULL REFERENCES esa_benchmark_runs(run_id) ON DELETE CASCADE,
                variant VARCHAR(64) NOT NULL,
                description TEXT NOT NULL,
                status VARCHAR(32) NOT NULL,
                sample_count INTEGER NOT NULL DEFAULT 0,
                metrics_json JSONB NOT NULL DEFAULT '{}'::jsonb,
                failure_reason TEXT,
                created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
            );

            CREATE INDEX IF NOT EXISTS idx_esa_benchmark_runs_kind_completed
                ON esa_benchmark_runs (run_kind, status, completed_at DESC NULLS LAST, started_at DESC);
            CREATE INDEX IF NOT EXISTS idx_esa_benchmark_episodes_run_id
                ON esa_benchmark_episodes (run_id);
            CREATE INDEX IF NOT EXISTS idx_esa_benchmark_ablations_run_id
                ON esa_benchmark_ablations (run_id);
            "#,
        )
        .execute(&mut *tx)
        .await?;

        sqlx::query(
            r#"
            INSERT INTO esa_benchmark_schema_migrations (version)
            VALUES ($1)
            ON CONFLICT (version) DO NOTHING
            "#,
        )
        .bind(BENCHMARK_SCHEMA_VERSION)
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok(())
    }

    pub async fn create_run(
        &self,
        kind: BenchmarkRunKind,
        scenario: &str,
        planned_episodes: i32,
        metadata: &BenchmarkMetadata,
        initiated_by: Option<&str>,
    ) -> Result<Uuid, sqlx::Error> {
        let run_id = Uuid::new_v4();
        let seeds_json = serde_json::to_value(&metadata.public_seeds).unwrap_or_default();

        sqlx::query(
            r#"
            INSERT INTO esa_benchmark_runs (
                run_id, run_kind, status, scenario, suite_name, suite_version,
                git_commit_sha, repo_version, seed_classification, seeds_json,
                controller_config, model_provider, model_revision,
                planned_episodes, reproducibility_status, initiated_by
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16)
            "#,
        )
        .bind(run_id)
        .bind(kind.as_str())
        .bind(BenchmarkRunStatus::Running.as_str())
        .bind(scenario)
        .bind(&metadata.suite_name)
        .bind(&metadata.suite_version)
        .bind(&metadata.git_commit_sha)
        .bind(&metadata.repo_version)
        .bind(&metadata.seed_classification)
        .bind(seeds_json)
        .bind(&metadata.controller_config)
        .bind(&metadata.model_provider)
        .bind(&metadata.model_revision)
        .bind(planned_episodes)
        .bind(&metadata.reproducibility_status)
        .bind(initiated_by)
        .execute(&self.pool)
        .await?;

        Ok(run_id)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn finalize_run(
        &self,
        run_id: Uuid,
        status: BenchmarkRunStatus,
        completed_episodes: i32,
        failed_episodes: i32,
        aggregate_metrics: serde_json::Value,
        raw_payload: serde_json::Value,
        failure_reason: Option<&str>,
        episodes: &[NewBenchmarkEpisode],
        ablations: &[NewBenchmarkAblation],
    ) -> Result<(), sqlx::Error> {
        let mut tx = self.pool.begin().await?;

        let updated = sqlx::query(
            r#"
            UPDATE esa_benchmark_runs
            SET status = $2,
                completed_episodes = $3,
                failed_episodes = $4,
                aggregate_metrics = $5,
                raw_payload = $6,
                failure_reason = $7,
                completed_at = NOW()
            WHERE run_id = $1 AND status IN ('queued', 'running')
            "#,
        )
        .bind(run_id)
        .bind(status.as_str())
        .bind(completed_episodes)
        .bind(failed_episodes)
        .bind(aggregate_metrics)
        .bind(raw_payload)
        .bind(failure_reason)
        .execute(&mut *tx)
        .await?;

        if updated.rows_affected() == 0 {
            return Err(sqlx::Error::RowNotFound);
        }

        for ep in episodes {
            sqlx::query(
                r#"
                INSERT INTO esa_benchmark_episodes (
                    episode_id, run_id, scenario, controller, seed, is_hidden_seed,
                    status, metrics_json, failure_reason
                )
                VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
                "#,
            )
            .bind(Uuid::new_v4())
            .bind(run_id)
            .bind(&ep.scenario)
            .bind(&ep.controller)
            .bind(ep.seed)
            .bind(ep.is_hidden_seed)
            .bind(&ep.status)
            .bind(&ep.metrics_json)
            .bind(&ep.failure_reason)
            .execute(&mut *tx)
            .await?;
        }

        for ab in ablations {
            sqlx::query(
                r#"
                INSERT INTO esa_benchmark_ablations (
                    ablation_id, run_id, variant, description, status,
                    sample_count, metrics_json, failure_reason
                )
                VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
                "#,
            )
            .bind(Uuid::new_v4())
            .bind(run_id)
            .bind(&ab.variant)
            .bind(&ab.description)
            .bind(&ab.status)
            .bind(ab.sample_count)
            .bind(&ab.metrics_json)
            .bind(&ab.failure_reason)
            .execute(&mut *tx)
            .await?;
        }

        tx.commit().await?;
        Ok(())
    }

    pub async fn fail_run(&self, run_id: Uuid, reason: &str) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"
            UPDATE esa_benchmark_runs
            SET status = 'failed',
                failure_reason = $2,
                completed_at = NOW()
            WHERE run_id = $1 AND status IN ('queued', 'running')
            "#,
        )
        .bind(run_id)
        .bind(reason)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn get_latest_completed(
        &self,
        kind: BenchmarkRunKind,
    ) -> Result<Option<BenchmarkRunDetail>, sqlx::Error> {
        let row = sqlx::query(
            r#"
            SELECT run_id
            FROM esa_benchmark_runs
            WHERE run_kind = $1 AND status IN ('completed', 'partial')
            ORDER BY completed_at DESC NULLS LAST, started_at DESC
            LIMIT 1
            "#,
        )
        .bind(kind.as_str())
        .fetch_optional(&self.pool)
        .await?;

        match row {
            Some(r) => {
                let run_id: Uuid = r.get("run_id");
                self.get_by_run_id(run_id).await
            }
            None => Ok(None),
        }
    }

    pub async fn get_by_run_id(
        &self,
        run_id: Uuid,
    ) -> Result<Option<BenchmarkRunDetail>, sqlx::Error> {
        let row = sqlx::query(
            r#"
            SELECT run_id, run_kind, status, scenario, suite_name, suite_version,
                   git_commit_sha, repo_version, seed_classification, seeds_json,
                   controller_config, model_provider, model_revision,
                   planned_episodes, completed_episodes, failed_episodes,
                   reproducibility_status, aggregate_metrics, raw_payload,
                   failure_reason, initiated_by, started_at, completed_at
            FROM esa_benchmark_runs
            WHERE run_id = $1
            "#,
        )
        .bind(run_id)
        .fetch_optional(&self.pool)
        .await?;

        let Some(r) = row else {
            return Ok(None);
        };

        let mut raw_payload: serde_json::Value = r.get("raw_payload");
        let mut run = row_to_summary(&r);

        let ep_rows = sqlx::query(
            r#"
            SELECT episode_id, scenario, controller, seed, is_hidden_seed,
                   status, metrics_json, failure_reason, created_at
            FROM esa_benchmark_episodes
            WHERE run_id = $1
            ORDER BY created_at ASC
            "#,
        )
        .bind(run_id)
        .fetch_all(&self.pool)
        .await?;

        // Collect all hidden seed values for this run so we can scrub them everywhere
        let mut hidden_seed_vals: Vec<i64> = Vec::new();
        for er in &ep_rows {
            if er.get::<bool, _>("is_hidden_seed") {
                hidden_seed_vals.push(er.get::<i64, _>("seed"));
            }
        }

        // Never expose sealed hidden seeds through API responses
        let episodes = ep_rows
            .into_iter()
            .map(|er| {
                let is_hidden: bool = er.get("is_hidden_seed");
                let seed_val: i64 = er.get("seed");
                let mut metrics_json: serde_json::Value = er.get("metrics_json");
                redact_hidden_seeds(&mut metrics_json, &hidden_seed_vals);
                BenchmarkEpisodeRecord {
                    episode_id: er.get("episode_id"),
                    scenario: er.get("scenario"),
                    controller: er.get("controller"),
                    seed: if is_hidden { None } else { Some(seed_val) },
                    is_hidden_seed: is_hidden,
                    status: er.get("status"),
                    metrics_json,
                    failure_reason: er.get("failure_reason"),
                    created_at: er.get("created_at"),
                }
            })
            .collect();

        let ab_rows = sqlx::query(
            r#"
            SELECT ablation_id, variant, description, status, sample_count,
                   metrics_json, failure_reason, created_at
            FROM esa_benchmark_ablations
            WHERE run_id = $1
            ORDER BY created_at ASC
            "#,
        )
        .bind(run_id)
        .fetch_all(&self.pool)
        .await?;

        let ablations = ab_rows
            .into_iter()
            .map(|ar| {
                let mut metrics_json: serde_json::Value = ar.get("metrics_json");
                redact_hidden_seeds(&mut metrics_json, &hidden_seed_vals);
                BenchmarkAblationRecord {
                    ablation_id: ar.get("ablation_id"),
                    variant: ar.get("variant"),
                    description: ar.get("description"),
                    status: ar.get("status"),
                    sample_count: ar.get("sample_count"),
                    metrics_json,
                    failure_reason: ar.get("failure_reason"),
                    created_at: ar.get("created_at"),
                }
            })
            .collect();

        redact_hidden_seeds(&mut raw_payload, &hidden_seed_vals);
        redact_summary_hidden_seeds(&mut run, &hidden_seed_vals);

        Ok(Some(BenchmarkRunDetail {
            run,
            raw_payload,
            episodes,
            ablations,
        }))
    }

    pub async fn list_runs(
        &self,
        kind: Option<BenchmarkRunKind>,
        limit: i64,
        offset: i64,
    ) -> Result<PaginatedBenchmarkRuns, sqlx::Error> {
        let clamped_limit = limit.clamp(1, 100);
        let clamped_offset = offset.max(0);
        let kind_str = kind.map(|k| k.as_str().to_string());

        let total: i64 = sqlx::query_scalar(
            r#"
            SELECT COUNT(*)
            FROM esa_benchmark_runs
            WHERE ($1::text IS NULL OR run_kind = $1)
            "#,
        )
        .bind(&kind_str)
        .fetch_one(&self.pool)
        .await?;

        let rows = sqlx::query(
            r#"
            SELECT run_id, run_kind, status, scenario, suite_name, suite_version,
                   git_commit_sha, repo_version, seed_classification, seeds_json,
                   controller_config, model_provider, model_revision,
                   planned_episodes, completed_episodes, failed_episodes,
                   reproducibility_status, aggregate_metrics,
                   failure_reason, initiated_by, started_at, completed_at
            FROM esa_benchmark_runs
            WHERE ($1::text IS NULL OR run_kind = $1)
            ORDER BY started_at DESC
            LIMIT $2 OFFSET $3
            "#,
        )
        .bind(&kind_str)
        .bind(clamped_limit)
        .bind(clamped_offset)
        .fetch_all(&self.pool)
        .await?;

        let mut runs: Vec<BenchmarkRunSummary> = rows.iter().map(row_to_summary).collect();
        let run_ids: Vec<Uuid> = runs.iter().map(|r| r.run_id).collect();
        let hidden_rows = if run_ids.is_empty() {
            Vec::new()
        } else {
            sqlx::query(
                r#"
                SELECT run_id, seed
                FROM esa_benchmark_episodes
                WHERE run_id = ANY($1) AND is_hidden_seed = TRUE
                "#,
            )
            .bind(&run_ids)
            .fetch_all(&self.pool)
            .await?
        };
        let mut hidden_by_run: std::collections::HashMap<Uuid, Vec<i64>> =
            std::collections::HashMap::new();
        for hr in hidden_rows {
            let rid: Uuid = hr.get("run_id");
            let s: i64 = hr.get("seed");
            hidden_by_run.entry(rid).or_default().push(s);
        }
        for r in &mut runs {
            let extra = hidden_by_run
                .get(&r.run_id)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            redact_summary_hidden_seeds(r, extra);
        }

        Ok(PaginatedBenchmarkRuns {
            runs,
            total,
            limit: clamped_limit,
            offset: clamped_offset,
        })
    }
}

fn row_to_summary(r: &sqlx::postgres::PgRow) -> BenchmarkRunSummary {
    BenchmarkRunSummary {
        run_id: r.get("run_id"),
        run_kind: r.get("run_kind"),
        status: r.get("status"),
        scenario: r.get("scenario"),
        suite_name: r.get("suite_name"),
        suite_version: r.get("suite_version"),
        git_commit_sha: r.get("git_commit_sha"),
        repo_version: r.get("repo_version"),
        seed_classification: r.get("seed_classification"),
        public_seeds: r.get("seeds_json"),
        controller_config: r.get("controller_config"),
        model_provider: r.get("model_provider"),
        model_revision: r.get("model_revision"),
        planned_episodes: r.get("planned_episodes"),
        completed_episodes: r.get("completed_episodes"),
        failed_episodes: r.get("failed_episodes"),
        reproducibility_status: r.get("reproducibility_status"),
        aggregate_metrics: r.get("aggregate_metrics"),
        failure_reason: r.get("failure_reason"),
        initiated_by: r.get("initiated_by"),
        started_at: r.get("started_at"),
        completed_at: r.get("completed_at"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn test_pool() -> Option<PgPool> {
        let url = std::env::var("DATABASE_URL").ok()?;
        let pool = PgPool::connect(&url).await.ok()?;
        let store = PostgresBenchmarkStore::new(pool.clone());
        store.init_schema().await.ok()?;
        Some(pool)
    }

    #[tokio::test]
    async fn test_postgres_benchmark_lifecycle_and_hidden_seed_protection() {
        let Some(pool) = test_pool().await else {
            return;
        };
        let store = PostgresBenchmarkStore::new(pool);
        let meta = BenchmarkMetadata::current(
            "esa-test-suite",
            "1.0.0",
            vec![481923, 481924],
            serde_json::json!({"controllers": ["B0", "B1", "B2"]}),
        );

        let run_id = store
            .create_run(
                BenchmarkRunKind::Comparison,
                "burst",
                2,
                &meta,
                Some("admin:test"),
            )
            .await
            .expect("create_run");

        let episodes = vec![
            NewBenchmarkEpisode {
                scenario: "L1".to_string(),
                controller: "B2_esa".to_string(),
                seed: 481923,
                is_hidden_seed: false,
                status: "completed".to_string(),
                metrics_json: serde_json::json!({"p95_ms": 140.0}),
                failure_reason: None,
            },
            NewBenchmarkEpisode {
                scenario: "L5".to_string(),
                controller: "B2_esa".to_string(),
                seed: 991011,
                is_hidden_seed: true,
                status: "completed".to_string(),
                metrics_json: serde_json::json!({"p95_ms": 152.0}),
                failure_reason: None,
            },
        ];

        store
            .finalize_run(
                run_id,
                BenchmarkRunStatus::Completed,
                2,
                0,
                serde_json::json!({"p95_ms": 146.0}),
                serde_json::json!({"ok": true}),
                None,
                &episodes,
                &[],
            )
            .await
            .expect("finalize_run");

        let detail = store
            .get_by_run_id(run_id)
            .await
            .expect("get_by_run_id")
            .expect("run present");
        assert_eq!(detail.run.status, "completed");
        assert_eq!(detail.episodes.len(), 2);
        assert_eq!(detail.episodes[0].seed, Some(481923));
        assert_eq!(detail.episodes[1].seed, None); // hidden seed redacted

        let latest = store
            .get_latest_completed(BenchmarkRunKind::Comparison)
            .await
            .expect("latest")
            .expect("latest present");
        assert_eq!(latest.run.run_kind, "comparison");
        assert_eq!(latest.run.status, "completed");

        let page = store
            .list_runs(Some(BenchmarkRunKind::Comparison), 10, 0)
            .await
            .expect("list_runs");
        assert!(page.total >= 1);
    }

    #[tokio::test]
    async fn test_postgres_benchmark_partial_failed_and_ablation_persistence() {
        let Some(pool) = test_pool().await else {
            return;
        };
        let store = PostgresBenchmarkStore::new(pool);
        let meta = BenchmarkMetadata::current(
            "esa-ablation-suite",
            "1.0.0",
            vec![481923],
            serde_json::json!({"variants": ["Full_ESA", "ESA_no_agents"]}),
        );

        let run_id = store
            .create_run(
                BenchmarkRunKind::Ablation,
                "BENCH-02",
                2,
                &meta,
                Some("admin:test"),
            )
            .await
            .expect("create ablation run");

        let ablations = vec![NewBenchmarkAblation {
            variant: "Full_ESA".to_string(),
            description: "Full governed loop".to_string(),
            status: "completed".to_string(),
            sample_count: 5,
            metrics_json: serde_json::json!({"avg_p95_ms": 120.0}),
            failure_reason: None,
        }];

        store
            .finalize_run(
                run_id,
                BenchmarkRunStatus::Partial,
                1,
                1,
                serde_json::json!({"partial": true}),
                serde_json::json!({}),
                Some("One variant timed out"),
                &[],
                &ablations,
            )
            .await
            .expect("finalize partial");

        let detail = store.get_by_run_id(run_id).await.unwrap().unwrap();
        assert_eq!(detail.run.status, "partial");
        assert_eq!(detail.run.failed_episodes, 1);
        assert_eq!(detail.ablations.len(), 1);

        // Concurrent/duplicate finalization on already-completed run must fail
        let dup = store
            .finalize_run(
                run_id,
                BenchmarkRunStatus::Failed,
                0,
                2,
                serde_json::json!({}),
                serde_json::json!({}),
                Some("overwrite attempt"),
                &[],
                &[],
            )
            .await;
        assert!(dup.is_err());

        // Separate failed run
        let fail_id = store
            .create_run(BenchmarkRunKind::Harness, "quick", 1, &meta, None)
            .await
            .expect("create fail run");
        store
            .fail_run(fail_id, "simulated failure")
            .await
            .expect("fail_run");
        let failed = store.get_by_run_id(fail_id).await.unwrap().unwrap();
        assert_eq!(failed.run.status, "failed");
        assert_eq!(
            failed.run.failure_reason.as_deref(),
            Some("simulated failure")
        );
    }

    #[test]
    fn test_git_sha_available_and_unavailable_provenance() {
        let valid = BenchmarkMetadata::from_git_sha(
            Some("94b4afae408752a2c0ad6dcb9db2609c740e81d1"),
            "suite",
            "1.0.0",
            vec![481923],
            serde_json::json!({}),
        );
        assert_eq!(
            valid.git_commit_sha,
            "94b4afae408752a2c0ad6dcb9db2609c740e81d1"
        );
        assert_eq!(valid.reproducibility_status, "reproducible");

        // Unavailable or pkg-prefixed fallback must never masquerade as a Git SHA
        for missing in [None, Some(""), Some("unknown"), Some("pkg-0.1.0")] {
            let meta = BenchmarkMetadata::from_git_sha(
                missing,
                "suite",
                "1.0.0",
                vec![481923],
                serde_json::json!({}),
            );
            assert_eq!(meta.git_commit_sha, "unknown");
            assert_eq!(meta.repo_version, env!("CARGO_PKG_VERSION"));
            assert_eq!(meta.reproducibility_status, "partial");
        }
    }

    #[tokio::test]
    async fn test_hidden_seed_redaction_in_nested_raw_payloads() {
        let Some(pool) = test_pool().await else {
            return;
        };
        let store = PostgresBenchmarkStore::new(pool);
        let custom_hidden_seed = 77889911i64;
        let meta = BenchmarkMetadata::current(
            "esa-redaction-test",
            "1.0.0",
            vec![481923],
            serde_json::json!({ "hidden_seeds": [991011, custom_hidden_seed] }),
        );
        let run_id = store
            .create_run(
                BenchmarkRunKind::Comparison,
                "burst",
                1,
                &meta,
                Some("admin:test"),
            )
            .await
            .expect("create_run");

        let episodes = vec![NewBenchmarkEpisode {
            scenario: "L7".to_string(),
            controller: "B2_esa".to_string(),
            seed: custom_hidden_seed,
            is_hidden_seed: true,
            status: "completed".to_string(),
            metrics_json: serde_json::json!({
                "seed": custom_hidden_seed,
                "is_hidden_seed": true,
                "note": format!("failed at seed {}", custom_hidden_seed)
            }),
            failure_reason: None,
        }];
        let raw_payload = serde_json::json!({
            "nested": {
                "episodes": [
                    { "seed": 991011, "is_hidden_seed": true },
                    { "seed": custom_hidden_seed, "note": format!("seed={}", custom_hidden_seed) }
                ],
                "sealed_hidden_seeds": [991011, 991012]
            }
        });

        store
            .finalize_run(
                run_id,
                BenchmarkRunStatus::Completed,
                1,
                0,
                serde_json::json!({ "bad_leak": custom_hidden_seed }),
                raw_payload,
                Some(&format!("err with seed {}", custom_hidden_seed)),
                &episodes,
                &[],
            )
            .await
            .expect("finalize");

        let detail = store.get_by_run_id(run_id).await.unwrap().unwrap();
        let serialized = serde_json::to_string(&detail).unwrap();
        assert!(!serialized.contains("77889911"));
        assert!(!serialized.contains("991011"));
        assert!(!serialized.contains("991012"));
        assert_eq!(detail.episodes[0].seed, None);

        let page = store
            .list_runs(Some(BenchmarkRunKind::Comparison), 10, 0)
            .await
            .unwrap();
        let list_serialized = serde_json::to_string(&page).unwrap();
        assert!(!list_serialized.contains("77889911"));
        assert!(!list_serialized.contains("991011"));
    }
}
