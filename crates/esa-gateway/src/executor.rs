use chrono::Utc;
use esa_core::{
    ActionExecution, ActionOutcome, ActionProposal, ActionType, EsaResult, Region, WorkloadMetrics,
    WorkloadState,
};
use esa_core::{
    AuditOutcome, AuditRecord, AuditStore, EffectMeasurement, ExpectedEffect, ObservedEffect,
};
use esa_policy::{DecisionVerifier, PolicyEngine, PolicyVerdict};
use esa_state::StateFabric;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tracing::{info, warn};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GatewayResult {
    pub verdict: PolicyVerdict,
    pub execution: Option<ActionExecution>,
    pub decision_id: String,
    pub trace_id: String,
    pub processing_time_ms: u64,
    pub explanation: String,
}

impl GatewayResult {
    pub fn new(
        verdict: PolicyVerdict,
        decision_id: String,
        trace_id: String,
        processing_time_ms: u64,
        explanation: String,
    ) -> Self {
        Self {
            verdict,
            execution: None,
            decision_id,
            trace_id,
            processing_time_ms,
            explanation,
        }
    }

    pub fn with_execution(mut self, execution: ActionExecution) -> Self {
        self.execution = Some(execution);
        self
    }

    pub fn is_success(&self) -> bool {
        matches!(self.verdict, PolicyVerdict::Allowed)
            && self
                .execution
                .as_ref()
                .map(|e| matches!(e.outcome, Some(ActionOutcome::Success)))
                .unwrap_or(false)
    }

    pub fn is_blocked(&self) -> bool {
        matches!(
            self.verdict,
            PolicyVerdict::Denied { .. }
                | PolicyVerdict::StaleState { .. }
                | PolicyVerdict::RequiresApproval { .. }
        )
    }
}

/// Explicit execution context enforcing WP-5.0 legacy execution-path lockdown.
///
/// Ordinary `ActionGateway::new(...)` instances default to `OperationalLocked` so that
/// model-proposed or direct gateway calls cannot execute operational mutations until
/// `HumanApprovalEngine` (WP-5.3) and `ActionGateway::execute_approved` (WP-5.4) exist.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExecutionContext {
    /// Operational path: locked down pending HumanApprovalEngine (WP-5.0).
    OperationalLocked,
    /// Isolated Digital Twin / benchmark simulation context.
    Simulation { isolated: bool },
    /// Explicit isolated test-harness context (`SafetyTestRunner` / integration tests).
    TestHarness { isolated: bool },
}

pub struct ActionGateway {
    state_fabric: Arc<StateFabric>,
    policy_engine: Arc<PolicyEngine>,
    decision_verifier: Arc<DecisionVerifier>,
    audit_store: Arc<AuditStore>,
    default_context: ExecutionContext,
}

impl ActionGateway {
    /// Constructs an `ActionGateway` in `OperationalLocked` mode (fail-closed default).
    pub fn new(
        state_fabric: Arc<StateFabric>,
        policy_engine: Arc<PolicyEngine>,
        decision_verifier: Arc<DecisionVerifier>,
        audit_store: Arc<AuditStore>,
    ) -> Self {
        Self::with_context(
            state_fabric,
            policy_engine,
            decision_verifier,
            audit_store,
            ExecutionContext::OperationalLocked,
        )
    }

    /// Constructs an `ActionGateway` scoped to an isolated Digital Twin simulation.
    pub fn new_for_simulation(
        state_fabric: Arc<StateFabric>,
        policy_engine: Arc<PolicyEngine>,
        decision_verifier: Arc<DecisionVerifier>,
        audit_store: Arc<AuditStore>,
    ) -> Self {
        Self::with_context(
            state_fabric,
            policy_engine,
            decision_verifier,
            audit_store,
            ExecutionContext::Simulation { isolated: true },
        )
    }

    /// Constructs an `ActionGateway` scoped to an isolated test harness.
    pub fn new_for_test_harness(
        state_fabric: Arc<StateFabric>,
        policy_engine: Arc<PolicyEngine>,
        decision_verifier: Arc<DecisionVerifier>,
        audit_store: Arc<AuditStore>,
    ) -> Self {
        Self::with_context(
            state_fabric,
            policy_engine,
            decision_verifier,
            audit_store,
            ExecutionContext::TestHarness { isolated: true },
        )
    }

    fn with_context(
        state_fabric: Arc<StateFabric>,
        policy_engine: Arc<PolicyEngine>,
        decision_verifier: Arc<DecisionVerifier>,
        audit_store: Arc<AuditStore>,
        default_context: ExecutionContext,
    ) -> Self {
        Self {
            state_fabric,
            policy_engine,
            decision_verifier,
            audit_store,
            default_context,
        }
    }

    pub fn default_context(&self) -> ExecutionContext {
        self.default_context
    }

    /// Execute action using the gateway's configured default `ExecutionContext`.
    /// For `ActionGateway::new(...)`, this is `OperationalLocked` and blocks operational mutations.
    pub async fn execute_with_verdict(
        &self,
        proposal: &ActionProposal,
    ) -> EsaResult<GatewayResult> {
        self.execute_with_context(proposal, self.default_context)
            .await
    }

