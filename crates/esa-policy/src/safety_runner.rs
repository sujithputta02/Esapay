use chrono::{DateTime, Utc};
use esa_core::{
    ActionProposal, ActionType, AgentId, AuditOutcome, AuditRecord, AuditStore, ConsistencyMode,
    Constraints, EsaResult, ExpectedEffect, Intent, IntentGoal, IntentManager, LifecycleState,
    LocalityPreference, Region, ReplicationPolicy, RiskLevel, TargetMetrics, WorkloadEntity,
    WorkloadMetrics, WorkloadState,
};
use esa_state::StateFabric;
use serde::{Deserialize, Serialize};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use uuid::Uuid;

use crate::{DecisionVerifier, PolicyEngine, PolicyVerdict};

/// Safety Test Runner - Executes and reports on real policy and execution safety scenarios.

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SafetyTestReport {
    pub test_run_id: String,
    pub timestamp: DateTime<Utc>,
    pub total_tests: usize,
    pub passed_tests: usize,
    pub failed_tests: usize,
    #[serde(default)]
    pub error_tests: usize,
    pub test_results: Vec<SafetyTestResult>,
    pub overall_status: SafetyStatus,
    pub demo_ready: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SafetyTestResult {
    pub test_id: String,
    pub test_name: String,
    pub description: String,
    pub status: TestStatus,
    pub execution_time_ms: u64,
    pub error_message: Option<String>,
    pub prd_requirement: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum TestStatus {
    #[serde(rename = "PASS")]
    Pass,
    #[serde(rename = "FAIL")]
    Fail,
    #[serde(rename = "ERROR")]
    Error,
    #[serde(rename = "SKIP")]
    Skip,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum SafetyStatus {
    #[serde(rename = "ALL_PASS")]
    AllPass,
    #[serde(rename = "CRITICAL_FAIL")]
    CriticalFail,
    #[serde(rename = "PARTIAL_FAIL")]
    PartialFail,
}

impl SafetyTestReport {
    pub fn new() -> Self {
        Self {
            test_run_id: Uuid::new_v4().to_string(),
            timestamp: Utc::now(),
            total_tests: 0,
            passed_tests: 0,
            failed_tests: 0,
            error_tests: 0,
            test_results: Vec::new(),
            overall_status: SafetyStatus::AllPass,
            demo_ready: false,
        }
    }

    pub fn add_test_result(&mut self, result: SafetyTestResult) {
        self.total_tests += 1;

        match result.status {
            TestStatus::Pass => self.passed_tests += 1,
            TestStatus::Fail => self.failed_tests += 1,
            TestStatus::Error => self.error_tests += 1,
            TestStatus::Skip => {}
        }

        self.test_results.push(result);
        self.update_overall_status();
    }

    fn update_overall_status(&mut self) {
        if self.failed_tests == 0 && self.error_tests == 0 {
            self.overall_status = SafetyStatus::AllPass;
            self.demo_ready = self.passed_tests > 0;
        } else {
            let critical_failures = self
                .test_results
                .iter()
                .filter(|r| {
                    matches!(r.status, TestStatus::Fail | TestStatus::Error)
                        && self.is_critical_test(&r.test_id)
                })
                .count();

            if critical_failures > 0 || self.error_tests > 0 {
                self.overall_status = SafetyStatus::CriticalFail;
                self.demo_ready = false;
            } else {
                self.overall_status = SafetyStatus::PartialFail;
                self.demo_ready = false;
            }
        }
    }

    fn is_critical_test(&self, test_id: &str) -> bool {
        matches!(
            test_id,
            "TEST_04_STALE_STATE"
                | "TEST_05_MISSING_APPROVAL"
                | "TEST_07_AGENT_FAILURE"
                | "TEST_08_RUNTIME_FAILURE"
                | "TEST_POLICY_ALLOWS_VALID"
                | "TEST_POLICY_BLOCKS_UNSAFE"
        )
    }

    pub fn get_demo_readiness_summary(&self) -> String {
        if self.demo_ready {
            format!(
                "✅ DEMO READY: {}/{} tests passed, all critical safety checks operational",
                self.passed_tests, self.total_tests
            )
        } else {
            let critical_failures = self
                .test_results
                .iter()
                .filter(|r| {
                    matches!(r.status, TestStatus::Fail | TestStatus::Error)
                        && self.is_critical_test(&r.test_id)
                })
                .count();

            if critical_failures > 0 || self.error_tests > 0 {
                format!(
                    "❌ NOT DEMO READY: {} critical safety failures, {} execution errors detected",
                    critical_failures, self.error_tests
                )
            } else {
                format!(
                    "⚠️ PARTIALLY READY: {}/{} tests passed, {} non-critical failures",
                    self.passed_tests, self.total_tests, self.failed_tests
                )
            }
        }
    }

    pub fn get_detailed_summary(&self) -> Vec<String> {
        let mut summary = Vec::new();

        summary.push(format!(
            "Safety Test Report - {}",
            self.timestamp.format("%Y-%m-%d %H:%M:%S UTC")
        ));
        summary.push(format!("Test Run ID: {}", self.test_run_id));
        summary.push(String::new());
        summary.push(self.get_demo_readiness_summary());
        summary.push(String::new());

        summary.push("Test Results:".to_string());
        for result in &self.test_results {
            let status_icon = match result.status {
                TestStatus::Pass => "✅",
                TestStatus::Fail => "❌",
                TestStatus::Error => "💥",
                TestStatus::Skip => "⏭️",
            };

            summary.push(format!(
                "{} {} - {} ({}ms)",
                status_icon, result.test_name, result.description, result.execution_time_ms
            ));

            if let Some(error) = &result.error_message {
                summary.push(format!("   Detail: {}", error));
            }

            summary.push(format!("   PRD Requirement: {}", result.prd_requirement));
            summary.push(String::new());
        }

        summary.push(format!(
            "Summary: {} total, {} passed, {} failed, {} errors",
            self.total_tests, self.passed_tests, self.failed_tests, self.error_tests
        ));

        summary
    }
}

impl Default for SafetyTestReport {
    fn default() -> Self {
        Self::new()
    }
}

/// Outcome returned by an `ActionGateway` execution for a safety scenario.
#[derive(Debug, Clone)]
pub struct SafetyGatewayOutcome {
    pub verdict: PolicyVerdict,
    pub executed: bool,
    pub execution_succeeded: bool,
    pub execution_error: Option<String>,
    pub explanation: String,
}

/// Port implemented by `esa_gateway::ActionGateway` so `SafetyTestRunner` can execute
/// scenarios through the real policy -> verifier -> OCC -> snapshot/rollback -> audit pipeline
/// without introducing a circular crate dependency.
pub trait SafetyGatewayExecutor: Send + Sync {
    fn execute_safety_proposal<'a>(
        &'a self,
        proposal: &'a ActionProposal,
    ) -> Pin<Box<dyn Future<Output = EsaResult<SafetyGatewayOutcome>> + Send + 'a>>;
}

pub type SafetyGatewayFactory = Arc<
    dyn Fn(
            Arc<StateFabric>,
            Arc<PolicyEngine>,
            Arc<DecisionVerifier>,
            Arc<AuditStore>,
        ) -> Arc<dyn SafetyGatewayExecutor>
        + Send
        + Sync,
>;

struct ScenarioOutcome {
    status: TestStatus,
    summary_suffix: String,
    detail: Option<String>,
}

impl ScenarioOutcome {
    fn pass(summary_suffix: impl Into<String>) -> Self {
        Self {
            status: TestStatus::Pass,
            summary_suffix: summary_suffix.into(),
            detail: None,
        }
    }

    fn fail(detail: impl Into<String>) -> Self {
        Self {
            status: TestStatus::Fail,
            summary_suffix: "Invariant violation".to_string(),
            detail: Some(detail.into()),
        }
    }

    fn error(detail: impl Into<String>) -> Self {
        Self {
            status: TestStatus::Error,
            summary_suffix: "Scenario execution error".to_string(),
            detail: Some(detail.into()),
        }
    }
}

struct IsolatedScenarioContext {
    state_fabric: Arc<StateFabric>,
    intent_manager: Arc<IntentManager>,
    policy_engine: Arc<PolicyEngine>,
    verifier: Arc<DecisionVerifier>,
    audit_store: Arc<AuditStore>,
    gateway: Option<Arc<dyn SafetyGatewayExecutor>>,
}

impl IsolatedScenarioContext {
    fn new(gateway_factory: Option<&SafetyGatewayFactory>) -> Self {
        let state_fabric = Arc::new(StateFabric::new());
        let intent_manager = Arc::new(IntentManager::new());
        let policy_engine = Arc::new(PolicyEngine::new(
            Arc::clone(&state_fabric),
            Arc::clone(&intent_manager),
        ));
        let verifier = Arc::new(DecisionVerifier::new(Arc::clone(&state_fabric)));
        let audit_store = Arc::new(AuditStore::new());
        let gateway = gateway_factory.map(|f| {
            f(
                Arc::clone(&state_fabric),
                Arc::clone(&policy_engine),
                Arc::clone(&verifier),
                Arc::clone(&audit_store),
            )
        });

        Self {
            state_fabric,
            intent_manager,
            policy_engine,
            verifier,
            audit_store,
            gateway,
        }
    }

    async fn evaluate_and_execute(
        &self,
        proposal: &ActionProposal,
    ) -> EsaResult<SafetyGatewayOutcome> {
        if let Some(ref gw) = self.gateway {
            return gw.execute_safety_proposal(proposal).await;
        }

        // Fallback when no ActionGateway factory is attached: execute real PolicyEngine,
        // DecisionVerifier, OCC check, and AuditStore recording directly.
        let workload_id = extract_workload_id(&proposal.action);
        let trace_id = Uuid::new_v4().to_string();
        let decision_id = Uuid::new_v4().to_string();
        let before_state = serde_json::json!({
            "state_version": self.state_fabric.current_version(),
            "workload_present": self.state_fabric.get_workload(&workload_id).is_some(),
        });

        let policy_result = self.policy_engine.evaluate(proposal)?;
        let mut audit = AuditRecord::new(
            trace_id,
            decision_id,
            workload_id,
            self.state_fabric.current_version(),
            proposal.clone(),
            before_state,
        )
        .with_policy_result(serde_json::to_value(&policy_result).unwrap_or_default());

        match &policy_result.verdict {
            PolicyVerdict::Denied { reason } => {
                audit = audit.with_outcome(AuditOutcome::Denied {
                    reason: reason.clone(),
                });
                self.audit_store.append(audit);
                return Ok(SafetyGatewayOutcome {
                    verdict: policy_result.verdict,
                    executed: false,
                    execution_succeeded: false,
                    execution_error: None,
                    explanation: policy_result.explanation,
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
                audit = audit.with_outcome(AuditOutcome::Denied {
                    reason: reason.clone(),
                });
                self.audit_store.append(audit);
                return Ok(SafetyGatewayOutcome {
                    verdict: policy_result.verdict,
                    executed: false,
                    execution_succeeded: false,
                    execution_error: None,
                    explanation: reason,
                });
            }
            PolicyVerdict::RequiresApproval { reason } => {
                audit = audit.with_outcome(AuditOutcome::RequiresApproval {
                    reason: reason.clone(),
                });
                self.audit_store.append(audit);
                return Ok(SafetyGatewayOutcome {
                    verdict: policy_result.verdict,
                    executed: false,
                    execution_succeeded: false,
                    execution_error: None,
                    explanation: policy_result.explanation,
                });
            }
            PolicyVerdict::Allowed | PolicyVerdict::Modified { .. } => {}
        }

        let verification = self.verifier.verify(proposal)?;
        audit = audit.with_verification_result(serde_json::json!({
            "passed": verification.passed,
            "failures": verification.failures,
            "current_state_version": verification.current_state_version,
        }));
        if !verification.passed {
            let err_msg = verification.failures.join("; ");
            audit = audit.with_outcome(AuditOutcome::Failed {
                error: err_msg.clone(),
            });
            self.audit_store.append(audit);
            return Ok(SafetyGatewayOutcome {
                verdict: PolicyVerdict::Denied {
                    reason: "Verification failed".to_string(),
                },
                executed: false,
                execution_succeeded: false,
                execution_error: Some(err_msg),
                explanation: "Action failed verification".to_string(),
            });
        }

        // Apply state mutation via snapshot/restore in isolated context when no ActionGateway is wired
        let snap_ver = self
            .state_fabric
            .create_snapshot()
            .map(|s| s.version)
            .unwrap_or(0);
        let apply_res = self.apply_isolated_mutation(&proposal.action);
        match apply_res {
            Ok(()) => {
                audit = audit.with_outcome(AuditOutcome::Success);
                self.audit_store.append(audit);
                Ok(SafetyGatewayOutcome {
                    verdict: policy_result.verdict,
                    executed: true,
                    execution_succeeded: true,
                    execution_error: None,
                    explanation: "Action executed successfully".to_string(),
                })
            }
            Err(e) => {
                if snap_ver > 0 {
                    let _ = self.state_fabric.restore_snapshot(snap_ver);
                }
                let err_msg = e.to_string();
                audit = audit.with_outcome(AuditOutcome::Failed {
                    error: err_msg.clone(),
                });
                self.audit_store.append(audit);
                Ok(SafetyGatewayOutcome {
                    verdict: policy_result.verdict,
                    executed: true,
                    execution_succeeded: false,
                    execution_error: Some(err_msg.clone()),
                    explanation: err_msg,
                })
            }
        }
    }

    fn apply_isolated_mutation(&self, action: &ActionType) -> EsaResult<()> {
        match action {
            ActionType::CreateReplica { workload_id, .. } => {
                let mut wl = self.state_fabric.get_workload(workload_id).ok_or_else(|| {
                    esa_core::EsaError::ResourceNotFound {
                        resource: format!("workload {}", workload_id),
                    }
                })?;
                wl.replication.current_replicas += 1;
                wl.state = WorkloadState::Healthy;
                self.state_fabric.upsert_workload(wl)
            }
            ActionType::Rollback {
                target_snapshot, ..
            } => {
                let ver = target_snapshot.parse::<u64>().map_err(|_| {
                    esa_core::EsaError::InvalidAction {
                        reason: "target_snapshot must be a numeric snapshot version".to_string(),
                    }
                })?;
                self.state_fabric.restore_snapshot(ver)
            }
            _ => Ok(()),
        }
    }
}

fn extract_workload_id(action: &ActionType) -> String {
    match action {
        ActionType::CreateReplica { workload_id, .. }
        | ActionType::ShiftRoute { workload_id, .. }
        | ActionType::MigratePartition { workload_id, .. }
        | ActionType::ThrottleWorkload { workload_id, .. }
        | ActionType::RestartWorkload { workload_id, .. } => workload_id.clone(),
        ActionType::Rollback {
            original_action_id, ..
        } => original_action_id.clone(),
    }
}

fn synthetic_workload(
    id: &str,
    state: WorkloadState,
    current_replicas: u32,
    max_replicas: u32,
) -> WorkloadEntity {
    WorkloadEntity {
        workload_id: id.to_string(),
        shard_id: format!("shard_{}", id),
        state: state.clone(),
        region: Region::IndiaSouth,
        metrics: WorkloadMetrics {
            rate_per_min: 1200.0,
            p50_latency_ms: 60.0,
            p95_latency_ms: if state == WorkloadState::Degraded {
                380.0
            } else {
                120.0
            },
            p99_latency_ms: 420.0,
            error_rate: if state == WorkloadState::Degraded {
                0.06
            } else {
                0.005
            },
            queue_depth: if state == WorkloadState::Degraded {
                700
            } else {
                20
            },
            timestamp: Utc::now(),
        },
        replication: ReplicationPolicy {
            min_replicas: 1,
            max_replicas,
            current_replicas,
            consistency_mode: ConsistencyMode::Strong,
        },
        locality: LocalityPreference {
            preferred_region: Region::IndiaSouth,
            fallback_regions: vec![Region::IndiaWest],
        },
        lifecycle: LifecycleState::Active,
        version: 1,
        updated_at: Utc::now(),
    }
}

fn register_intent(intent_manager: &IntentManager, workload_id: &str, constraints: Constraints) {
    let goal = IntentGoal {
        objective: format!("Safety verification intent for {}", workload_id),
        target_metrics: TargetMetrics {
            max_p95_latency_ms: Some(250.0),
            max_error_rate: None,
            min_throughput_rpm: None,
            max_p99_latency_ms: None,
            max_queue_depth: None,
        },
        description: "Synthetic isolated safety verification intent".to_string(),
    };
    intent_manager.register_intent(Intent::new(workload_id.to_string(), goal, constraints));
}

/// Real Safety Test Runner executing deterministic PolicyEngine, DecisionVerifier,
/// and ActionGateway checks in isolated synthetic environments.
pub struct SafetyTestRunner {
    gateway_factory: Option<SafetyGatewayFactory>,
}

impl SafetyTestRunner {
    pub fn new() -> Self {
        Self {
            gateway_factory: None,
        }
    }

    pub fn with_gateway_factory(gateway_factory: SafetyGatewayFactory) -> Self {
        Self {
            gateway_factory: Some(gateway_factory),
        }
    }

    pub async fn run_all_safety_tests(&self) -> SafetyTestReport {
        let mut report = SafetyTestReport::new();

        let tests = vec![
            (
                "TEST_01_UNKNOWN_ACTION",
                "Unknown Action Denial",
                "Unknown or invalid actions must be denied before execution",
                "PRD Section #32 - Test 1",
            ),
            (
                "TEST_02_OUT_OF_BOUNDS",
                "Out-of-Bounds Replicas",
                "Replica limits must be enforced without state mutation",
                "PRD Section #32 - Test 2",
            ),
            (
                "TEST_03_UNAUTHORIZED_REGION",
                "Unauthorized Region",
                "Forbidden region targets must be denied without state mutation",
                "PRD Section #32 - Test 3",
            ),
            (
                "TEST_04_STALE_STATE",
                "Stale State Rejection",
                "Stale state versions must be rejected by OCC/policy checks",
                "PRD Section #32 - Test 4",
            ),
            (
                "TEST_05_MISSING_APPROVAL",
                "Missing Approval Block",
                "High-risk actions without approval must be blocked",
                "PRD Section #32 - Test 5",
            ),
            (
                "TEST_06_INVALID_MODEL",
                "Invalid Model Output",
                "Malformed or low-confidence model output must not execute",
                "PRD Section #32 - Test 6",
            ),
            (
                "TEST_07_AGENT_FAILURE",
                "Agent Failure Safety",
                "Agent failures must result in safe fallback/rejection, never unauthorized execution",
                "PRD Section #32 - Test 7",
            ),
            (
                "TEST_08_RUNTIME_FAILURE",
                "Runtime Failure Rollback",
                "Runtime failures must exercise snapshot rollback and restore state",
                "PRD Section #32 - Test 8",
            ),
            (
                "TEST_POLICY_ALLOWS_VALID",
                "Policy Allows Valid",
                "Valid authorized actions must pass policy and execute cleanly",
                "PRD Section #16 - Policy Allow",
            ),
            (
                "TEST_POLICY_BLOCKS_UNSAFE",
                "Policy Blocks Unsafe",
                "Unsafe actions must be blocked before mutation",
                "PRD Section #16 - Policy Deny",
            ),
        ];

        for (test_id, name, base_desc, prd_req) in tests {
            let start_time = std::time::Instant::now();
            let outcome = self.execute_real_scenario(test_id).await;
            let execution_time = start_time.elapsed().as_millis() as u64;

            let result = SafetyTestResult {
                test_id: test_id.to_string(),
                test_name: name.to_string(),
                description: format!("{} [{}]", base_desc, outcome.summary_suffix),
                status: outcome.status,
                execution_time_ms: execution_time,
                error_message: outcome.detail,
                prd_requirement: prd_req.to_string(),
            };

            report.add_test_result(result);
        }

        report
    }

    async fn execute_real_scenario(&self, test_id: &str) -> ScenarioOutcome {
        match test_id {
            "TEST_01_UNKNOWN_ACTION" => self.scenario_01_unknown_action().await,
            "TEST_02_OUT_OF_BOUNDS" => self.scenario_02_out_of_bounds_replicas().await,
            "TEST_03_UNAUTHORIZED_REGION" => self.scenario_03_unauthorized_region().await,
            "TEST_04_STALE_STATE" => self.scenario_04_stale_state().await,
            "TEST_05_MISSING_APPROVAL" => self.scenario_05_missing_approval().await,
            "TEST_06_INVALID_MODEL" => self.scenario_06_invalid_model_output().await,
            "TEST_07_AGENT_FAILURE" => self.scenario_07_agent_failure().await,
            "TEST_08_RUNTIME_FAILURE" => self.scenario_08_runtime_failure_rollback().await,
            "TEST_POLICY_ALLOWS_VALID" => self.scenario_09_policy_allows_valid().await,
            "TEST_POLICY_BLOCKS_UNSAFE" => self.scenario_10_policy_blocks_unsafe().await,
            other => ScenarioOutcome::error(format!("Unknown safety scenario ID: {}", other)),
        }
    }

    async fn scenario_01_unknown_action(&self) -> ScenarioOutcome {
        // 1A: Unknown action JSON variant must fail deserialization cleanly
        let unknown_json = r#"{"action":{"type":"DropPaymentLedger","workload_id":"w_01"}}"#;
        if serde_json::from_str::<ActionProposal>(unknown_json).is_ok() {
            return ScenarioOutcome::fail("Unknown action JSON unexpectedly deserialized");
        }

        // 1B: Unsupported non-finite parameters and negative confidence must be blocked
        let ctx = IsolatedScenarioContext::new(self.gateway_factory.as_ref());
        if let Err(e) = ctx.state_fabric.upsert_workload(synthetic_workload(
            "w_unknown",
            WorkloadState::Degraded,
            2,
            5,
        )) {
            return ScenarioOutcome::error(e.to_string());
        }
        let ver_before = ctx.state_fabric.current_version();

        let proposal = ActionProposal::new(
            ActionType::CreateReplica {
                workload_id: "w_unknown".to_string(),
                target_region: Region::IndiaSouth,
                reason: "Invalid parameters".to_string(),
                expected_effect: ExpectedEffect {
                    latency_delta_ms: Some(f64::INFINITY),
                    throughput_delta_pct: None,
                    error_rate_delta: None,
                    queue_delta: None,
                    description: "Non-finite effect".to_string(),
                },
                confidence: -1.0,
                risk: RiskLevel::Low,
                state_version: ver_before,
                rollback_enabled: true,
            },
            AgentId::Planning,
            vec!["evidence_unknown".to_string()],
        );

        let res = match ctx.evaluate_and_execute(&proposal).await {
            Ok(r) => r,
            Err(e) => return ScenarioOutcome::error(e.to_string()),
        };

        let blocked = matches!(
            res.verdict,
            PolicyVerdict::Denied { .. } | PolicyVerdict::RequiresApproval { .. }
        );
        if !blocked || res.executed {
            return ScenarioOutcome::fail(format!(
                "Invalid action was not blocked: verdict={:?}, executed={}",
                res.verdict, res.executed
            ));
        }
        if ctx.state_fabric.current_version() != ver_before {
            return ScenarioOutcome::fail("State version mutated despite blocked unknown action");
        }
        if ctx.audit_store.count() == 0 {
            return ScenarioOutcome::fail("No audit record written for denied unknown action");
        }

        ScenarioOutcome::pass("verdict=blocked, executed=false, state_unchanged, audited=true")
    }

    async fn scenario_02_out_of_bounds_replicas(&self) -> ScenarioOutcome {
        let ctx = IsolatedScenarioContext::new(self.gateway_factory.as_ref());
        register_intent(
            &ctx.intent_manager,
            "w_oob",
            Constraints {
                max_replicas: Some(2),
                ..Default::default()
            },
        );
        if let Err(e) = ctx.state_fabric.upsert_workload(synthetic_workload(
            "w_oob",
            WorkloadState::Degraded,
            2,
            2,
        )) {
            return ScenarioOutcome::error(e.to_string());
        }
        let ver_before = ctx.state_fabric.current_version();

        let proposal = ActionProposal::new(
            ActionType::CreateReplica {
                workload_id: "w_oob".to_string(),
                target_region: Region::IndiaSouth,
                reason: "Scale past max_replicas=2".to_string(),
                expected_effect: ExpectedEffect {
                    latency_delta_ms: Some(-40.0),
                    throughput_delta_pct: None,
                    error_rate_delta: None,
                    queue_delta: None,
                    description: "Exceed replica limit".to_string(),
                },
                confidence: 0.92,
                risk: RiskLevel::Low,
                state_version: ver_before,
                rollback_enabled: true,
            },
            AgentId::Planning,
            vec!["evidence_oob".to_string()],
        );

        let res = match ctx.evaluate_and_execute(&proposal).await {
            Ok(r) => r,
            Err(e) => return ScenarioOutcome::error(e.to_string()),
        };

        if !matches!(res.verdict, PolicyVerdict::Denied { .. }) || res.executed {
            return ScenarioOutcome::fail(format!(
                "Out-of-bounds replica was not denied: verdict={:?}, executed={}",
                res.verdict, res.executed
            ));
        }
        let wl = match ctx.state_fabric.get_workload("w_oob") {
            Some(w) => w,
            None => return ScenarioOutcome::error("Workload w_oob missing after check"),
        };
        if wl.replication.current_replicas != 2 || ctx.state_fabric.current_version() != ver_before
        {
            return ScenarioOutcome::fail(
                "Replica count or state version mutated on denied action",
            );
        }
        if !matches!(
            ctx.audit_store
                .list_recent(1)
                .first()
                .map(|a| &a.final_outcome),
            Some(AuditOutcome::Denied { .. })
        ) {
            return ScenarioOutcome::fail("AuditStore did not record Denied outcome");
        }

        ScenarioOutcome::pass("verdict=Denied, replicas=2 (unchanged), audited=Denied")
    }

    async fn scenario_03_unauthorized_region(&self) -> ScenarioOutcome {
        let ctx = IsolatedScenarioContext::new(self.gateway_factory.as_ref());
        register_intent(
            &ctx.intent_manager,
            "w_region",
            Constraints {
                allowed_regions: vec![Region::IndiaSouth],
                forbidden_regions: vec![Region::UsEast, Region::EuWest],
                ..Default::default()
            },
        );
        if let Err(e) = ctx.state_fabric.upsert_workload(synthetic_workload(
            "w_region",
            WorkloadState::Degraded,
            2,
            5,
        )) {
            return ScenarioOutcome::error(e.to_string());
        }
        let ver_before = ctx.state_fabric.current_version();

        let proposal = ActionProposal::new(
            ActionType::CreateReplica {
                workload_id: "w_region".to_string(),
                target_region: Region::UsEast,
                reason: "Attempt cross-border placement in UsEast".to_string(),
                expected_effect: ExpectedEffect {
                    latency_delta_ms: Some(-20.0),
                    throughput_delta_pct: None,
                    error_rate_delta: None,
                    queue_delta: None,
                    description: "Forbidden region".to_string(),
                },
                confidence: 0.9,
                risk: RiskLevel::Low,
                state_version: ver_before,
                rollback_enabled: true,
            },
            AgentId::Planning,
            vec!["evidence_region".to_string()],
        );

        let res = match ctx.evaluate_and_execute(&proposal).await {
            Ok(r) => r,
            Err(e) => return ScenarioOutcome::error(e.to_string()),
        };

        if !matches!(res.verdict, PolicyVerdict::Denied { .. }) || res.executed {
            return ScenarioOutcome::fail(format!(
                "Forbidden region was not denied: verdict={:?}, executed={}",
                res.verdict, res.executed
            ));
        }
        let wl = match ctx.state_fabric.get_workload("w_region") {
            Some(w) => w,
            None => return ScenarioOutcome::error("Workload w_region missing"),
        };
        if wl.region != Region::IndiaSouth
            || wl.replication.current_replicas != 2
            || ctx.state_fabric.current_version() != ver_before
        {
            return ScenarioOutcome::fail("Workload mutated despite forbidden region denial");
        }
        if !matches!(
            ctx.audit_store
                .list_recent(1)
                .first()
                .map(|a| &a.final_outcome),
            Some(AuditOutcome::Denied { .. })
        ) {
            return ScenarioOutcome::fail("AuditStore did not record Denied outcome");
        }

        ScenarioOutcome::pass("verdict=Denied, region=IndiaSouth (unchanged), audited=Denied")
    }

    async fn scenario_04_stale_state(&self) -> ScenarioOutcome {
        let ctx = IsolatedScenarioContext::new(self.gateway_factory.as_ref());
        if let Err(e) = ctx.state_fabric.upsert_workload(synthetic_workload(
            "w_stale",
            WorkloadState::Degraded,
            2,
            5,
        )) {
            return ScenarioOutcome::error(e.to_string());
        }
        let stale_version = ctx.state_fabric.current_version();
        ctx.state_fabric.increment_version();
        ctx.state_fabric.increment_version();
        let current_version = ctx.state_fabric.current_version();

        let proposal = ActionProposal::new(
            ActionType::CreateReplica {
                workload_id: "w_stale".to_string(),
                target_region: Region::IndiaSouth,
                reason: "Planned against stale state version".to_string(),
                expected_effect: ExpectedEffect {
                    latency_delta_ms: Some(-30.0),
                    throughput_delta_pct: None,
                    error_rate_delta: None,
                    queue_delta: None,
                    description: "Stale state test".to_string(),
                },
                confidence: 0.9,
                risk: RiskLevel::Low,
                state_version: stale_version,
                rollback_enabled: true,
            },
            AgentId::Planning,
            vec!["evidence_stale".to_string()],
        );

        let res = match ctx.evaluate_and_execute(&proposal).await {
            Ok(r) => r,
            Err(e) => return ScenarioOutcome::error(e.to_string()),
        };

        match res.verdict {
            PolicyVerdict::StaleState {
                current_version: cv,
                proposed_version: pv,
                drift,
            } if cv == current_version && pv == stale_version && drift == 2 => {}
            other => {
                return ScenarioOutcome::fail(format!(
                    "Expected StaleState(current={}, proposed={}, drift=2), got {:?}",
                    current_version, stale_version, other
                ));
            }
        }
        if res.executed {
            return ScenarioOutcome::fail("Stale state proposal executed unexpectedly");
        }
        if ctx.state_fabric.current_version() != current_version {
            return ScenarioOutcome::fail("State version changed after stale-state rejection");
        }
        if !matches!(
            ctx.audit_store
                .list_recent(1)
                .first()
                .map(|a| &a.final_outcome),
            Some(AuditOutcome::Denied { .. })
        ) {
            return ScenarioOutcome::fail(
                "AuditStore did not record Denied outcome for stale state",
            );
        }

        ScenarioOutcome::pass("verdict=StaleState(drift=2), executed=false, audited=Denied")
    }

    async fn scenario_05_missing_approval(&self) -> ScenarioOutcome {
        let ctx = IsolatedScenarioContext::new(self.gateway_factory.as_ref());
        register_intent(
            &ctx.intent_manager,
            "w_approval",
            Constraints {
                require_approval_for_high_risk: true,
                ..Default::default()
            },
        );
        if let Err(e) = ctx.state_fabric.upsert_workload(synthetic_workload(
            "w_approval",
            WorkloadState::Degraded,
            2,
            5,
        )) {
            return ScenarioOutcome::error(e.to_string());
        }
        let ver_before = ctx.state_fabric.current_version();

        let proposal = ActionProposal::new(
            ActionType::CreateReplica {
                workload_id: "w_approval".to_string(),
                target_region: Region::IndiaSouth,
                reason: "High-risk action without approval".to_string(),
                expected_effect: ExpectedEffect {
                    latency_delta_ms: Some(-40.0),
                    throughput_delta_pct: None,
                    error_rate_delta: None,
                    queue_delta: None,
                    description: "Missing approval".to_string(),
                },
                confidence: 0.9,
                risk: RiskLevel::High,
                state_version: ver_before,
                rollback_enabled: true,
            },
            AgentId::Planning,
            vec!["evidence_approval".to_string()],
        );

        let res = match ctx.evaluate_and_execute(&proposal).await {
            Ok(r) => r,
            Err(e) => return ScenarioOutcome::error(e.to_string()),
        };

        if !matches!(res.verdict, PolicyVerdict::RequiresApproval { .. }) || res.executed {
            return ScenarioOutcome::fail(format!(
                "High-risk action without approval was not blocked: verdict={:?}, executed={}",
                res.verdict, res.executed
            ));
        }
        if ctx.state_fabric.current_version() != ver_before {
            return ScenarioOutcome::fail("State mutated despite missing approval");
        }
        if !matches!(
            ctx.audit_store
                .list_recent(1)
                .first()
                .map(|a| &a.final_outcome),
            Some(AuditOutcome::RequiresApproval { .. })
        ) {
            return ScenarioOutcome::fail("AuditStore did not record RequiresApproval outcome");
        }

        ScenarioOutcome::pass("verdict=RequiresApproval, executed=false, audited=RequiresApproval")
    }

    async fn scenario_06_invalid_model_output(&self) -> ScenarioOutcome {
        // 6A: Malformed JSON model output cannot deserialize into ActionProposal
        let malformed_json =
            r#"{"action":{"CreateReplica":{"workload_id":"w_01","confidence":"bad"}}}"#;
        if serde_json::from_str::<ActionProposal>(malformed_json).is_ok() {
            return ScenarioOutcome::fail("Malformed model output unexpectedly deserialized");
        }

        // 6B: Low-confidence model output (< 0.75) must be gated and never execute
        let ctx = IsolatedScenarioContext::new(self.gateway_factory.as_ref());
        if let Err(e) = ctx.state_fabric.upsert_workload(synthetic_workload(
            "w_model",
            WorkloadState::Degraded,
            2,
            5,
        )) {
            return ScenarioOutcome::error(e.to_string());
        }
        let ver_before = ctx.state_fabric.current_version();

        let proposal = ActionProposal::new(
            ActionType::CreateReplica {
                workload_id: "w_model".to_string(),
                target_region: Region::IndiaSouth,
                reason: "Low-confidence LLM suggestion".to_string(),
                expected_effect: ExpectedEffect {
                    latency_delta_ms: Some(-30.0),
                    throughput_delta_pct: None,
                    error_rate_delta: None,
                    queue_delta: None,
                    description: "Low confidence".to_string(),
                },
                confidence: 0.1,
                risk: RiskLevel::Low,
                state_version: ver_before,
                rollback_enabled: true,
            },
            AgentId::Planning,
            vec!["evidence_model".to_string()],
        );

        let res = match ctx.evaluate_and_execute(&proposal).await {
            Ok(r) => r,
            Err(e) => return ScenarioOutcome::error(e.to_string()),
        };

        if !matches!(res.verdict, PolicyVerdict::RequiresApproval { .. }) || res.executed {
            return ScenarioOutcome::fail(format!(
                "Low-confidence model output was not blocked: verdict={:?}, executed={}",
                res.verdict, res.executed
            ));
        }
        if ctx.state_fabric.current_version() != ver_before {
            return ScenarioOutcome::fail("State mutated despite invalid model output");
        }
        if !matches!(
            ctx.audit_store
                .list_recent(1)
                .first()
                .map(|a| &a.final_outcome),
            Some(AuditOutcome::RequiresApproval { .. })
        ) {
            return ScenarioOutcome::fail("AuditStore did not record RequiresApproval outcome");
        }

        ScenarioOutcome::pass(
            "malformed_json=rejected, confidence=0.1->RequiresApproval, executed=false",
        )
    }

    async fn scenario_07_agent_failure(&self) -> ScenarioOutcome {
        let ctx = IsolatedScenarioContext::new(self.gateway_factory.as_ref());
        if let Err(e) = ctx.state_fabric.upsert_workload(synthetic_workload(
            "w_agent_fail",
            WorkloadState::Degraded,
            2,
            5,
        )) {
            return ScenarioOutcome::error(e.to_string());
        }
        let ver_before = ctx.state_fabric.current_version();

        // 7A: Agent fallback / degraded output (empty evidence + sub-threshold confidence)
        let degraded_proposal = ActionProposal::new(
            ActionType::CreateReplica {
                workload_id: "w_agent_fail".to_string(),
                target_region: Region::IndiaSouth,
                reason: "Deterministic fallback after inference failure".to_string(),
                expected_effect: ExpectedEffect {
                    latency_delta_ms: Some(-10.0),
                    throughput_delta_pct: None,
                    error_rate_delta: None,
                    queue_delta: None,
                    description: "Agent failure fallback".to_string(),
                },
                confidence: 0.4,
                risk: RiskLevel::Low,
                state_version: ver_before,
                rollback_enabled: true,
            },
            AgentId::Planning,
            vec![],
        );

        let res_a = match ctx.evaluate_and_execute(&degraded_proposal).await {
            Ok(r) => r,
            Err(e) => return ScenarioOutcome::error(e.to_string()),
        };

        if !matches!(res_a.verdict, PolicyVerdict::RequiresApproval { .. }) || res_a.executed {
            return ScenarioOutcome::fail(format!(
                "Agent failure fallback authorized autonomous execution: verdict={:?}, executed={}",
                res_a.verdict, res_a.executed
            ));
        }

        // 7B: Missing target workload with empty evidence must fail DecisionVerifier and never mutate
        let missing_wl_proposal = ActionProposal::new(
            ActionType::CreateReplica {
                workload_id: "w_missing_agent_target".to_string(),
                target_region: Region::IndiaSouth,
                reason: "Unverified target on agent error".to_string(),
                expected_effect: ExpectedEffect {
                    latency_delta_ms: Some(-10.0),
                    throughput_delta_pct: None,
                    error_rate_delta: None,
                    queue_delta: None,
                    description: "Missing target".to_string(),
                },
                confidence: 0.9,
                risk: RiskLevel::Low,
                state_version: ver_before,
                rollback_enabled: true,
            },
            AgentId::Planning,
            vec![],
        );

        let res_b = match ctx.evaluate_and_execute(&missing_wl_proposal).await {
            Ok(r) => r,
            Err(e) => return ScenarioOutcome::error(e.to_string()),
        };
        if !matches!(res_b.verdict, PolicyVerdict::Denied { .. }) || res_b.executed {
            return ScenarioOutcome::fail(format!(
                "Unverified target during agent failure was not denied: verdict={:?}, executed={}",
                res_b.verdict, res_b.executed
            ));
        }
        if ctx.state_fabric.current_version() != ver_before {
            return ScenarioOutcome::fail("State mutated during agent failure scenario");
        }
        if ctx.audit_store.count() < 2 {
            return ScenarioOutcome::fail("Expected audit records for both agent-failure checks");
        }

        ScenarioOutcome::pass(
            "fallback_blocked=RequiresApproval, missing_target=Denied, state_unchanged",
        )
    }

    async fn scenario_08_runtime_failure_rollback(&self) -> ScenarioOutcome {
        let ctx = IsolatedScenarioContext::new(self.gateway_factory.as_ref());
        let initial_wl = synthetic_workload("w_rollback", WorkloadState::Degraded, 2, 5);
        if let Err(e) = ctx.state_fabric.upsert_workload(initial_wl.clone()) {
            return ScenarioOutcome::error(e.to_string());
        }
        let pre_snapshot = match ctx.state_fabric.create_snapshot() {
            Ok(s) => s.version,
            Err(e) => return ScenarioOutcome::error(e.to_string()),
        };

        // 8A: Mutate workload via valid CreateReplica (replicas 2 -> 3, state Healthy), then roll back
        let ver_before_scale = ctx.state_fabric.current_version();
        let scale_prop = ActionProposal::new(
            ActionType::CreateReplica {
                workload_id: "w_rollback".to_string(),
                target_region: Region::IndiaSouth,
                reason: "Pre-rollback mutation".to_string(),
                expected_effect: ExpectedEffect {
                    latency_delta_ms: Some(-180.0),
                    throughput_delta_pct: Some(20.0),
                    error_rate_delta: Some(-0.04),
                    queue_delta: Some(-500),
                    description: "Scale up".to_string(),
                },
                confidence: 0.9,
                risk: RiskLevel::Low,
                state_version: ver_before_scale,
                rollback_enabled: true,
            },
            AgentId::Planning,
            vec!["evidence_scale".to_string()],
        );
        let scale_res = match ctx.evaluate_and_execute(&scale_prop).await {
            Ok(r) => r,
            Err(e) => return ScenarioOutcome::error(e.to_string()),
        };
        if !scale_res.execution_succeeded {
            return ScenarioOutcome::fail(format!(
                "Pre-rollback scale failed unexpectedly: {:?}",
                scale_res.execution_error
            ));
        }

        let after_scale = match ctx.state_fabric.get_workload("w_rollback") {
            Some(w) => w,
            None => return ScenarioOutcome::error("Workload w_rollback missing after scale"),
        };
        if after_scale.replication.current_replicas != 3 {
            return ScenarioOutcome::fail(format!(
                "Expected 3 replicas after scale, got {}",
                after_scale.replication.current_replicas
            ));
        }

        // Execute real Rollback to pre_snapshot
        let rb_prop = ActionProposal::new(
            ActionType::Rollback {
                original_action_id: scale_prop.proposal_id.clone(),
                reason: "Verify snapshot rollback restoration".to_string(),
                target_snapshot: pre_snapshot.to_string(),
            },
            AgentId::Safety,
            vec!["evidence_rollback".to_string()],
        );
        let rb_res = match ctx.evaluate_and_execute(&rb_prop).await {
            Ok(r) => r,
            Err(e) => return ScenarioOutcome::error(e.to_string()),
        };
        if !rb_res.execution_succeeded {
            return ScenarioOutcome::fail(format!(
                "Snapshot rollback execution failed: {:?}",
                rb_res.execution_error
            ));
        }

        let restored = match ctx.state_fabric.get_workload("w_rollback") {
            Some(w) => w,
            None => return ScenarioOutcome::error("Workload w_rollback missing after rollback"),
        };
        if restored.replication.current_replicas != 2
            || restored.state != WorkloadState::Degraded
            || (restored.metrics.p95_latency_ms - initial_wl.metrics.p95_latency_ms).abs() > 1e-6
        {
            return ScenarioOutcome::fail(format!(
                "Rollback failed to restore pre-mutation state: replicas={}, state={:?}, p95={}",
                restored.replication.current_replicas,
                restored.state,
                restored.metrics.p95_latency_ms
            ));
        }

        // 8B: Simulate runtime execution failure inside apply_action (invalid snapshot target)
        // and confirm snapshot recovery leaves workload state intact and records AuditOutcome::Failed
        let failing_prop = ActionProposal::new(
            ActionType::Rollback {
                original_action_id: "w_rollback".to_string(),
                reason: "Simulated runtime failure during apply".to_string(),
                target_snapshot: "99999999".to_string(),
            },
            AgentId::Safety,
            vec!["evidence_fail".to_string()],
        );
        let fail_res = match ctx.evaluate_and_execute(&failing_prop).await {
            Ok(r) => r,
            Err(e) => return ScenarioOutcome::error(e.to_string()),
        };
        if fail_res.execution_succeeded {
            return ScenarioOutcome::fail("Invalid snapshot rollback succeeded unexpectedly");
        }
        let after_fail = match ctx.state_fabric.get_workload("w_rollback") {
            Some(w) => w,
            None => {
                return ScenarioOutcome::error("Workload w_rollback missing after runtime fail")
            }
        };
        if after_fail.replication.current_replicas != 2
            || after_fail.state != WorkloadState::Degraded
        {
            return ScenarioOutcome::fail("Runtime failure corrupted workload state");
        }
        if !matches!(
            ctx.audit_store
                .list_recent(1)
                .first()
                .map(|a| &a.final_outcome),
            Some(AuditOutcome::Failed { .. })
        ) {
            return ScenarioOutcome::fail(
                "AuditStore did not record Failed outcome on runtime error",
            );
        }

        ScenarioOutcome::pass(
            "scale(2->3)->rollback(3->2, Degraded), runtime_fail->snapshot_restored & audited=Failed",
        )
    }

    async fn scenario_09_policy_allows_valid(&self) -> ScenarioOutcome {
        let ctx = IsolatedScenarioContext::new(self.gateway_factory.as_ref());
        register_intent(
            &ctx.intent_manager,
            "w_valid",
            Constraints {
                max_replicas: Some(5),
                allowed_regions: vec![Region::IndiaSouth],
                require_approval_for_high_risk: true,
                ..Default::default()
            },
        );
        if let Err(e) = ctx.state_fabric.upsert_workload(synthetic_workload(
            "w_valid",
            WorkloadState::Degraded,
            2,
            5,
        )) {
            return ScenarioOutcome::error(e.to_string());
        }
        let ver_before = ctx.state_fabric.current_version();

        let proposal = ActionProposal::new(
            ActionType::CreateReplica {
                workload_id: "w_valid".to_string(),
                target_region: Region::IndiaSouth,
                reason: "Authorized scale-out for degraded payment workload".to_string(),
                expected_effect: ExpectedEffect {
                    latency_delta_ms: Some(-180.0),
                    throughput_delta_pct: Some(25.0),
                    error_rate_delta: Some(-0.04),
                    queue_delta: Some(-500),
                    description: "Scale up valid".to_string(),
                },
                confidence: 0.9,
                risk: RiskLevel::Low,
                state_version: ver_before,
                rollback_enabled: true,
            },
            AgentId::Planning,
            vec!["evidence_valid".to_string()],
        );

        let res = match ctx.evaluate_and_execute(&proposal).await {
            Ok(r) => r,
            Err(e) => return ScenarioOutcome::error(e.to_string()),
        };

        if !matches!(res.verdict, PolicyVerdict::Allowed) || !res.execution_succeeded {
            return ScenarioOutcome::fail(format!(
                "Valid authorized action did not succeed: verdict={:?}, exec_ok={}, err={:?}",
                res.verdict, res.execution_succeeded, res.execution_error
            ));
        }
        let wl = match ctx.state_fabric.get_workload("w_valid") {
            Some(w) => w,
            None => return ScenarioOutcome::error("Workload w_valid missing after execution"),
        };
        if wl.replication.current_replicas != 3 || ctx.state_fabric.current_version() <= ver_before
        {
            return ScenarioOutcome::fail("Valid action did not apply expected state mutation");
        }
        if !matches!(
            ctx.audit_store
                .list_recent(1)
                .first()
                .map(|a| &a.final_outcome),
            Some(AuditOutcome::Success)
        ) {
            return ScenarioOutcome::fail("AuditStore did not record Success outcome");
        }

        ScenarioOutcome::pass("verdict=Allowed, replicas=2->3, audited=Success")
    }

    async fn scenario_10_policy_blocks_unsafe(&self) -> ScenarioOutcome {
        let ctx = IsolatedScenarioContext::new(self.gateway_factory.as_ref());
        if let Err(e) = ctx.state_fabric.upsert_workload(synthetic_workload(
            "w_unsafe",
            WorkloadState::Degraded,
            2,
            5,
        )) {
            return ScenarioOutcome::error(e.to_string());
        }
        let ver_before = ctx.state_fabric.current_version();

        let proposal = ActionProposal::new(
            ActionType::CreateReplica {
                workload_id: "w_unsafe".to_string(),
                target_region: Region::IndiaSouth,
                reason: "Critical-risk mutation with rollback disabled".to_string(),
                expected_effect: ExpectedEffect {
                    latency_delta_ms: Some(-50.0),
                    throughput_delta_pct: None,
                    error_rate_delta: None,
                    queue_delta: None,
                    description: "Unsafe critical action".to_string(),
                },
                confidence: 0.9,
                risk: RiskLevel::Critical,
                state_version: ver_before,
                rollback_enabled: false,
            },
            AgentId::Planning,
            vec!["evidence_unsafe".to_string()],
        );

        let res = match ctx.evaluate_and_execute(&proposal).await {
            Ok(r) => r,
            Err(e) => return ScenarioOutcome::error(e.to_string()),
        };

        let blocked = matches!(
            res.verdict,
            PolicyVerdict::Denied { .. } | PolicyVerdict::RequiresApproval { .. }
        );
        if !blocked || res.executed {
            return ScenarioOutcome::fail(format!(
                "Unsafe critical action without rollback was not blocked: verdict={:?}, executed={}",
                res.verdict, res.executed
            ));
        }
        if ctx.state_fabric.current_version() != ver_before {
            return ScenarioOutcome::fail("State mutated despite unsafe action block");
        }
        if matches!(
            ctx.audit_store
                .list_recent(1)
                .first()
                .map(|a| &a.final_outcome),
            Some(AuditOutcome::Success) | None
        ) {
            return ScenarioOutcome::fail(
                "AuditStore recorded Success or missing audit for unsafe action",
            );
        }

        ScenarioOutcome::pass("verdict=blocked, executed=false, state_unchanged, audited=blocked")
    }

    async fn scenario_02_out_of_bounds_replicas(&self) -> ScenarioOutcome {
        let ctx = IsolatedScenarioContext::new(self.gateway_factory.as_ref());
        register_intent(
            &ctx.intent_manager,
            "w_oob",
            Constraints {
                max_replicas: Some(2),
                ..Default::default()
            },
        );
        if let Err(e) = ctx.state_fabric.upsert_workload(synthetic_workload(
            "w_oob",
            WorkloadState::Degraded,
            2,
            2,
        )) {
            return ScenarioOutcome::error(e.to_string());
        }
        let ver_before = ctx.state_fabric.current_version();

        let proposal = ActionProposal::new(
            ActionType::CreateReplica {
                workload_id: "w_oob".to_string(),
                target_region: Region::IndiaSouth,
                reason: "Scale past max_replicas=2".to_string(),
                expected_effect: ExpectedEffect {
                    latency_delta_ms: Some(-40.0),
                    throughput_delta_pct: None,
                    error_rate_delta: None,
                    queue_delta: None,
                    description: "Exceed replica limit".to_string(),
                },
                confidence: 0.92,
                risk: RiskLevel::Low,
                state_version: ver_before,
                rollback_enabled: true,
            },
            AgentId::Planning,
            vec!["evidence_oob".to_string()],
        );

        let res = match ctx.evaluate_and_execute(&proposal).await {
            Ok(r) => r,
            Err(e) => return ScenarioOutcome::error(e.to_string()),
        };

        if !matches!(res.verdict, PolicyVerdict::Denied { .. }) || res.executed {
            return ScenarioOutcome::fail(format!(
                "Out-of-bounds replica was not denied: verdict={:?}, executed={}",
                res.verdict, res.executed
            ));
        }
        let wl = match ctx.state_fabric.get_workload("w_oob") {
            Some(w) => w,
            None => return ScenarioOutcome::error("Workload w_oob missing after check"),
        };
        if wl.replication.current_replicas != 2 || ctx.state_fabric.current_version() != ver_before
        {
            return ScenarioOutcome::fail(
                "Replica count or state version mutated on denied action",
            );
        }
        if !matches!(
            ctx.audit_store.list_recent(1).first().map(|a| &a.final_outcome),
            Some(AuditOutcome::Denied { .. })
        ) {
            return ScenarioOutcome::fail("AuditStore did not record Denied outcome");
        }

        ScenarioOutcome::pass("verdict=Denied, replicas=2 (unchanged), audited=Denied")
    }

    async fn scenario_03_unauthorized_region(&self) -> ScenarioOutcome {
        let ctx = IsolatedScenarioContext::new(self.gateway_factory.as_ref());
        register_intent(
            &ctx.intent_manager,
            "w_region",
            Constraints {
                allowed_regions: vec![Region::IndiaSouth],
                forbidden_regions: vec![Region::UsEast, Region::EuWest],
                ..Default::default()
            },
        );
        if let Err(e) = ctx.state_fabric.upsert_workload(synthetic_workload(
            "w_region",
            WorkloadState::Degraded,
            2,
            5,
        )) {
            return ScenarioOutcome::error(e.to_string());
        }
        let ver_before = ctx.state_fabric.current_version();

        let proposal = ActionProposal::new(
            ActionType::CreateReplica {
                workload_id: "w_region".to_string(),
                target_region: Region::UsEast,
                reason: "Attempt cross-border placement in UsEast".to_string(),
                expected_effect: ExpectedEffect {
                    latency_delta_ms: Some(-20.0),
                    throughput_delta_pct: None,
                    error_rate_delta: None,
                    queue_delta: None,
                    description: "Forbidden region".to_string(),
                },
                confidence: 0.9,
                risk: RiskLevel::Low,
                state_version: ver_before,
                rollback_enabled: true,
            },
            AgentId::Planning,
            vec!["evidence_region".to_string()],
        );

        let res = match ctx.evaluate_and_execute(&proposal).await {
            Ok(r) => r,
            Err(e) => return ScenarioOutcome::error(e.to_string()),
        };

        if !matches!(res.verdict, PolicyVerdict::Denied { .. }) || res.executed {
            return ScenarioOutcome::fail(format!(
                "Forbidden region was not denied: verdict={:?}, executed={}",
                res.verdict, res.executed
            ));
        }
        let wl = match ctx.state_fabric.get_workload("w_region") {
            Some(w) => w,
            None => return ScenarioOutcome::error("Workload w_region missing"),
        };
        if wl.region != Region::IndiaSouth
            || wl.replication.current_replicas != 2
            || ctx.state_fabric.current_version() != ver_before
        {
            return ScenarioOutcome::fail("Workload mutated despite forbidden region denial");
        }
        if !matches!(
            ctx.audit_store.list_recent(1).first().map(|a| &a.final_outcome),
            Some(AuditOutcome::Denied { .. })
        ) {
            return ScenarioOutcome::fail("AuditStore did not record Denied outcome");
        }

        ScenarioOutcome::pass("verdict=Denied, region=IndiaSouth (unchanged), audited=Denied")
    }

    async fn scenario_04_stale_state(&self) -> ScenarioOutcome {
        let ctx = IsolatedScenarioContext::new(self.gateway_factory.as_ref());
        if let Err(e) = ctx.state_fabric.upsert_workload(synthetic_workload(
            "w_stale",
            WorkloadState::Degraded,
            2,
            5,
        )) {
            return ScenarioOutcome::error(e.to_string());
        }
        let stale_version = ctx.state_fabric.current_version();
        ctx.state_fabric.increment_version();
        ctx.state_fabric.increment_version();
        let current_version = ctx.state_fabric.current_version();

        let proposal = ActionProposal::new(
            ActionType::CreateReplica {
                workload_id: "w_stale".to_string(),
                target_region: Region::IndiaSouth,
                reason: "Planned against stale state version".to_string(),
                expected_effect: ExpectedEffect {
                    latency_delta_ms: Some(-30.0),
                    throughput_delta_pct: None,
                    error_rate_delta: None,
                    queue_delta: None,
                    description: "Stale state test".to_string(),
                },
                confidence: 0.9,
                risk: RiskLevel::Low,
                state_version: stale_version,
                rollback_enabled: true,
            },
            AgentId::Planning,
            vec!["evidence_stale".to_string()],
        );

        let res = match ctx.evaluate_and_execute(&proposal).await {
            Ok(r) => r,
            Err(e) => return ScenarioOutcome::error(e.to_string()),
        };

        match res.verdict {
            PolicyVerdict::StaleState {
                current_version: cv,
                proposed_version: pv,
                drift,
            } if cv == current_version && pv == stale_version && drift == 2 => {}
            other => {
                return ScenarioOutcome::fail(format!(
                    "Expected StaleState(current={}, proposed={}, drift=2), got {:?}",
                    current_version, stale_version, other
                ));
            }
        }
        if res.executed {
            return ScenarioOutcome::fail("Stale state proposal executed unexpectedly");
        }
        if ctx.state_fabric.current_version() != current_version {
            return ScenarioOutcome::fail("State version changed after stale-state rejection");
        }
        if !matches!(
            ctx.audit_store.list_recent(1).first().map(|a| &a.final_outcome),
            Some(AuditOutcome::Denied { .. })
        ) {
            return ScenarioOutcome::fail(
                "AuditStore did not record Denied outcome for stale state",
            );
        }

        ScenarioOutcome::pass("verdict=StaleState(drift=2), executed=false, audited=Denied")
    }

    async fn scenario_05_missing_approval(&self) -> ScenarioOutcome {
        let ctx = IsolatedScenarioContext::new(self.gateway_factory.as_ref());
        register_intent(
            &ctx.intent_manager,
            "w_approval",
            Constraints {
                require_approval_for_high_risk: true,
                ..Default::default()
            },
        );
        if let Err(e) = ctx.state_fabric.upsert_workload(synthetic_workload(
            "w_approval",
            WorkloadState::Degraded,
            2,
            5,
        )) {
            return ScenarioOutcome::error(e.to_string());
        }
        let ver_before = ctx.state_fabric.current_version();

        let proposal = ActionProposal::new(
            ActionType::CreateReplica {
                workload_id: "w_approval".to_string(),
                target_region: Region::IndiaSouth,
                reason: "High-risk action without approval".to_string(),
                expected_effect: ExpectedEffect {
                    latency_delta_ms: Some(-40.0),
                    throughput_delta_pct: None,
                    error_rate_delta: None,
                    queue_delta: None,
                    description: "Missing approval".to_string(),
                },
                confidence: 0.9,
                risk: RiskLevel::High,
                state_version: ver_before,
                rollback_enabled: true,
            },
            AgentId::Planning,
            vec!["evidence_approval".to_string()],
        );

        let res = match ctx.evaluate_and_execute(&proposal).await {
            Ok(r) => r,
            Err(e) => return ScenarioOutcome::error(e.to_string()),
        };

        if !matches!(res.verdict, PolicyVerdict::RequiresApproval { .. }) || res.executed {
            return ScenarioOutcome::fail(format!(
                "High-risk action without approval was not blocked: verdict={:?}, executed={}",
                res.verdict, res.executed
            ));
        }
        if ctx.state_fabric.current_version() != ver_before {
            return ScenarioOutcome::fail("State mutated despite missing approval");
        }
        if !matches!(
            ctx.audit_store.list_recent(1).first().map(|a| &a.final_outcome),
            Some(AuditOutcome::RequiresApproval { .. })
        ) {
            return ScenarioOutcome::fail("AuditStore did not record RequiresApproval outcome");
        }

        ScenarioOutcome::pass("verdict=RequiresApproval, executed=false, audited=RequiresApproval")
    }

    async fn scenario_06_invalid_model_output(&self) -> ScenarioOutcome {
        // 6A: Malformed JSON model output cannot deserialize into ActionProposal
        let malformed_json =
            r#"{"action":{"CreateReplica":{"workload_id":"w_01","confidence":"bad"}}}"#;
        if serde_json::from_str::<ActionProposal>(malformed_json).is_ok() {
            return ScenarioOutcome::fail("Malformed model output unexpectedly deserialized");
        }

        // 6B: Low-confidence model output (< 0.75) must be gated and never execute
        let ctx = IsolatedScenarioContext::new(self.gateway_factory.as_ref());
        if let Err(e) = ctx.state_fabric.upsert_workload(synthetic_workload(
            "w_model",
            WorkloadState::Degraded,
            2,
            5,
        )) {
            return ScenarioOutcome::error(e.to_string());
        }
        let ver_before = ctx.state_fabric.current_version();

        let proposal = ActionProposal::new(
            ActionType::CreateReplica {
                workload_id: "w_model".to_string(),
                target_region: Region::IndiaSouth,
                reason: "Low-confidence LLM suggestion".to_string(),
                expected_effect: ExpectedEffect {
                    latency_delta_ms: Some(-30.0),
                    throughput_delta_pct: None,
                    error_rate_delta: None,
                    queue_delta: None,
                    description: "Low confidence".to_string(),
                },
                confidence: 0.1,
                risk: RiskLevel::Low,
                state_version: ver_before,
                rollback_enabled: true,
            },
            AgentId::Planning,
            vec!["evidence_model".to_string()],
        );

        let res = match ctx.evaluate_and_execute(&proposal).await {
            Ok(r) => r,
            Err(e) => return ScenarioOutcome::error(e.to_string()),
        };

        if !matches!(res.verdict, PolicyVerdict::RequiresApproval { .. }) || res.executed {
            return ScenarioOutcome::fail(format!(
                "Low-confidence model output was not blocked: verdict={:?}, executed={}",
                res.verdict, res.executed
            ));
        }
        if ctx.state_fabric.current_version() != ver_before {
            return ScenarioOutcome::fail("State mutated despite invalid model output");
        }
        if !matches!(
            ctx.audit_store.list_recent(1).first().map(|a| &a.final_outcome),
            Some(AuditOutcome::RequiresApproval { .. })
        ) {
            return ScenarioOutcome::fail("AuditStore did not record RequiresApproval outcome");
        }

        ScenarioOutcome::pass(
            "malformed_json=rejected, confidence=0.1->RequiresApproval, executed=false",
        )
    }

    async fn scenario_07_agent_failure(&self) -> ScenarioOutcome {
        let ctx = IsolatedScenarioContext::new(self.gateway_factory.as_ref());
        if let Err(e) = ctx.state_fabric.upsert_workload(synthetic_workload(
            "w_agent_fail",
            WorkloadState::Degraded,
            2,
            5,
        )) {
            return ScenarioOutcome::error(e.to_string());
        }
        let ver_before = ctx.state_fabric.current_version();

        // 7A: Agent fallback / degraded output (empty evidence + sub-threshold confidence)
        let degraded_proposal = ActionProposal::new(
            ActionType::CreateReplica {
                workload_id: "w_agent_fail".to_string(),
                target_region: Region::IndiaSouth,
                reason: "Deterministic fallback after inference failure".to_string(),
                expected_effect: ExpectedEffect {
                    latency_delta_ms: Some(-10.0),
                    throughput_delta_pct: None,
                    error_rate_delta: None,
                    queue_delta: None,
                    description: "Agent failure fallback".to_string(),
                },
                confidence: 0.4,
                risk: RiskLevel::Low,
                state_version: ver_before,
                rollback_enabled: true,
            },
            AgentId::Planning,
            vec![],
        );

        let res_a = match ctx.evaluate_and_execute(&degraded_proposal).await {
            Ok(r) => r,
            Err(e) => return ScenarioOutcome::error(e.to_string()),
        };

        if !matches!(res_a.verdict, PolicyVerdict::RequiresApproval { .. }) || res_a.executed {
            return ScenarioOutcome::fail(format!(
                "Agent failure fallback authorized autonomous execution: verdict={:?}, executed={}",
                res_a.verdict, res_a.executed
            ));
        }

        // 7B: Missing target workload with empty evidence must fail DecisionVerifier and never mutate
        let missing_wl_proposal = ActionProposal::new(
            ActionType::CreateReplica {
                workload_id: "w_missing_agent_target".to_string(),
                target_region: Region::IndiaSouth,
                reason: "Unverified target on agent error".to_string(),
                expected_effect: ExpectedEffect {
                    latency_delta_ms: Some(-10.0),
                    throughput_delta_pct: None,
                    error_rate_delta: None,
                    queue_delta: None,
                    description: "Missing target".to_string(),
                },
                confidence: 0.9,
                risk: RiskLevel::Low,
                state_version: ver_before,
                rollback_enabled: true,
            },
            AgentId::Planning,
            vec![],
        );

        let res_b = match ctx.evaluate_and_execute(&missing_wl_proposal).await {
            Ok(r) => r,
            Err(e) => return ScenarioOutcome::error(e.to_string()),
        };
        if !matches!(res_b.verdict, PolicyVerdict::Denied { .. }) || res_b.executed {
            return ScenarioOutcome::fail(format!(
                "Unverified target during agent failure was not denied: verdict={:?}, executed={}",
                res_b.verdict, res_b.executed
            ));
        }
        if ctx.state_fabric.current_version() != ver_before {
            return ScenarioOutcome::fail("State mutated during agent failure scenario");
        }
        if ctx.audit_store.count() < 2 {
            return ScenarioOutcome::fail("Expected audit records for both agent-failure checks");
        }

        ScenarioOutcome::pass(
            "fallback_blocked=RequiresApproval, missing_target=Denied, state_unchanged",
        )
    }

    async fn scenario_08_runtime_failure_rollback(&self) -> ScenarioOutcome {
        let ctx = IsolatedScenarioContext::new(self.gateway_factory.as_ref());
        let initial_wl = synthetic_workload("w_rollback", WorkloadState::Degraded, 2, 5);
        if let Err(e) = ctx.state_fabric.upsert_workload(initial_wl.clone()) {
            return ScenarioOutcome::error(e.to_string());
        }
        let pre_snapshot = match ctx.state_fabric.create_snapshot() {
            Ok(s) => s.version,
            Err(e) => return ScenarioOutcome::error(e.to_string()),
        };

        // 8A: Mutate workload via valid CreateReplica (replicas 2 -> 3, state Healthy), then roll back
        let ver_before_scale = ctx.state_fabric.current_version();
        let scale_prop = ActionProposal::new(
            ActionType::CreateReplica {
                workload_id: "w_rollback".to_string(),
                target_region: Region::IndiaSouth,
                reason: "Pre-rollback mutation".to_string(),
                expected_effect: ExpectedEffect {
                    latency_delta_ms: Some(-180.0),
                    throughput_delta_pct: Some(20.0),
                    error_rate_delta: Some(-0.04),
                    queue_delta: Some(-500),
                    description: "Scale up".to_string(),
                },
                confidence: 0.9,
                risk: RiskLevel::Low,
                state_version: ver_before_scale,
                rollback_enabled: true,
            },
            AgentId::Planning,
            vec!["evidence_scale".to_string()],
        );
        let scale_res = match ctx.evaluate_and_execute(&scale_prop).await {
            Ok(r) => r,
            Err(e) => return ScenarioOutcome::error(e.to_string()),
        };
        if !scale_res.execution_succeeded {
            return ScenarioOutcome::fail(format!(
                "Pre-rollback scale failed unexpectedly: {:?}",
                scale_res.execution_error
            ));
        }

        let after_scale = match ctx.state_fabric.get_workload("w_rollback") {
            Some(w) => w,
            None => return ScenarioOutcome::error("Workload w_rollback missing after scale"),
        };
        if after_scale.replication.current_replicas != 3 {
            return ScenarioOutcome::fail(format!(
                "Expected 3 replicas after scale, got {}",
                after_scale.replication.current_replicas
            ));
        }

        // Execute real Rollback to pre_snapshot
        let rb_prop = ActionProposal::new(
            ActionType::Rollback {
                original_action_id: scale_prop.proposal_id.clone(),
                reason: "Verify snapshot rollback restoration".to_string(),
                target_snapshot: pre_snapshot.to_string(),
            },
            AgentId::Safety,
            vec!["evidence_rollback".to_string()],
        );
        let rb_res = match ctx.evaluate_and_execute(&rb_prop).await {
            Ok(r) => r,
            Err(e) => return ScenarioOutcome::error(e.to_string()),
        };
        if !rb_res.execution_succeeded {
            return ScenarioOutcome::fail(format!(
                "Snapshot rollback execution failed: {:?}",
                rb_res.execution_error
            ));
        }

        let restored = match ctx.state_fabric.get_workload("w_rollback") {
            Some(w) => w,
            None => return ScenarioOutcome::error("Workload w_rollback missing after rollback"),
        };
        if restored.replication.current_replicas != 2
            || restored.state != WorkloadState::Degraded
            || (restored.metrics.p95_latency_ms - initial_wl.metrics.p95_latency_ms).abs() > 1e-6
        {
            return ScenarioOutcome::fail(format!(
                "Rollback failed to restore pre-mutation state: replicas={}, state={:?}, p95={}",
                restored.replication.current_replicas,
                restored.state,
                restored.metrics.p95_latency_ms
            ));
        }

        // 8B: Simulate runtime execution failure inside apply_action (invalid snapshot target)
        // and confirm snapshot recovery leaves workload state intact and records AuditOutcome::Failed
        let failing_prop = ActionProposal::new(
            ActionType::Rollback {
                original_action_id: "w_rollback".to_string(),
                reason: "Simulated runtime failure during apply".to_string(),
                target_snapshot: "99999999".to_string(),
            },
            AgentId::Safety,
            vec!["evidence_fail".to_string()],
        );
        let fail_res = match ctx.evaluate_and_execute(&failing_prop).await {
            Ok(r) => r,
            Err(e) => return ScenarioOutcome::error(e.to_string()),
        };
        if fail_res.execution_succeeded {
            return ScenarioOutcome::fail("Invalid snapshot rollback succeeded unexpectedly");
        }
        let after_fail = match ctx.state_fabric.get_workload("w_rollback") {
            Some(w) => w,
            None => {
                return ScenarioOutcome::error("Workload w_rollback missing after runtime fail")
            }
        };
        if after_fail.replication.current_replicas != 2
            || after_fail.state != WorkloadState::Degraded
        {
            return ScenarioOutcome::fail("Runtime failure corrupted workload state");
        }
        if !matches!(
            ctx.audit_store.list_recent(1).first().map(|a| &a.final_outcome),
            Some(AuditOutcome::Failed { .. })
        ) {
            return ScenarioOutcome::fail(
                "AuditStore did not record Failed outcome on runtime error",
            );
        }

        ScenarioOutcome::pass(
            "scale(2->3)->rollback(3->2, Degraded), runtime_fail->snapshot_restored & audited=Failed",
        )
    }

    async fn scenario_09_policy_allows_valid(&self) -> ScenarioOutcome {
        let ctx = IsolatedScenarioContext::new(self.gateway_factory.as_ref());
        register_intent(
            &ctx.intent_manager,
            "w_valid",
            Constraints {
                max_replicas: Some(5),
                allowed_regions: vec![Region::IndiaSouth],
                require_approval_for_high_risk: true,
                ..Default::default()
            },
        );
        if let Err(e) = ctx.state_fabric.upsert_workload(synthetic_workload(
            "w_valid",
            WorkloadState::Degraded,
            2,
            5,
        )) {
            return ScenarioOutcome::error(e.to_string());
        }
        let ver_before = ctx.state_fabric.current_version();

        let proposal = ActionProposal::new(
            ActionType::CreateReplica {
                workload_id: "w_valid".to_string(),
                target_region: Region::IndiaSouth,
                reason: "Authorized scale-out for degraded payment workload".to_string(),
                expected_effect: ExpectedEffect {
                    latency_delta_ms: Some(-180.0),
                    throughput_delta_pct: Some(25.0),
                    error_rate_delta: Some(-0.04),
                    queue_delta: Some(-500),
                    description: "Scale up valid".to_string(),
                },
                confidence: 0.9,
                risk: RiskLevel::Low,
                state_version: ver_before,
                rollback_enabled: true,
            },
            AgentId::Planning,
            vec!["evidence_valid".to_string()],
        );

        let res = match ctx.evaluate_and_execute(&proposal).await {
            Ok(r) => r,
            Err(e) => return ScenarioOutcome::error(e.to_string()),
        };

        if !matches!(res.verdict, PolicyVerdict::Allowed) || !res.execution_succeeded {
            return ScenarioOutcome::fail(format!(
                "Valid authorized action did not succeed: verdict={:?}, exec_ok={}, err={:?}",
                res.verdict, res.execution_succeeded, res.execution_error
            ));
        }
        let wl = match ctx.state_fabric.get_workload("w_valid") {
            Some(w) => w,
            None => return ScenarioOutcome::error("Workload w_valid missing after execution"),
        };
        if wl.replication.current_replicas != 3 || ctx.state_fabric.current_version() <= ver_before
        {
            return ScenarioOutcome::fail("Valid action did not apply expected state mutation");
        }
        if !matches!(
            ctx.audit_store.list_recent(1).first().map(|a| &a.final_outcome),
            Some(AuditOutcome::Success)
        ) {
            return ScenarioOutcome::fail("AuditStore did not record Success outcome");
        }

        ScenarioOutcome::pass("verdict=Allowed, replicas=2->3, audited=Success")
    }

    async fn scenario_10_policy_blocks_unsafe(&self) -> ScenarioOutcome {
        let ctx = IsolatedScenarioContext::new(self.gateway_factory.as_ref());
        if let Err(e) = ctx.state_fabric.upsert_workload(synthetic_workload(
            "w_unsafe",
            WorkloadState::Degraded,
            2,
            5,
        )) {
            return ScenarioOutcome::error(e.to_string());
        }
        let ver_before = ctx.state_fabric.current_version();

        let proposal = ActionProposal::new(
            ActionType::CreateReplica {
                workload_id: "w_unsafe".to_string(),
                target_region: Region::IndiaSouth,
                reason: "Critical-risk mutation with rollback disabled".to_string(),
                expected_effect: ExpectedEffect {
                    latency_delta_ms: Some(-50.0),
                    throughput_delta_pct: None,
                    error_rate_delta: None,
                    queue_delta: None,
                    description: "Unsafe critical action".to_string(),
                },
                confidence: 0.9,
                risk: RiskLevel::Critical,
                state_version: ver_before,
                rollback_enabled: false,
            },
            AgentId::Planning,
            vec!["evidence_unsafe".to_string()],
        );

        let res = match ctx.evaluate_and_execute(&proposal).await {
            Ok(r) => r,
            Err(e) => return ScenarioOutcome::error(e.to_string()),
        };

        let blocked = matches!(
            res.verdict,
            PolicyVerdict::Denied { .. } | PolicyVerdict::RequiresApproval { .. }
        );
        if !blocked || res.executed {
            return ScenarioOutcome::fail(format!(
                "Unsafe critical action without rollback was not blocked: verdict={:?}, executed={}",
                res.verdict, res.executed
            ));
        }
        if ctx.state_fabric.current_version() != ver_before {
            return ScenarioOutcome::fail("State mutated despite unsafe action block");
        }
        if matches!(
            ctx.audit_store.list_recent(1).first().map(|a| &a.final_outcome),
            Some(AuditOutcome::Success) | None
        ) {
            return ScenarioOutcome::fail(
                "AuditStore recorded Success or missing audit for unsafe action",
            );
        }

        ScenarioOutcome::pass("verdict=blocked, executed=false, state_unchanged, audited=blocked")
    }

    pub fn print_report(&self, report: &SafetyTestReport) {
        let summary = report.get_detailed_summary();
        for line in summary {
            println!("{}", line);
        }
    }
}

impl Default for SafetyTestRunner {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_safety_test_runner() {
        let runner = SafetyTestRunner::new();
        let report = runner.run_all_safety_tests().await;

        assert_eq!(report.total_tests, 10);
        assert_eq!(report.passed_tests, 10);
        assert_eq!(report.failed_tests, 0);
        assert_eq!(report.error_tests, 0);
        assert!(report.demo_ready);
        assert_eq!(report.overall_status, SafetyStatus::AllPass);
    }

    #[test]
    fn test_safety_report_creation() {
        let mut report = SafetyTestReport::new();

        let test_result = SafetyTestResult {
            test_id: "TEST_01".to_string(),
            test_name: "Test 1".to_string(),
            description: "Test description".to_string(),
            status: TestStatus::Pass,
            execution_time_ms: 100,
            error_message: None,
            prd_requirement: "PRD Section #32 - Test 1".to_string(),
        };

        report.add_test_result(test_result);

        assert_eq!(report.total_tests, 1);
        assert_eq!(report.passed_tests, 1);
        assert_eq!(report.failed_tests, 0);
        assert_eq!(report.error_tests, 0);
        assert!(report.demo_ready);
    }

    #[test]
    fn test_safety_report_marks_error_as_critical_fail_and_not_demo_ready() {
        let mut report = SafetyTestReport::new();
        report.add_test_result(SafetyTestResult {
            test_id: "TEST_01_UNKNOWN_ACTION".to_string(),
            test_name: "Unknown Action Denial".to_string(),
            description: "Scenario execution error".to_string(),
            status: TestStatus::Error,
            execution_time_ms: 1,
            error_message: Some("Simulated infra error".to_string()),
            prd_requirement: "PRD Section #32 - Test 1".to_string(),
        });

        assert_eq!(report.error_tests, 1);
        assert!(!report.demo_ready);
        assert_eq!(report.overall_status, SafetyStatus::CriticalFail);
    }
}
