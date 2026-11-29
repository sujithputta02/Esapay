use crate::payment_context::{CanonicalPaymentState, PaymentIntelligenceContext};
use crate::privacy;
use crate::provider::{ExecutionScope, InferenceError, InferenceErrorCategory, ProviderKind};
use chrono::{DateTime, Duration, Utc};
use esa_core::payment_state::{PaymentEntity, PaymentState};
use esa_core::provider::PaymentAttemptRecord;
use esa_state::webhook_store::{RefundRecord, WebhookDeliveryAuditRecord, WebhookInboxRecord};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum MemoryType {
    Working,
    Episodic,
    Semantic,
    Procedural,
}

impl MemoryType {
    pub fn as_str(&self) -> &'static str {
        match self {
            MemoryType::Working => "working",
            MemoryType::Episodic => "episodic",
            MemoryType::Semantic => "semantic",
            MemoryType::Procedural => "procedural",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "working" => Some(MemoryType::Working),
            "episodic" => Some(MemoryType::Episodic),
            "semantic" => Some(MemoryType::Semantic),
            "procedural" => Some(MemoryType::Procedural),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MemoryScope {
    System,
    Merchant,
}

impl MemoryScope {
    pub fn as_str(&self) -> &'static str {
        match self {
            MemoryScope::System => "system",
            MemoryScope::Merchant => "merchant",
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum VerificationStatus {
    Unverified,
    Verified,
    Rejected,
}

impl VerificationStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            VerificationStatus::Unverified => "unverified",
            VerificationStatus::Verified => "verified",
            VerificationStatus::Rejected => "rejected",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "unverified" => Some(VerificationStatus::Unverified),
            "verified" => Some(VerificationStatus::Verified),
            "rejected" => Some(VerificationStatus::Rejected),
            _ => None,
        }
    }
}

/// Immutable provenance metadata attached to every promoted episodic memory.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MemoryProvenance {
    pub evaluation_id: String,
    pub resolution_id: String,
    pub merchant_id: String,
    pub payment_reference: String,
    pub provider: String,
    pub verified_at: DateTime<Utc>,
    pub verification_method: String,
    #[serde(default)]
    pub supporting_evidence_refs: Vec<String>,
    #[serde(default)]
    pub evidence_provenance: Vec<String>,
    pub promotion_decision: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryRecord {
    pub memory_id: String,
    pub memory_type: MemoryType,
    pub scope: MemoryScope,
    pub merchant_id: Option<String>,
    pub provider: Option<String>,
    pub incident_category: String,
    pub lifecycle_state: Option<CanonicalPaymentState>,
    pub title: String,
    pub summary: String,
    pub resolution: Option<String>,
    pub source_refs: Vec<String>,
    pub verification_status: VerificationStatus,
    pub version: u32,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub expires_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provenance: Option<MemoryProvenance>,
}

impl MemoryRecord {
    /// Enforces memory safety & scope invariants before persistence:
    /// - Scrubs secrets/PANs/CVVs/tokens/PII and strips `<think>` blocks.
    /// - `System` (`Semantic`/`Procedural`) memory CANNOT carry a `merchant_id`.
    /// - `Merchant` (`Episodic`) memory MUST carry a valid non-empty `merchant_id`.
    /// - `Episodic` memory MUST be `VerificationStatus::Verified` to enter persistent episodic store.
    pub fn sanitize_and_validate(mut self) -> Result<Self, InferenceError> {
        self.title = privacy::truncate_utf8(
            &privacy::redact_sensitive_text(&privacy::strip_chain_of_thought(&self.title)).redacted,
            160,
        );
        self.summary = privacy::truncate_utf8(
            &privacy::redact_sensitive_text(&privacy::strip_chain_of_thought(&self.summary))
                .redacted,
            1024,
        );
        self.resolution = self.resolution.map(|r| {
            privacy::truncate_utf8(
                &privacy::redact_sensitive_text(&privacy::strip_chain_of_thought(&r)).redacted,
                512,
            )
        });
        self.source_refs = self
            .source_refs
            .into_iter()
            .map(|s| {
                privacy::truncate_utf8(&privacy::redact_sensitive_text(s.trim()).redacted, 128)
            })
            .filter(|s| !s.is_empty())
            .take(16)
            .collect();

        if self.title.trim().is_empty() || self.summary.trim().is_empty() {
            return Err(InferenceError::new(
                InferenceErrorCategory::InvalidResponse,
                "Memory title and summary cannot be empty",
            ));
        }

        match self.scope {
            MemoryScope::System => {
                if self.merchant_id.is_some() {
                    return Err(InferenceError::new(
                        InferenceErrorCategory::InvalidScope,
                        "System memory cannot contain a merchant_id",
                    ));
                }
                if self.memory_type == MemoryType::Episodic {
                    return Err(InferenceError::new(
                        InferenceErrorCategory::InvalidScope,
                        "Episodic merchant incidents must be Merchant-scoped, not System-scoped",
                    ));
                }
            }
            MemoryScope::Merchant => {
                let raw_mid = self.merchant_id.as_deref().unwrap_or("");
                let scope_check = ExecutionScope::MerchantScoped {
                    merchant_id: raw_mid.to_string(),
                };
                let clean_mid = scope_check.normalized_merchant_id()?.unwrap().to_string();
                self.merchant_id = Some(clean_mid.clone());

                if matches!(
                    self.memory_type,
                    MemoryType::Semantic | MemoryType::Procedural
                ) {
                    return Err(InferenceError::new(
                        InferenceErrorCategory::InvalidScope,
                        "Semantic and Procedural knowledge must be System-scoped",
                    ));
                }
                if self.memory_type == MemoryType::Episodic
                    && self.verification_status != VerificationStatus::Verified
                {
                    return Err(InferenceError::new(
                        InferenceErrorCategory::InvalidResponse,
                        "Unverified diagnoses cannot be persisted into verified episodic memory",
                    ));
                }
                if let Some(ref prov) = self.provenance {
                    if prov.merchant_id != clean_mid {
                        return Err(InferenceError::new(
                            InferenceErrorCategory::InvalidScope,
                            "Memory provenance merchant_id does not match record merchant_id",
                        ));
                    }
                }
            }
        }

        Ok(self)
    }