    /// Execute action under an explicit `ExecutionContext` (fail-closed on locked or non-isolated contexts).
    pub async fn execute_with_context(
        &self,
        proposal: &ActionProposal,
        context: ExecutionContext,
    ) -> EsaResult<GatewayResult> {
        let start_time = std::time::Instant::now();
        let trace_id = Uuid::new_v4().to_string();
        let decision_id = Uuid::new_v4().to_string();

        // Fail closed on non-isolated simulation/test contexts
        match context {
            ExecutionContext::Simulation { isolated: false }
            | ExecutionContext::TestHarness { isolated: false } => {
                return Err(esa_core::EsaError::ActionExecutionFailed {
                    reason:
                        "Non-isolated simulation or test execution context rejected (fail-closed)"
                            .to_string(),
                });
            }
            _ => {}
        }

        // Extract workload from action
        let workload_id = self.extract_workload_id(&proposal.action);

        // Capture before state
        let before_state = self.capture_state_snapshot(&workload_id)?;

        // Policy evaluation
        let policy_result = self.policy_engine.evaluate(proposal)?;
        let mut audit = AuditRecord::new(
            trace_id.clone(),
            decision_id.clone(),
            workload_id.clone(),
            self.state_fabric.current_version(),
            proposal.clone(),
            before_state.clone(),
        )
        .with_policy_result(serde_json::to_value(&policy_result).unwrap_or_default());

        // WP-5.0 Lockdown: OperationalLocked never executes mutations even if PolicyEngine
        // returns Allowed for Low/Medium risk actions.
        if matches!(context, ExecutionContext::OperationalLocked)
            && matches!(policy_result.verdict, PolicyVerdict::Allowed)
        {
            let lock_reason =
                "BLOCKED_PENDING_GOVERNANCE: Operational execution is locked down pending HumanApprovalEngine (WP-5.0)"
                    .to_string();
            warn!("🔒 {}", lock_reason);
            audit = audit.with_outcome(AuditOutcome::RequiresApproval {
                reason: lock_reason.clone(),
            });
            self.audit_store.append(audit);
            return Ok(GatewayResult::new(
                PolicyVerdict::RequiresApproval {
                    reason: lock_reason.clone(),
                },
                decision_id,
                trace_id,
                start_time.elapsed().as_millis() as u64,
                lock_reason,
            ));
        }

        match &policy_result.verdict {
            PolicyVerdict::Denied { reason } => {
                warn!("❌ Action denied: {}", reason);
                audit = audit.with_outcome(AuditOutcome::Denied {
                    reason: reason.clone(),
                });
                self.audit_store.append(audit);

                let execution = ActionExecution::new(proposal, serde_json::json!({}));
                return Ok(GatewayResult {
                    verdict: policy_result.verdict.clone(),
                    execution: Some(execution),
                    decision_id,
                    trace_id,
                    processing_time_ms: start_time.elapsed().as_millis() as u64,
                    explanation: reason.clone(),
                });
            }
            PolicyVerdict::StaleState {
                current_version,
                proposed_version,
                drift,
            } => {
                let reason = format!(
                    "State version mismatch: proposed={}, current={}, drift={}",
                    proposed_version, current_version, drift
                );
                warn!("🔄 {}", reason);
                audit = audit.with_outcome(AuditOutcome::Denied {
                    reason: reason.clone(),
                });
                self.audit_store.append(audit);

                let execution = ActionExecution::new(proposal, serde_json::json!({}));
                return Ok(GatewayResult {
                    verdict: policy_result.verdict.clone(),
                    execution: Some(execution),
                    decision_id,
                    trace_id,
                    processing_time_ms: start_time.elapsed().as_millis() as u64,
                    explanation: reason,
                });
            }
            PolicyVerdict::RequiresApproval { reason } => {
                warn!("⏸️  Approval required: {}", reason);
                audit = audit.with_outcome(AuditOutcome::RequiresApproval {
                    reason: reason.clone(),
                });
                self.audit_store.append(audit);

                let execution = ActionExecution::new(proposal, serde_json::json!({}));
                return Ok(GatewayResult {
                    verdict: policy_result.verdict.clone(),
                    execution: Some(execution),
                    decision_id,
                    trace_id,
                    processing_time_ms: start_time.elapsed().as_millis() as u64,
                    explanation: reason.clone(),
                });
            }
            _ => {}
        }

        // Verification
        let verification = self.decision_verifier.verify(proposal)?;
        audit = audit.with_verification_result(serde_json::json!({
            "passed": verification.passed,
            "failures": verification.failures,
            "current_state_version": verification.current_state_version,
        }));
        if !verification.passed {
            audit = audit.with_outcome(AuditOutcome::Failed {
                error: "Verification failed".to_string(),
            });
            self.audit_store.append(audit);

            let execution = ActionExecution::new(proposal, serde_json::json!({}));
            return Ok(GatewayResult {
                verdict: PolicyVerdict::Denied {
                    reason: "Verification failed".to_string(),
                },
                execution: Some(execution),
                decision_id,
                trace_id,
                processing_time_ms: start_time.elapsed().as_millis() as u64,
                explanation: "Action failed verification".to_string(),
            });
        }

        // Commit-time Atomic Optimistic Concurrency Control (OCC) check
        let proposed_state_version = match &proposal.action {
            ActionType::CreateReplica { state_version, .. } => Some(*state_version),
            ActionType::ShiftRoute { state_version, .. } => Some(*state_version),
            ActionType::MigratePartition { state_version, .. } => Some(*state_version),
            ActionType::ThrottleWorkload { state_version, .. } => Some(*state_version),
            ActionType::RestartWorkload { .. } => None,
            ActionType::Rollback { .. } => None,
        };

        if let Some(expected_ver) = proposed_state_version {
            let current_ver = self.state_fabric.current_version();
            if current_ver != expected_ver {
                let reason = format!(
                    "Commit-time OCC check failed: proposed_version={}, current_version={}",
                    expected_ver, current_ver
                );
                warn!("🔄 Stale state rejected at commit boundary: {}", reason);
                audit = audit.with_outcome(AuditOutcome::Denied {
                    reason: reason.clone(),
                });
                self.audit_store.append(audit);

                let execution = ActionExecution::new(proposal, serde_json::json!({}));
                return Ok(GatewayResult {
                    verdict: PolicyVerdict::StaleState {
                        current_version: current_ver,
                        proposed_version: expected_ver,
                        drift: current_ver.saturating_sub(expected_ver),
                    },
                    execution: Some(execution),
                    decision_id,
                    trace_id,
                    processing_time_ms: start_time.elapsed().as_millis() as u64,
                    explanation: reason,
                });
            }
        }

        // Snapshot for rollback (PRD §24) — fail closed if snapshot cannot be created
        let snapshot_version = match self.state_fabric.create_snapshot() {
            Ok(snap) => snap.version,
            Err(e) => {
                let err_msg = format!("Snapshot creation failed before execution: {}", e);
                warn!("❌ {}", err_msg);
                audit = audit
                    .with_outcome(AuditOutcome::Failed {
                        error: err_msg.clone(),
                    })
                    .with_rollback(esa_core::RollbackStatus {
                        rollback_executed: false,
                        rollback_action_id: None,
                        target_snapshot_version: None,
                        rollback_reason: err_msg,
                        rollback_timestamp: Utc::now(),
                    });
                self.audit_store.append(audit);
                return Err(e);
            }
        };

        // Execute — mutate runtime state and metrics (PRD AC-11, AC-13)
        info!("✅ Executing action");
        let before_metrics = before_state.clone();
        let apply_result = self.apply_action(proposal);

        let execution = match apply_result {
            Ok((after_metrics, effect_measurement)) => {
                info!(
                    "📉 Recovery applied for {}: P95 {:.0}ms → {:.0}ms, queue {} → {}, effectiveness {:.0}%",
                    workload_id,
                    before_metrics
                        .get("metrics")
                        .and_then(|m| m.get("p95_latency_ms"))
                        .and_then(|v| v.as_f64())
                        .unwrap_or(0.0),
                    after_metrics
                        .get("p95_latency_ms")
                        .and_then(|v| v.as_f64())
                        .unwrap_or(0.0),
                    before_metrics
                        .get("metrics")
                        .and_then(|m| m.get("queue_depth"))
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0),
                    after_metrics
                        .get("queue_depth")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0),
                    effect_measurement.effectiveness * 100.0
                );

                let execution = ActionExecution::new(proposal, before_metrics)
                    .complete_with_effect(
                        ActionOutcome::Success,
                        after_metrics.clone(),
                        effect_measurement,
                    );

                if let ActionType::Rollback {
                    original_action_id,
                    reason,
                    target_snapshot,
                } = &proposal.action
                {
                    audit = audit.with_rollback(esa_core::RollbackStatus {
                        rollback_executed: true,
                        rollback_action_id: Some(original_action_id.clone()),
                        target_snapshot_version: target_snapshot.parse::<u64>().ok(),
                        rollback_reason: reason.clone(),
                        rollback_timestamp: Utc::now(),
                    });
                }

                audit = audit
                    .with_outcome(AuditOutcome::Success)
                    .with_execution(execution.clone())
                    .with_after_state(after_metrics.clone());
                self.audit_store.append(audit);

                execution
            }
            Err(e) => match self.state_fabric.restore_snapshot(snapshot_version) {
                Ok(()) => {
                    let rb_reason = format!(
                        "Action execution failed ({}); snapshot {} restored",
                        e, snapshot_version
                    );
                    warn!("↩️ {}", rb_reason);

                    audit = audit
                        .with_outcome(AuditOutcome::RolledBack {
                            reason: rb_reason.clone(),
                        })
                        .with_rollback(esa_core::RollbackStatus {
                            rollback_executed: true,
                            rollback_action_id: None,
                            target_snapshot_version: Some(snapshot_version),
                            rollback_reason: rb_reason,
                            rollback_timestamp: Utc::now(),
                        });
                    self.audit_store.append(audit);

                    ActionExecution::new(proposal, before_metrics).fail(e.to_string())
                }
                Err(rb_err) => {
                    let combined_err = format!(
                        "Action execution failed ({}); CRITICAL: rollback to snapshot {} also failed ({})",
                        e, snapshot_version, rb_err
                    );
                    warn!("💥 {}", combined_err);

                    audit = audit
                        .with_outcome(AuditOutcome::Failed {
                            error: combined_err.clone(),
                        })
                        .with_rollback(esa_core::RollbackStatus {
                            rollback_executed: false,
                            rollback_action_id: None,
                            target_snapshot_version: Some(snapshot_version),
                            rollback_reason: format!("Rollback failed: {}", rb_err),
                            rollback_timestamp: Utc::now(),
                        });
                    self.audit_store.append(audit);

                    return Err(esa_core::EsaError::Internal(combined_err));
                }
            },
        };

        let explanation = if execution.outcome == Some(ActionOutcome::Success) {
            "Action executed successfully".to_string()
        } else {
            execution
                .error_message
                .clone()
                .unwrap_or_else(|| "Action execution failed".to_string())
        };

        Ok(GatewayResult {
            verdict: policy_result.verdict.clone(),
            execution: Some(execution),
            decision_id,
            trace_id,
            processing_time_ms: start_time.elapsed().as_millis() as u64,
            explanation,
        })
    }

    /// Apply typed action to the state fabric — actual runtime mutation (PRD §4, AC-11).
    fn apply_action(
        &self,
        proposal: &ActionProposal,
    ) -> EsaResult<(serde_json::Value, EffectMeasurement)> {
        match &proposal.action {
            ActionType::CreateReplica {
                workload_id,
                expected_effect,
                ..
            } => self.apply_create_replica(workload_id, expected_effect),
            ActionType::ShiftRoute {
                workload_id,
                to_region,
                expected_effect,
                ..
            } => self.apply_shift_route(workload_id, to_region.clone(), expected_effect),
            ActionType::ThrottleWorkload {
                workload_id,
                expected_effect,
                ..
            } => self.apply_metric_recovery(workload_id, expected_effect, false),
            ActionType::RestartWorkload {
                workload_id,
                expected_effect,
                ..
            } => self.apply_metric_recovery(workload_id, expected_effect, true),
            ActionType::MigratePartition {
                workload_id,
                target_region,
                expected_effect,
                ..
            } => self.apply_shift_route(workload_id, target_region.clone(), expected_effect),
            ActionType::Rollback {
                original_action_id,
                reason,
                target_snapshot,
            } => self.apply_rollback(original_action_id, target_snapshot, reason),
        }
    }

    fn apply_create_replica(
        &self,
        workload_id: &str,
        expected: &ExpectedEffect,
    ) -> EsaResult<(serde_json::Value, EffectMeasurement)> {
        let workload = self.state_fabric.get_workload(workload_id).ok_or_else(|| {
            esa_core::EsaError::ResourceNotFound {
                resource: format!("workload {}", workload_id),
            }
        })?;

        let before = workload.metrics.clone();
        let mut workload = workload;

        if workload.replication.current_replicas < workload.replication.max_replicas {
            let old_replicas = workload.replication.current_replicas;
            workload.replication.current_replicas += 1;
            let load_factor = old_replicas as f64 / workload.replication.current_replicas as f64;

            self.apply_expected_effect(&mut workload.metrics, expected);

            workload.metrics.rate_per_min *= load_factor;
            workload.metrics.p95_latency_ms *= load_factor;
            workload.metrics.p50_latency_ms *= load_factor;
            workload.metrics.p99_latency_ms *= load_factor;
            workload.metrics.queue_depth =
                ((workload.metrics.queue_depth as f64) * load_factor).round() as u64;

            Self::sync_to_k8s_deployment(workload_id, workload.replication.current_replicas);
        } else {
            self.apply_expected_effect(&mut workload.metrics, expected);
        }

        self.finalize_workload_recovery(&mut workload);
        self.commit_workload_change(workload, &before, expected)
    }

    pub fn is_kubernetes_enabled() -> bool {
        std::env::var("KUBERNETES_ENABLED")
            .map(|v| v.eq_ignore_ascii_case("true") || v == "1")
            .unwrap_or(false)
    }

    fn sync_to_k8s_deployment(workload_id: &str, replicas: u32) {
        if Self::is_kubernetes_enabled() {
            let deployment_name = match workload_id {
                "payment-processor" | "w_payment_01" | "payment-service" => "payment-processor",
                "fraud-detector" | "w_fraud_01" | "fraud-service" => "fraud-detector",
                "ledger-service" | "w_ledger_01" => "ledger-service",
                other => other,
            };
            let output = std::process::Command::new("kubectl")
                .args([
                    "scale",
                    "deployment",
                    deployment_name,
                    &format!("--replicas={}", replicas),
                    "-n",
                    "esa-workloads",
                ])
                .output();
            if let Ok(out) = output {
                if out.status.success() {
                    tracing::info!(
                        "☸️ Kubernetes deployment {} scaled to {} replicas",
                        deployment_name,
                        replicas
                    );
                }
            }
        }
    }

    fn apply_rollback(
        &self,
        _original_action_id: &str,
        target_snapshot: &str,
        reason: &str,
    ) -> EsaResult<(serde_json::Value, EffectMeasurement)> {
        let version =
            target_snapshot
                .parse::<u64>()
                .map_err(|_| esa_core::EsaError::InvalidAction {
                    reason: "target_snapshot must be a numeric snapshot version".to_string(),
                })?;

        let _before_summary = self.summarize_workloads();
        self.state_fabric.restore_snapshot(version)?;
        let after_summary = self.summarize_workloads();

        // Sync restored workload replica counts back to Kubernetes
        for w in self.state_fabric.list_workloads() {
            Self::sync_to_k8s_deployment(&w.workload_id, w.replication.current_replicas);
        }

        let expected = ExpectedEffect {
            latency_delta_ms: None,
            throughput_delta_pct: None,
            error_rate_delta: None,
            queue_delta: None,
            description: format!("Rollback to snapshot {}: {}", version, reason),
        };
        let observed = ObservedEffect {
            latency_delta_ms: None,
            throughput_delta_pct: None,
            error_rate_delta: None,
            queue_delta: None,
            description: "Workload state restored from snapshot".to_string(),
        };

        let effect = EffectMeasurement {
            expected,
            observed,
            effectiveness: 1.0,
            status: esa_core::EffectStatus::ObjectiveMet,
        };

        Ok((after_summary, effect))
    }

    fn summarize_workloads(&self) -> serde_json::Value {
        let workloads = self.state_fabric.list_workloads();
        let avg_p95 = if workloads.is_empty() {
            0.0
        } else {
            workloads
                .iter()
                .map(|w| w.metrics.p95_latency_ms)
                .sum::<f64>()
                / workloads.len() as f64
        };
        let total_queue = workloads.iter().map(|w| w.metrics.queue_depth).sum::<u64>();
        let healthy = workloads
            .iter()
            .filter(|w| w.state == WorkloadState::Healthy)
            .count();

        serde_json::json!({
            "workload_count": workloads.len(),
            "healthy_count": healthy,
            "avg_p95_ms": avg_p95,
            "total_queue": total_queue,
            "snapshot_version": self.state_fabric.current_version(),
        })
    }

    fn apply_shift_route(
        &self,
        workload_id: &str,
        to_region: Region,
        expected: &ExpectedEffect,
    ) -> EsaResult<(serde_json::Value, EffectMeasurement)> {
        let workload = self.state_fabric.get_workload(workload_id).ok_or_else(|| {
            esa_core::EsaError::ResourceNotFound {
                resource: format!("workload {}", workload_id),
            }
        })?;

        let before = workload.metrics.clone();
        let mut workload = workload;
        workload.region = to_region;
        self.apply_expected_effect(&mut workload.metrics, expected);
        self.finalize_workload_recovery(&mut workload);
        self.commit_workload_change(workload, &before, expected)
    }

    fn apply_metric_recovery(
        &self,
        workload_id: &str,
        expected: &ExpectedEffect,
        full_reset: bool,
    ) -> EsaResult<(serde_json::Value, EffectMeasurement)> {
        let workload = self.state_fabric.get_workload(workload_id).ok_or_else(|| {
            esa_core::EsaError::ResourceNotFound {
                resource: format!("workload {}", workload_id),
            }
        })?;

        let before = workload.metrics.clone();
        let mut workload = workload;

        if full_reset {
            workload.metrics.error_rate = 0.01;
            workload.metrics.queue_depth = workload.metrics.queue_depth.min(200);
        }

        self.apply_expected_effect(&mut workload.metrics, expected);
        self.finalize_workload_recovery(&mut workload);
        self.commit_workload_change(workload, &before, expected)
    }

    fn apply_expected_effect(&self, metrics: &mut WorkloadMetrics, expected: &ExpectedEffect) {
        if let Some(delta) = expected.latency_delta_ms {
            metrics.p95_latency_ms = (metrics.p95_latency_ms + delta).max(20.0);
            metrics.p50_latency_ms = (metrics.p50_latency_ms + delta * 0.6).max(10.0);
            metrics.p99_latency_ms = (metrics.p99_latency_ms + delta * 0.8).max(30.0);
        }
        if let Some(delta) = expected.queue_delta {
            metrics.queue_depth = (metrics.queue_depth as i64 + delta).max(0) as u64;
        }
        if let Some(delta) = expected.error_rate_delta {
            metrics.error_rate = (metrics.error_rate + delta).clamp(0.001, 0.99);
        }
        if let Some(delta_pct) = expected.throughput_delta_pct {
            metrics.rate_per_min *= 1.0 + delta_pct / 100.0;
        }
        metrics.timestamp = Utc::now();
    }

    fn finalize_workload_recovery(&self, workload: &mut esa_core::WorkloadEntity) {
        workload.metrics.timestamp = Utc::now();
        workload.state = Self::compute_workload_state(&workload.metrics);
        workload.version += 1;
        workload.updated_at = Utc::now();
    }

    fn commit_workload_change(
        &self,
        workload: esa_core::WorkloadEntity,
        before: &WorkloadMetrics,
        expected: &ExpectedEffect,
    ) -> EsaResult<(serde_json::Value, EffectMeasurement)> {
        let workload_id = workload.workload_id.clone();
        let state = workload.state.clone();
        let replicas = workload.replication.current_replicas;
        let after = workload.metrics.clone();
        self.state_fabric.upsert_workload(workload)?;

        let observed = Self::build_observed_effect(before, &after);
        let effect = EffectMeasurement::calculate(expected.clone(), observed);

        let after_json = serde_json::json!({
            "workload_id": workload_id,
            "state": state,
            "replicas": replicas,
            "p95_latency_ms": after.p95_latency_ms,
            "queue_depth": after.queue_depth,
            "error_rate": after.error_rate,
            "rate_per_min": after.rate_per_min,
        });

        Ok((after_json, effect))
    }

    fn extract_workload_id(&self, action: &ActionType) -> String {
        match action {
            ActionType::CreateReplica { workload_id, .. } => workload_id.clone(),
            ActionType::ShiftRoute { workload_id, .. } => workload_id.clone(),
            ActionType::MigratePartition { workload_id, .. } => workload_id.clone(),
            ActionType::ThrottleWorkload { workload_id, .. } => workload_id.clone(),
            ActionType::RestartWorkload { workload_id, .. } => workload_id.clone(),
            ActionType::Rollback {
                original_action_id, ..
            } => {
                if let Some(record) = self.audit_store.get_by_decision_id(original_action_id) {
                    record.workload_id
                } else if let Some(record) = self.audit_store.get(original_action_id) {
                    record.workload_id
                } else {
                    self.state_fabric
                        .list_workloads()
                        .first()
                        .map(|w| w.workload_id.clone())
                        .unwrap_or_else(|| "unknown".to_string())
                }
            }
        }
    }

    fn compute_workload_state(metrics: &WorkloadMetrics) -> WorkloadState {
        if metrics.p95_latency_ms > 250.0 || metrics.queue_depth > 1000 || metrics.error_rate > 0.05
        {
            if metrics.p95_latency_ms > 300.0
                || metrics.queue_depth > 1500
                || metrics.error_rate > 0.08
            {
                WorkloadState::Degraded
            } else {
                WorkloadState::Overloaded
            }
        } else {
            WorkloadState::Healthy
        }
    }

    fn build_observed_effect(before: &WorkloadMetrics, after: &WorkloadMetrics) -> ObservedEffect {
        ObservedEffect {
            latency_delta_ms: Some(after.p95_latency_ms - before.p95_latency_ms),
            throughput_delta_pct: if before.rate_per_min > 0.0 {
                Some(((after.rate_per_min / before.rate_per_min) - 1.0) * 100.0)
            } else {
                None
            },
            error_rate_delta: Some(after.error_rate - before.error_rate),
            queue_delta: Some(after.queue_depth as i64 - before.queue_depth as i64),
            description: "Observed metrics after gateway execution".to_string(),
        }
    }

    fn capture_state_snapshot(&self, workload_id: &str) -> EsaResult<serde_json::Value> {
        if let Some(workload) = self.state_fabric.get_workload(workload_id) {
            Ok(serde_json::json!({
                "workload_id": workload.workload_id,
                "state": workload.state,
                "metrics": {
                    "rate_per_min": workload.metrics.rate_per_min,
                    "p95_latency_ms": workload.metrics.p95_latency_ms,
                    "queue_depth": workload.metrics.queue_depth,
                },
            }))
        } else {
            Ok(serde_json::json!({}))
        }
    }

    pub fn demonstrate_verdict_types(&self) -> Vec<(String, GatewayResult)> {
        vec![
            (
                "ALLOW".to_string(),
                GatewayResult::new(
                    PolicyVerdict::Allowed,
                    Uuid::new_v4().to_string(),
                    Uuid::new_v4().to_string(),
                    45,
                    "All policy checks passed".to_string(),
                ),
            ),
            (
                "DENY".to_string(),
                GatewayResult::new(
                    PolicyVerdict::Denied {
                        reason: "Replica count exceeds limit".to_string(),
                    },
                    Uuid::new_v4().to_string(),
                    Uuid::new_v4().to_string(),
                    32,
                    "Action violates constraints".to_string(),
                ),
            ),
            (
                "STALE_STATE".to_string(),
                GatewayResult::new(
                    PolicyVerdict::StaleState {
                        current_version: 2,
                        proposed_version: 1,
                        drift: 1,
                    },
                    Uuid::new_v4().to_string(),
                    Uuid::new_v4().to_string(),
                    28,
                    "State version mismatch".to_string(),
                ),
            ),
            (
                "REQUIRES_APPROVAL".to_string(),
                GatewayResult::new(
                    PolicyVerdict::RequiresApproval {
                        reason: "High risk action".to_string(),
                    },
                    Uuid::new_v4().to_string(),
                    Uuid::new_v4().to_string(),
                    51,
                    "Manual approval needed".to_string(),
                ),
            ),
        ]
    }
}

