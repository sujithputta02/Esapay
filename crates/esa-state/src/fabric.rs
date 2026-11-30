use chrono::Utc;
use dashmap::DashMap;
use esa_core::{EsaResult, StateSnapshot, WorkloadEntity, WorkloadMetrics};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// State Fabric - In-memory state management with atomic OCC version tracking
pub struct StateFabric {
    workloads: Arc<DashMap<String, WorkloadEntity>>,
    version: Arc<parking_lot::RwLock<u64>>,
    snapshots: Arc<DashMap<u64, StateSnapshot>>,
    fail_snapshot_create: Arc<AtomicBool>,
    fail_snapshot_restore: Arc<AtomicBool>,
}

impl StateFabric {
    pub fn new() -> Self {
        Self {
            workloads: Arc::new(DashMap::new()),
            version: Arc::new(parking_lot::RwLock::new(0)),
            snapshots: Arc::new(DashMap::new()),
            fail_snapshot_create: Arc::new(AtomicBool::new(false)),
            fail_snapshot_restore: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Fault-injection hook for testing fail-closed snapshot creation handling.
    pub fn set_fail_snapshot_create(&self, fail: bool) {
        self.fail_snapshot_create.store(fail, Ordering::SeqCst);
    }

    /// Fault-injection hook for testing fail-closed snapshot restoration handling.
    pub fn set_fail_snapshot_restore(&self, fail: bool) {
        self.fail_snapshot_restore.store(fail, Ordering::SeqCst);
    }

    pub fn current_version(&self) -> u64 {
        *self.version.read()
    }

    pub fn increment_version(&self) -> u64 {
        let mut version = self.version.write();
        *version += 1;
        *version
    }

    /// Compare and set version atomically.
    /// If current_version == expected, bumps version and returns Ok(new_version).
    /// If current_version != expected, returns Err((expected, current_version)).
    pub fn compare_and_set_version(&self, expected_version: u64) -> Result<u64, (u64, u64)> {
        let mut version_guard = self.version.write();
        if *version_guard == expected_version {
            *version_guard += 1;
            Ok(*version_guard)
        } else {
            Err((expected_version, *version_guard))
        }
    }

    /// Execute a state mutation atomically at commit-time checking that state version matches expected_version.
    pub fn execute_atomic_mutation<F, R>(
        &self,
        expected_version: u64,
        mutate: F,
    ) -> Result<(R, u64), (u64, u64)>
    where
        F: FnOnce(&DashMap<String, WorkloadEntity>) -> R,
    {
        let mut version_guard = self.version.write();
        if *version_guard != expected_version {
            return Err((expected_version, *version_guard));
        }

        let res = mutate(&self.workloads);
        *version_guard += 1;
        let new_ver = *version_guard;
        Ok((res, new_ver))
    }

    pub fn upsert_workload(&self, workload: WorkloadEntity) -> EsaResult<()> {
        self.workloads
            .insert(workload.workload_id.clone(), workload);
        self.increment_version();
        Ok(())
    }

    pub fn get_workload(&self, workload_id: &str) -> Option<WorkloadEntity> {
        self.workloads.get(workload_id).map(|entry| entry.clone())
    }

    pub fn list_workloads(&self) -> Vec<WorkloadEntity> {
        self.workloads
            .iter()
            .map(|entry| entry.value().clone())
            .collect()
    }

    pub fn update_metrics(&self, workload_id: &str, metrics: WorkloadMetrics) -> EsaResult<()> {
        if let Some(mut workload) = self.workloads.get_mut(workload_id) {
            workload.metrics = metrics;
            workload.version += 1;
            workload.updated_at = Utc::now();
            self.increment_version();
            Ok(())
        } else {
            Err(esa_core::EsaError::ResourceNotFound {
                resource: format!("workload {}", workload_id),
            })
        }
    }

    pub fn create_snapshot(&self) -> EsaResult<StateSnapshot> {
        if self.fail_snapshot_create.load(Ordering::SeqCst) {
            return Err(esa_core::EsaError::Internal(
                "Snapshot creation failed (fault injected)".to_string(),
            ));
        }

        let version = self.current_version();
        let snapshot = StateSnapshot {
            workload_entities: self
                .workloads
                .iter()
                .map(|entry| (entry.key().clone(), entry.value().clone()))
                .collect(),
            node_health: Default::default(),
            timestamp: Utc::now(),
            version,
        };

        self.snapshots.insert(version, snapshot.clone());
        Ok(snapshot)
    }

    pub fn get_snapshot(&self, version: u64) -> Option<StateSnapshot> {
        self.snapshots.get(&version).map(|entry| entry.clone())
    }

    pub fn restore_snapshot(&self, version: u64) -> EsaResult<()> {
        if self.fail_snapshot_restore.load(Ordering::SeqCst) {
            return Err(esa_core::EsaError::Internal(format!(
                "Snapshot restore failed for version {} (fault injected)",
                version
            )));
        }

        if let Some(snapshot) = self.get_snapshot(version) {
            self.workloads.clear();
            for (id, workload) in snapshot.workload_entities {
                self.workloads.insert(id, workload);
            }
            *self.version.write() = version;
            Ok(())
        } else {
            Err(esa_core::EsaError::ResourceNotFound {
                resource: format!("snapshot version {}", version),
            })
        }
    }

    pub fn list_snapshot_versions(&self) -> Vec<u64> {
        let mut versions: Vec<u64> = self.snapshots.iter().map(|entry| *entry.key()).collect();
        versions.sort_unstable();
        versions
    }

    pub fn snapshot_count(&self) -> usize {
        self.snapshots.len()
    }
}

impl Default for StateFabric {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use esa_core::*;

    #[test]
    fn test_version_increment() {
        let fabric = StateFabric::new();
        assert_eq!(fabric.current_version(), 0);

        let v1 = fabric.increment_version();
        assert_eq!(v1, 1);
        assert_eq!(fabric.current_version(), 1);
    }

    #[test]
    fn test_compare_and_set_version() {
        let fabric = StateFabric::new();
        assert_eq!(fabric.current_version(), 0);

        let cas_ok = fabric.compare_and_set_version(0);
        assert_eq!(cas_ok, Ok(1));
        assert_eq!(fabric.current_version(), 1);

        let cas_err = fabric.compare_and_set_version(0);
        assert_eq!(cas_err, Err((0, 1)));
    }

    #[test]
    fn test_workload_operations() {
        let fabric = StateFabric::new();

        let workload = WorkloadEntity {
            workload_id: "w_001".to_string(),
            shard_id: "s_001".to_string(),
            state: WorkloadState::Healthy,
            region: Region::IndiaSouth,
            metrics: WorkloadMetrics {
                rate_per_min: 1000.0,
                p50_latency_ms: 50.0,
                p95_latency_ms: 120.0,
                p99_latency_ms: 200.0,
                error_rate: 0.01,
                queue_depth: 10,
                timestamp: Utc::now(),
            },
            replication: ReplicationPolicy {
                min_replicas: 2,
                max_replicas: 5,
                current_replicas: 2,
                consistency_mode: ConsistencyMode::Strong,
            },
            locality: LocalityPreference {
                preferred_region: Region::IndiaSouth,
                fallback_regions: vec![Region::IndiaWest],
            },
            lifecycle: LifecycleState::Active,
            version: 1,
            updated_at: Utc::now(),
        };

        fabric.upsert_workload(workload.clone()).unwrap();

        let retrieved = fabric.get_workload("w_001");
        assert!(retrieved.is_some());
        assert_eq!(retrieved.unwrap().workload_id, "w_001");
    }
}