    pub fn is_expired(&self, now: DateTime<Utc>) -> bool {
        self.expires_at.is_some_and(|exp| exp <= now)
    }
}

#[derive(Debug, Clone)]
pub struct MemoryQuery {
    pub scope: ExecutionScope,
    pub memory_types: Vec<MemoryType>,
    pub provider: Option<String>,
    pub incident_category: Option<String>,
    pub lifecycle_state: Option<CanonicalPaymentState>,
    pub since: Option<DateTime<Utc>>,
    pub limit: usize,
}

impl MemoryQuery {
    pub fn for_context(ctx: &PaymentIntelligenceContext, limit: usize) -> Self {
        Self {
            scope: ctx.scope.clone(),
            memory_types: vec![
                MemoryType::Episodic,
                MemoryType::Semantic,
                MemoryType::Procedural,
            ],
            provider: Some(ctx.identity.provider.clone()),
            incident_category: None,
            lifecycle_state: Some(ctx.authoritative_state),
            since: Some(Utc::now() - Duration::days(90)),
            limit: limit.clamp(1, 20),
        }
    }
}

/// Request-scoped, merchant-isolated working memory cleared after an investigation finishes.
#[derive(Debug, Clone)]
pub struct WorkingMemory {
    pub investigation_id: String,
    pub scope: ExecutionScope,
    pub payment_reference: String,
    pub observed_evidence: Vec<String>,
    pub step_notes: BTreeMap<String, String>,
    pub active: bool,
}

impl WorkingMemory {
    pub fn new(ctx: &PaymentIntelligenceContext) -> Result<Self, InferenceError> {
        let _ = ctx.scope.normalized_merchant_id()?;
        Ok(Self {
            investigation_id: ctx.investigation_id.clone(),
            scope: ctx.scope.clone(),
            payment_reference: ctx
                .identity
                .payment_reference
                .clone()
                .unwrap_or_else(|| ctx.identity.transaction_id.clone()),
            observed_evidence: ctx.allowed_evidence_refs.clone(),
            step_notes: BTreeMap::new(),
            active: true,
        })
    }

    pub fn record_step(&mut self, step: &str, note: &str) {
        if self.active {
            let clean = privacy::truncate_utf8(
                &privacy::redact_sensitive_text(&privacy::strip_chain_of_thought(note)).redacted,
                256,
            );
            self.step_notes.insert(step.to_string(), clean);
        }
    }