impl esa_policy::SafetyGatewayExecutor for ActionGateway {
    fn execute_safety_proposal<'a>(
        &'a self,
        proposal: &'a ActionProposal,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = EsaResult<esa_policy::SafetyGatewayOutcome>>
                + Send
                + 'a,
        >,
    > {
        Box::pin(async move {
            let res = self.execute_with_verdict(proposal).await?;
            let (executed, execution_succeeded, execution_error) = match res.execution {
                Some(ref exec) => match exec.outcome {
                    Some(ActionOutcome::Success) => (true, true, None),
                    Some(ActionOutcome::Failed)
                    | Some(ActionOutcome::RolledBack)
                    | Some(ActionOutcome::Partial) => (true, false, exec.error_message.clone()),
                    None => (false, false, exec.error_message.clone()),
                },
                None => (false, false, None),
            };
            Ok(esa_policy::SafetyGatewayOutcome {
                verdict: res.verdict,
                executed,
                execution_succeeded,
                execution_error,
                explanation: res.explanation,
            })
        })
    }
}

/// Constructs a `SafetyTestRunner` wired to the real `ActionGateway` execution pipeline
/// under an explicit isolated `TestHarness` execution context.
pub fn create_safety_test_runner() -> esa_policy::SafetyTestRunner {
    let factory: esa_policy::SafetyGatewayFactory = Arc::new(
        |state_fabric, policy_engine, decision_verifier, audit_store| {
            Arc::new(ActionGateway::new_for_test_harness(
                state_fabric,
                policy_engine,
                decision_verifier,
                audit_store,
            ))
        },
    );
    esa_policy::SafetyTestRunner::with_gateway_factory(factory)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_real_safety_runner_via_action_gateway() {
        let runner = create_safety_test_runner();
        let report = runner.run_all_safety_tests().await;

        assert_eq!(report.total_tests, 10);
        assert_eq!(
            report.passed_tests, 10,
            "All 10 safety scenarios must pass via real ActionGateway: {:?}",
            report.test_results
        );
        assert_eq!(report.failed_tests, 0);
        assert_eq!(report.error_tests, 0);
        assert_eq!(report.skipped_tests, 0);
        assert!(report.demo_ready);
        assert_eq!(report.overall_status, esa_policy::SafetyStatus::AllPass);
    }

    fn make_gateway_test_fixture() -> (
        Arc<StateFabric>,
        Arc<AuditStore>,
        ActionGateway,
        esa_core::WorkloadEntity,
    ) {
        let fabric = Arc::new(StateFabric::new());
        let wl = esa_core::WorkloadEntity {
            workload_id: "w_gw_test".to_string(),
            shard_id: "s_gw".to_string(),
            state: WorkloadState::Degraded,
            region: Region::IndiaSouth,
            metrics: WorkloadMetrics {
                rate_per_min: 1000.0,
                p50_latency_ms: 80.0,
                p95_latency_ms: 350.0,
                p99_latency_ms: 420.0,
                error_rate: 0.05,
                queue_depth: 600,
                timestamp: Utc::now(),
            },
            replication: esa_core::ReplicationPolicy {
                min_replicas: 1,
                max_replicas: 5,
                current_replicas: 2,
                consistency_mode: esa_core::ConsistencyMode::Strong,
            },
            locality: esa_core::LocalityPreference {
                preferred_region: Region::IndiaSouth,
                fallback_regions: vec![Region::IndiaWest],
            },
            lifecycle: esa_core::LifecycleState::Active,
            version: 1,
            updated_at: Utc::now(),
        };
        fabric.upsert_workload(wl.clone()).unwrap();
        let intent_mgr = Arc::new(esa_core::IntentManager::new());
        let policy = Arc::new(PolicyEngine::new(Arc::clone(&fabric), intent_mgr));
        let verifier = Arc::new(DecisionVerifier::new(Arc::clone(&fabric)));
        let audit_store = Arc::new(AuditStore::new());
        let gw = ActionGateway::new_for_test_harness(
            Arc::clone(&fabric),
            policy,
            verifier,
            Arc::clone(&audit_store),
        );
        (fabric, audit_store, gw, wl)
    }

    #[tokio::test]
    async fn test_snapshot_creation_failure_blocks_mutation_and_audits() {
        let (fabric, audit_store, gw, _wl) = make_gateway_test_fixture();
        let ver_before = fabric.current_version();
        fabric.set_fail_snapshot_create(true);

        let proposal = ActionProposal::new(
            ActionType::CreateReplica {
                workload_id: "w_gw_test".to_string(),
                target_region: Region::IndiaSouth,
                reason: "Scale under snapshot fault".to_string(),
                expected_effect: ExpectedEffect {
                    latency_delta_ms: Some(-120.0),
                    throughput_delta_pct: None,
                    error_rate_delta: None,
                    queue_delta: None,
                    description: "Snapshot fail test".to_string(),
                },
                confidence: 0.9,
                risk: esa_core::RiskLevel::Low,
                state_version: ver_before,
                rollback_enabled: true,
            },
            esa_core::AgentId::Planning,
            vec!["ev_snap".to_string()],
        );

        let err = gw.execute_with_verdict(&proposal).await.unwrap_err();
        assert!(err.to_string().contains("Snapshot creation failed"));

        // Workload must remain unmutated
        let after = fabric.get_workload("w_gw_test").unwrap();
        assert_eq!(after.replication.current_replicas, 2);
        assert_eq!(after.state, WorkloadState::Degraded);
        assert_eq!(fabric.current_version(), ver_before);

        // Audit record must capture Failed + rollback_executed=false
        let rec = audit_store.list_recent(1).pop().unwrap();
        assert!(matches!(rec.final_outcome, AuditOutcome::Failed { .. }));
        assert_eq!(
            rec.rollback_status.as_ref().map(|r| r.rollback_executed),
            Some(false)
        );
    }

    #[tokio::test]
    async fn test_runtime_failure_with_successful_and_failed_rollback() {
        // 1. Failed action with successful rollback
        let (fabric, audit_store, gw, _wl) = make_gateway_test_fixture();
        let ver_before = fabric.current_version();

        let failing_prop = ActionProposal::new(
            ActionType::Rollback {
                original_action_id: "w_gw_test".to_string(),
                reason: "Invalid target snapshot triggers runtime failure".to_string(),
                target_snapshot: "not_a_number".to_string(),
            },
            esa_core::AgentId::Safety,
            vec!["ev_rb_ok".to_string()],
        );

        let res = gw.execute_with_verdict(&failing_prop).await.unwrap();
        assert!(!res.is_success());
        assert_eq!(
            fabric
                .get_workload("w_gw_test")
                .unwrap()
                .replication
                .current_replicas,
            2
        );
        assert_eq!(fabric.current_version(), ver_before);
        let rec = audit_store.list_recent(1).pop().unwrap();
        assert!(matches!(rec.final_outcome, AuditOutcome::RolledBack { .. }));
        assert_eq!(
            rec.rollback_status.as_ref().map(|r| r.rollback_executed),
            Some(true)
        );

        // 2. Failed action with failed rollback -> returns critical Err and audits Failed
        fabric.set_fail_snapshot_restore(true);
        let err = gw.execute_with_verdict(&failing_prop).await.unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("Action execution failed"));
        assert!(msg.contains("rollback to snapshot"));

        let rec_fail = audit_store.list_recent(1).pop().unwrap();
        assert!(matches!(
            rec_fail.final_outcome,
            AuditOutcome::Failed { .. }
        ));
        assert_eq!(
            rec_fail
                .rollback_status
                .as_ref()
                .map(|r| r.rollback_executed),
            Some(false)
        );
    }

    #[tokio::test]
    async fn test_valid_action_followed_by_unrelated_later_rollback() {
        let (fabric, audit_store, gw, _wl) = make_gateway_test_fixture();
        let baseline_snapshot = fabric.create_snapshot().unwrap().version;
        let ver_1 = fabric.current_version();

        let valid_prop = ActionProposal::new(
            ActionType::CreateReplica {
                workload_id: "w_gw_test".to_string(),
                target_region: Region::IndiaSouth,
                reason: "Valid scale-out".to_string(),
                expected_effect: ExpectedEffect {
                    latency_delta_ms: Some(-180.0),
                    throughput_delta_pct: None,
                    error_rate_delta: Some(-0.04),
                    queue_delta: Some(-450),
                    description: "Scale up".to_string(),
                },
                confidence: 0.9,
                risk: esa_core::RiskLevel::Low,
                state_version: ver_1,
                rollback_enabled: true,
            },
            esa_core::AgentId::Planning,
            vec!["ev_valid".to_string()],
        );
        let scale_res = gw.execute_with_verdict(&valid_prop).await.unwrap();
        assert!(scale_res.is_success());
        assert_eq!(
            fabric
                .get_workload("w_gw_test")
                .unwrap()
                .replication
                .current_replicas,
            3
        );

        // Later unrelated rollback restores baseline snapshot
        let rb_prop = ActionProposal::new(
            ActionType::Rollback {
                original_action_id: valid_prop.proposal_id.clone(),
                reason: "Operator-initiated rollback".to_string(),
                target_snapshot: baseline_snapshot.to_string(),
            },
            esa_core::AgentId::Safety,
            vec!["ev_later_rb".to_string()],
        );
        let rb_res = gw.execute_with_verdict(&rb_prop).await.unwrap();
        assert!(rb_res.is_success());
        let restored = fabric.get_workload("w_gw_test").unwrap();
        assert_eq!(restored.replication.current_replicas, 2);
        assert_eq!(restored.state, WorkloadState::Degraded);

        let rec = audit_store.list_recent(1).pop().unwrap();
        assert!(matches!(rec.final_outcome, AuditOutcome::Success));
        assert_eq!(
            rec.rollback_status.as_ref().map(|r| r.rollback_executed),
            Some(true)
        );
    }

    #[test]
    fn test_kubernetes_enabled_default_is_false() {
        std::env::remove_var("KUBERNETES_ENABLED");
        assert!(!ActionGateway::is_kubernetes_enabled());

        std::env::set_var("KUBERNETES_ENABLED", "false");
        assert!(!ActionGateway::is_kubernetes_enabled());

        std::env::set_var("KUBERNETES_ENABLED", "0");
        assert!(!ActionGateway::is_kubernetes_enabled());

        std::env::set_var("KUBERNETES_ENABLED", "true");
        assert!(ActionGateway::is_kubernetes_enabled());

        std::env::set_var("KUBERNETES_ENABLED", "1");
        assert!(ActionGateway::is_kubernetes_enabled());

        // Clean up
        std::env::remove_var("KUBERNETES_ENABLED");
    }

    #[tokio::test]
    async fn test_operational_locked_gateway_blocks_direct_execution_and_preserves_state() {
        let (fabric, audit_store, _test_gw, wl) = make_gateway_test_fixture();
        let ver_before = fabric.current_version();

        let intent_mgr = Arc::new(esa_core::IntentManager::new());
        let policy = Arc::new(PolicyEngine::new(Arc::clone(&fabric), intent_mgr));
        let verifier = Arc::new(DecisionVerifier::new(Arc::clone(&fabric)));

        // ActionGateway::new defaults to OperationalLocked
        let gw = ActionGateway::new(
            Arc::clone(&fabric),
            policy,
            verifier,
            Arc::clone(&audit_store),
        );
        assert_eq!(gw.default_context(), ExecutionContext::OperationalLocked);

        let proposal = ActionProposal::new(
            ActionType::CreateReplica {
                workload_id: wl.workload_id.clone(),
                target_region: Region::IndiaSouth,
                reason: "Bypass attempt via direct ActionGateway".to_string(),
                expected_effect: ExpectedEffect {
                    latency_delta_ms: Some(-50.0),
                    throughput_delta_pct: None,
                    error_rate_delta: None,
                    queue_delta: None,
                    description: "Scale".to_string(),
                },
                confidence: 0.95,
                risk: esa_core::RiskLevel::Low,
                state_version: ver_before,
                rollback_enabled: true,
            },
            esa_core::AgentId::Planning,
            vec!["ev-1".to_string()],
        );

        let res = gw.execute_with_verdict(&proposal).await.unwrap();
        assert!(res.is_blocked());
        assert!(!res.is_success());
        assert!(res.execution.is_none());
        assert!(matches!(
            res.verdict,
            PolicyVerdict::RequiresApproval { .. }
        ));
        assert_eq!(fabric.current_version(), ver_before);
        assert_eq!(
            fabric
                .get_workload(&wl.workload_id)
                .unwrap()
                .replication
                .current_replicas,
            2
        );
        assert!(audit_store
            .list_recent(5)
            .iter()
            .any(|a| matches!(a.final_outcome, AuditOutcome::RequiresApproval { .. })));
    }

    #[tokio::test]
    async fn test_non_isolated_simulation_and_test_contexts_fail_closed() {
        let (fabric, _audit_store, gw, wl) = make_gateway_test_fixture();
        let ver_before = fabric.current_version();

        let proposal = ActionProposal::new(
            ActionType::CreateReplica {
                workload_id: wl.workload_id.clone(),
                target_region: Region::IndiaSouth,
                reason: "Non-isolated context must fail closed".to_string(),
                expected_effect: ExpectedEffect {
                    latency_delta_ms: Some(-20.0),
                    throughput_delta_pct: None,
                    error_rate_delta: None,
                    queue_delta: None,
                    description: "Scale".to_string(),
                },
                confidence: 0.95,
                risk: esa_core::RiskLevel::Low,
                state_version: ver_before,
                rollback_enabled: true,
            },
            esa_core::AgentId::Planning,
            vec!["ev-1".to_string()],
        );

        for ctx in [
            ExecutionContext::Simulation { isolated: false },
            ExecutionContext::TestHarness { isolated: false },
        ] {
            let err = gw
                .execute_with_context(&proposal, ctx)
                .await
                .expect_err("non-isolated context must fail closed");
            assert!(err.to_string().contains("Non-isolated"));
        }
        assert_eq!(fabric.current_version(), ver_before);

        // Isolated simulation context succeeds on isolated StateFabric
        let sim_res = gw
            .execute_with_context(&proposal, ExecutionContext::Simulation { isolated: true })
            .await
            .unwrap();
        assert!(sim_res.is_success());
    }
}