    pub fn clear(&mut self) {
        self.observed_evidence.clear();
        self.step_notes.clear();
        self.active = false;
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum OutcomeAccuracy {
    Pending,
    Correct,
    PartiallyCorrect,
    Incorrect,
}

impl OutcomeAccuracy {
    pub fn as_str(&self) -> &'static str {
        match self {
            OutcomeAccuracy::Pending => "pending",
            OutcomeAccuracy::Correct => "correct",
            OutcomeAccuracy::PartiallyCorrect => "partially_correct",
            OutcomeAccuracy::Incorrect => "incorrect",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "pending" => Some(OutcomeAccuracy::Pending),
            "correct" => Some(OutcomeAccuracy::Correct),
            "partially_correct" => Some(OutcomeAccuracy::PartiallyCorrect),
            "incorrect" => Some(OutcomeAccuracy::Incorrect),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutcomeEvaluationRecord {
    pub evaluation_id: String,
    pub investigation_id: String,
    pub merchant_id: String,
    pub payment_reference: String,
    pub provider: String,
    pub recommended_root_cause: String,
    #[serde(default)]
    pub supporting_evidence_refs: Vec<String>,
    pub inference_provider: ProviderKind,
    pub model_id: String,
    pub deterministic_fallback_used: bool,
    pub observed_authoritative_state: CanonicalPaymentState,
    pub verified_outcome_state: Option<CanonicalPaymentState>,
    pub accuracy: OutcomeAccuracy,
    pub promoted_memory_id: Option<String>,
    pub created_at: DateTime<Utc>,
    pub verified_at: Option<DateTime<Utc>>,
    pub expires_at: Option<DateTime<Utc>>,
}

impl OutcomeEvaluationRecord {
    #[allow(clippy::too_many_arguments)]
    pub fn new_pending(
        investigation_id: String,
        merchant_id: String,
        payment_reference: String,
        provider: String,
        recommended_root_cause: String,
        inference_provider: ProviderKind,
        model_id: String,
        deterministic_fallback_used: bool,
        observed_authoritative_state: CanonicalPaymentState,
    ) -> Self {
        let now = Utc::now();
        Self {
            evaluation_id: format!("eval_{}", Uuid::new_v4().simple()),
            investigation_id,
            merchant_id,
            payment_reference,
            provider,
            recommended_root_cause,
            supporting_evidence_refs: Vec::new(),
            inference_provider,
            model_id,
            deterministic_fallback_used,
            observed_authoritative_state,
            verified_outcome_state: None,
            accuracy: OutcomeAccuracy::Pending,
            promoted_memory_id: None,
            created_at: now,
            verified_at: None,
            expires_at: Some(now + Duration::days(90)),
        }
    }

    pub fn with_evidence_refs(mut self, refs: Vec<String>) -> Self {
        self.supporting_evidence_refs = refs;
        self
    }

    pub fn is_expired(&self, now: DateTime<Utc>) -> bool {
        self.expires_at.is_some_and(|exp| exp <= now)
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ResolutionStatus {
    Pending,
    UnderReview,
    Verified,
    Rejected,
    Expired,
}

impl ResolutionStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            ResolutionStatus::Pending => "pending",
            ResolutionStatus::UnderReview => "under_review",
            ResolutionStatus::Verified => "verified",
            ResolutionStatus::Rejected => "rejected",
            ResolutionStatus::Expired => "expired",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "pending" => Some(ResolutionStatus::Pending),
            "under_review" => Some(ResolutionStatus::UnderReview),
            "verified" => Some(ResolutionStatus::Verified),
            "rejected" => Some(ResolutionStatus::Rejected),
            "expired" => Some(ResolutionStatus::Expired),
            _ => None,
        }
    }

    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            ResolutionStatus::Verified | ResolutionStatus::Rejected | ResolutionStatus::Expired
        )
    }

    pub fn can_transition_to(&self, next: ResolutionStatus) -> bool {
        matches!(
            (*self, next),
            (ResolutionStatus::Pending, ResolutionStatus::UnderReview)
                | (ResolutionStatus::Pending, ResolutionStatus::Verified)
                | (ResolutionStatus::Pending, ResolutionStatus::Rejected)
                | (ResolutionStatus::Pending, ResolutionStatus::Expired)
                | (ResolutionStatus::UnderReview, ResolutionStatus::Pending)
                | (ResolutionStatus::UnderReview, ResolutionStatus::Verified)
                | (ResolutionStatus::UnderReview, ResolutionStatus::Rejected)
                | (ResolutionStatus::UnderReview, ResolutionStatus::Expired)
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrustedResolutionRecord {
    pub resolution_id: String,
    pub investigation_id: String,
    pub evaluation_id: String,
    pub merchant_id: String,
    pub payment_reference: String,
    pub provider: String,
    pub proposed_root_cause: String,
    pub status: ResolutionStatus,
    pub accuracy: OutcomeAccuracy,
    pub authoritative_state: Option<CanonicalPaymentState>,
    pub verification_method: Option<String>,
    #[serde(default)]
    pub evidence_refs: Vec<String>,
    #[serde(default)]
    pub evidence_provenance: Vec<String>,
    #[serde(default)]
    pub missing_evidence: Vec<String>,
    pub verification_summary: Option<String>,
    pub rejection_reason: Option<String>,
    pub promoted_memory_id: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub verified_at: Option<DateTime<Utc>>,
    pub expires_at: Option<DateTime<Utc>>,
}

impl TrustedResolutionRecord {
    pub fn from_evaluation(eval: &OutcomeEvaluationRecord) -> Self {
        Self {
            resolution_id: format!("res_{}", Uuid::new_v4().simple()),
            investigation_id: eval.investigation_id.clone(),
            evaluation_id: eval.evaluation_id.clone(),
            merchant_id: eval.merchant_id.clone(),
            payment_reference: eval.payment_reference.clone(),
            provider: eval.provider.clone(),
            proposed_root_cause: eval.recommended_root_cause.clone(),
            status: ResolutionStatus::Pending,
            accuracy: eval.accuracy,
            authoritative_state: Some(eval.observed_authoritative_state),
            verification_method: None,
            evidence_refs: eval.supporting_evidence_refs.clone(),
            evidence_provenance: Vec::new(),
            missing_evidence: Vec::new(),
            verification_summary: None,
            rejection_reason: None,
            promoted_memory_id: eval.promoted_memory_id.clone(),
            created_at: eval.created_at,
            updated_at: eval.created_at,
            verified_at: eval.verified_at,
            expires_at: eval.expires_at,
        }
    }

    pub fn is_expired(&self, now: DateTime<Utc>) -> bool {
        self.expires_at.is_some_and(|exp| exp <= now)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResolutionAuditEvent {
    pub audit_id: String,
    pub resolution_id: String,
    pub evaluation_id: String,
    pub merchant_id: String,
    pub from_status: Option<ResolutionStatus>,
    pub to_status: ResolutionStatus,
    pub actor: String,
    pub verification_method: String,
    pub reason: String,
    #[serde(default)]
    pub evidence_refs: Vec<String>,
    #[serde(default)]
    pub evidence_provenance: Vec<String>,
    pub promoted_memory_id: Option<String>,
    pub created_at: DateTime<Utc>,
}

/// Determines strictly whether an authoritative webhook inbox record represents a genuine
/// provider-originated timeout or upstream gateway degradation.
/// Substring matching, free-text descriptions, and `/error/reason` are strictly rejected.
pub fn is_strict_provider_timeout_event(
    ev: &WebhookInboxRecord,
    provider: &str,
    is_refund_event: bool,
    parsed_event: Option<&esa_core::events::PaymentEventType>,
) -> bool {
    if ev.status != esa_state::WebhookStatus::Processed || is_refund_event {
        return false;
    }

    // Must be recognized PaymentFailed event type or explicit provider timeout event type
    let et = ev.event_type.to_ascii_lowercase();
    let is_timeout_event_type = matches!(
        et.as_str(),
        "payment.failed"
            | "payment.timeout"
            | "gateway_error"
            | "provider_timeout"
            | "payment_failed"
    ) || parsed_event
        == Some(&esa_core::events::PaymentEventType::PaymentFailed);

    if !is_timeout_event_type {
        return false;
    }

    let p = provider.trim().to_ascii_lowercase();
    match p.as_str() {
        "razorpay" => {
            let code = ev
                .payload
                .pointer("/error/code")
                .or_else(|| ev.payload.pointer("/payload/payment/entity/error_code"))
                .and_then(|v| v.as_str())
                .map(|s| s.trim());
            matches!(
                code,
                Some("BAD_GATEWAY" | "GATEWAY_ERROR" | "GATEWAY_TIMEOUT" | "SERVER_ERROR")
            )
        }
        "cashfree" => {
            let code = ev
                .payload
                .pointer("/data/payment/error_code")
                .or_else(|| ev.payload.pointer("/error_code"))
                .and_then(|v| v.as_str())
                .map(|s| s.trim());
            matches!(
                code,
                Some(
                    "GATEWAY_ERROR"
                        | "GATEWAY_TIMEOUT"
                        | "BANK_COMMUNICATION_ERROR"
                        | "SYSTEM_ERROR"
                )
            )
        }
        "payu" => {
            let code = ev
                .payload
                .pointer("/error_code")
                .and_then(|v| v.as_str())
                .map(|s| s.trim());
            matches!(
                code,
                Some("E1601" | "E1602" | "E205" | "GATEWAY_TIMEOUT" | "BANK_TIMEOUT")
            )
        }
        _ => false,
    }
}

/// Deterministic snapshot item for authoritative payment records.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PaymentEntitySnapshotItem {
    pub payment_id: String,
    pub state: String,
    pub amount_minor: u64,
    pub currency: String,
    pub refunded_amount_minor: u64,
    pub updated_at_timestamp: i64,
}

/// Deterministic snapshot item for authoritative payment attempts.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AttemptSnapshotItem {
    pub transaction_id: String,
    pub merchant_id: String,
    pub provider: String,
    pub provider_order_id: Option<String>,
    pub payment_reference: Option<String>,
    pub state: String,
    pub amount_minor: u64,
    pub currency: String,
    pub updated_at_timestamp: i64,
}

/// Deterministic snapshot item for authoritative webhook inbox records.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct InboxEventSnapshotItem {
    pub provider: String,
    pub provider_event_id: String,
    pub event_type: String,
    pub payment_id: Option<String>,
    pub refund_id: Option<String>,
    pub status: String,
    pub error_code: Option<String>,
    pub occurred_at_timestamp: Option<i64>,
    pub received_at_timestamp: i64,
}

/// Deterministic snapshot item for authoritative webhook delivery audits.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DeliveryAuditSnapshotItem {
    pub delivery_id: String,
    pub merchant_id: Option<String>,
    pub provider: String,
    pub provider_event_id: String,
    pub payment_id: Option<String>,
    pub original_delivery_id: Option<String>,
    pub attempt_number: u32,
    pub signature_verified: bool,
    pub processing_result: String,
    pub deduplication_result: String,
    pub is_duplicate: bool,
    pub final_disposition: String,
}

/// Deterministic snapshot item for authoritative payment refunds.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RefundSnapshotItem {
    pub provider: String,
    pub refund_id: String,
    pub payment_id: String,
    pub amount_minor: u64,
    pub currency: String,
    pub status: String,
    pub applied_to_balance: bool,
}

/// Complete, deterministic snapshot of all authoritative payment evidence.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AuthoritativeEvidenceSnapshot {
    pub payment_reference: String,
    pub merchant_id: String,
    pub provider: String,
    pub payment_entity: Option<PaymentEntitySnapshotItem>,
    pub attempts: Vec<AttemptSnapshotItem>,
    pub inbox_events: Vec<InboxEventSnapshotItem>,
    pub delivery_audits: Vec<DeliveryAuditSnapshotItem>,
    pub refunds: Vec<RefundSnapshotItem>,
}

impl AuthoritativeEvidenceSnapshot {
    #[allow(clippy::too_many_arguments)]
    pub fn from_records(
        payment_reference: &str,
        merchant_id: &str,
        provider: &str,
        attempts: &[PaymentAttemptRecord],
        payment_entity: Option<&PaymentEntity>,
        inbox_events: &[WebhookInboxRecord],
        delivery_audits: &[WebhookDeliveryAuditRecord],
        refunds: &[RefundRecord],
    ) -> Self {
        let payment_entity = payment_entity.map(|pe| PaymentEntitySnapshotItem {
            payment_id: pe.payment_id.clone(),
            state: CanonicalPaymentState::from_payment_state(pe.state)
                .as_str()
                .to_string(),
            amount_minor: pe.amount_minor,
            currency: pe.currency.clone(),
            refunded_amount_minor: pe.refunded_amount_minor,
            updated_at_timestamp: pe.updated_at.timestamp(),
        });

        let mut attempts: Vec<_> = attempts
            .iter()
            .map(|a| AttemptSnapshotItem {
                transaction_id: a.transaction_id.clone(),
                merchant_id: a.merchant_id.clone(),
                provider: a.provider.clone(),
                provider_order_id: a.provider_order_id.clone(),
                payment_reference: a.payment_reference.clone(),
                state: a.state.trim().to_lowercase(),
                amount_minor: a.amount_minor,
                currency: a.currency.clone(),
                updated_at_timestamp: a.updated_at.timestamp(),
            })
            .collect();
        attempts.sort_by(|a, b| a.transaction_id.cmp(&b.transaction_id));

        let mut inbox_events: Vec<_> = inbox_events
            .iter()
            .map(|ev| InboxEventSnapshotItem {
                provider: ev.provider.clone(),
                provider_event_id: ev.provider_event_id.clone(),
                event_type: ev.event_type.clone(),
                payment_id: ev.payment_id.clone(),
                refund_id: ev.refund_id.clone(),
                status: ev.status.as_str().to_lowercase(),
                error_code: extract_inbox_error_code(&ev.payload),
                occurred_at_timestamp: extract_provider_event_occurred_at(&ev.payload)
                    .map(|dt| dt.timestamp()),
                received_at_timestamp: ev.received_at.timestamp(),
            })
            .collect();
        inbox_events.sort_by(|a, b| {
            a.provider
                .cmp(&b.provider)
                .then_with(|| a.provider_event_id.cmp(&b.provider_event_id))
        });

        let mut delivery_audits: Vec<_> = delivery_audits
            .iter()
            .map(|dlv| DeliveryAuditSnapshotItem {
                delivery_id: dlv.delivery_id.clone(),
                merchant_id: dlv.merchant_id.clone(),
                provider: dlv.provider.clone(),
                provider_event_id: dlv.provider_event_id.clone(),
                payment_id: dlv.payment_id.clone(),
                original_delivery_id: dlv.original_delivery_id.clone(),
                attempt_number: dlv.attempt_number,
                signature_verified: dlv.signature_verified,
                processing_result: dlv.processing_result.clone(),
                deduplication_result: dlv.deduplication_result.clone(),
                is_duplicate: dlv.is_duplicate,
                final_disposition: dlv.final_disposition.clone(),
            })
            .collect();
        delivery_audits.sort_by(|a, b| a.delivery_id.cmp(&b.delivery_id));

        let mut refunds: Vec<_> = refunds
            .iter()
            .map(|r| RefundSnapshotItem {
                provider: r.provider.clone(),
                refund_id: r.refund_id.clone(),
                payment_id: r.payment_id.clone(),
                amount_minor: r.amount_minor,
                currency: r.currency.clone(),
                status: r.status.clone(),
                applied_to_balance: r.applied_to_balance,
            })
            .collect();
        refunds.sort_by(|a, b| {
            a.provider
                .cmp(&b.provider)
                .then_with(|| a.refund_id.cmp(&b.refund_id))
        });

        Self {
            payment_reference: payment_reference.to_string(),
            merchant_id: merchant_id.to_string(),
            provider: provider.to_string(),
            payment_entity,
            attempts,
            inbox_events,
            delivery_audits,
            refunds,
        }
    }

    /// Computes a deterministic SHA-256 cryptographic fingerprint of the authoritative evidence snapshot.
    pub fn compute_sha256(&self) -> String {
        use sha2::{Digest, Sha256};

        fn hash_str(h: &mut Sha256, s: &str) {
            h.update((s.len() as u64).to_le_bytes());
            h.update(s.as_bytes());
        }
        fn hash_opt_str(h: &mut Sha256, s: &Option<String>) {
            match s {
                Some(v) => {
                    h.update([1u8]);
                    hash_str(h, v);
                }
                None => h.update([0u8]),
            }
        }
        fn hash_opt_i64(h: &mut Sha256, v: Option<i64>) {
            match v {
                Some(n) => {
                    h.update([1u8]);
                    h.update(n.to_le_bytes());
                }
                None => h.update([0u8]),
            }
        }

        let mut hasher = Sha256::new();
        hash_str(&mut hasher, &self.payment_reference);
        hash_str(&mut hasher, &self.merchant_id);
        hash_str(&mut hasher, &self.provider);

        if let Some(ref pe) = self.payment_entity {
            hasher.update([1u8]);
            hash_str(&mut hasher, &pe.payment_id);
            hash_str(&mut hasher, &pe.state);
            hasher.update(pe.amount_minor.to_le_bytes());
            hash_str(&mut hasher, &pe.currency);
            hasher.update(pe.refunded_amount_minor.to_le_bytes());
            hasher.update(pe.updated_at_timestamp.to_le_bytes());
        } else {
            hasher.update([0u8]);
        }

        hasher.update((self.attempts.len() as u64).to_le_bytes());
        for att in &self.attempts {
            hash_str(&mut hasher, &att.transaction_id);
            hash_str(&mut hasher, &att.merchant_id);
            hash_str(&mut hasher, &att.provider);
            hash_opt_str(&mut hasher, &att.provider_order_id);
            hash_opt_str(&mut hasher, &att.payment_reference);
            hash_str(&mut hasher, &att.state);
            hasher.update(att.amount_minor.to_le_bytes());
            hash_str(&mut hasher, &att.currency);
            hasher.update(att.updated_at_timestamp.to_le_bytes());
        }

        hasher.update((self.inbox_events.len() as u64).to_le_bytes());
        for ev in &self.inbox_events {
            hash_str(&mut hasher, &ev.provider);
            hash_str(&mut hasher, &ev.provider_event_id);
            hash_str(&mut hasher, &ev.event_type);
            hash_opt_str(&mut hasher, &ev.payment_id);
            hash_opt_str(&mut hasher, &ev.refund_id);
            hash_str(&mut hasher, &ev.status);
            hash_opt_str(&mut hasher, &ev.error_code);
            hash_opt_i64(&mut hasher, ev.occurred_at_timestamp);
            hasher.update(ev.received_at_timestamp.to_le_bytes());
        }

        hasher.update((self.delivery_audits.len() as u64).to_le_bytes());
        for dlv in &self.delivery_audits {
            hash_str(&mut hasher, &dlv.delivery_id);
            hash_opt_str(&mut hasher, &dlv.merchant_id);
            hash_str(&mut hasher, &dlv.provider);
            hash_str(&mut hasher, &dlv.provider_event_id);
            hash_opt_str(&mut hasher, &dlv.payment_id);
            hash_opt_str(&mut hasher, &dlv.original_delivery_id);
            hasher.update(dlv.attempt_number.to_le_bytes());
            hasher.update([u8::from(dlv.signature_verified)]);
            hash_str(&mut hasher, &dlv.processing_result);
            hash_str(&mut hasher, &dlv.deduplication_result);
            hasher.update([u8::from(dlv.is_duplicate)]);
            hash_str(&mut hasher, &dlv.final_disposition);
        }

        hasher.update((self.refunds.len() as u64).to_le_bytes());
        for refn in &self.refunds {
            hash_str(&mut hasher, &refn.provider);
            hash_str(&mut hasher, &refn.refund_id);
            hash_str(&mut hasher, &refn.payment_id);
            hasher.update(refn.amount_minor.to_le_bytes());
            hash_str(&mut hasher, &refn.currency);
            hash_str(&mut hasher, &refn.status);
            hasher.update([u8::from(refn.applied_to_balance)]);
        }

        format!("{:x}", hasher.finalize())
    }
}

pub fn extract_inbox_error_code(payload: &serde_json::Value) -> Option<String> {
    payload
        .pointer("/error/code")
        .or_else(|| payload.pointer("/payload/payment/entity/error_code"))
        .or_else(|| payload.pointer("/data/payment/error_code"))
        .or_else(|| payload.pointer("/error_code"))
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
}

/// Sealed authoritative outcome proof derived strictly inside `memory` from ESAPay's
/// durable `WebhookStore` payment, webhook, and refund records.
/// External callers cannot construct this proof using arbitrary payment records.
#[derive(Debug, Clone)]
pub struct AuthoritativeOutcomeProof {
    evaluation_id: String,
    merchant_id: String,
    payment_reference: String,
    authoritative_state: CanonicalPaymentState,
    accuracy: OutcomeAccuracy,
    verified_resolution: String,
    evidence_refs: Vec<String>,
    evidence_provenance: Vec<String>,
    verification_method: String,
    evidence_fingerprint: String,
    evidence_snapshot: AuthoritativeEvidenceSnapshot,
}

impl AuthoritativeOutcomeProof {
    #[allow(dead_code)]
    pub(super) fn from_authoritative_records(
        scope: &ExecutionScope,
        eval: &OutcomeEvaluationRecord,
        attempt: &PaymentAttemptRecord,
        payment_entity: Option<&PaymentEntity>,
        inbox_events: &[WebhookInboxRecord],
        refunds: &[RefundRecord],
    ) -> Result<Self, InferenceError> {
        Self::from_authoritative_records_with_deliveries(
            scope,
            eval,
            attempt,
            payment_entity,
            inbox_events,
            &[],
            refunds,
        )
    }

    #[allow(dead_code)]
    pub(super) fn from_authoritative_records_with_deliveries(
        scope: &ExecutionScope,
        eval: &OutcomeEvaluationRecord,
        attempt: &PaymentAttemptRecord,
        payment_entity: Option<&PaymentEntity>,
        inbox_events: &[WebhookInboxRecord],
        delivery_audits: &[WebhookDeliveryAuditRecord],
        refunds: &[RefundRecord],
    ) -> Result<Self, InferenceError> {
        Self::from_authoritative_records_with_attempts_and_deliveries(
            scope,
            eval,
            std::slice::from_ref(attempt),
            payment_entity,
            inbox_events,
            delivery_audits,
            refunds,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn from_authoritative_records_with_attempts_and_deliveries(
        scope: &ExecutionScope,
        eval: &OutcomeEvaluationRecord,
        attempts: &[PaymentAttemptRecord],
        payment_entity: Option<&PaymentEntity>,
        inbox_events: &[WebhookInboxRecord],
        delivery_audits: &[WebhookDeliveryAuditRecord],
        refunds: &[RefundRecord],
    ) -> Result<Self, InferenceError> {
        let attempt = attempts.first().ok_or_else(|| {
            InferenceError::new(
                InferenceErrorCategory::NotFound,
                "No authoritative payment attempt provided for evaluation",
            )
        })?;
        let caller_mid = scope.normalized_merchant_id()?.ok_or_else(|| {
            InferenceError::new(
                InferenceErrorCategory::Forbidden,
                "System scope cannot verify merchant-scoped evaluations",
            )
        })?;
        if eval.merchant_id != caller_mid || attempt.merchant_id != caller_mid {
            return Err(InferenceError::new(
                InferenceErrorCategory::Forbidden,
                "Authoritative payment record or evaluation does not belong to authenticated merchant",
            ));
        }
        if eval.is_expired(Utc::now()) {
            return Err(InferenceError::new(
                InferenceErrorCategory::InvalidResponse,
                "Cannot verify expired evaluation record",
            ));
        }
        let matches_ref = attempt.payment_reference.as_deref()
            == Some(eval.payment_reference.as_str())
            || attempt.transaction_id == eval.payment_reference;
        if !matches_ref {
            return Err(InferenceError::new(
                InferenceErrorCategory::InvalidResponse,
                "Authoritative payment attempt does not match evaluation payment_reference",
            ));
        }
        if !eval
            .provider
            .trim()
            .eq_ignore_ascii_case(attempt.provider.trim())
        {
            return Err(InferenceError::new(
                InferenceErrorCategory::InvalidResponse,
                "Authoritative payment attempt provider does not match evaluation provider",
            ));
        }

        let authoritative_state = match payment_entity {
            Some(pe) => {
                if pe.payment_id != eval.payment_reference {
                    return Err(InferenceError::new(
                        InferenceErrorCategory::InvalidResponse,
                        "Authoritative payment entity does not match evaluation payment_reference",
                    ));
                }
                CanonicalPaymentState::from_payment_state(pe.state)
            }
            None => CanonicalPaymentState::from_attempt_state(&attempt.state),
        };

        // Non-terminal outcomes cannot be promoted; keep the evaluation pending
        if !matches!(
            authoritative_state,
            CanonicalPaymentState::Captured
                | CanonicalPaymentState::PartiallyRefunded
                | CanonicalPaymentState::Refunded
                | CanonicalPaymentState::Failed
        ) {
            return Err(InferenceError::new(
                InferenceErrorCategory::InvalidResponse,
                format!(
                    "Authoritative payment state '{}' is non-terminal; keeping evaluation pending",
                    authoritative_state.as_str()
                ),
            ));
        }

        // Compute deterministic evidence facts from authoritative records
        let mut delayed_event_ids = HashSet::new();
        let mut provider_timeout_event_ids = HashSet::new();
        let mut provider_failed_event_ids = HashSet::new();

        for ev in inbox_events {
            // Require exact payment & provider ownership and Processed status
            let belongs_to_payment = ev.provider.eq_ignore_ascii_case(&attempt.provider)
                && ev.payment_id.as_deref() == Some(eval.payment_reference.as_str());
            if !belongs_to_payment {
                continue;
            }

            let parsed_event = esa_state::parse_event_type(&ev.event_type);
            let is_refund_event = matches!(
                parsed_event,
                Some(
                    esa_core::events::PaymentEventType::RefundCreated
                        | esa_core::events::PaymentEventType::RefundProcessed
                        | esa_core::events::PaymentEventType::RefundFailed
                        | esa_core::events::PaymentEventType::RefundSpeedChanged
                )
            );

            // Delayed-webhook verification: require trustworthy provider event occurrence timestamp in payload
            // and exclude refund lifecycle events. Fail closed if no trustworthy occurred_at timestamp exists.
            if ev.status == esa_state::WebhookStatus::Processed && !is_refund_event {
                if let Some(occurred_at) = extract_provider_event_occurred_at(&ev.payload) {
                    if ev
                        .received_at
                        .signed_duration_since(occurred_at)
                        .num_seconds()
                        > 300
                    {
                        delayed_event_ids.insert(ev.provider_event_id.clone());
                    }
                }
            }

            // Authoritative provider timeout/outage evidence: must be a processed non-refund event
            // with machine-readable allow-listed provider error code. Substring matching,
            // `/error/reason`, and free text are strictly rejected.
            let is_provider_timeout_or_outage = is_strict_provider_timeout_event(
                ev,
                &attempt.provider,
                is_refund_event,
                parsed_event.as_ref(),
            );
            if is_provider_timeout_or_outage {
                provider_timeout_event_ids.insert(ev.provider_event_id.clone());
            }

            // Exact recognized payment-failure event type + Processed status (never RefundFailed or local Failed)
            if ev.status == esa_state::WebhookStatus::Processed
                && parsed_event == Some(esa_core::events::PaymentEventType::PaymentFailed)
            {
                provider_failed_event_ids.insert(ev.provider_event_id.clone());
            }
        }

        let captured_amount_minor = match payment_entity {
            Some(pe)
                if matches!(
                    pe.state,
                    PaymentState::Captured
                        | PaymentState::PartiallyRefunded
                        | PaymentState::Refunded
                ) =>
            {
                pe.amount_minor
            }
            _ => 0,
        };
        let processed_refunds_minor = payment_entity
            .map(|pe| pe.refunded_amount_minor)
            .unwrap_or(0);
        let pending_reservations_minor: u64 = refunds
            .iter()
            .filter(|r| !r.applied_to_balance && r.status.eq_ignore_ascii_case("pending"))
            .map(|r| r.amount_minor)
            .fold(0u64, |acc, x| acc.saturating_add(x));
        let remaining_refundable_minor = captured_amount_minor
            .saturating_sub(processed_refunds_minor)
            .saturating_sub(pending_reservations_minor);

        let has_overage_refund = captured_amount_minor > 0
            && refunds
                .iter()
                .any(|r| !r.applied_to_balance && r.amount_minor > remaining_refundable_minor);

        let cited = &eval.supporting_evidence_refs;
        let has_cited_match = |prefix: &str, valid_ids: &HashSet<String>| {
            !cited.is_empty()
                && cited.iter().any(|r| {
                    r.strip_prefix(prefix)
                        .is_some_and(|id| valid_ids.contains(id))
                })
        };

        // Collect verified duplicate delivery IDs & event IDs from durable webhook_delivery_audit
        let mut duplicate_delivery_ids = HashSet::new();
        let mut duplicate_event_ids = HashSet::new();
        for dlv in delivery_audits {
            // Unverified delivery records cannot be used as trusted evidence
            if !dlv.signature_verified {
                continue;
            }
            let belongs_to_payment = dlv.provider.eq_ignore_ascii_case(&attempt.provider)
                && dlv.payment_id.as_deref() == Some(eval.payment_reference.as_str())
                && dlv
                    .merchant_id
                    .as_deref()
                    .is_none_or(|mid| mid == caller_mid);
            if !belongs_to_payment {
                continue;
            }
            if dlv.is_duplicate
                && dlv.attempt_number > 1
                && dlv.original_delivery_id.is_some()
                && dlv.deduplication_result == "duplicate_suppressed"
            {
                duplicate_delivery_ids.insert(dlv.delivery_id.clone());
                duplicate_event_ids.insert(dlv.provider_event_id.clone());
            }
        }

        // Diagnosis-level verification against specific authoritative evidence (never terminal state alone)
        let rc = eval.recommended_root_cause.as_str();
        let accuracy = match rc {
            "DUPLICATE_WEBHOOK_SUPPRESSED" => {
                let dup_ok = has_cited_match("delivery:", &duplicate_delivery_ids)
                    || has_cited_match("webhook:", &duplicate_event_ids);
                if !dup_ok || duplicate_delivery_ids.is_empty() {
                    return Err(InferenceError::new(
                        InferenceErrorCategory::InvalidResponse,
                        "DUPLICATE_WEBHOOK_SUPPRESSED requires durable webhook_delivery_audit duplicate-suppression evidence; keeping evaluation pending",
                    ));
                }
                OutcomeAccuracy::Correct
            }
            "WEBHOOK_DELAYED_OR_MISSING" => {
                let delayed_ok = has_cited_match("webhook:", &delayed_event_ids);
                if !delayed_ok {
                    return Err(InferenceError::new(
                        InferenceErrorCategory::InvalidResponse,
                        "WEBHOOK_DELAYED_OR_MISSING requires independently verified delayed-event evidence; empty webhook_inbox alone is insufficient, keeping evaluation pending",
                    ));
                }
                OutcomeAccuracy::Correct
            }
            "REFUND_RESERVATION_PENDING" => {
                if pending_reservations_minor == 0 {
                    return Err(InferenceError::new(
                        InferenceErrorCategory::InvalidResponse,
                        "REFUND_RESERVATION_PENDING has no pending reservation in authoritative refund records; keeping evaluation pending",
                    ));
                }
                OutcomeAccuracy::Correct
            }
            "REFUND_EXCEEDS_REMAINING_BALANCE" => {
                if !has_overage_refund {
                    return Err(InferenceError::new(
                        InferenceErrorCategory::InvalidResponse,
                        "REFUND_EXCEEDS_REMAINING_BALANCE has no over-balance refund in authoritative records; keeping evaluation pending",
                    ));
                }
                OutcomeAccuracy::Correct
            }
            "PROVIDER_DEGRADED_OR_TIMEOUT" => {
                // Authoritative provider timeout requires processed, cited provider-originated evidence.
                // An internal gateway/transport timeout (attempt.state == "timeout") or generic failed attempt
                // cannot independently prove provider-side failure.
                let has_provider_timeout = has_cited_match("webhook:", &provider_timeout_event_ids);
                if !has_provider_timeout {
                    return Err(InferenceError::new(
                        InferenceErrorCategory::InvalidResponse,
                        "PROVIDER_DEGRADED_OR_TIMEOUT lacks processed, cited authoritative provider timeout/degradation evidence; keeping evaluation pending",
                    ));
                }
                OutcomeAccuracy::Correct
            }
            "PROVIDER_STATE_DISCREPANCY" => {
                let attempt_canon = CanonicalPaymentState::from_attempt_state(&attempt.state);
                let Some(pe) = payment_entity else {
                    return Err(InferenceError::new(
                        InferenceErrorCategory::InvalidResponse,
                        "PROVIDER_STATE_DISCREPANCY requires durable PaymentEntity; keeping evaluation pending",
                    ));
                };
                if attempt_canon == CanonicalPaymentState::Unknown
                    || attempt_canon == authoritative_state
                {
                    return Err(InferenceError::new(
                        InferenceErrorCategory::InvalidResponse,
                        "PROVIDER_STATE_DISCREPANCY has no conflicting authoritative vs attempt state; keeping evaluation pending",
                    ));
                }
                let expected_state_ref = format!("state:{}", authoritative_state.as_str());
                let expected_payment_ref = format!("payment:{}", pe.payment_id);
                let expected_attempt_ref = format!("attempt_state:{}", attempt.state.trim());
                let expected_attempt_canon_ref =
                    format!("attempt_state:{}", attempt_canon.as_str());

                // Reject arbitrary provider_observed:<state> unless independently persisted;
                // require exact match to actual PaymentEntity state and persisted PaymentAttemptRecord state.
                let cites_auth_state = cited.iter().any(|r| r == &expected_state_ref);
                let cites_wrong_payment = cited
                    .iter()
                    .any(|r| r.starts_with("payment:") && r != &expected_payment_ref);
                let cites_actual_attempt_conflict = cited
                    .iter()
                    .any(|r| r == &expected_attempt_ref || r == &expected_attempt_canon_ref);
                let cites_unverified_observed =
                    cited.iter().any(|r| r.starts_with("provider_observed:"));

                if !cites_auth_state
                    || cites_wrong_payment
                    || !cites_actual_attempt_conflict
                    || cites_unverified_observed
                {
                    return Err(InferenceError::new(
                        InferenceErrorCategory::InvalidResponse,
                        "PROVIDER_STATE_DISCREPANCY evidence refs must match the actual persisted PaymentEntity state and conflicting PaymentAttemptRecord state; keeping evaluation pending",
                    ));
                }
                OutcomeAccuracy::Correct
            }
            "HEALTHY_COMPLETED" => match authoritative_state {
                CanonicalPaymentState::Captured
                | CanonicalPaymentState::PartiallyRefunded
                | CanonicalPaymentState::Refunded
                    if pending_reservations_minor == 0 =>
                {
                    OutcomeAccuracy::Correct
                }
                CanonicalPaymentState::Failed => OutcomeAccuracy::Incorrect,
                _ => {
                    return Err(InferenceError::new(
                        InferenceErrorCategory::InvalidResponse,
                        "HEALTHY_COMPLETED cannot be verified while reservations or non-terminal states remain; keeping evaluation pending",
                    ));
                }
            },
            "PAYMENT_FAILED_AT_PROVIDER" => match authoritative_state {
                CanonicalPaymentState::Failed => {
                    if !has_cited_match("webhook:", &provider_failed_event_ids) {
                        return Err(InferenceError::new(
                            InferenceErrorCategory::InvalidResponse,
                            "PAYMENT_FAILED_AT_PROVIDER lacks matching durable provider-originated failure event evidence; keeping evaluation pending",
                        ));
                    }
                    OutcomeAccuracy::Correct
                }
                CanonicalPaymentState::Captured
                | CanonicalPaymentState::PartiallyRefunded
                | CanonicalPaymentState::Refunded => OutcomeAccuracy::Incorrect,
                _ => {
                    return Err(InferenceError::new(
                        InferenceErrorCategory::InvalidResponse,
                        "PAYMENT_FAILED_AT_PROVIDER is not supported by authoritative state; keeping evaluation pending",
                    ));
                }
            },
            "AUTHORIZATION_NOT_CAPTURED"
            | "PROVIDER_CAPTURE_PENDING"
            | "RECONCILIATION_REQUIRED" => match authoritative_state {
                CanonicalPaymentState::Captured
                | CanonicalPaymentState::PartiallyRefunded
                | CanonicalPaymentState::Refunded
                | CanonicalPaymentState::Failed => OutcomeAccuracy::PartiallyCorrect,
                _ => {
                    return Err(InferenceError::new(
                        InferenceErrorCategory::InvalidResponse,
                        "Evaluation remains pending until authoritative payment resolves",
                    ));
                }
            },
            _ => {
                return Err(InferenceError::new(
                    InferenceErrorCategory::InvalidResponse,
                    format!(
                        "Diagnosis '{}' cannot be independently verified from authoritative records; keeping evaluation pending",
                        rc
                    ),
                ));
            }
        };

        let mut provenance_sources = vec!["payment_attempts".to_string()];
        if payment_entity.is_some() {
            provenance_sources.push("payment_records".to_string());
        }
        if !inbox_events.is_empty() {
            provenance_sources.push("webhook_inbox".to_string());
        }
        if !delivery_audits.is_empty() {
            provenance_sources.push("webhook_delivery_audit".to_string());
        }
        if !refunds.is_empty() {
            provenance_sources.push("payment_refunds".to_string());
        }

        let verified_resolution = format!(
            "Authoritative {} payment {} verified '{}' for diagnosis '{}' (source: {})",
            attempt.provider,
            eval.payment_reference,
            authoritative_state.as_str(),
            rc,
            provenance_sources.join("+")
        );

        let snapshot = AuthoritativeEvidenceSnapshot::from_records(
            &eval.payment_reference,
            caller_mid,
            &attempt.provider,
            attempts,
            payment_entity,
            inbox_events,
            delivery_audits,
            refunds,
        );
        let evidence_fingerprint = snapshot.compute_sha256();
        provenance_sources.push(format!("evidence_snapshot:{}", evidence_fingerprint));

        Ok(Self {
            evaluation_id: eval.evaluation_id.clone(),
            merchant_id: caller_mid.to_string(),
            payment_reference: eval.payment_reference.clone(),
            authoritative_state,
            accuracy,
            verified_resolution,
            evidence_refs: eval.supporting_evidence_refs.clone(),
            evidence_provenance: provenance_sources,
            verification_method: "deterministic_webhook_store_v1".to_string(),
            evidence_fingerprint,
            evidence_snapshot: snapshot,
        })
    }

    pub fn evaluation_id(&self) -> &str {
        &self.evaluation_id
    }

    pub fn merchant_id(&self) -> &str {
        &self.merchant_id
    }

    pub fn payment_reference(&self) -> &str {
        &self.payment_reference
    }

    pub fn provider(&self) -> &str {
        &self.evidence_snapshot.provider
    }

    pub fn authoritative_state(&self) -> CanonicalPaymentState {
        self.authoritative_state
    }

    pub fn accuracy(&self) -> OutcomeAccuracy {
        self.accuracy
    }

    pub fn verified_resolution(&self) -> &str {
        &self.verified_resolution
    }

    pub fn evidence_refs(&self) -> &[String] {
        &self.evidence_refs
    }

    pub fn evidence_provenance(&self) -> &[String] {
        &self.evidence_provenance
    }

    pub fn verification_method(&self) -> &str {
        &self.verification_method
    }

    pub fn evidence_fingerprint(&self) -> &str {
        &self.evidence_fingerprint
    }

    pub fn evidence_snapshot(&self) -> &AuthoritativeEvidenceSnapshot {
        &self.evidence_snapshot
    }
}

/// Extracts a trustworthy provider event occurrence timestamp from a stored webhook payload.
/// Returns `None` if no valid occurrence timestamp is present (fail-closed).
pub fn extract_provider_event_occurred_at(payload: &serde_json::Value) -> Option<DateTime<Utc>> {
    let parse_ts = |val: &serde_json::Value| -> Option<DateTime<Utc>> {
        if let Some(secs) = val.as_i64() {
            return DateTime::from_timestamp(secs, 0);
        }
        if let Some(s) = val.as_str() {
            if let Ok(dt) = DateTime::parse_from_rfc3339(s.trim()) {
                return Some(dt.with_timezone(&Utc));
            }
        }
        None
    };

    payload
        .get("occurred_at")
        .and_then(parse_ts)
        .or_else(|| payload.get("event_time").and_then(parse_ts))
        .or_else(|| payload.get("created_at").and_then(parse_ts))
}
