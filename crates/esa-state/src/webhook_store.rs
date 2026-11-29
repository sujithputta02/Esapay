use async_trait::async_trait;
use chrono::{DateTime, Utc};
use esa_core::payment_state::{PaymentEntity, PaymentError, PaymentState, TransitionOutcome};
use esa_core::provider::{PaymentAttemptRecord, RefundReservationOutcome};
use esa_core::PaymentEventType;
use serde::{Deserialize, Serialize};
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WebhookStatus {
    Pending,
    Processed,
    Failed,
    Unapplied,
}

impl WebhookStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Processed => "processed",
            Self::Failed => "failed",
            Self::Unapplied => "unapplied",
        }
    }
}

impl std::str::FromStr for WebhookStatus {
    type Err = std::convert::Infallible;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(match s.to_lowercase().as_str() {
            "processed" => Self::Processed,
            "failed" => Self::Failed,
            "unapplied" => Self::Unapplied,
            _ => Self::Pending,
        })
    }
}

fn parse_payment_state(s: &str) -> Result<PaymentState, WebhookStoreError> {
    serde_json::from_str(&format!("\"{}\"", s))
        .or_else(|_| serde_json::from_str(&format!("\"{}\"", s.to_uppercase())))
        .map_err(|e| WebhookStoreError::Serialization(e.to_string()))
}

/// Parameters for processing an incoming provider webhook event
#[derive(Debug, Clone)]
pub struct WebhookEventParams<'a> {
    pub provider: &'a str,
    pub provider_event_id: &'a str,
    pub event_type: PaymentEventType,
    pub payment_id: &'a str,
    pub amount_minor: u64,
    pub currency: &'a str,
    pub refund_id: Option<&'a str>,
    pub refund_amount_minor: Option<u64>,
    pub refund_status: Option<&'a str>,
    pub payload: &'a serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebhookInboxRecord {
    pub id: i64,
    pub provider: String,
    pub provider_event_id: String,
    pub event_type: String,
    pub payment_id: Option<String>,
    pub refund_id: Option<String>,
    pub payload: serde_json::Value,
    pub status: WebhookStatus,
    pub error_message: Option<String>,
    pub received_at: DateTime<Utc>,
    pub processed_at: Option<DateTime<Utc>>,
}

/// Helper to parse payment event type from string (supporting Debug format and JSON event names)
pub fn parse_event_type(s: &str) -> Option<PaymentEventType> {
    match s.trim() {
        "RefundProcessed" | "refund.processed" => Some(PaymentEventType::RefundProcessed),
        "RefundCreated" | "refund.created" => Some(PaymentEventType::RefundCreated),
        "RefundFailed" | "refund.failed" => Some(PaymentEventType::RefundFailed),
        "RefundSpeedChanged" | "refund.speed_changed" => Some(PaymentEventType::RefundSpeedChanged),
        "PaymentCaptured" | "payment.captured" => Some(PaymentEventType::PaymentCaptured),
        "PaymentAuthorized" | "payment.authorized" => Some(PaymentEventType::PaymentAuthorized),
        "PaymentFailed" | "payment.failed" => Some(PaymentEventType::PaymentFailed),
        "OrderPaid" | "order.paid" => Some(PaymentEventType::OrderPaid),
        _ => None,
    }
}

/// Resolves refund status precedence to preserve the invariant that stale pending/failed events
/// cannot downgrade a successfully processed refund, matching the core state machine rules.
pub fn resolve_refund_status_precedence(current: &str, incoming: &str) -> &'static str {
    match (
        current.trim().to_lowercase().as_str(),
        incoming.trim().to_lowercase().as_str(),
    ) {
        ("processed", _) => "processed", // Cannot be downgraded once processed
        ("failed", "processed") => "processed", // Can recover to processed
        ("failed", _) => "failed",       // Cannot downgrade to pending
        ("pending", "processed") => "processed",
        ("pending", "failed") => "failed",
        ("pending", "pending") => "pending",
        (_, "processed") => "processed",
        (_, "failed") => "failed",
        _ => "pending",
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum WebhookProcessingResult {
    /// Newly applied payment transition committed to durable storage
    Applied {
        inbox_id: i64,
        provider: String,
        provider_event_id: String,
        payment_id: String,
        transition: TransitionOutcome,
        payment: PaymentEntity,
    },
    /// Event already processed in a previous delivery (idempotent no-op)
    AlreadyProcessed {
        inbox_id: i64,
        provider: String,
        provider_event_id: String,
        payment_id: String,
        processed_at: Option<DateTime<Utc>>,
    },
    /// Event currently in-flight by a concurrent delivery worker
    InFlight {
        inbox_id: i64,
        provider: String,
        provider_event_id: String,
    },
    /// Metadata-only event safely recorded and deduplicated without modifying or creating payment state
    MetadataRecorded {
        inbox_id: i64,
        provider: String,
        provider_event_id: String,
        payment_id: String,
        reason: String,
    },
    /// Financial refund event safely recorded without authoritative payment record; pending reconciliation
    Unapplied {
        inbox_id: i64,
        provider: String,
        provider_event_id: String,
        payment_id: String,
        reason: String,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum WebhookStoreError {
    #[error("Database error: {0}")]
    Database(String),
    #[error("Payment state error: {0}")]
    PaymentState(#[from] PaymentError),
    #[error("Serialization error: {0}")]
    Serialization(String),
    #[error("Entity mismatch: {0}")]
    Mismatch(String),
    #[error("Conflict: {0}")]
    Conflict(String),
    #[error("Payment not found: {0}")]
    PaymentNotFound(String),
    #[error("Invalid payment state for operation: {0}")]
    InvalidState(String),
    #[error("Refund amount {requested} exceeds available refundable balance {available} for payment '{payment_id}'")]
    RefundExceedsBalance {
        payment_id: String,
        requested: u64,
        available: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefundRecord {
    pub provider: String,
    pub refund_id: String,
    pub payment_id: String,
    pub amount_minor: u64,
    pub currency: String,
    pub status: String,
    pub applied_to_balance: bool,
}

/// Durable audit record for every webhook delivery attempt (including duplicates, in-flight,
/// signature failures, and processing errors). Never stores raw payloads or payment credentials.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WebhookDeliveryAuditRecord {
    pub delivery_id: String,
    pub merchant_id: Option<String>,
    pub provider: String,
    pub provider_event_id: String,
    pub payment_id: Option<String>,
    pub inbox_id: Option<i64>,
    pub original_delivery_id: Option<String>,
    pub attempt_number: u32,
    pub first_received_at: DateTime<Utc>,
    pub received_at: DateTime<Utc>,
    pub signature_verified: bool,
    pub processing_result: String,
    pub deduplication_result: String,
    pub is_duplicate: bool,
    pub final_disposition: String,
    pub error_message: Option<String>,
}

#[async_trait]
pub trait WebhookStore: Send + Sync {
    /// Return reference to underlying PostgreSQL connection pool if backed by Postgres
    fn pg_pool(&self) -> Option<&PgPool> {
        None
    }

    /// Process an incoming webhook event transactionally.
    /// Guarantees:
    /// - Atomically claims or records the webhook event in `webhook_inbox`
    /// - Deduplicates via UNIQUE(provider, provider_event_id)
    /// - Safely coordinates concurrent deliveries (returning InFlight if pending)
    /// - Transitions payment entity via PaymentStateMachine with row-level locks
    /// - Updates payment_records and marks webhook_inbox as processed
    /// - Rolls back transaction on database or state machine errors
    async fn process_webhook_event(
        &self,
        params: &WebhookEventParams<'_>,
    ) -> Result<WebhookProcessingResult, WebhookStoreError>;

    /// Retrieve an inbox record by provider and event ID
    async fn get_inbox_record(
        &self,
        provider: &str,
        provider_event_id: &str,
    ) -> Result<Option<WebhookInboxRecord>, WebhookStoreError>;

    /// Retrieve a payment record by payment ID
    async fn get_payment_record(
        &self,
        payment_id: &str,
    ) -> Result<Option<PaymentEntity>, WebhookStoreError>;

    /// Retrieve a refund record by provider and refund ID
    async fn get_refund_record(
        &self,
        _provider: &str,
        _refund_id: &str,
    ) -> Result<Option<RefundRecord>, WebhookStoreError> {
        Ok(None)
    }

    /// Check health/reachability of the underlying data store
    async fn health_check(&self) -> Result<(), WebhookStoreError> {
        Ok(())
    }

    /// Record an initiated payment attempt for durable merchant ownership and audit tracking
    async fn record_payment_attempt(
        &self,
        _attempt: &PaymentAttemptRecord,
    ) -> Result<(), WebhookStoreError> {
        Ok(())
    }

    /// Retrieve an existing payment attempt by internal transaction ID or provider order ID
    async fn get_payment_attempt(
        &self,
        _id_or_order_id: &str,
    ) -> Result<Option<PaymentAttemptRecord>, WebhookStoreError> {
        Ok(None)
    }

    /// Retrieve an existing payment attempt scoped to a specific provider
    async fn get_payment_attempt_for_provider(
        &self,
        _provider: &str,
        id_or_order_id: &str,
    ) -> Result<Option<PaymentAttemptRecord>, WebhookStoreError> {
        self.get_payment_attempt(id_or_order_id).await
    }

    /// Update payment attempt state (e.g. captured, failed, refunded) and optional provider payment reference
    async fn update_payment_attempt_state(
        &self,
        _transaction_id: &str,
        _state: &str,
        _payment_reference: Option<&str>,
    ) -> Result<(), WebhookStoreError> {
        Ok(())
    }

    /// Atomically reserve refund balance for a payment attempt / payment record.
    /// Ensures serialized, non-over-refunding balance checks and idempotent duplicate handling.
    async fn reserve_refund(
        &self,
        _provider: &str,
        _payment_id: &str,
        _refund_id: &str,
        _amount_minor: u64,
        _currency: &str,
    ) -> Result<RefundReservationOutcome, WebhookStoreError> {
        Ok(RefundReservationOutcome::Reserved {
            remaining_balance: 0,
        })
    }

    /// Read-only listing of recent payment attempts, strictly scoped to `merchant_id` when `Some`.
    async fn list_payment_attempts_for_merchant(
        &self,
        _merchant_id: Option<&str>,
        _limit: usize,
    ) -> Result<Vec<PaymentAttemptRecord>, WebhookStoreError> {
        Ok(Vec::new())
    }

    /// Read-only chronological listing of webhook inbox events for a payment ID.
    async fn list_inbox_events_for_payment(
        &self,
        _payment_id: &str,
        _limit: usize,
    ) -> Result<Vec<WebhookInboxRecord>, WebhookStoreError> {
        Ok(Vec::new())
    }

    /// Read-only listing of refund records/reservations for a payment.
    async fn list_refunds_for_payment(
        &self,
        _provider: &str,
        _payment_id: &str,
    ) -> Result<Vec<RefundRecord>, WebhookStoreError> {
        Ok(Vec::new())
    }

    /// Record a webhook delivery attempt durably (independent of event processing success).
    async fn record_webhook_delivery_attempt(
        &self,
        _record: &WebhookDeliveryAuditRecord,
    ) -> Result<(), WebhookStoreError> {
        Ok(())
    }

    /// Merchant-isolated listing of webhook delivery audit records for a specific payment reference.
    async fn list_webhook_delivery_audits_for_payment(
        &self,
        _merchant_id: &str,
        _payment_id: &str,
        _limit: usize,
    ) -> Result<Vec<WebhookDeliveryAuditRecord>, WebhookStoreError> {
        Ok(Vec::new())
    }

    /// Merchant-isolated listing of webhook delivery audit records (optionally filtered by provider_event_id).
    async fn list_webhook_delivery_audits_for_merchant(
        &self,
        _merchant_id: &str,
        _provider_event_id: Option<&str>,
        _limit: usize,
    ) -> Result<Vec<WebhookDeliveryAuditRecord>, WebhookStoreError> {
        Ok(Vec::new())
    }
}

/// Canonical PostgreSQL transaction-scoped advisory lock key for a payment evidence boundary.
/// Shared by all writers (`payment_records`, `payment_attempts`, `webhook_inbox`,
/// `webhook_delivery_audit`, `payment_refunds`) and by Phase 4 verification/promotion.
pub fn payment_evidence_lock_key(payment_id: &str) -> String {
    format!("esa_pay_evidence:{}", payment_id.trim())
}

/// Acquires the canonical payment-scoped PostgreSQL advisory transaction lock inside `tx`.
pub async fn acquire_payment_evidence_lock(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    payment_id: &str,
) -> Result<(), WebhookStoreError> {
    let clean = payment_id.trim();
    if clean.is_empty() {
        return Ok(());
    }
    let key = payment_evidence_lock_key(clean);
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1));")
        .bind(&key)
        .execute(&mut **tx)
        .await
        .map_err(|e| WebhookStoreError::Database(e.to_string()))?;
    Ok(())
}

/// Durable PostgreSQL-backed implementation of WebhookStore
pub struct PostgresWebhookStore {
    pool: PgPool,
}

impl PostgresWebhookStore {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    pub async fn init_schema(pool: &PgPool) -> Result<(), WebhookStoreError> {
        let mut tx = pool
            .begin()
            .await
            .map_err(|e| WebhookStoreError::Database(e.to_string()))?;
        sqlx::query("SELECT pg_advisory_xact_lock(987654321);")
            .execute(&mut *tx)
            .await
            .map_err(|e| WebhookStoreError::Database(e.to_string()))?;

        // Fast-path: verify all required tables, migrated columns, constraints (including
        // composite PK on payment_refunds), and indexes in current_schema() before skipping DDL.
        let already_initialized: bool = sqlx::query_scalar(
            r#"
            SELECT
                to_regclass(current_schema() || '.webhook_inbox') IS NOT NULL
                AND to_regclass(current_schema() || '.payment_records') IS NOT NULL
                AND to_regclass(current_schema() || '.payment_refunds') IS NOT NULL
                AND to_regclass(current_schema() || '.payment_attempts') IS NOT NULL
                AND to_regclass(current_schema() || '.webhook_delivery_audit') IS NOT NULL
                AND EXISTS (
                    SELECT 1 FROM information_schema.columns
                    WHERE table_schema = current_schema() AND table_name = 'payment_refunds' AND column_name = 'applied_to_balance'
                )
                AND EXISTS (
                    SELECT 1 FROM information_schema.columns
                    WHERE table_schema = current_schema() AND table_name = 'webhook_inbox' AND column_name = 'refund_id'
                )
                AND EXISTS (
                    SELECT 1 FROM information_schema.columns
                    WHERE table_schema = current_schema() AND table_name = 'payment_records' AND column_name = 'refunds'
                )
                AND EXISTS (
                    SELECT 1
                    FROM information_schema.table_constraints tc
                    JOIN information_schema.key_column_usage kcu
                      ON tc.constraint_name = kcu.constraint_name
                     AND tc.table_schema = kcu.table_schema
                     AND tc.table_name = kcu.table_name
                    WHERE tc.table_schema = current_schema()
                      AND tc.table_name = 'payment_refunds'
                      AND tc.constraint_type = 'PRIMARY KEY'
                    GROUP BY tc.constraint_name
                    HAVING COUNT(*) = 2
                       AND MIN(CASE WHEN kcu.ordinal_position = 1 THEN kcu.column_name END) = 'provider'
                       AND MIN(CASE WHEN kcu.ordinal_position = 2 THEN kcu.column_name END) = 'refund_id'
                )
                AND EXISTS (
                    SELECT 1
                    FROM information_schema.table_constraints tc
                    JOIN information_schema.key_column_usage kcu
                      ON tc.constraint_name = kcu.constraint_name
                     AND tc.table_schema = kcu.table_schema
                     AND tc.table_name = kcu.table_name
                    WHERE tc.table_schema = current_schema()
                      AND tc.table_name = 'webhook_inbox'
                      AND tc.constraint_type = 'UNIQUE'
                    GROUP BY tc.constraint_name
                    HAVING COUNT(*) = 2
                       AND BOOL_AND(kcu.column_name IN ('provider', 'provider_event_id'))
                )
                AND (
                    SELECT COUNT(DISTINCT indexname)
                    FROM pg_indexes
                    WHERE schemaname = current_schema()
                      AND indexname IN (
                          'idx_webhook_inbox_provider_event',
                          'idx_webhook_inbox_payment_id',
                          'idx_webhook_inbox_unapplied',
                          'idx_payment_records_provider',
                          'idx_payment_refunds_payment_id',
                          'idx_payment_refunds_provider_payment',
                          'idx_payment_attempts_provider_order',
                          'idx_payment_attempts_merchant',
                          'idx_payment_attempts_reference',
                          'idx_webhook_delivery_audit_provider_event',
                          'idx_webhook_delivery_audit_merchant',
                          'idx_webhook_delivery_audit_payment',
                          'idx_webhook_delivery_audit_original'
                      )
                ) = 13;
            "#,
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| WebhookStoreError::Database(e.to_string()))?;

        if already_initialized {
            tx.commit()
                .await
                .map_err(|e| WebhookStoreError::Database(e.to_string()))?;
            return Ok(());
        }

        let statements = [
            r#"
            CREATE TABLE IF NOT EXISTS webhook_inbox (
                id BIGSERIAL PRIMARY KEY,
                provider VARCHAR(64) NOT NULL,
                provider_event_id VARCHAR(255) NOT NULL,
                event_type VARCHAR(100) NOT NULL,
                payment_id VARCHAR(255),
                refund_id VARCHAR(255),
                payload JSONB NOT NULL,
                status VARCHAR(50) NOT NULL,
                error_message TEXT,
                received_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
                processed_at TIMESTAMPTZ,
                CONSTRAINT uq_webhook_inbox_provider_event UNIQUE (provider, provider_event_id)
            );
            "#,
            r#"
            CREATE TABLE IF NOT EXISTS payment_records (
                payment_id VARCHAR(255) PRIMARY KEY,
                provider VARCHAR(64) NOT NULL,
                state VARCHAR(50) NOT NULL,
                amount_minor BIGINT NOT NULL,
                currency VARCHAR(10) NOT NULL,
                refunded_amount_minor BIGINT NOT NULL DEFAULT 0,
                events_seen JSONB NOT NULL DEFAULT '[]'::jsonb,
                refunds JSONB NOT NULL DEFAULT '[]'::jsonb,
                created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
                updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
            );
            "#,
            r#"
            CREATE TABLE IF NOT EXISTS payment_refunds (
                provider VARCHAR(64) NOT NULL,
                refund_id VARCHAR(255) NOT NULL,
                payment_id VARCHAR(255) NOT NULL,
                amount_minor BIGINT NOT NULL,
                currency VARCHAR(10) NOT NULL,
                status VARCHAR(50) NOT NULL,
                applied_to_balance BOOLEAN NOT NULL DEFAULT FALSE,
                created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
                updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
                PRIMARY KEY (provider, refund_id)
            );
            "#,
            r#"
            DO $$
            DECLARE
                v_pk_name TEXT;
            BEGIN
                SELECT tc.constraint_name INTO v_pk_name
                FROM information_schema.table_constraints tc
                JOIN information_schema.key_column_usage kcu 
                  ON tc.constraint_name = kcu.constraint_name AND tc.table_schema = kcu.table_schema AND tc.table_name = kcu.table_name
                WHERE tc.table_schema = current_schema()
                  AND tc.table_name = 'payment_refunds' 
                  AND tc.constraint_type = 'PRIMARY KEY'
                GROUP BY tc.constraint_name
                HAVING COUNT(*) = 1 AND MAX(kcu.column_name) = 'refund_id';

                IF v_pk_name IS NOT NULL THEN
                    EXECUTE 'ALTER TABLE payment_refunds DROP CONSTRAINT ' || quote_ident(v_pk_name);
                    ALTER TABLE payment_refunds ADD PRIMARY KEY (provider, refund_id);
                END IF;

                IF NOT EXISTS (
                    SELECT 1 FROM information_schema.columns 
                    WHERE table_schema = current_schema() AND table_name = 'payment_refunds' AND column_name = 'applied_to_balance'
                ) THEN
                    ALTER TABLE payment_refunds ADD COLUMN applied_to_balance BOOLEAN NOT NULL DEFAULT FALSE;
                END IF;
            END $$;
            "#,
            "ALTER TABLE webhook_inbox ADD COLUMN IF NOT EXISTS refund_id VARCHAR(255);",
            "ALTER TABLE payment_records ADD COLUMN IF NOT EXISTS refunds JSONB NOT NULL DEFAULT '[]'::jsonb;",
            "CREATE INDEX IF NOT EXISTS idx_webhook_inbox_provider_event ON webhook_inbox(provider, provider_event_id);",
            "CREATE INDEX IF NOT EXISTS idx_webhook_inbox_payment_id ON webhook_inbox(payment_id);",
            "CREATE INDEX IF NOT EXISTS idx_webhook_inbox_unapplied ON webhook_inbox(provider, payment_id) WHERE status = 'unapplied';",
            "CREATE INDEX IF NOT EXISTS idx_payment_records_provider ON payment_records(provider);",
            "CREATE INDEX IF NOT EXISTS idx_payment_refunds_payment_id ON payment_refunds(payment_id);",
            "CREATE INDEX IF NOT EXISTS idx_payment_refunds_provider_payment ON payment_refunds(provider, payment_id);",
            r#"
            CREATE TABLE IF NOT EXISTS payment_attempts (
                transaction_id VARCHAR(255) PRIMARY KEY,
                merchant_id VARCHAR(255) NOT NULL,
                provider VARCHAR(64) NOT NULL,
                provider_order_id VARCHAR(255),
                payment_reference VARCHAR(255),
                amount_minor BIGINT NOT NULL,
                currency VARCHAR(10) NOT NULL,
                state VARCHAR(50) NOT NULL,
                created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
                updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
            );
            "#,
            "CREATE INDEX IF NOT EXISTS idx_payment_attempts_provider_order ON payment_attempts(provider, provider_order_id);",
            "CREATE INDEX IF NOT EXISTS idx_payment_attempts_merchant ON payment_attempts(merchant_id);",
            "CREATE INDEX IF NOT EXISTS idx_payment_attempts_reference ON payment_attempts(payment_reference);",
            r#"
            CREATE TABLE IF NOT EXISTS webhook_delivery_audit (
                delivery_id VARCHAR(128) PRIMARY KEY,
                merchant_id VARCHAR(255),
                provider VARCHAR(64) NOT NULL,
                provider_event_id VARCHAR(255) NOT NULL,
                payment_id VARCHAR(255),
                inbox_id BIGINT,
                original_delivery_id VARCHAR(128),
                attempt_number INTEGER NOT NULL DEFAULT 1,
                first_received_at TIMESTAMPTZ NOT NULL,
                received_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
                signature_verified BOOLEAN NOT NULL DEFAULT TRUE,
                processing_result VARCHAR(64) NOT NULL,
                deduplication_result VARCHAR(64) NOT NULL,
                is_duplicate BOOLEAN NOT NULL DEFAULT FALSE,
                final_disposition VARCHAR(64) NOT NULL,
                error_message TEXT
            );
            "#,
            "CREATE INDEX IF NOT EXISTS idx_webhook_delivery_audit_provider_event ON webhook_delivery_audit(provider, provider_event_id, received_at ASC);",
            "CREATE INDEX IF NOT EXISTS idx_webhook_delivery_audit_merchant ON webhook_delivery_audit(merchant_id, received_at DESC);",
            "CREATE INDEX IF NOT EXISTS idx_webhook_delivery_audit_payment ON webhook_delivery_audit(payment_id, received_at DESC);",
            "CREATE INDEX IF NOT EXISTS idx_webhook_delivery_audit_original ON webhook_delivery_audit(original_delivery_id);",
        ];

        for stmt in statements {
            sqlx::query(stmt)
                .execute(&mut *tx)
                .await
                .map_err(|e| WebhookStoreError::Database(e.to_string()))?;
        }

        tx.commit()
            .await
            .map_err(|e| WebhookStoreError::Database(e.to_string()))?;

        Ok(())
    }

    async fn reconcile_unapplied_refunds(
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        provider: &str,
        payment_id: &str,
        payment_entity: &mut PaymentEntity,
    ) -> Result<(), WebhookStoreError> {
        // 1. Locate unapplied refund events in webhook_inbox for this (provider, payment_id)
        let unapplied_rows = sqlx::query(
            r#"
            SELECT id, provider_event_id, event_type, refund_id, payload
            FROM webhook_inbox
            WHERE provider = $1 AND payment_id = $2 AND status = 'unapplied'
            ORDER BY id ASC
            FOR UPDATE;
            "#,
        )
        .bind(provider)
        .bind(payment_id)
        .fetch_all(&mut **tx)
        .await
        .map_err(|e| WebhookStoreError::Database(e.to_string()))?;

        for unapplied in unapplied_rows {
            let u_inbox_id: i64 = unapplied.get("id");
            let u_event_id: String = unapplied.get("provider_event_id");
            let u_event_type_str: String = unapplied.get("event_type");
            let u_refund_id_opt: Option<String> = unapplied.try_get("refund_id").ok();
            let u_payload: serde_json::Value = unapplied.get("payload");

            let u_event_type = match parse_event_type(&u_event_type_str) {
                Some(t) => t,
                None => {
                    let err_msg = format!(
                        "Reconciliation failed: Unknown unapplied event type '{}'",
                        u_event_type_str
                    );
                    let update_res = sqlx::query(
                        "UPDATE webhook_inbox SET status = 'failed', error_message = $1, processed_at = NOW() WHERE id = $2;",
                    )
                    .bind(&err_msg)
                    .bind(u_inbox_id)
                    .execute(&mut **tx)
                    .await
                    .map_err(|e| WebhookStoreError::Database(e.to_string()))?;

                    if update_res.rows_affected() == 0 {
                        return Err(WebhookStoreError::Database(format!(
                            "Failed to update unapplied inbox record {}: row not found",
                            u_inbox_id
                        )));
                    }
                    continue;
                }
            };

            let refund_id_str = u_refund_id_opt
                .or_else(|| {
                    u_payload
                        .pointer("/payload/refund/entity/id")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                })
                .or_else(|| {
                    u_payload
                        .get("refund_id")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                });

            // Load refund record from payment_refunds FOR UPDATE
            let refund_record_opt = if let Some(ref rid) = refund_id_str {
                sqlx::query(
                    r#"
                    SELECT refund_id, amount_minor, currency, status, applied_to_balance
                    FROM payment_refunds
                    WHERE provider = $1 AND refund_id = $2
                    FOR UPDATE;
                    "#,
                )
                .bind(provider)
                .bind(rid)
                .fetch_optional(&mut **tx)
                .await
                .map_err(|e| WebhookStoreError::Database(e.to_string()))?
            } else {
                sqlx::query(
                    r#"
                    SELECT refund_id, amount_minor, currency, status, applied_to_balance
                    FROM payment_refunds
                    WHERE provider = $1 AND payment_id = $2 AND applied_to_balance = false
                    ORDER BY created_at ASC
                    LIMIT 1
                    FOR UPDATE;
                    "#,
                )
                .bind(provider)
                .bind(payment_id)
                .fetch_optional(&mut **tx)
                .await
                .map_err(|e| WebhookStoreError::Database(e.to_string()))?
            };

            let (r_id, r_amount, r_currency, r_event_status, db_status, db_applied) =
                match refund_record_opt {
                    Some(ref r_row) => {
                        let rid: String = r_row.get("refund_id");
                        let amt: i64 = r_row.get("amount_minor");
                        let curr: String = r_row.get("currency");
                        let st: String = r_row.get("status");
                        let applied: bool = r_row.get("applied_to_balance");
                        let evt_st = u_payload
                            .pointer("/payload/refund/entity/status")
                            .and_then(|v| v.as_str())
                            .unwrap_or(match u_event_type {
                                PaymentEventType::RefundProcessed => "processed",
                                PaymentEventType::RefundFailed => "failed",
                                _ => "pending",
                            })
                            .to_string();
                        (rid, amt as u64, curr, evt_st, Some(st), applied)
                    }
                    None => {
                        let rid =
                            refund_id_str.unwrap_or_else(|| format!("rfnd_recon_{}", u_event_id));
                        let amt = u_payload
                            .pointer("/payload/refund/entity/amount")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0);
                        let curr = u_payload
                            .pointer("/payload/refund/entity/currency")
                            .and_then(|v| v.as_str())
                            .unwrap_or(&payment_entity.currency)
                            .to_string();
                        let evt_st = u_payload
                            .pointer("/payload/refund/entity/status")
                            .and_then(|v| v.as_str())
                            .unwrap_or(match u_event_type {
                                PaymentEventType::RefundProcessed => "processed",
                                PaymentEventType::RefundFailed => "failed",
                                _ => "pending",
                            })
                            .to_string();
                        (rid, amt, curr, evt_st, None, false)
                    }
                };

            // Currency validation against authoritative payment currency
            if r_currency != payment_entity.currency {
                let err_msg = format!(
                    "Reconciliation failed: Refund '{}' currency '{}' mismatches payment currency '{}'",
                    r_id, r_currency, payment_entity.currency
                );
                let update_res = sqlx::query(
                    "UPDATE webhook_inbox SET status = 'failed', error_message = $1, processed_at = NOW() WHERE id = $2;",
                )
                .bind(&err_msg)
                .bind(u_inbox_id)
                .execute(&mut **tx)
                .await
                .map_err(|e| WebhookStoreError::Database(e.to_string()))?;

                if update_res.rows_affected() == 0 {
                    return Err(WebhookStoreError::Database(format!(
                        "Failed to update unapplied inbox record {}: row not found",
                        u_inbox_id
                    )));
                }
                continue;
            }

            // Apply refund transition using authoritative captured payment balance
            match payment_entity.apply_event_with_refund(
                &u_event_id,
                &u_event_type,
                Some(r_amount),
                Some(&r_id),
                Some(&r_event_status),
            ) {
                Ok(_) => {
                    if let Some(rf_entity) =
                        payment_entity.refunds.iter().find(|r| r.refund_id == r_id)
                    {
                        let resolved_status = match db_status {
                            Some(ref cur_st) => {
                                resolve_refund_status_precedence(cur_st, &rf_entity.status)
                            }
                            None => rf_entity.status.as_str(),
                        };
                        let resolved_applied = db_applied || rf_entity.applied_to_balance;

                        let upsert_res = sqlx::query(
                            r#"
                            INSERT INTO payment_refunds (
                                provider, refund_id, payment_id, amount_minor, currency, status, applied_to_balance, created_at, updated_at
                            )
                            VALUES ($1, $2, $3, $4, $5, $6, $7, NOW(), NOW())
                            ON CONFLICT (provider, refund_id) DO UPDATE SET
                                status = CASE 
                                    WHEN payment_refunds.status = 'processed' THEN 'processed'
                                    WHEN EXCLUDED.status = 'processed' THEN 'processed'
                                    WHEN payment_refunds.status = 'failed' AND EXCLUDED.status != 'processed' THEN 'failed'
                                    ELSE EXCLUDED.status
                                END,
                                applied_to_balance = payment_refunds.applied_to_balance OR EXCLUDED.applied_to_balance,
                                updated_at = NOW();
                            "#,
                        )
                        .bind(provider)
                        .bind(&r_id)
                        .bind(payment_id)
                        .bind(rf_entity.amount_minor as i64)
                        .bind(&rf_entity.currency)
                        .bind(resolved_status)
                        .bind(resolved_applied)
                        .execute(&mut **tx)
                        .await
                        .map_err(|e| WebhookStoreError::Database(e.to_string()))?;

                        if upsert_res.rows_affected() == 0 {
                            return Err(WebhookStoreError::Database(format!(
                                "Failed to persist refund '{}': 0 rows affected",
                                r_id
                            )));
                        }
                    }

                    let inbox_res = sqlx::query(
                        r#"
                        UPDATE webhook_inbox
                        SET status = 'processed', error_message = NULL, processed_at = NOW()
                        WHERE id = $1;
                        "#,
                    )
                    .bind(u_inbox_id)
                    .execute(&mut **tx)
                    .await
                    .map_err(|e| WebhookStoreError::Database(e.to_string()))?;

                    if inbox_res.rows_affected() == 0 {
                        return Err(WebhookStoreError::Database(format!(
                            "Failed to update unapplied inbox record {}: 0 rows affected",
                            u_inbox_id
                        )));
                    }
                }
                Err(e) => {
                    let err_msg = format!("Reconciliation failed: {}", e);
                    let fail_res = sqlx::query(
                        r#"
                        UPDATE webhook_inbox
                        SET status = 'failed', error_message = $1, processed_at = NOW()
                        WHERE id = $2;
                        "#,
                    )
                    .bind(&err_msg)
                    .bind(u_inbox_id)
                    .execute(&mut **tx)
                    .await
                    .map_err(|e| WebhookStoreError::Database(e.to_string()))?;

                    if fail_res.rows_affected() == 0 {
                        return Err(WebhookStoreError::Database(format!(
                            "Failed to update failed inbox record {}: 0 rows affected",
                            u_inbox_id
                        )));
                    }
                }
            }
        }

        // 2. Also check if there are unapplied refunds in payment_refunds that were not tracked by an unapplied inbox entry
        let unapplied_refunds = sqlx::query(
            r#"
            SELECT refund_id, amount_minor, currency, status, applied_to_balance
            FROM payment_refunds
            WHERE provider = $1 AND payment_id = $2 AND applied_to_balance = false
            FOR UPDATE;
            "#,
        )
        .bind(provider)
        .bind(payment_id)
        .fetch_all(&mut **tx)
        .await
        .map_err(|e| WebhookStoreError::Database(e.to_string()))?;

        for r_row in unapplied_refunds {
            let rid: String = r_row.get("refund_id");
            let amt: i64 = r_row.get("amount_minor");
            let curr: String = r_row.get("currency");
            let st: String = r_row.get("status");
            let cur_applied: bool = r_row.get("applied_to_balance");

            if payment_entity
                .refunds
                .iter()
                .any(|r| r.refund_id == rid && r.applied_to_balance)
            {
                continue;
            }

            if curr != payment_entity.currency {
                continue;
            }

            let synthetic_event_id = format!("recon_{}", rid);
            let evt_type = match st.as_str() {
                "processed" => PaymentEventType::RefundProcessed,
                "failed" => PaymentEventType::RefundFailed,
                _ => PaymentEventType::RefundCreated,
            };

            if payment_entity
                .apply_event_with_refund(
                    &synthetic_event_id,
                    &evt_type,
                    Some(amt as u64),
                    Some(&rid),
                    Some(&st),
                )
                .is_ok()
            {
                if let Some(rf_entity) = payment_entity.refunds.iter().find(|r| r.refund_id == rid)
                {
                    let resolved_status = resolve_refund_status_precedence(&st, &rf_entity.status);
                    let resolved_applied = cur_applied || rf_entity.applied_to_balance;

                    let update_res = sqlx::query(
                        r#"
                        UPDATE payment_refunds
                        SET status = $1, applied_to_balance = $2, updated_at = NOW()
                        WHERE provider = $3 AND refund_id = $4;
                        "#,
                    )
                    .bind(resolved_status)
                    .bind(resolved_applied)
                    .bind(provider)
                    .bind(&rid)
                    .execute(&mut **tx)
                    .await
                    .map_err(|e| WebhookStoreError::Database(e.to_string()))?;

                    if update_res.rows_affected() == 0 {
                        return Err(WebhookStoreError::Database(format!(
                            "Failed to update unapplied payment_refund row for '{}': 0 rows affected",
                            rid
                        )));
                    }
                }
            }
        }

        Ok(())
    }

    async fn resolve_merchant_id_in_tx(
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        provider: &str,
        payment_id: &str,
    ) -> Result<Option<String>, WebhookStoreError> {
        let row = sqlx::query(
            r#"
            SELECT merchant_id
            FROM payment_attempts
            WHERE LOWER(provider) = LOWER($1)
              AND (payment_reference = $2 OR transaction_id = $2)
            ORDER BY created_at DESC
            LIMIT 1;
            "#,
        )
        .bind(provider)
        .bind(payment_id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(|e| WebhookStoreError::Database(e.to_string()))?;
        Ok(row.map(|r| r.get("merchant_id")))
    }

    #[allow(clippy::too_many_arguments)]
    async fn insert_delivery_audit_in_tx(
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        merchant_id_override: Option<&str>,
        provider: &str,
        provider_event_id: &str,
        payment_id: Option<&str>,
        inbox_id: Option<i64>,
        signature_verified: bool,
        processing_result: &str,
        deduplication_result: &str,
        is_duplicate: bool,
        final_disposition: &str,
        error_message: Option<&str>,
    ) -> Result<WebhookDeliveryAuditRecord, WebhookStoreError> {
        let lock_key = format!("delivery_audit:{}:{}", provider, provider_event_id);
        sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1));")
            .bind(&lock_key)
            .execute(&mut **tx)
            .await
            .map_err(|e| WebhookStoreError::Database(e.to_string()))?;

        // For unverified delivery records (invalid/missing signature), untrusted payload/header fields
        // must never establish authoritative merchant identity via payment lookup.
        let merchant_id = match merchant_id_override {
            Some(mid) if !mid.trim().is_empty() => Some(mid.trim().to_string()),
            _ => {
                if signature_verified {
                    match payment_id {
                        Some(pid) if !pid.trim().is_empty() => {
                            Self::resolve_merchant_id_in_tx(tx, provider, pid).await?
                        }
                        _ => None,
                    }
                } else {
                    None
                }
            }
        };
        let payment_id = payment_id.map(str::to_string);

        let now = Utc::now();
        let (original_delivery_id, first_received_at, attempt_number, is_dup) =
            if signature_verified {
                let first_row = sqlx::query(
                    r#"
                SELECT delivery_id, first_received_at
                FROM webhook_delivery_audit
                WHERE provider = $1 AND provider_event_id = $2 AND signature_verified = TRUE
                ORDER BY attempt_number ASC
                LIMIT 1;
                "#,
                )
                .bind(provider)
                .bind(provider_event_id)
                .fetch_optional(&mut **tx)
                .await
                .map_err(|e| WebhookStoreError::Database(e.to_string()))?;

                let max_attempt: i32 = sqlx::query_scalar(
                    r#"
                SELECT COALESCE(MAX(attempt_number), 0)
                FROM webhook_delivery_audit
                WHERE provider = $1 AND provider_event_id = $2 AND signature_verified = TRUE;
                "#,
                )
                .bind(provider)
                .bind(provider_event_id)
                .fetch_one(&mut **tx)
                .await
                .map_err(|e| WebhookStoreError::Database(e.to_string()))?;

                let (orig_id, first_rx) = match first_row {
                    Some(r) => (
                        Some(r.get::<String, _>("delivery_id")),
                        r.get::<DateTime<Utc>, _>("first_received_at"),
                    ),
                    None => (None, now),
                };
                let att_num = (max_attempt + 1) as u32;
                let dup = is_duplicate || att_num > 1;
                (orig_id, first_rx, att_num, dup)
            } else {
                // Unverified delivery records must not participate in duplicate chains or front-run legitimate deliveries
                (None, now, 1, false)
            };
        let delivery_id = format!("dlv_{}", uuid::Uuid::new_v4().simple());

        sqlx::query(
            r#"
            INSERT INTO webhook_delivery_audit (
                delivery_id, merchant_id, provider, provider_event_id, payment_id,
                inbox_id, original_delivery_id, attempt_number, first_received_at,
                received_at, signature_verified, processing_result, deduplication_result,
                is_duplicate, final_disposition, error_message
            ) VALUES (
                $1, $2, $3, $4, $5,
                $6, $7, $8, $9,
                $10, $11, $12, $13,
                $14, $15, $16
            );
            "#,
        )
        .bind(&delivery_id)
        .bind(&merchant_id)
        .bind(provider)
        .bind(provider_event_id)
        .bind(&payment_id)
        .bind(inbox_id)
        .bind(&original_delivery_id)
        .bind(attempt_number as i32)
        .bind(first_received_at)
        .bind(now)
        .bind(signature_verified)
        .bind(processing_result)
        .bind(deduplication_result)
        .bind(is_dup)
        .bind(final_disposition)
        .bind(error_message)
        .execute(&mut **tx)
        .await
        .map_err(|e| WebhookStoreError::Database(e.to_string()))?;

        Ok(WebhookDeliveryAuditRecord {
            delivery_id,
            merchant_id,
            provider: provider.to_string(),
            provider_event_id: provider_event_id.to_string(),
            payment_id,
            inbox_id,
            original_delivery_id,
            attempt_number,
            first_received_at,
            received_at: now,
            signature_verified,
            processing_result: processing_result.to_string(),
            deduplication_result: deduplication_result.to_string(),
            is_duplicate: is_dup,
            final_disposition: final_disposition.to_string(),
            error_message: error_message.map(str::to_string),
        })
    }

    #[allow(clippy::too_many_arguments)]
    async fn record_delivery_audit_on_pool(
        &self,
        merchant_id_override: Option<&str>,
        provider: &str,
        provider_event_id: &str,
        payment_id: Option<&str>,
        inbox_id: Option<i64>,
        signature_verified: bool,
        processing_result: &str,
        deduplication_result: &str,
        is_duplicate: bool,
        final_disposition: &str,
        error_message: Option<&str>,
    ) -> Result<WebhookDeliveryAuditRecord, WebhookStoreError> {
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|e| WebhookStoreError::Database(e.to_string()))?;

        if let Some(pid) = payment_id {
            acquire_payment_evidence_lock(&mut tx, pid).await?;
        }
        let rec = Self::insert_delivery_audit_in_tx(
            &mut tx,
            merchant_id_override,
            provider,
            provider_event_id,
            payment_id,
            inbox_id,
            signature_verified,
            processing_result,
            deduplication_result,
            is_duplicate,
            final_disposition,
            error_message,
        )
        .await?;
        tx.commit()
            .await
            .map_err(|e| WebhookStoreError::Database(e.to_string()))?;
        Ok(rec)
    }

    async fn process_webhook_event_pg_inner(
        &self,
        params: &WebhookEventParams<'_>,
    ) -> Result<WebhookProcessingResult, WebhookStoreError> {
        let provider = params.provider;
        let provider_event_id = params.provider_event_id;
        let event_type = params.event_type.clone();
        let payment_id = params.payment_id;
        let amount_minor = params.amount_minor;
        let currency = params.currency;
        let refund_id = params.refund_id;
        let refund_amount_minor = params.refund_amount_minor;
        let refund_status = params.refund_status;
        let payload = params.payload;
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|e| WebhookStoreError::Database(e.to_string()))?;

        // Acquire canonical payment-scoped advisory lock BEFORE any inbox, payment, refund, or audit mutation.
        acquire_payment_evidence_lock(&mut tx, payment_id).await?;

        // 1. Atomic insertion with unique constraint over (provider, provider_event_id)
        let insert_res = sqlx::query(
            r#"
            INSERT INTO webhook_inbox (provider, provider_event_id, event_type, payment_id, refund_id, payload, status)
            VALUES ($1, $2, $3, $4, $5, $6, 'pending')
            ON CONFLICT (provider, provider_event_id) DO NOTHING
            RETURNING id;
            "#,
        )
        .bind(provider)
        .bind(provider_event_id)
        .bind(format!("{:?}", event_type))
        .bind(payment_id)
        .bind(refund_id)
        .bind(payload)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| WebhookStoreError::Database(e.to_string()))?;

        let inbox_id = match insert_res {
            Some(row) => row.get::<i64, _>("id"),
            None => {
                // Record already exists. Query with row lock to coordinate concurrent delivery
                let existing = sqlx::query(
                    r#"
                    SELECT id, status, processed_at, payment_id, refund_id, event_type, payload
                    FROM webhook_inbox
                    WHERE provider = $1 AND provider_event_id = $2
                    FOR UPDATE;
                    "#,
                )
                .bind(provider)
                .bind(provider_event_id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(|e| WebhookStoreError::Database(e.to_string()))?;

                match existing {
                    Some(row) => {
                        let id: i64 = row.get("id");
                        let status_str: String = row.get("status");
                        let processed_at: Option<DateTime<Utc>> = row.get("processed_at");
                        let existing_payment_id: Option<String> = row.get("payment_id");
                        let existing_event_type: String = row.get("event_type");
                        let existing_payload: serde_json::Value = row.get("payload");

                        if let Some(ref pid) = existing_payment_id {
                            if pid != payment_id {
                                let _ = tx.rollback().await;
                                return Err(WebhookStoreError::Mismatch(format!(
                                    "Payment ID mismatch for event '{}': expected '{}', received '{}'",
                                    provider_event_id, pid, payment_id
                                )));
                            }
                        }

                        let expected_event_type_str = format!("{:?}", event_type);
                        if existing_event_type != expected_event_type_str {
                            let _ = tx.rollback().await;
                            return Err(WebhookStoreError::Mismatch(format!(
                                "Event type mismatch for duplicate event '{}': expected '{}', received '{}'",
                                provider_event_id, existing_event_type, expected_event_type_str
                            )));
                        }

                        if existing_payload != *payload {
                            let _ = tx.rollback().await;
                            return Err(WebhookStoreError::Mismatch(format!(
                                "Payload mismatch for duplicate event '{}'",
                                provider_event_id
                            )));
                        }

                        let pid = existing_payment_id.unwrap_or_else(|| payment_id.to_string());

                        if status_str == "processed" {
                            let _ = tx.rollback().await;
                            return Ok(WebhookProcessingResult::AlreadyProcessed {
                                inbox_id: id,
                                provider: provider.to_string(),
                                provider_event_id: provider_event_id.to_string(),
                                payment_id: pid,
                                processed_at,
                            });
                        } else if status_str == "pending" {
                            let _ = tx.rollback().await;
                            return Ok(WebhookProcessingResult::InFlight {
                                inbox_id: id,
                                provider: provider.to_string(),
                                provider_event_id: provider_event_id.to_string(),
                            });
                        } else if status_str == "unapplied" {
                            // Check whether the payment record has arrived since the unapplied refund was recorded
                            let check_payment =
                                sqlx::query("SELECT 1 FROM payment_records WHERE payment_id = $1;")
                                    .bind(payment_id)
                                    .fetch_optional(&mut *tx)
                                    .await
                                    .map_err(|e| WebhookStoreError::Database(e.to_string()))?;

                            if check_payment.is_none() {
                                let _ = tx.rollback().await;
                                self.record_delivery_audit_on_pool(
                                    None,
                                    provider,
                                    provider_event_id,
                                    Some(pid.as_str()),
                                    Some(id),
                                    true,
                                    "unapplied",
                                    "duplicate_suppressed",
                                    true,
                                    "unapplied_pending",
                                    None,
                                )
                                .await?;
                                return Ok(WebhookProcessingResult::Unapplied {
                                    inbox_id: id,
                                    provider: provider.to_string(),
                                    provider_event_id: provider_event_id.to_string(),
                                    payment_id: pid,
                                    reason: "Financial refund event already recorded without authoritative payment record; pending reconciliation".to_string(),
                                });
                            }

                            // Payment now exists! Safely claim the unapplied inbox record to process the transition
                            sqlx::query(
                                "UPDATE webhook_inbox SET status = 'pending', error_message = NULL WHERE id = $1;",
                            )
                            .bind(id)
                            .execute(&mut *tx)
                            .await
                            .map_err(|e| WebhookStoreError::Database(e.to_string()))?;

                            id
                        } else {
                            // Safe recovery: prior attempt failed; claim it for retry
                            sqlx::query(
                                r#"
                                UPDATE webhook_inbox
                                SET status = 'pending', error_message = NULL, received_at = NOW()
                                WHERE id = $1;
                                "#,
                            )
                            .bind(id)
                            .execute(&mut *tx)
                            .await
                            .map_err(|e| WebhookStoreError::Database(e.to_string()))?;

                            id
                        }
                    }
                    None => {
                        let _ = tx.rollback().await;
                        return Err(WebhookStoreError::Database(
                            "Failed to resolve existing webhook record conflict".into(),
                        ));
                    }
                }
            }
        };

        // 2A. If a refund ID is present, serialize concurrent webhook events for the same (provider, refund_id)
        // using a PostgreSQL transaction-scoped advisory lock BEFORE checking whether the refund row exists.
        // This eliminates the race condition where concurrent deliveries for different payment IDs attempt to
        // claim the same refund ID simultaneously before either transaction inserts the row.
        let mut existing_refund_row = None;
        if let Some(r_id) = refund_id {
            let clean_r_id = r_id.trim();
            if !clean_r_id.is_empty() {
                sqlx::query(
                    "SELECT pg_advisory_xact_lock(hashtext('refund:' || $1), hashtext($2));",
                )
                .bind(provider)
                .bind(clean_r_id)
                .execute(&mut *tx)
                .await
                .map_err(|e| WebhookStoreError::Database(e.to_string()))?;

                let existing_refund = sqlx::query(
                    r#"
                    SELECT payment_id, amount_minor, currency, status, applied_to_balance
                    FROM payment_refunds
                    WHERE provider = $1 AND refund_id = $2
                    FOR UPDATE;
                    "#,
                )
                .bind(provider)
                .bind(clean_r_id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(|e| WebhookStoreError::Database(e.to_string()))?;

                if let Some(ref rf_row) = existing_refund {
                    let rf_pid: String = rf_row.get("payment_id");
                    let rf_amt: i64 = rf_row.get("amount_minor");
                    let rf_curr: String = rf_row.get("currency");

                    if rf_pid != payment_id {
                        let err_msg = format!(
                            "Refund '{}' payment ID mismatch: existing '{}', received '{}'",
                            clean_r_id, rf_pid, payment_id
                        );
                        let _ = tx.rollback().await;
                        return Err(WebhookStoreError::Mismatch(err_msg));
                    }

                    if rf_curr != currency {
                        let err_msg = format!(
                            "Refund '{}' currency mismatch: existing '{}', received '{}'",
                            clean_r_id, rf_curr, currency
                        );
                        let _ = tx.rollback().await;
                        return Err(WebhookStoreError::Mismatch(err_msg));
                    }

                    if let Some(ramt) = refund_amount_minor {
                        if (rf_amt as u64) != ramt {
                            let err_msg = format!(
                                "Refund '{}' amount mismatch: existing {} minor units, received {} minor units",
                                clean_r_id, rf_amt, ramt
                            );
                            let _ = tx.rollback().await;
                            return Err(WebhookStoreError::Mismatch(err_msg));
                        }
                    }
                }

                existing_refund_row = existing_refund;
            }
        }

        // 2B. Canonical payment-scoped advisory lock (`esa_pay_evidence:{payment_id}`) was already
        // acquired at transaction start, strictly serializing all mutations for this payment.

        // 3. Validate refund event status upfront before state mutations
        if esa_core::payment_state::is_refund_event(&event_type) {
            if let Err(err) = esa_core::payment_state::validate_refund_event_status(
                &event_type,
                refund_id,
                refund_status,
            ) {
                let _ = sqlx::query(
                    r#"
                    UPDATE webhook_inbox
                    SET status = 'failed', error_message = $1
                    WHERE id = $2;
                    "#,
                )
                .bind(err.to_string())
                .bind(inbox_id)
                .execute(&mut *tx)
                .await;
                let _ = tx.commit().await;
                return Err(WebhookStoreError::PaymentState(err));
            }
        }

        // 4. Load payment record FOR UPDATE to prevent race conditions on payment state
        let payment_row = sqlx::query(
            r#"
            SELECT provider, state, amount_minor, currency, refunded_amount_minor, events_seen, refunds, created_at, updated_at
            FROM payment_records
            WHERE payment_id = $1
            FOR UPDATE;
            "#,
        )
        .bind(payment_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| WebhookStoreError::Database(e.to_string()))?;

        // 5. Handle events arriving before payment record exists
        if payment_row.is_none() {
            if event_type == PaymentEventType::RefundSpeedChanged {
                let _ = sqlx::query(
                    "UPDATE webhook_inbox SET status = 'processed', processed_at = NOW() WHERE id = $1;",
                )
                .bind(inbox_id)
                .execute(&mut *tx)
                .await;
                Self::insert_delivery_audit_in_tx(
                    &mut tx,
                    None,
                    provider,
                    provider_event_id,
                    Some(payment_id),
                    Some(inbox_id),
                    true,
                    "metadata_recorded",
                    "unique_accepted",
                    false,
                    "accepted",
                    None,
                )
                .await?;
                tx.commit()
                    .await
                    .map_err(|e| WebhookStoreError::Database(e.to_string()))?;

                return Ok(WebhookProcessingResult::MetadataRecorded {
                    inbox_id,
                    provider: provider.to_string(),
                    provider_event_id: provider_event_id.to_string(),
                    payment_id: payment_id.to_string(),
                    reason: "Metadata-only speed change event recorded for unknown payment; no payment or refund record fabricated"
                        .to_string(),
                });
            }

            if esa_core::payment_state::is_refund_event(&event_type) {
                // Legitimate financial refund arrived before payment capture!
                // 1. Do NOT fabricate an authoritative payment record.
                // 2. Preserve enough validated information in payment_refunds with applied_to_balance = false.
                if let Some(r_id) = refund_id {
                    let clean_r_id = r_id.trim();
                    if !clean_r_id.is_empty() {
                        let actual_status = refund_status.unwrap_or(match event_type {
                            PaymentEventType::RefundProcessed => "processed",
                            PaymentEventType::RefundFailed => "failed",
                            _ => "pending",
                        });

                        if let Some(ref rf_row) = existing_refund_row {
                            let existing_status: String = rf_row.get("status");
                            let existing_applied: bool = rf_row.get("applied_to_balance");
                            let target_status =
                                resolve_refund_status_precedence(&existing_status, actual_status);
                            let target_applied = existing_applied;
                            let update_res = sqlx::query(
                                r#"
                                UPDATE payment_refunds
                                SET status = $1, applied_to_balance = $2, updated_at = NOW()
                                WHERE provider = $3 AND refund_id = $4 AND payment_id = $5 AND currency = $6;
                                "#,
                            )
                            .bind(target_status)
                            .bind(target_applied)
                            .bind(provider)
                            .bind(clean_r_id)
                            .bind(payment_id)
                            .bind(currency)
                            .execute(&mut *tx)
                            .await
                            .map_err(|e| WebhookStoreError::Database(e.to_string()))?;

                            if update_res.rows_affected() == 0 {
                                let _ = tx.rollback().await;
                                return Err(WebhookStoreError::Database(format!(
                                    "Failed to update existing unapplied refund '{}': 0 rows affected",
                                    clean_r_id
                                )));
                            }
                        } else {
                            let ref_amt = refund_amount_minor.unwrap_or(amount_minor);
                            let insert_res = sqlx::query(
                                r#"
                                INSERT INTO payment_refunds (
                                    provider, refund_id, payment_id, amount_minor, currency, status, applied_to_balance, created_at, updated_at
                                )
                                VALUES ($1, $2, $3, $4, $5, $6, false, NOW(), NOW())
                                ON CONFLICT (provider, refund_id) DO UPDATE SET
                                    status = CASE 
                                        WHEN payment_refunds.status = 'processed' THEN 'processed'
                                        WHEN EXCLUDED.status = 'processed' THEN 'processed'
                                        WHEN payment_refunds.status = 'failed' AND EXCLUDED.status != 'processed' THEN 'failed'
                                        ELSE EXCLUDED.status
                                    END,
                                    applied_to_balance = payment_refunds.applied_to_balance OR EXCLUDED.applied_to_balance,
                                    updated_at = NOW();
                                "#,
                            )
                            .bind(provider)
                            .bind(clean_r_id)
                            .bind(payment_id)
                            .bind(ref_amt as i64)
                            .bind(currency)
                            .bind(actual_status)
                            .execute(&mut *tx)
                            .await
                            .map_err(|e| WebhookStoreError::Database(e.to_string()))?;

                            if insert_res.rows_affected() == 0 {
                                let _ = tx.rollback().await;
                                return Err(WebhookStoreError::Database(format!(
                                    "Failed to insert unapplied refund '{}': 0 rows affected",
                                    clean_r_id
                                )));
                            }
                        }
                    }
                }

                // 3. Mark webhook_inbox as unapplied lifecycle state
                let inbox_res = sqlx::query(
                    "UPDATE webhook_inbox SET status = 'unapplied', processed_at = NOW() WHERE id = $1;",
                )
                .bind(inbox_id)
                .execute(&mut *tx)
                .await
                .map_err(|e| WebhookStoreError::Database(e.to_string()))?;

                if inbox_res.rows_affected() == 0 {
                    let _ = tx.rollback().await;
                    return Err(WebhookStoreError::Database(format!(
                        "Failed to update webhook_inbox record {} to unapplied: 0 rows affected",
                        inbox_id
                    )));
                }

                Self::insert_delivery_audit_in_tx(
                    &mut tx,
                    None,
                    provider,
                    provider_event_id,
                    Some(payment_id),
                    Some(inbox_id),
                    true,
                    "unapplied",
                    "unique_accepted",
                    false,
                    "unapplied_pending",
                    None,
                )
                .await?;

                tx.commit()
                    .await
                    .map_err(|e| WebhookStoreError::Database(e.to_string()))?;

                return Ok(WebhookProcessingResult::Unapplied {
                    inbox_id,
                    provider: provider.to_string(),
                    provider_event_id: provider_event_id.to_string(),
                    payment_id: payment_id.to_string(),
                    reason: "Financial refund event safely recorded without authoritative payment record; pending reconciliation".to_string(),
                });
            }
        }

        let mut payment_entity = match payment_row {
            Some(row) => {
                let existing_provider: String = row.get("provider");
                if existing_provider != provider {
                    let err_msg = format!(
                        "Provider mismatch for payment '{}': expected '{}', received '{}'",
                        payment_id, existing_provider, provider
                    );
                    let _ = sqlx::query(
                        "UPDATE webhook_inbox SET status = 'failed', error_message = $1 WHERE id = $2;",
                    )
                    .bind(&err_msg)
                    .bind(inbox_id)
                    .execute(&mut *tx)
                    .await;
                    let _ = tx.commit().await;
                    return Err(WebhookStoreError::Mismatch(err_msg));
                }

                let curr: String = row.get("currency");
                if curr != currency {
                    let err_msg = format!(
                        "Currency mismatch for payment '{}': expected '{}', received '{}'",
                        payment_id, curr, currency
                    );
                    let _ = sqlx::query(
                        "UPDATE webhook_inbox SET status = 'failed', error_message = $1 WHERE id = $2;",
                    )
                    .bind(&err_msg)
                    .bind(inbox_id)
                    .execute(&mut *tx)
                    .await;
                    let _ = tx.commit().await;
                    return Err(WebhookStoreError::Mismatch(err_msg));
                }

                let amt: i64 = row.get("amount_minor");
                let existing_amount = amt as u64;
                let amount_matches = if event_type == PaymentEventType::RefundSpeedChanged {
                    true
                } else if refund_amount_minor.is_some() {
                    amount_minor == existing_amount
                        || amount_minor == 0
                        || Some(amount_minor) == refund_amount_minor
                } else {
                    amount_minor == existing_amount
                };

                if !amount_matches {
                    let err_msg = format!(
                        "Amount mismatch for payment '{}': expected {} minor units, received {} minor units",
                        payment_id, existing_amount, amount_minor
                    );
                    let _ = sqlx::query(
                        "UPDATE webhook_inbox SET status = 'failed', error_message = $1 WHERE id = $2;",
                    )
                    .bind(&err_msg)
                    .bind(inbox_id)
                    .execute(&mut *tx)
                    .await;
                    let _ = tx.commit().await;
                    return Err(WebhookStoreError::Mismatch(err_msg));
                }

                let state_str: String = row.get("state");
                let state: PaymentState = parse_payment_state(&state_str)?;
                let ref_amt: i64 = row.get("refunded_amount_minor");
                let events_seen_json: serde_json::Value = row.get("events_seen");
                let events_seen: Vec<String> = serde_json::from_value(events_seen_json)
                    .map_err(|e| WebhookStoreError::Serialization(e.to_string()))?;
                let refunds_json: serde_json::Value =
                    row.try_get("refunds").unwrap_or(serde_json::json!([]));
                let refunds: Vec<esa_core::payment_state::RefundEntity> =
                    serde_json::from_value(refunds_json).unwrap_or_default();
                let created_at: DateTime<Utc> = row.get("created_at");
                let updated_at: DateTime<Utc> = row.get("updated_at");

                PaymentEntity {
                    payment_id: payment_id.to_string(),
                    state,
                    amount_minor: existing_amount,
                    currency: curr,
                    refunded_amount_minor: ref_amt as u64,
                    events_seen,
                    refunds,
                    created_at,
                    updated_at,
                }
            }
            None => PaymentEntity::new(payment_id.to_string(), amount_minor, currency.to_string()),
        };

        // 5. Apply state machine transition
        let transition = match payment_entity.apply_event_with_refund(
            provider_event_id,
            &event_type,
            refund_amount_minor,
            refund_id,
            refund_status,
        ) {
            Ok(t) => t,
            Err(err) => {
                // Record failure in webhook inbox using the CURRENT transaction.
                // DO NOT use a second pool connection, which deadlocks on the row lock held by tx!
                // Committing tx safely persists the failed status and releases all locks,
                // while leaving payment_records untouched because no writes occurred yet.
                let _ = sqlx::query(
                    r#"
                    UPDATE webhook_inbox
                    SET status = 'failed', error_message = $1
                    WHERE id = $2;
                    "#,
                )
                .bind(err.to_string())
                .bind(inbox_id)
                .execute(&mut *tx)
                .await;

                let _ = tx.commit().await;
                return Err(WebhookStoreError::PaymentState(err));
            }
        };

        // 5B. Automatic Reconciliation of unapplied refunds triggered by capture
        if payment_entity.state == PaymentState::Captured
            || payment_entity.state == PaymentState::PartiallyRefunded
            || event_type == PaymentEventType::PaymentCaptured
            || event_type == PaymentEventType::OrderPaid
        {
            Self::reconcile_unapplied_refunds(&mut tx, provider, payment_id, &mut payment_entity)
                .await?;
        }

        // 6. Upsert payment record
        let events_seen_json = serde_json::to_value(&payment_entity.events_seen)
            .map_err(|e| WebhookStoreError::Serialization(e.to_string()))?;
        let refunds_json = serde_json::to_value(&payment_entity.refunds)
            .map_err(|e| WebhookStoreError::Serialization(e.to_string()))?;
        let state_val = serde_json::to_value(payment_entity.state)
            .map_err(|e| WebhookStoreError::Serialization(e.to_string()))?;
        let state_str = state_val.as_str().unwrap_or("CREATED");

        sqlx::query(
            r#"
            INSERT INTO payment_records (payment_id, provider, state, amount_minor, currency, refunded_amount_minor, events_seen, refunds, created_at, updated_at)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
            ON CONFLICT (payment_id) DO UPDATE SET
                state = EXCLUDED.state,
                refunded_amount_minor = EXCLUDED.refunded_amount_minor,
                events_seen = EXCLUDED.events_seen,
                refunds = EXCLUDED.refunds,
                updated_at = EXCLUDED.updated_at;
            "#,
        )
        .bind(&payment_entity.payment_id)
        .bind(provider)
        .bind(state_str)
        .bind(payment_entity.amount_minor as i64)
        .bind(&payment_entity.currency)
        .bind(payment_entity.refunded_amount_minor as i64)
        .bind(&events_seen_json)
        .bind(&refunds_json)
        .bind(payment_entity.created_at)
        .bind(payment_entity.updated_at)
        .execute(&mut *tx)
        .await
        .map_err(|e| WebhookStoreError::Database(e.to_string()))?;

        // 7. Write refund record into payment_refunds from authoritative state machine outcome
        if let Some(r_id) = refund_id {
            let clean_r_id = r_id.trim();
            if !clean_r_id.is_empty() {
                if let Some(rf_entity) = payment_entity
                    .refunds
                    .iter()
                    .find(|r| r.refund_id == clean_r_id)
                {
                    if existing_refund_row.is_some() {
                        let update_res = sqlx::query(
                            r#"
                            UPDATE payment_refunds
                            SET status = $1, applied_to_balance = $2, updated_at = NOW()
                            WHERE provider = $3 AND refund_id = $4 AND payment_id = $5 AND currency = $6;
                            "#,
                        )
                        .bind(&rf_entity.status)
                        .bind(rf_entity.applied_to_balance)
                        .bind(provider)
                        .bind(clean_r_id)
                        .bind(payment_id)
                        .bind(currency)
                        .execute(&mut *tx)
                        .await
                        .map_err(|e| WebhookStoreError::Database(e.to_string()))?;

                        if update_res.rows_affected() == 0 {
                            let _ = tx.rollback().await;
                            return Err(WebhookStoreError::Mismatch(format!(
                                "Failed to update refund '{}': identity mismatch against existing record",
                                clean_r_id
                            )));
                        }
                    } else {
                        let insert_res = sqlx::query(
                            r#"
                            INSERT INTO payment_refunds (
                                provider, refund_id, payment_id, amount_minor, currency, status, applied_to_balance, created_at, updated_at
                            )
                            VALUES ($1, $2, $3, $4, $5, $6, $7, NOW(), NOW());
                            "#,
                        )
                        .bind(provider)
                        .bind(clean_r_id)
                        .bind(payment_id)
                        .bind(rf_entity.amount_minor as i64)
                        .bind(&rf_entity.currency)
                        .bind(&rf_entity.status)
                        .bind(rf_entity.applied_to_balance)
                        .execute(&mut *tx)
                        .await;

                        if let Err(e) = insert_res {
                            let _ = tx.rollback().await;
                            if let Some(db_err) = e.as_database_error() {
                                if db_err.code().as_deref() == Some("23505") {
                                    return Err(WebhookStoreError::Mismatch(format!(
                                        "Refund '{}:{}' conflict: already claimed by another record",
                                        provider, clean_r_id
                                    )));
                                }
                            }
                            return Err(WebhookStoreError::Database(e.to_string()));
                        }
                    }
                }
            }
        }

        // 8. Update webhook inbox status to processed
        sqlx::query(
            r#"
            UPDATE webhook_inbox
            SET status = 'processed', processed_at = NOW()
            WHERE id = $1;
            "#,
        )
        .bind(inbox_id)
        .execute(&mut *tx)
        .await
        .map_err(|e| WebhookStoreError::Database(e.to_string()))?;

        Self::insert_delivery_audit_in_tx(
            &mut tx,
            None,
            provider,
            provider_event_id,
            Some(payment_id),
            Some(inbox_id),
            true,
            "applied",
            "unique_accepted",
            false,
            "accepted",
            None,
        )
        .await?;

        // 9. Commit transaction
        tx.commit()
            .await
            .map_err(|e| WebhookStoreError::Database(e.to_string()))?;

        Ok(WebhookProcessingResult::Applied {
            inbox_id,
            provider: provider.to_string(),
            provider_event_id: provider_event_id.to_string(),
            payment_id: payment_id.to_string(),
            transition,
            payment: payment_entity,
        })
    }
}

#[async_trait]
impl WebhookStore for PostgresWebhookStore {
    fn pg_pool(&self) -> Option<&PgPool> {
        Some(&self.pool)
    }

    async fn health_check(&self) -> Result<(), WebhookStoreError> {
        sqlx::query("SELECT 1;")
            .execute(&self.pool)
            .await
            .map_err(|e| WebhookStoreError::Database(e.to_string()))?;
        Ok(())
    }

    async fn process_webhook_event(
        &self,
        params: &WebhookEventParams<'_>,
    ) -> Result<WebhookProcessingResult, WebhookStoreError> {
        let res = self.process_webhook_event_pg_inner(params).await;
        match &res {
            Ok(WebhookProcessingResult::AlreadyProcessed {
                inbox_id,
                payment_id,
                ..
            }) => {
                if let Err(audit_err) = self
                    .record_delivery_audit_on_pool(
                        None,
                        params.provider,
                        params.provider_event_id,
                        Some(payment_id.as_str()),
                        Some(*inbox_id),
                        true,
                        "already_processed",
                        "duplicate_suppressed",
                        true,
                        "deduplicated_noop",
                        None,
                    )
                    .await
                {
                    tracing::error!(
                        "Failed to persist webhook delivery audit on AlreadyProcessed: {}",
                        audit_err
                    );
                    return Err(audit_err);
                }
            }
            Ok(WebhookProcessingResult::InFlight { inbox_id, .. }) => {
                if let Err(audit_err) = self
                    .record_delivery_audit_on_pool(
                        None,
                        params.provider,
                        params.provider_event_id,
                        Some(params.payment_id),
                        Some(*inbox_id),
                        true,
                        "in_flight",
                        "in_flight_suppressed",
                        true,
                        "in_flight_deferred",
                        None,
                    )
                    .await
                {
                    tracing::error!(
                        "Failed to persist webhook delivery audit on InFlight: {}",
                        audit_err
                    );
                    return Err(audit_err);
                }
            }
            Err(err) => {
                let err_str = err.to_string();
                if let Err(audit_err) = self
                    .record_delivery_audit_on_pool(
                        None,
                        params.provider,
                        params.provider_event_id,
                        Some(params.payment_id),
                        None,
                        true,
                        "error",
                        "not_applicable",
                        false,
                        "failed",
                        Some(&err_str),
                    )
                    .await
                {
                    tracing::error!(
                        "Failed to persist webhook delivery audit on error: {}",
                        audit_err
                    );
                }
            }
            _ => {}
        }
        res
    }

    async fn get_inbox_record(
        &self,
        provider: &str,
        provider_event_id: &str,
    ) -> Result<Option<WebhookInboxRecord>, WebhookStoreError> {
        let row = sqlx::query(
            r#"
            SELECT id, provider, provider_event_id, event_type, payment_id, refund_id, payload, status, error_message, received_at, processed_at
            FROM webhook_inbox
            WHERE provider = $1 AND provider_event_id = $2;
            "#,
        )
        .bind(provider)
        .bind(provider_event_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| WebhookStoreError::Database(e.to_string()))?;

        if let Some(r) = row {
            let status_str: String = r.get("status");
            Ok(Some(WebhookInboxRecord {
                id: r.get("id"),
                provider: r.get("provider"),
                provider_event_id: r.get("provider_event_id"),
                event_type: r.get("event_type"),
                payment_id: r.get("payment_id"),
                refund_id: r.try_get("refund_id").ok(),
                payload: r.get("payload"),
                status: status_str.parse().unwrap_or(WebhookStatus::Pending),
                error_message: r.get("error_message"),
                received_at: r.get("received_at"),
                processed_at: r.get("processed_at"),
            }))
        } else {
            Ok(None)
        }
    }

    async fn get_payment_record(
        &self,
        payment_id: &str,
    ) -> Result<Option<PaymentEntity>, WebhookStoreError> {
        let row = sqlx::query(
            r#"
            SELECT payment_id, state, amount_minor, currency, refunded_amount_minor, events_seen, refunds, created_at, updated_at
            FROM payment_records
            WHERE payment_id = $1;
            "#,
        )
        .bind(payment_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| WebhookStoreError::Database(e.to_string()))?;

        if let Some(r) = row {
            let state_str: String = r.get("state");
            let state: PaymentState = parse_payment_state(&state_str)?;
            let amt: i64 = r.get("amount_minor");
            let curr: String = r.get("currency");
            let ref_amt: i64 = r.get("refunded_amount_minor");
            let events_seen_json: serde_json::Value = r.get("events_seen");
            let events_seen: Vec<String> = serde_json::from_value(events_seen_json)
                .map_err(|e| WebhookStoreError::Serialization(e.to_string()))?;
            let refunds_json: serde_json::Value =
                r.try_get("refunds").unwrap_or(serde_json::json!([]));
            let refunds: Vec<esa_core::payment_state::RefundEntity> =
                serde_json::from_value(refunds_json).unwrap_or_default();

            Ok(Some(PaymentEntity {
                payment_id: r.get("payment_id"),
                state,
                amount_minor: amt as u64,
                currency: curr,
                refunded_amount_minor: ref_amt as u64,
                events_seen,
                refunds,
                created_at: r.get("created_at"),
                updated_at: r.get("updated_at"),
            }))
        } else {
            Ok(None)
        }
    }

    async fn get_refund_record(
        &self,
        provider: &str,
        refund_id: &str,
    ) -> Result<Option<RefundRecord>, WebhookStoreError> {
        let row = sqlx::query(
            r#"
            SELECT provider, refund_id, payment_id, amount_minor, currency, status, applied_to_balance
            FROM payment_refunds
            WHERE provider = $1 AND refund_id = $2;
            "#,
        )
        .bind(provider)
        .bind(refund_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| WebhookStoreError::Database(e.to_string()))?;

        if let Some(r) = row {
            let amt: i64 = r.get("amount_minor");
            Ok(Some(RefundRecord {
                provider: r.get("provider"),
                refund_id: r.get("refund_id"),
                payment_id: r.get("payment_id"),
                amount_minor: amt as u64,
                currency: r.get("currency"),
                status: r.get("status"),
                applied_to_balance: r.get("applied_to_balance"),
            }))
        } else {
            Ok(None)
        }
    }

    async fn record_payment_attempt(
        &self,
        attempt: &PaymentAttemptRecord,
    ) -> Result<(), WebhookStoreError> {
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|e| WebhookStoreError::Database(e.to_string()))?;

        let lock_key = attempt
            .payment_reference
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&attempt.transaction_id);
        acquire_payment_evidence_lock(&mut tx, lock_key).await?;

        let existing_opt = sqlx::query(
            r#"
            SELECT transaction_id, merchant_id, provider, provider_order_id,
                   payment_reference, amount_minor, currency, state, created_at, updated_at
            FROM payment_attempts
            WHERE transaction_id = $1
            FOR UPDATE;
            "#,
        )
        .bind(&attempt.transaction_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| WebhookStoreError::Database(e.to_string()))?;

        if let Some(r) = existing_opt {
            let existing_merchant_id: String = r.get("merchant_id");
            let existing_provider: String = r.get("provider");
            let existing_amount_minor: i64 = r.get("amount_minor");
            let existing_currency: String = r.get("currency");
            let existing_pref: Option<String> = r.get("payment_reference");

            if let Some(ref epref) = existing_pref {
                if !epref.trim().is_empty() && epref.trim() != lock_key {
                    acquire_payment_evidence_lock(&mut tx, epref).await?;
                }
            }

            if existing_merchant_id != attempt.merchant_id
                || existing_provider != attempt.provider
                || (existing_amount_minor as u64) != attempt.amount_minor
                || existing_currency != attempt.currency
            {
                return Err(WebhookStoreError::Conflict(format!(
                    "Payment attempt {} immutable identity conflict: existing (merchant: {}, provider: {}, amount: {}, currency: {}) vs incoming (merchant: {}, provider: {}, amount: {}, currency: {})",
                    attempt.transaction_id, existing_merchant_id, existing_provider, existing_amount_minor, existing_currency,
                    attempt.merchant_id, attempt.provider, attempt.amount_minor, attempt.currency
                )));
            }
            let q = r#"
                UPDATE payment_attempts
                SET provider_order_id = COALESCE(provider_order_id, $2),
                    payment_reference = COALESCE(payment_reference, $3),
                    state = $4,
                    updated_at = NOW()
                WHERE transaction_id = $1;
            "#;
            sqlx::query(q)
                .bind(&attempt.transaction_id)
                .bind(&attempt.provider_order_id)
                .bind(&attempt.payment_reference)
                .bind(&attempt.state)
                .execute(&mut *tx)
                .await
                .map_err(|e| WebhookStoreError::Database(e.to_string()))?;
            tx.commit()
                .await
                .map_err(|e| WebhookStoreError::Database(e.to_string()))?;
            return Ok(());
        }

        let q = r#"
            INSERT INTO payment_attempts (
                transaction_id, merchant_id, provider, provider_order_id,
                payment_reference, amount_minor, currency, state, created_at, updated_at
            ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
            ON CONFLICT (transaction_id) DO UPDATE SET
                provider_order_id = COALESCE(payment_attempts.provider_order_id, EXCLUDED.provider_order_id),
                payment_reference = COALESCE(payment_attempts.payment_reference, EXCLUDED.payment_reference),
                state = EXCLUDED.state,
                updated_at = NOW()
            WHERE payment_attempts.merchant_id = EXCLUDED.merchant_id
              AND payment_attempts.provider = EXCLUDED.provider
              AND payment_attempts.amount_minor = EXCLUDED.amount_minor
              AND payment_attempts.currency = EXCLUDED.currency;
        "#;
        let res = sqlx::query(q)
            .bind(&attempt.transaction_id)
            .bind(&attempt.merchant_id)
            .bind(&attempt.provider)
            .bind(&attempt.provider_order_id)
            .bind(&attempt.payment_reference)
            .bind(attempt.amount_minor as i64)
            .bind(&attempt.currency)
            .bind(&attempt.state)
            .bind(attempt.created_at)
            .bind(attempt.updated_at)
            .execute(&mut *tx)
            .await
            .map_err(|e| WebhookStoreError::Database(e.to_string()))?;

        if res.rows_affected() == 0 {
            return Err(WebhookStoreError::Conflict(format!(
                "Payment attempt {} immutable identity conflict on concurrent insert",
                attempt.transaction_id
            )));
        }
        tx.commit()
            .await
            .map_err(|e| WebhookStoreError::Database(e.to_string()))?;
        Ok(())
    }

    async fn get_payment_attempt(
        &self,
        id_or_order_id: &str,
    ) -> Result<Option<PaymentAttemptRecord>, WebhookStoreError> {
        let q = r#"
            SELECT transaction_id, merchant_id, provider, provider_order_id,
                   payment_reference, amount_minor, currency, state, created_at, updated_at
            FROM payment_attempts
            WHERE transaction_id = $1 OR provider_order_id = $1 OR payment_reference = $1
            LIMIT 1;
        "#;
        let row_opt = sqlx::query(q)
            .bind(id_or_order_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| WebhookStoreError::Database(e.to_string()))?;

        if let Some(r) = row_opt {
            let amt: i64 = r.get("amount_minor");
            Ok(Some(PaymentAttemptRecord {
                transaction_id: r.get("transaction_id"),
                merchant_id: r.get("merchant_id"),
                provider: r.get("provider"),
                provider_order_id: r.get("provider_order_id"),
                payment_reference: r.get("payment_reference"),
                amount_minor: amt as u64,
                currency: r.get("currency"),
                state: r.get("state"),
                created_at: r.get("created_at"),
                updated_at: r.get("updated_at"),
            }))
        } else {
            Ok(None)
        }
    }

    async fn get_payment_attempt_for_provider(
        &self,
        provider: &str,
        id_or_order_id: &str,
    ) -> Result<Option<PaymentAttemptRecord>, WebhookStoreError> {
        let q = r#"
            SELECT transaction_id, merchant_id, provider, provider_order_id,
                   payment_reference, amount_minor, currency, state, created_at, updated_at
            FROM payment_attempts
            WHERE provider = $1 AND (transaction_id = $2 OR provider_order_id = $2 OR payment_reference = $2)
            LIMIT 1;
        "#;
        let row_opt = sqlx::query(q)
            .bind(provider)
            .bind(id_or_order_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| WebhookStoreError::Database(e.to_string()))?;

        if let Some(r) = row_opt {
            let amt: i64 = r.get("amount_minor");
            Ok(Some(PaymentAttemptRecord {
                transaction_id: r.get("transaction_id"),
                merchant_id: r.get("merchant_id"),
                provider: r.get("provider"),
                provider_order_id: r.get("provider_order_id"),
                payment_reference: r.get("payment_reference"),
                amount_minor: amt as u64,
                currency: r.get("currency"),
                state: r.get("state"),
                created_at: r.get("created_at"),
                updated_at: r.get("updated_at"),
            }))
        } else {
            Ok(None)
        }
    }

    async fn update_payment_attempt_state(
        &self,
        transaction_id: &str,
        state: &str,
        payment_reference: Option<&str>,
    ) -> Result<(), WebhookStoreError> {
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|e| WebhookStoreError::Database(e.to_string()))?;

        if let Some(pref) = payment_reference.map(str::trim).filter(|s| !s.is_empty()) {
            acquire_payment_evidence_lock(&mut tx, pref).await?;
        } else {
            let existing_ref: Option<(String, Option<String>)> = sqlx::query_as(
                r#"
                SELECT transaction_id, payment_reference
                FROM payment_attempts
                WHERE transaction_id = $1 OR provider_order_id = $1
                LIMIT 1;
                "#,
            )
            .bind(transaction_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|e| WebhookStoreError::Database(e.to_string()))?;

            if let Some((tid, pref_opt)) = existing_ref {
                let lock_target = pref_opt
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&tid);
                acquire_payment_evidence_lock(&mut tx, lock_target).await?;
            } else {
                acquire_payment_evidence_lock(&mut tx, transaction_id).await?;
            }
        }

        let q = r#"
            UPDATE payment_attempts
            SET state = $2,
                payment_reference = COALESCE($3, payment_reference),
                updated_at = NOW()
            WHERE transaction_id = $1 OR provider_order_id = $1;
        "#;
        sqlx::query(q)
            .bind(transaction_id)
            .bind(state)
            .bind(payment_reference)
            .execute(&mut *tx)
            .await
            .map_err(|e| WebhookStoreError::Database(e.to_string()))?;
        tx.commit()
            .await
            .map_err(|e| WebhookStoreError::Database(e.to_string()))?;
        Ok(())
    }

    async fn list_payment_attempts_for_merchant(
        &self,
        merchant_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<PaymentAttemptRecord>, WebhookStoreError> {
        let bounded_limit = limit.clamp(1, 200) as i64;
        let rows = match merchant_id {
            Some(mid) => {
                let q = r#"
                    SELECT transaction_id, merchant_id, provider, provider_order_id,
                           payment_reference, amount_minor, currency, state, created_at, updated_at
                    FROM payment_attempts
                    WHERE merchant_id = $1
                    ORDER BY updated_at DESC
                    LIMIT $2;
                "#;
                sqlx::query(q)
                    .bind(mid)
                    .bind(bounded_limit)
                    .fetch_all(&self.pool)
                    .await
            }
            None => {
                let q = r#"
                    SELECT transaction_id, merchant_id, provider, provider_order_id,
                           payment_reference, amount_minor, currency, state, created_at, updated_at
                    FROM payment_attempts
                    ORDER BY updated_at DESC
                    LIMIT $1;
                "#;
                sqlx::query(q)
                    .bind(bounded_limit)
                    .fetch_all(&self.pool)
                    .await
            }
        }
        .map_err(|e| WebhookStoreError::Database(e.to_string()))?;

        Ok(rows
            .into_iter()
            .map(|r| {
                let amt: i64 = r.get("amount_minor");
                PaymentAttemptRecord {
                    transaction_id: r.get("transaction_id"),
                    merchant_id: r.get("merchant_id"),
                    provider: r.get("provider"),
                    provider_order_id: r.get("provider_order_id"),
                    payment_reference: r.get("payment_reference"),
                    amount_minor: amt as u64,
                    currency: r.get("currency"),
                    state: r.get("state"),
                    created_at: r.get("created_at"),
                    updated_at: r.get("updated_at"),
                }
            })
            .collect())
    }

    async fn list_inbox_events_for_payment(
        &self,
        payment_id: &str,
        limit: usize,
    ) -> Result<Vec<WebhookInboxRecord>, WebhookStoreError> {
        let bounded_limit = limit.clamp(1, 200) as i64;
        let q = r#"
            SELECT id, provider, provider_event_id, event_type, payment_id, refund_id,
                   payload, status, error_message, received_at, processed_at
            FROM webhook_inbox
            WHERE payment_id = $1
            ORDER BY received_at ASC, id ASC
            LIMIT $2;
        "#;
        let rows = sqlx::query(q)
            .bind(payment_id)
            .bind(bounded_limit)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| WebhookStoreError::Database(e.to_string()))?;

        Ok(rows
            .into_iter()
            .map(|r| {
                let status_str: String = r.get("status");
                let status = match status_str.as_str() {
                    "processed" => WebhookStatus::Processed,
                    "failed" => WebhookStatus::Failed,
                    "unapplied" => WebhookStatus::Unapplied,
                    _ => WebhookStatus::Pending,
                };
                WebhookInboxRecord {
                    id: r.get("id"),
                    provider: r.get("provider"),
                    provider_event_id: r.get("provider_event_id"),
                    event_type: r.get("event_type"),
                    payment_id: r.get("payment_id"),
                    refund_id: r.get("refund_id"),
                    payload: r.get("payload"),
                    status,
                    error_message: r.get("error_message"),
                    received_at: r.get("received_at"),
                    processed_at: r.get("processed_at"),
                }
            })
            .collect())
    }

    async fn list_refunds_for_payment(
        &self,
        provider: &str,
        payment_id: &str,
    ) -> Result<Vec<RefundRecord>, WebhookStoreError> {
        let q = r#"
            SELECT provider, refund_id, payment_id, amount_minor, currency, status, applied_to_balance
            FROM payment_refunds
            WHERE provider = $1 AND payment_id = $2
            ORDER BY created_at ASC;
        "#;
        let rows = sqlx::query(q)
            .bind(provider)
            .bind(payment_id)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| WebhookStoreError::Database(e.to_string()))?;

        Ok(rows
            .into_iter()
            .map(|r| {
                let amt: i64 = r.get("amount_minor");
                RefundRecord {
                    provider: r.get("provider"),
                    refund_id: r.get("refund_id"),
                    payment_id: r.get("payment_id"),
                    amount_minor: amt as u64,
                    currency: r.get("currency"),
                    status: r.get("status"),
                    applied_to_balance: r.get("applied_to_balance"),
                }
            })
            .collect())
    }

    async fn reserve_refund(
        &self,
        provider: &str,
        payment_id: &str,
        refund_id: &str,
        amount_minor: u64,
        currency: &str,
    ) -> Result<RefundReservationOutcome, WebhookStoreError> {
        if amount_minor == 0 {
            return Err(WebhookStoreError::PaymentState(
                PaymentError::ZeroRefundAmount {
                    payment_id: payment_id.to_string(),
                },
            ));
        }

        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|e| WebhookStoreError::Database(e.to_string()))?;

        // Acquire canonical payment-scoped advisory lock BEFORE any inbox, payment, refund, or audit mutation.
        acquire_payment_evidence_lock(&mut tx, payment_id).await?;

        // 1. Lock payment record FOR UPDATE
        let payment_row_opt = sqlx::query(
            r#"
            SELECT payment_id, state, amount_minor, currency, refunded_amount_minor
            FROM payment_records
            WHERE payment_id = $1
            FOR UPDATE;
            "#,
        )
        .bind(payment_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| WebhookStoreError::Database(e.to_string()))?;

        let payment_row = payment_row_opt.ok_or_else(|| {
            WebhookStoreError::PaymentNotFound(format!(
                "No payment record found for '{}'",
                payment_id
            ))
        })?;

        let state_str: String = payment_row.get("state");
        let pay_state = parse_payment_state(&state_str)?;
        if pay_state != PaymentState::Captured && pay_state != PaymentState::PartiallyRefunded {
            return Err(WebhookStoreError::InvalidState(format!(
                "Cannot refund payment in state '{:?}'; payment must be Captured or PartiallyRefunded",
                pay_state
            )));
        }

        let pay_currency: String = payment_row.get("currency");
        if !pay_currency.eq_ignore_ascii_case(currency) {
            return Err(WebhookStoreError::Mismatch(format!(
                "Currency mismatch for refund {}: payment is {} but refund requested {}",
                refund_id, pay_currency, currency
            )));
        }

        let total_amount: u64 = payment_row.get::<i64, _>("amount_minor") as u64;
        let refunded_amount: u64 = payment_row.get::<i64, _>("refunded_amount_minor") as u64;

        // 2. Check if this refund_id was already reserved/processed
        let existing_refund = sqlx::query(
            r#"
            SELECT refund_id, amount_minor, currency, status, applied_to_balance
            FROM payment_refunds
            WHERE provider = $1 AND refund_id = $2
            FOR UPDATE;
            "#,
        )
        .bind(provider)
        .bind(refund_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| WebhookStoreError::Database(e.to_string()))?;

        if let Some(rf) = existing_refund {
            let rf_amt: u64 = rf.get::<i64, _>("amount_minor") as u64;
            let rf_status: String = rf.get("status");
            if rf_status == "processed" {
                tx.commit()
                    .await
                    .map_err(|e| WebhookStoreError::Database(e.to_string()))?;
                return Ok(RefundReservationOutcome::AlreadyProcessed {
                    amount_minor: rf_amt,
                });
            } else if rf_status == "pending" {
                tx.commit()
                    .await
                    .map_err(|e| WebhookStoreError::Database(e.to_string()))?;
                return Ok(RefundReservationOutcome::AlreadyReserved {
                    amount_minor: rf_amt,
                    status: rf_status,
                });
            } else {
                return Err(WebhookStoreError::Conflict(format!(
                    "Refund '{}' has already terminal status '{}'",
                    refund_id, rf_status
                )));
            }
        }

        // 3. Sum outstanding pending reservations for this payment
        let pending_sum_row = sqlx::query(
            r#"
            SELECT COALESCE(SUM(amount_minor), 0)::BIGINT as pending_sum
            FROM payment_refunds
            WHERE provider = $1 AND payment_id = $2 AND status = 'pending' AND applied_to_balance = false;
            "#,
        )
        .bind(provider)
        .bind(payment_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| WebhookStoreError::Database(e.to_string()))?;

        let pending_sum: u64 = pending_sum_row.get::<i64, _>("pending_sum") as u64;
        let available = total_amount
            .saturating_sub(refunded_amount)
            .saturating_sub(pending_sum);

        if amount_minor > available {
            return Err(WebhookStoreError::RefundExceedsBalance {
                payment_id: payment_id.to_string(),
                requested: amount_minor,
                available,
            });
        }

        // 4. Insert pending reservation into payment_refunds
        sqlx::query(
            r#"
            INSERT INTO payment_refunds (
                provider, refund_id, payment_id, amount_minor, currency, status, applied_to_balance, created_at, updated_at
            ) VALUES ($1, $2, $3, $4, $5, 'pending', false, NOW(), NOW());
            "#,
        )
        .bind(provider)
        .bind(refund_id)
        .bind(payment_id)
        .bind(amount_minor as i64)
        .bind(currency)
        .execute(&mut *tx)
        .await
        .map_err(|e| WebhookStoreError::Database(e.to_string()))?;

        tx.commit()
            .await
            .map_err(|e| WebhookStoreError::Database(e.to_string()))?;

        let remaining = available.saturating_sub(amount_minor);
        Ok(RefundReservationOutcome::Reserved {
            remaining_balance: remaining,
        })
    }

    async fn record_webhook_delivery_attempt(
        &self,
        record: &WebhookDeliveryAuditRecord,
    ) -> Result<(), WebhookStoreError> {
        self.record_delivery_audit_on_pool(
            record.merchant_id.as_deref(),
            &record.provider,
            &record.provider_event_id,
            record.payment_id.as_deref(),
            record.inbox_id,
            record.signature_verified,
            &record.processing_result,
            &record.deduplication_result,
            record.is_duplicate,
            &record.final_disposition,
            record.error_message.as_deref(),
        )
        .await?;
        Ok(())
    }

    async fn list_webhook_delivery_audits_for_payment(
        &self,
        merchant_id: &str,
        payment_id: &str,
        limit: usize,
    ) -> Result<Vec<WebhookDeliveryAuditRecord>, WebhookStoreError> {
        let clean_mid = merchant_id.trim();
        let clean_pid = payment_id.trim();
        if clean_mid.is_empty() || clean_pid.is_empty() {
            return Ok(Vec::new());
        }
        let lim = limit.clamp(1, 200) as i64;
        let rows = sqlx::query(
            r#"
            SELECT wda.delivery_id, wda.merchant_id, wda.provider, wda.provider_event_id,
                   wda.payment_id, wda.inbox_id, wda.original_delivery_id, wda.attempt_number,
                   wda.first_received_at, wda.received_at, wda.signature_verified,
                   wda.processing_result, wda.deduplication_result, wda.is_duplicate,
                   wda.final_disposition, wda.error_message
            FROM webhook_delivery_audit wda
            WHERE wda.payment_id = $1
              AND (
                  wda.merchant_id = $2
                  OR (
                      wda.merchant_id IS NULL
                      AND EXISTS (
                          SELECT 1 FROM payment_attempts pa
                          WHERE pa.merchant_id = $2
                            AND (pa.payment_reference = wda.payment_id OR pa.transaction_id = wda.payment_id)
                      )
                  )
              )
            ORDER BY wda.received_at ASC, wda.attempt_number ASC
            LIMIT $3;
            "#,
        )
        .bind(clean_pid)
        .bind(clean_mid)
        .bind(lim)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| WebhookStoreError::Database(e.to_string()))?;

        Ok(rows
            .into_iter()
            .map(|r| WebhookDeliveryAuditRecord {
                delivery_id: r.get("delivery_id"),
                merchant_id: r.get("merchant_id"),
                provider: r.get("provider"),
                provider_event_id: r.get("provider_event_id"),
                payment_id: r.get("payment_id"),
                inbox_id: r.get("inbox_id"),
                original_delivery_id: r.get("original_delivery_id"),
                attempt_number: r.get::<i32, _>("attempt_number").max(1) as u32,
                first_received_at: r.get("first_received_at"),
                received_at: r.get("received_at"),
                signature_verified: r.get("signature_verified"),
                processing_result: r.get("processing_result"),
                deduplication_result: r.get("deduplication_result"),
                is_duplicate: r.get("is_duplicate"),
                final_disposition: r.get("final_disposition"),
                error_message: r.get("error_message"),
            })
            .collect())
    }

    async fn list_webhook_delivery_audits_for_merchant(
        &self,
        merchant_id: &str,
        provider_event_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<WebhookDeliveryAuditRecord>, WebhookStoreError> {
        let clean_mid = merchant_id.trim();
        if clean_mid.is_empty() {
            return Ok(Vec::new());
        }
        let clean_event_id = provider_event_id.map(str::trim).filter(|s| !s.is_empty());
        let lim = limit.clamp(1, 200) as i64;
        let rows = sqlx::query(
            r#"
            SELECT wda.delivery_id, wda.merchant_id, wda.provider, wda.provider_event_id,
                   wda.payment_id, wda.inbox_id, wda.original_delivery_id, wda.attempt_number,
                   wda.first_received_at, wda.received_at, wda.signature_verified,
                   wda.processing_result, wda.deduplication_result, wda.is_duplicate,
                   wda.final_disposition, wda.error_message
            FROM webhook_delivery_audit wda
            WHERE (
                wda.merchant_id = $1
                OR (
                    wda.merchant_id IS NULL
                    AND wda.payment_id IS NOT NULL
                    AND EXISTS (
                        SELECT 1 FROM payment_attempts pa
                        WHERE pa.merchant_id = $1
                          AND (pa.payment_reference = wda.payment_id OR pa.transaction_id = wda.payment_id)
                    )
                )
            )
              AND ($2::text IS NULL OR wda.provider_event_id = $2)
            ORDER BY wda.received_at DESC, wda.attempt_number DESC
            LIMIT $3;
            "#,
        )
        .bind(clean_mid)
        .bind(clean_event_id)
        .bind(lim)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| WebhookStoreError::Database(e.to_string()))?;

        Ok(rows
            .into_iter()
            .map(|r| WebhookDeliveryAuditRecord {
                delivery_id: r.get("delivery_id"),
                merchant_id: r.get("merchant_id"),
                provider: r.get("provider"),
                provider_event_id: r.get("provider_event_id"),
                payment_id: r.get("payment_id"),
                inbox_id: r.get("inbox_id"),
                original_delivery_id: r.get("original_delivery_id"),
                attempt_number: r.get::<i32, _>("attempt_number").max(1) as u32,
                first_received_at: r.get("first_received_at"),
                received_at: r.get("received_at"),
                signature_verified: r.get("signature_verified"),
                processing_result: r.get("processing_result"),
                deduplication_result: r.get("deduplication_result"),
                is_duplicate: r.get("is_duplicate"),
                final_disposition: r.get("final_disposition"),
                error_message: r.get("error_message"),
            })
            .collect())
    }
}

#[derive(Debug, Clone)]
pub struct InMemoryRefundEntry {
    pub provider: String,
    pub refund_id: String,
    pub payment_id: String,
    pub amount_minor: u64,
    pub currency: String,
    pub status: String,
    pub applied_to_balance: bool,
}

/// Thread-safe in-memory implementation of WebhookStore for unit testing.
/// Replicates exact same unique constraint, concurrency coordination,
/// row locking, and rollback semantics without needing PostgreSQL running.
#[derive(Clone, Default)]
pub struct InMemoryWebhookStore {
    inbox: Arc<parking_lot::Mutex<HashMap<(String, String), WebhookInboxRecord>>>,
    payments: Arc<parking_lot::Mutex<HashMap<String, PaymentEntity>>>,
    refunds: Arc<parking_lot::Mutex<HashMap<(String, String), InMemoryRefundEntry>>>,
    next_id: Arc<parking_lot::Mutex<i64>>,
    attempts: Arc<parking_lot::Mutex<HashMap<String, PaymentAttemptRecord>>>,
    order_index: Arc<parking_lot::Mutex<HashMap<String, String>>>,
    delivery_audits: Arc<parking_lot::Mutex<Vec<WebhookDeliveryAuditRecord>>>,
}

impl InMemoryWebhookStore {
    pub fn new() -> Self {
        Self {
            inbox: Arc::new(parking_lot::Mutex::new(HashMap::new())),
            payments: Arc::new(parking_lot::Mutex::new(HashMap::new())),
            refunds: Arc::new(parking_lot::Mutex::new(HashMap::new())),
            next_id: Arc::new(parking_lot::Mutex::new(1)),
            attempts: Arc::new(parking_lot::Mutex::new(HashMap::new())),
            order_index: Arc::new(parking_lot::Mutex::new(HashMap::new())),
            delivery_audits: Arc::new(parking_lot::Mutex::new(Vec::new())),
        }
    }

    fn resolve_in_memory_merchant_id(&self, provider: &str, payment_id: &str) -> Option<String> {
        let attempts_guard = self.attempts.lock();
        attempts_guard
            .values()
            .find(|a| {
                a.provider.eq_ignore_ascii_case(provider)
                    && (a.payment_reference.as_deref() == Some(payment_id)
                        || a.transaction_id == payment_id)
            })
            .map(|a| a.merchant_id.clone())
    }

    #[allow(clippy::too_many_arguments)]
    fn record_in_memory_delivery_audit(
        &self,
        merchant_id_override: Option<&str>,
        provider: &str,
        provider_event_id: &str,
        payment_id: Option<&str>,
        inbox_id: Option<i64>,
        signature_verified: bool,
        processing_result: &str,
        deduplication_result: &str,
        is_duplicate: bool,
        final_disposition: &str,
        error_message: Option<&str>,
    ) {
        // For unverified delivery records, untrusted payment lookup must never establish merchant identity
        let merchant_id = match merchant_id_override {
            Some(mid) if !mid.trim().is_empty() => Some(mid.trim().to_string()),
            _ => {
                if signature_verified {
                    payment_id.and_then(|pid| self.resolve_in_memory_merchant_id(provider, pid))
                } else {
                    None
                }
            }
        };
        let payment_id = payment_id.map(str::to_string);

        let mut guard = self.delivery_audits.lock();
        let now = Utc::now();
        let (original_delivery_id, first_received_at, attempt_number, is_dup) =
            if signature_verified {
                let existing_for_event: Vec<&WebhookDeliveryAuditRecord> = guard
                    .iter()
                    .filter(|r| {
                        r.provider == provider
                            && r.provider_event_id == provider_event_id
                            && r.signature_verified
                    })
                    .collect();
                if let Some(first) = existing_for_event.first() {
                    let max_attempt = existing_for_event
                        .iter()
                        .map(|r| r.attempt_number)
                        .max()
                        .unwrap_or(1);
                    (
                        Some(first.delivery_id.clone()),
                        first.first_received_at,
                        max_attempt + 1,
                        is_duplicate || (max_attempt + 1) > 1,
                    )
                } else {
                    (None, now, 1, is_duplicate)
                }
            } else {
                // Unverified delivery records must not participate in duplicate chains or front-run legitimate deliveries
                (None, now, 1, false)
            };
        guard.push(WebhookDeliveryAuditRecord {
            delivery_id: format!("dlv_{}", uuid::Uuid::new_v4().simple()),
            merchant_id,
            provider: provider.to_string(),
            provider_event_id: provider_event_id.to_string(),
            payment_id,
            inbox_id,
            original_delivery_id,
            attempt_number,
            first_received_at,
            received_at: now,
            signature_verified,
            processing_result: processing_result.to_string(),
            deduplication_result: deduplication_result.to_string(),
            is_duplicate: is_dup,
            final_disposition: final_disposition.to_string(),
            error_message: error_message.map(str::to_string),
        });
    }

    fn reconcile_in_memory_unapplied_refunds(
        store: &Self,
        provider: &str,
        payment_id: &str,
        payment_entity: &mut PaymentEntity,
    ) {
        let unapplied_keys: Vec<(String, String)> = {
            let inbox_guard = store.inbox.lock();
            let mut keys: Vec<((String, String), i64)> = inbox_guard
                .iter()
                .filter(|((prov, _), rec)| {
                    prov == provider
                        && rec.payment_id.as_deref() == Some(payment_id)
                        && rec.status == WebhookStatus::Unapplied
                })
                .map(|(k, rec)| (k.clone(), rec.id))
                .collect();
            keys.sort_by_key(|(_, id)| *id);
            keys.into_iter().map(|(k, _)| k).collect()
        };

        for key in unapplied_keys {
            let (u_event_id, u_event_type_str, u_refund_id_opt, u_payload) = {
                let inbox_guard = store.inbox.lock();
                match inbox_guard.get(&key) {
                    Some(rec) => (
                        rec.provider_event_id.clone(),
                        rec.event_type.clone(),
                        rec.refund_id.clone(),
                        rec.payload.clone(),
                    ),
                    None => continue,
                }
            };

            let u_event_type = match parse_event_type(&u_event_type_str) {
                Some(t) => t,
                None => {
                    let mut inbox_guard = store.inbox.lock();
                    if let Some(rec) = inbox_guard.get_mut(&key) {
                        rec.status = WebhookStatus::Failed;
                        rec.error_message =
                            Some(format!("Unknown event type: {}", u_event_type_str));
                        rec.processed_at = Some(Utc::now());
                    }
                    continue;
                }
            };

            let refund_id_str = u_refund_id_opt
                .or_else(|| {
                    u_payload
                        .pointer("/payload/refund/entity/id")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                })
                .or_else(|| {
                    u_payload
                        .get("refund_id")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                });

            let refund_entry_opt = {
                let refunds_guard = store.refunds.lock();
                if let Some(ref rid) = refund_id_str {
                    refunds_guard
                        .get(&(provider.to_string(), rid.clone()))
                        .cloned()
                } else {
                    refunds_guard
                        .values()
                        .find(|r| {
                            r.provider == provider
                                && r.payment_id == payment_id
                                && !r.applied_to_balance
                        })
                        .cloned()
                }
            };

            let (r_id, r_amount, r_currency, r_event_status, cur_status, cur_applied) =
                match refund_entry_opt {
                    Some(entry) => {
                        let evt_st = u_payload
                            .pointer("/payload/refund/entity/status")
                            .and_then(|v| v.as_str())
                            .unwrap_or(match u_event_type {
                                PaymentEventType::RefundProcessed => "processed",
                                PaymentEventType::RefundFailed => "failed",
                                _ => "pending",
                            })
                            .to_string();
                        (
                            entry.refund_id,
                            entry.amount_minor,
                            entry.currency,
                            evt_st,
                            Some(entry.status),
                            entry.applied_to_balance,
                        )
                    }
                    None => {
                        let rid =
                            refund_id_str.unwrap_or_else(|| format!("rfnd_recon_{}", u_event_id));
                        let amt = u_payload
                            .pointer("/payload/refund/entity/amount")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0);
                        let curr = u_payload
                            .pointer("/payload/refund/entity/currency")
                            .and_then(|v| v.as_str())
                            .unwrap_or(&payment_entity.currency)
                            .to_string();
                        let evt_st = u_payload
                            .pointer("/payload/refund/entity/status")
                            .and_then(|v| v.as_str())
                            .unwrap_or(match u_event_type {
                                PaymentEventType::RefundProcessed => "processed",
                                PaymentEventType::RefundFailed => "failed",
                                _ => "pending",
                            })
                            .to_string();
                        (rid, amt, curr, evt_st, None, false)
                    }
                };

            if r_currency != payment_entity.currency {
                let mut inbox_guard = store.inbox.lock();
                if let Some(rec) = inbox_guard.get_mut(&key) {
                    rec.status = WebhookStatus::Failed;
                    rec.error_message = Some(format!(
                        "Reconciliation failed: Refund '{}' currency '{}' mismatches payment currency '{}'",
                        r_id, r_currency, payment_entity.currency
                    ));
                    rec.processed_at = Some(Utc::now());
                }
                continue;
            }

            match payment_entity.apply_event_with_refund(
                &u_event_id,
                &u_event_type,
                Some(r_amount),
                Some(&r_id),
                Some(&r_event_status),
            ) {
                Ok(_) => {
                    if let Some(rf_entity) =
                        payment_entity.refunds.iter().find(|r| r.refund_id == r_id)
                    {
                        let resolved_status = match cur_status {
                            Some(ref cs) => resolve_refund_status_precedence(cs, &rf_entity.status),
                            None => rf_entity.status.as_str(),
                        };
                        let resolved_applied = cur_applied || rf_entity.applied_to_balance;

                        let mut refunds_guard = store.refunds.lock();
                        refunds_guard.insert(
                            (provider.to_string(), r_id.clone()),
                            InMemoryRefundEntry {
                                provider: provider.to_string(),
                                refund_id: r_id.clone(),
                                payment_id: payment_id.to_string(),
                                amount_minor: rf_entity.amount_minor,
                                currency: rf_entity.currency.clone(),
                                status: resolved_status.to_string(),
                                applied_to_balance: resolved_applied,
                            },
                        );
                    }

                    let mut inbox_guard = store.inbox.lock();
                    if let Some(rec) = inbox_guard.get_mut(&key) {
                        rec.status = WebhookStatus::Processed;
                        rec.error_message = None;
                        rec.processed_at = Some(Utc::now());
                    }
                }
                Err(e) => {
                    let mut inbox_guard = store.inbox.lock();
                    if let Some(rec) = inbox_guard.get_mut(&key) {
                        rec.status = WebhookStatus::Failed;
                        rec.error_message = Some(format!("Reconciliation failed: {}", e));
                        rec.processed_at = Some(Utc::now());
                    }
                }
            }
        }

        // 2. Also check if there are unapplied refunds in store.refunds not tracked by unapplied inbox
        let unapplied_refunds: Vec<InMemoryRefundEntry> = {
            let refunds_guard = store.refunds.lock();
            refunds_guard
                .values()
                .filter(|r| {
                    r.provider == provider && r.payment_id == payment_id && !r.applied_to_balance
                })
                .cloned()
                .collect()
        };

        for entry in unapplied_refunds {
            if payment_entity
                .refunds
                .iter()
                .any(|r| r.refund_id == entry.refund_id && r.applied_to_balance)
            {
                continue;
            }
            if entry.currency != payment_entity.currency {
                continue;
            }

            let synthetic_event_id = format!("recon_{}", entry.refund_id);
            let evt_type = match entry.status.as_str() {
                "processed" => PaymentEventType::RefundProcessed,
                "failed" => PaymentEventType::RefundFailed,
                _ => PaymentEventType::RefundCreated,
            };

            if payment_entity
                .apply_event_with_refund(
                    &synthetic_event_id,
                    &evt_type,
                    Some(entry.amount_minor),
                    Some(&entry.refund_id),
                    Some(&entry.status),
                )
                .is_ok()
            {
                if let Some(rf_entity) = payment_entity
                    .refunds
                    .iter()
                    .find(|r| r.refund_id == entry.refund_id)
                {
                    let resolved_status =
                        resolve_refund_status_precedence(&entry.status, &rf_entity.status);
                    let resolved_applied = entry.applied_to_balance || rf_entity.applied_to_balance;

                    let mut refunds_guard = store.refunds.lock();
                    refunds_guard.insert(
                        (provider.to_string(), entry.refund_id.clone()),
                        InMemoryRefundEntry {
                            provider: provider.to_string(),
                            refund_id: entry.refund_id.clone(),
                            payment_id: payment_id.to_string(),
                            amount_minor: rf_entity.amount_minor,
                            currency: rf_entity.currency.clone(),
                            status: resolved_status.to_string(),
                            applied_to_balance: resolved_applied,
                        },
                    );
                }
            }
        }
    }

    async fn process_webhook_event_in_memory_inner(
        &self,
        params: &WebhookEventParams<'_>,
    ) -> Result<WebhookProcessingResult, WebhookStoreError> {
        let provider = params.provider;
        let provider_event_id = params.provider_event_id;
        let event_type = params.event_type.clone();
        let payment_id = params.payment_id;
        let amount_minor = params.amount_minor;
        let currency = params.currency;
        let refund_id = params.refund_id;
        let refund_amount_minor = params.refund_amount_minor;
        let refund_status = params.refund_status;
        let payload = params.payload;
        let key = (provider.to_string(), provider_event_id.to_string());

        let mut inbox_guard = self.inbox.lock();
        if let Some(existing) = inbox_guard.get_mut(&key) {
            if let Some(ref pid) = existing.payment_id {
                if pid != payment_id {
                    return Err(WebhookStoreError::Mismatch(format!(
                        "Payment ID mismatch for event '{}': expected '{}', received '{}'",
                        provider_event_id, pid, payment_id
                    )));
                }
            }

            let expected_event_type_str = format!("{:?}", event_type);
            if existing.event_type != expected_event_type_str {
                return Err(WebhookStoreError::Mismatch(format!(
                    "Event type mismatch for duplicate event '{}': expected '{}', received '{}'",
                    provider_event_id, existing.event_type, expected_event_type_str
                )));
            }

            if existing.payload != *payload {
                return Err(WebhookStoreError::Mismatch(format!(
                    "Payload mismatch for duplicate event '{}'",
                    provider_event_id
                )));
            }

            match existing.status {
                WebhookStatus::Processed => {
                    return Ok(WebhookProcessingResult::AlreadyProcessed {
                        inbox_id: existing.id,
                        provider: provider.to_string(),
                        provider_event_id: provider_event_id.to_string(),
                        payment_id: existing
                            .payment_id
                            .clone()
                            .unwrap_or_else(|| payment_id.to_string()),
                        processed_at: existing.processed_at,
                    });
                }
                WebhookStatus::Pending => {
                    return Ok(WebhookProcessingResult::InFlight {
                        inbox_id: existing.id,
                        provider: provider.to_string(),
                        provider_event_id: provider_event_id.to_string(),
                    });
                }
                WebhookStatus::Unapplied => {
                    // Check whether the payment record has arrived since the unapplied refund was recorded
                    let payments_guard = self.payments.lock();
                    let payment_exists = payments_guard.contains_key(payment_id);
                    drop(payments_guard);

                    if !payment_exists {
                        return Ok(WebhookProcessingResult::Unapplied {
                            inbox_id: existing.id,
                            provider: provider.to_string(),
                            provider_event_id: provider_event_id.to_string(),
                            payment_id: existing
                                .payment_id
                                .clone()
                                .unwrap_or_else(|| payment_id.to_string()),
                            reason: "Financial refund event already recorded without authoritative payment record; pending reconciliation".to_string(),
                        });
                    }

                    // Payment now exists! Safely claim the unapplied inbox record to process the transition
                    existing.status = WebhookStatus::Pending;
                    existing.error_message = None;
                }
                WebhookStatus::Failed => {
                    // Safe retry: claim it by setting to Pending
                    existing.status = WebhookStatus::Pending;
                    existing.error_message = None;
                    existing.received_at = Utc::now();
                }
            }
        } else {
            let mut id_guard = self.next_id.lock();
            let new_id = *id_guard;
            *id_guard += 1;

            let record = WebhookInboxRecord {
                id: new_id,
                provider: provider.to_string(),
                provider_event_id: provider_event_id.to_string(),
                event_type: format!("{:?}", event_type),
                payment_id: Some(payment_id.to_string()),
                refund_id: refund_id.map(|s| s.to_string()),
                payload: payload.clone(),
                status: WebhookStatus::Pending,
                error_message: None,
                received_at: Utc::now(),
                processed_at: None,
            };
            inbox_guard.insert(key.clone(), record);
        }

        let inbox_id = inbox_guard.get(&key).unwrap().id;
        drop(inbox_guard);

        // Validate refund event status upfront before state mutations
        if esa_core::payment_state::is_refund_event(&event_type) {
            if let Err(err) = esa_core::payment_state::validate_refund_event_status(
                &event_type,
                refund_id,
                refund_status,
            ) {
                let mut inbox_guard = self.inbox.lock();
                if let Some(record) = inbox_guard.get_mut(&key) {
                    record.status = WebhookStatus::Failed;
                    record.error_message = Some(err.to_string());
                }
                return Err(WebhookStoreError::PaymentState(err));
            }
        }

        // Check refund ID consistency across store scoped by (provider, refund_id)
        let mut created_refund_reservation = false;
        if let Some(r_id) = refund_id {
            let clean_r_id = r_id.trim();
            if !clean_r_id.is_empty() {
                let refund_key = (provider.to_string(), clean_r_id.to_string());
                let mut refunds_guard = self.refunds.lock();
                if let Some(entry) = refunds_guard.get_mut(&refund_key) {
                    if entry.payment_id != payment_id {
                        let err_msg = format!(
                            "Refund '{}' payment ID mismatch: existing '{}', received '{}'",
                            clean_r_id, entry.payment_id, payment_id
                        );
                        let mut inbox_guard = self.inbox.lock();
                        if let Some(record) = inbox_guard.get_mut(&key) {
                            record.status = WebhookStatus::Failed;
                            record.error_message = Some(err_msg.clone());
                        }
                        return Err(WebhookStoreError::Mismatch(err_msg));
                    }

                    if entry.currency != currency {
                        let err_msg = format!(
                            "Refund '{}' currency mismatch: existing '{}', received '{}'",
                            clean_r_id, entry.currency, currency
                        );
                        let mut inbox_guard = self.inbox.lock();
                        if let Some(record) = inbox_guard.get_mut(&key) {
                            record.status = WebhookStatus::Failed;
                            record.error_message = Some(err_msg.clone());
                        }
                        return Err(WebhookStoreError::Mismatch(err_msg));
                    }

                    if let Some(ramt) = refund_amount_minor {
                        if entry.amount_minor != ramt {
                            let err_msg = format!(
                                "Refund '{}' amount mismatch: existing {} minor units, received {} minor units",
                                clean_r_id, entry.amount_minor, ramt
                            );
                            let mut inbox_guard = self.inbox.lock();
                            if let Some(record) = inbox_guard.get_mut(&key) {
                                record.status = WebhookStatus::Failed;
                                record.error_message = Some(err_msg.clone());
                            }
                            return Err(WebhookStoreError::Mismatch(err_msg));
                        }
                    }

                    // Update status if provided, preserving status precedence rules (processed cannot be downgraded)
                    let actual_incoming_status = refund_status.unwrap_or(match event_type {
                        PaymentEventType::RefundProcessed => "processed",
                        PaymentEventType::RefundFailed => "failed",
                        _ => "pending",
                    });
                    entry.status =
                        resolve_refund_status_precedence(&entry.status, actual_incoming_status)
                            .to_string();
                } else if event_type != PaymentEventType::RefundSpeedChanged {
                    // Atomically reserve the (provider, refund_id) to serialize concurrent requests for different payments
                    let initial_status = refund_status.unwrap_or(match event_type {
                        PaymentEventType::RefundProcessed => "processed",
                        PaymentEventType::RefundFailed => "failed",
                        _ => "pending",
                    });
                    refunds_guard.insert(
                        refund_key.clone(),
                        InMemoryRefundEntry {
                            provider: provider.to_string(),
                            refund_id: clean_r_id.to_string(),
                            payment_id: payment_id.to_string(),
                            amount_minor: refund_amount_minor.unwrap_or(amount_minor),
                            currency: currency.to_string(),
                            status: initial_status.to_string(),
                            applied_to_balance: false,
                        },
                    );
                    created_refund_reservation = true;
                }
            }
        }

        // Transition payment entity with strict mismatch validation
        let mut payments_guard = self.payments.lock();
        let mut payment_entity = if let Some(existing) = payments_guard.get(payment_id) {
            if existing.currency != currency {
                let err_msg = format!(
                    "Currency mismatch for payment '{}': expected '{}', received '{}'",
                    payment_id, existing.currency, currency
                );
                let mut inbox_guard = self.inbox.lock();
                if let Some(record) = inbox_guard.get_mut(&key) {
                    record.status = WebhookStatus::Failed;
                    record.error_message = Some(err_msg.clone());
                }
                return Err(WebhookStoreError::Mismatch(err_msg));
            }

            let amount_matches = if event_type == PaymentEventType::RefundSpeedChanged {
                true
            } else if refund_amount_minor.is_some() {
                amount_minor == existing.amount_minor
                    || amount_minor == 0
                    || Some(amount_minor) == refund_amount_minor
            } else {
                amount_minor == existing.amount_minor
            };

            if !amount_matches {
                let err_msg = format!(
                    "Amount mismatch for payment '{}': expected {} minor units, received {} minor units",
                    payment_id, existing.amount_minor, amount_minor
                );
                let mut inbox_guard = self.inbox.lock();
                if let Some(record) = inbox_guard.get_mut(&key) {
                    record.status = WebhookStatus::Failed;
                    record.error_message = Some(err_msg.clone());
                }
                return Err(WebhookStoreError::Mismatch(err_msg));
            }

            existing.clone()
        } else {
            if event_type == PaymentEventType::RefundSpeedChanged {
                let mut inbox_guard = self.inbox.lock();
                if let Some(record) = inbox_guard.get_mut(&key) {
                    record.status = WebhookStatus::Processed;
                    record.processed_at = Some(Utc::now());
                }
                return Ok(WebhookProcessingResult::MetadataRecorded {
                    inbox_id,
                    provider: provider.to_string(),
                    provider_event_id: provider_event_id.to_string(),
                    payment_id: payment_id.to_string(),
                    reason: "Metadata-only speed change event recorded for unknown payment; no payment or refund record fabricated"
                        .to_string(),
                });
            }

            if esa_core::payment_state::is_refund_event(&event_type) {
                // Legitimate financial refund arrived before payment capture!
                // 1. Do NOT fabricate an authoritative payment record.
                // 2. Preserve enough validated information in refunds with applied_to_balance = false.
                if let Some(r_id) = refund_id {
                    let clean_r_id = r_id.trim();
                    if !clean_r_id.is_empty() {
                        let actual_status = refund_status.unwrap_or(match event_type {
                            PaymentEventType::RefundProcessed => "processed",
                            PaymentEventType::RefundFailed => "failed",
                            _ => "pending",
                        });
                        let refund_key = (provider.to_string(), clean_r_id.to_string());
                        let mut refunds_guard = self.refunds.lock();
                        let ref_amt = refund_amount_minor.unwrap_or(amount_minor);
                        if let Some(existing_rf) = refunds_guard.get_mut(&refund_key) {
                            let target_status = resolve_refund_status_precedence(
                                &existing_rf.status,
                                actual_status,
                            );
                            existing_rf.status = target_status.to_string();
                        } else {
                            refunds_guard.insert(
                                refund_key,
                                InMemoryRefundEntry {
                                    provider: provider.to_string(),
                                    refund_id: clean_r_id.to_string(),
                                    payment_id: payment_id.to_string(),
                                    amount_minor: ref_amt,
                                    currency: currency.to_string(),
                                    status: actual_status.to_string(),
                                    applied_to_balance: false,
                                },
                            );
                        }
                    }
                }

                // 3. Mark webhook_inbox as unapplied lifecycle state
                let mut inbox_guard = self.inbox.lock();
                if let Some(record) = inbox_guard.get_mut(&key) {
                    record.status = WebhookStatus::Unapplied;
                    record.processed_at = Some(Utc::now());
                }

                return Ok(WebhookProcessingResult::Unapplied {
                    inbox_id,
                    provider: provider.to_string(),
                    provider_event_id: provider_event_id.to_string(),
                    payment_id: payment_id.to_string(),
                    reason: "Financial refund event safely recorded without authoritative payment record; pending reconciliation".to_string(),
                });
            }

            PaymentEntity::new(payment_id.to_string(), amount_minor, currency.to_string())
        };

        let transition = match payment_entity.apply_event_with_refund(
            provider_event_id,
            &event_type,
            refund_amount_minor,
            refund_id,
            refund_status,
        ) {
            Ok(t) => t,
            Err(err) => {
                if created_refund_reservation {
                    if let Some(r_id) = refund_id {
                        let clean_r_id = r_id.trim();
                        let refund_key = (provider.to_string(), clean_r_id.to_string());
                        let mut refunds_guard = self.refunds.lock();
                        refunds_guard.remove(&refund_key);
                    }
                }
                let mut inbox_guard = self.inbox.lock();
                if let Some(record) = inbox_guard.get_mut(&key) {
                    record.status = WebhookStatus::Failed;
                    record.error_message = Some(err.to_string());
                }
                return Err(WebhookStoreError::PaymentState(err));
            }
        };

        // Automatic Reconciliation of unapplied refunds triggered by capture
        if payment_entity.state == PaymentState::Captured
            || payment_entity.state == PaymentState::PartiallyRefunded
            || event_type == PaymentEventType::PaymentCaptured
            || event_type == PaymentEventType::OrderPaid
        {
            Self::reconcile_in_memory_unapplied_refunds(
                self,
                provider,
                payment_id,
                &mut payment_entity,
            );
        }

        payments_guard.insert(payment_id.to_string(), payment_entity.clone());
        drop(payments_guard);

        // Update refund tracker from authoritative payment_entity
        if let Some(r_id) = refund_id {
            let clean_r_id = r_id.trim();
            if !clean_r_id.is_empty() {
                let refund_key = (provider.to_string(), clean_r_id.to_string());
                let mut refunds_guard = self.refunds.lock();
                if let Some(rf_entity) = payment_entity
                    .refunds
                    .iter()
                    .find(|r| r.refund_id == clean_r_id)
                {
                    refunds_guard.insert(
                        refund_key,
                        InMemoryRefundEntry {
                            provider: provider.to_string(),
                            refund_id: clean_r_id.to_string(),
                            payment_id: payment_id.to_string(),
                            amount_minor: rf_entity.amount_minor,
                            currency: rf_entity.currency.clone(),
                            status: rf_entity.status.clone(),
                            applied_to_balance: rf_entity.applied_to_balance,
                        },
                    );
                } else if created_refund_reservation {
                    refunds_guard.remove(&refund_key);
                }
            }
        }

        // Mark inbox as processed
        let mut inbox_guard = self.inbox.lock();
        if let Some(record) = inbox_guard.get_mut(&key) {
            record.status = WebhookStatus::Processed;
            record.processed_at = Some(Utc::now());
        }

        Ok(WebhookProcessingResult::Applied {
            inbox_id,
            provider: provider.to_string(),
            provider_event_id: provider_event_id.to_string(),
            payment_id: payment_id.to_string(),
            transition,
            payment: payment_entity,
        })
    }
}

#[async_trait]
impl WebhookStore for InMemoryWebhookStore {
    async fn process_webhook_event(
        &self,
        params: &WebhookEventParams<'_>,
    ) -> Result<WebhookProcessingResult, WebhookStoreError> {
        let res = self.process_webhook_event_in_memory_inner(params).await;
        match &res {
            Ok(WebhookProcessingResult::Applied {
                inbox_id,
                payment_id,
                ..
            }) => {
                self.record_in_memory_delivery_audit(
                    None,
                    params.provider,
                    params.provider_event_id,
                    Some(payment_id.as_str()),
                    Some(*inbox_id),
                    true,
                    "applied",
                    "unique_accepted",
                    false,
                    "accepted",
                    None,
                );
            }
            Ok(WebhookProcessingResult::AlreadyProcessed {
                inbox_id,
                payment_id,
                ..
            }) => {
                self.record_in_memory_delivery_audit(
                    None,
                    params.provider,
                    params.provider_event_id,
                    Some(payment_id.as_str()),
                    Some(*inbox_id),
                    true,
                    "already_processed",
                    "duplicate_suppressed",
                    true,
                    "deduplicated_noop",
                    None,
                );
            }
            Ok(WebhookProcessingResult::InFlight { inbox_id, .. }) => {
                self.record_in_memory_delivery_audit(
                    None,
                    params.provider,
                    params.provider_event_id,
                    Some(params.payment_id),
                    Some(*inbox_id),
                    true,
                    "in_flight",
                    "in_flight_suppressed",
                    true,
                    "in_flight_deferred",
                    None,
                );
            }
            Ok(WebhookProcessingResult::MetadataRecorded {
                inbox_id,
                payment_id,
                ..
            }) => {
                self.record_in_memory_delivery_audit(
                    None,
                    params.provider,
                    params.provider_event_id,
                    Some(payment_id.as_str()),
                    Some(*inbox_id),
                    true,
                    "metadata_recorded",
                    "unique_accepted",
                    false,
                    "accepted",
                    None,
                );
            }
            Ok(WebhookProcessingResult::Unapplied {
                inbox_id,
                payment_id,
                ..
            }) => {
                let is_dup = {
                    let guard = self.delivery_audits.lock();
                    guard.iter().any(|r| {
                        r.provider == params.provider
                            && r.provider_event_id == params.provider_event_id
                    })
                };
                self.record_in_memory_delivery_audit(
                    None,
                    params.provider,
                    params.provider_event_id,
                    Some(payment_id.as_str()),
                    Some(*inbox_id),
                    true,
                    "unapplied",
                    if is_dup {
                        "duplicate_suppressed"
                    } else {
                        "unique_accepted"
                    },
                    is_dup,
                    "unapplied_pending",
                    None,
                );
            }
            Err(err) => {
                let err_str = err.to_string();
                self.record_in_memory_delivery_audit(
                    None,
                    params.provider,
                    params.provider_event_id,
                    Some(params.payment_id),
                    None,
                    true,
                    "error",
                    "not_applicable",
                    false,
                    "failed",
                    Some(&err_str),
                );
            }
        }
        res
    }

    async fn get_inbox_record(
        &self,
        provider: &str,
        provider_event_id: &str,
    ) -> Result<Option<WebhookInboxRecord>, WebhookStoreError> {
        let key = (provider.to_string(), provider_event_id.to_string());
        let guard = self.inbox.lock();
        Ok(guard.get(&key).cloned())
    }

    async fn get_payment_record(
        &self,
        payment_id: &str,
    ) -> Result<Option<PaymentEntity>, WebhookStoreError> {
        let guard = self.payments.lock();
        Ok(guard.get(payment_id).cloned())
    }

    async fn get_refund_record(
        &self,
        provider: &str,
        refund_id: &str,
    ) -> Result<Option<RefundRecord>, WebhookStoreError> {
        let refunds_guard = self.refunds.lock();
        Ok(refunds_guard
            .get(&(provider.to_string(), refund_id.to_string()))
            .map(|e| RefundRecord {
                provider: e.provider.clone(),
                refund_id: e.refund_id.clone(),
                payment_id: e.payment_id.clone(),
                amount_minor: e.amount_minor,
                currency: e.currency.clone(),
                status: e.status.clone(),
                applied_to_balance: e.applied_to_balance,
            }))
    }

    async fn record_payment_attempt(
        &self,
        attempt: &PaymentAttemptRecord,
    ) -> Result<(), WebhookStoreError> {
        let mut guard = self.attempts.lock();
        if let Some(existing) = guard.get(&attempt.transaction_id) {
            if existing.merchant_id != attempt.merchant_id
                || existing.provider != attempt.provider
                || existing.amount_minor != attempt.amount_minor
                || existing.currency != attempt.currency
            {
                return Err(WebhookStoreError::Conflict(format!(
                    "Payment attempt {} immutable identity conflict: existing (merchant: {}, provider: {}, amount: {}, currency: {}) vs incoming (merchant: {}, provider: {}, amount: {}, currency: {})",
                    attempt.transaction_id, existing.merchant_id, existing.provider, existing.amount_minor, existing.currency,
                    attempt.merchant_id, attempt.provider, attempt.amount_minor, attempt.currency
                )));
            }
            let mut updated = existing.clone();
            if updated.provider_order_id.is_none() {
                updated.provider_order_id = attempt.provider_order_id.clone();
            }
            if updated.payment_reference.is_none() {
                updated.payment_reference = attempt.payment_reference.clone();
            }
            updated.state = attempt.state.clone();
            updated.updated_at = Utc::now();
            guard.insert(attempt.transaction_id.clone(), updated);
        } else {
            guard.insert(attempt.transaction_id.clone(), attempt.clone());
        }
        if let Some(order_id) = &attempt.provider_order_id {
            let mut idx_guard = self.order_index.lock();
            idx_guard.insert(order_id.clone(), attempt.transaction_id.clone());
        }
        Ok(())
    }

    async fn get_payment_attempt_for_provider(
        &self,
        provider: &str,
        id_or_order_id: &str,
    ) -> Result<Option<PaymentAttemptRecord>, WebhookStoreError> {
        let guard = self.attempts.lock();
        for attempt in guard.values() {
            if attempt.provider == provider
                && (attempt.transaction_id == id_or_order_id
                    || attempt.provider_order_id.as_deref() == Some(id_or_order_id)
                    || attempt.payment_reference.as_deref() == Some(id_or_order_id))
            {
                return Ok(Some(attempt.clone()));
            }
        }
        Ok(None)
    }

    async fn reserve_refund(
        &self,
        provider: &str,
        payment_id: &str,
        refund_id: &str,
        amount_minor: u64,
        currency: &str,
    ) -> Result<RefundReservationOutcome, WebhookStoreError> {
        if amount_minor == 0 {
            return Err(WebhookStoreError::PaymentState(
                PaymentError::ZeroRefundAmount {
                    payment_id: payment_id.to_string(),
                },
            ));
        }

        let payments_guard = self.payments.lock();
        let mut refunds_guard = self.refunds.lock();

        let payment = payments_guard.get(payment_id).ok_or_else(|| {
            WebhookStoreError::PaymentNotFound(format!(
                "No payment record found for '{}'",
                payment_id
            ))
        })?;

        if payment.state != PaymentState::Captured
            && payment.state != PaymentState::PartiallyRefunded
        {
            return Err(WebhookStoreError::InvalidState(format!(
                "Cannot refund payment in state '{:?}'; payment must be Captured or PartiallyRefunded",
                payment.state
            )));
        }

        if !payment.currency.eq_ignore_ascii_case(currency) {
            return Err(WebhookStoreError::Mismatch(format!(
                "Currency mismatch for refund {}: payment is {} but refund requested {}",
                refund_id, payment.currency, currency
            )));
        }

        let refund_key = (provider.to_string(), refund_id.to_string());
        if let Some(existing) = refunds_guard.get(&refund_key) {
            if existing.status == "processed" {
                return Ok(RefundReservationOutcome::AlreadyProcessed {
                    amount_minor: existing.amount_minor,
                });
            } else if existing.status == "pending" {
                return Ok(RefundReservationOutcome::AlreadyReserved {
                    amount_minor: existing.amount_minor,
                    status: existing.status.clone(),
                });
            } else {
                return Err(WebhookStoreError::Conflict(format!(
                    "Refund '{}' has already terminal status '{}'",
                    refund_id, existing.status
                )));
            }
        }

        // Sum outstanding pending reservations for this payment
        let pending_sum: u64 = refunds_guard
            .values()
            .filter(|r| {
                r.provider == provider
                    && r.payment_id == payment_id
                    && r.status == "pending"
                    && !r.applied_to_balance
            })
            .map(|r| r.amount_minor)
            .sum();

        let available = payment
            .amount_minor
            .saturating_sub(payment.refunded_amount_minor)
            .saturating_sub(pending_sum);

        if amount_minor > available {
            return Err(WebhookStoreError::RefundExceedsBalance {
                payment_id: payment_id.to_string(),
                requested: amount_minor,
                available,
            });
        }

        refunds_guard.insert(
            refund_key,
            InMemoryRefundEntry {
                provider: provider.to_string(),
                refund_id: refund_id.to_string(),
                payment_id: payment_id.to_string(),
                amount_minor,
                currency: currency.to_string(),
                status: "pending".to_string(),
                applied_to_balance: false,
            },
        );

        let remaining = available.saturating_sub(amount_minor);
        Ok(RefundReservationOutcome::Reserved {
            remaining_balance: remaining,
        })
    }

    async fn get_payment_attempt(
        &self,
        id_or_order_id: &str,
    ) -> Result<Option<PaymentAttemptRecord>, WebhookStoreError> {
        let guard = self.attempts.lock();
        if let Some(attempt) = guard.get(id_or_order_id) {
            return Ok(Some(attempt.clone()));
        }
        let idx_guard = self.order_index.lock();
        if let Some(tx_id) = idx_guard.get(id_or_order_id) {
            return Ok(guard.get(tx_id).cloned());
        }
        if let Some(attempt) = guard
            .values()
            .find(|a| a.payment_reference.as_deref() == Some(id_or_order_id))
        {
            return Ok(Some(attempt.clone()));
        }
        Ok(None)
    }

    async fn update_payment_attempt_state(
        &self,
        transaction_id: &str,
        state: &str,
        payment_reference: Option<&str>,
    ) -> Result<(), WebhookStoreError> {
        let mut guard = self.attempts.lock();
        let target_id = if guard.contains_key(transaction_id) {
            Some(transaction_id.to_string())
        } else {
            let idx_guard = self.order_index.lock();
            idx_guard.get(transaction_id).cloned().or_else(|| {
                guard
                    .values()
                    .find(|a| a.payment_reference.as_deref() == Some(transaction_id))
                    .map(|a| a.transaction_id.clone())
            })
        };
        if let Some(id) = target_id {
            if let Some(attempt) = guard.get_mut(&id) {
                attempt.state = state.to_string();
                if let Some(pref) = payment_reference {
                    attempt.payment_reference = Some(pref.to_string());
                }
                attempt.updated_at = Utc::now();
            }
        }
        Ok(())
    }

    async fn list_payment_attempts_for_merchant(
        &self,
        merchant_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<PaymentAttemptRecord>, WebhookStoreError> {
        let bounded = limit.clamp(1, 200);
        let guard = self.attempts.lock();
        let mut items: Vec<PaymentAttemptRecord> = guard
            .values()
            .filter(|a| match merchant_id {
                Some(mid) => a.merchant_id == mid,
                None => true,
            })
            .cloned()
            .collect();
        items.sort_by_key(|b| std::cmp::Reverse(b.updated_at));
        items.truncate(bounded);
        Ok(items)
    }

    async fn list_inbox_events_for_payment(
        &self,
        payment_id: &str,
        limit: usize,
    ) -> Result<Vec<WebhookInboxRecord>, WebhookStoreError> {
        let bounded = limit.clamp(1, 200);
        let guard = self.inbox.lock();
        let mut items: Vec<WebhookInboxRecord> = guard
            .values()
            .filter(|r| r.payment_id.as_deref() == Some(payment_id))
            .cloned()
            .collect();
        items.sort_by(|a, b| {
            a.received_at
                .cmp(&b.received_at)
                .then_with(|| a.id.cmp(&b.id))
        });
        items.truncate(bounded);
        Ok(items)
    }

    async fn list_refunds_for_payment(
        &self,
        provider: &str,
        payment_id: &str,
    ) -> Result<Vec<RefundRecord>, WebhookStoreError> {
        let guard = self.refunds.lock();
        let mut items: Vec<RefundRecord> = guard
            .values()
            .filter(|r| r.provider == provider && r.payment_id == payment_id)
            .map(|r| RefundRecord {
                provider: r.provider.clone(),
                refund_id: r.refund_id.clone(),
                payment_id: r.payment_id.clone(),
                amount_minor: r.amount_minor,
                currency: r.currency.clone(),
                status: r.status.clone(),
                applied_to_balance: r.applied_to_balance,
            })
            .collect();
        items.sort_by(|a, b| a.refund_id.cmp(&b.refund_id));
        Ok(items)
    }

    async fn record_webhook_delivery_attempt(
        &self,
        record: &WebhookDeliveryAuditRecord,
    ) -> Result<(), WebhookStoreError> {
        self.record_in_memory_delivery_audit(
            record.merchant_id.as_deref(),
            &record.provider,
            &record.provider_event_id,
            record.payment_id.as_deref(),
            record.inbox_id,
            record.signature_verified,
            &record.processing_result,
            &record.deduplication_result,
            record.is_duplicate,
            &record.final_disposition,
            record.error_message.as_deref(),
        );
        Ok(())
    }

    async fn list_webhook_delivery_audits_for_payment(
        &self,
        merchant_id: &str,
        payment_id: &str,
        limit: usize,
    ) -> Result<Vec<WebhookDeliveryAuditRecord>, WebhookStoreError> {
        let clean_mid = merchant_id.trim();
        let clean_pid = payment_id.trim();
        if clean_mid.is_empty() || clean_pid.is_empty() {
            return Ok(Vec::new());
        }
        let lim = limit.clamp(1, 200);
        let attempts_guard = self.attempts.lock();
        let merchant_owns_payment = attempts_guard.values().any(|a| {
            a.merchant_id == clean_mid
                && (a.payment_reference.as_deref() == Some(clean_pid)
                    || a.transaction_id == clean_pid)
        });
        drop(attempts_guard);

        let guard = self.delivery_audits.lock();
        let mut items: Vec<WebhookDeliveryAuditRecord> = guard
            .iter()
            .filter(|r| r.payment_id.as_deref() == Some(clean_pid))
            .filter(|r| match r.merchant_id.as_deref() {
                Some(mid) => mid == clean_mid,
                None => merchant_owns_payment,
            })
            .cloned()
            .collect();
        items.sort_by(|a, b| {
            a.received_at
                .cmp(&b.received_at)
                .then_with(|| a.attempt_number.cmp(&b.attempt_number))
        });
        items.truncate(lim);
        Ok(items)
    }

    async fn list_webhook_delivery_audits_for_merchant(
        &self,
        merchant_id: &str,
        provider_event_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<WebhookDeliveryAuditRecord>, WebhookStoreError> {
        let clean_mid = merchant_id.trim();
        if clean_mid.is_empty() {
            return Ok(Vec::new());
        }
        let clean_event_id = provider_event_id.map(str::trim).filter(|s| !s.is_empty());
        let lim = limit.clamp(1, 200);
        let attempts_guard = self.attempts.lock();
        let owned_payments: std::collections::HashSet<String> = attempts_guard
            .values()
            .filter(|a| a.merchant_id == clean_mid)
            .flat_map(|a| {
                std::iter::once(a.transaction_id.clone()).chain(a.payment_reference.iter().cloned())
            })
            .collect();
        drop(attempts_guard);

        let guard = self.delivery_audits.lock();
        let mut items: Vec<WebhookDeliveryAuditRecord> = guard
            .iter()
            .filter(|r| match r.merchant_id.as_deref() {
                Some(mid) => mid == clean_mid,
                None => r
                    .payment_id
                    .as_deref()
                    .is_some_and(|pid| owned_payments.contains(pid)),
            })
            .filter(|r| clean_event_id.is_none_or(|eid| r.provider_event_id == eid))
            .cloned()
            .collect();
        items.sort_by(|a, b| {
            b.received_at
                .cmp(&a.received_at)
                .then_with(|| b.attempt_number.cmp(&a.attempt_number))
        });
        items.truncate(lim);
        Ok(items)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_in_memory_payment_attempt_lifecycle() {
        let store = InMemoryWebhookStore::new();
        let attempt = PaymentAttemptRecord {
            transaction_id: "tx_esa_123".to_string(),
            merchant_id: "merchant_alpha".to_string(),
            provider: "cashfree".to_string(),
            provider_order_id: Some("order_cf_456".to_string()),
            payment_reference: None,
            amount_minor: 50000,
            currency: "INR".to_string(),
            state: "created".to_string(),
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };

        store.record_payment_attempt(&attempt).await.unwrap();

        // 1. Lookup by transaction ID
        let found_by_tx = store.get_payment_attempt("tx_esa_123").await.unwrap();
        assert!(found_by_tx.is_some());
        assert_eq!(found_by_tx.as_ref().unwrap().merchant_id, "merchant_alpha");

        // 2. Lookup by provider order ID
        let found_by_order = store.get_payment_attempt("order_cf_456").await.unwrap();
        assert!(found_by_order.is_some());
        assert_eq!(
            found_by_order.as_ref().unwrap().transaction_id,
            "tx_esa_123"
        );

        // 3. Update state
        store
            .update_payment_attempt_state("order_cf_456", "captured", Some("cf_pay_789"))
            .await
            .unwrap();
        let updated = store
            .get_payment_attempt("tx_esa_123")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(updated.state, "captured");
        assert_eq!(updated.payment_reference.as_deref(), Some("cf_pay_789"));
    }

    #[tokio::test]
    async fn test_in_memory_payment_attempt_immutability_conflict() {
        let store = InMemoryWebhookStore::new();
        let attempt1 = PaymentAttemptRecord {
            transaction_id: "tx_immutable_1".to_string(),
            merchant_id: "merchant_alpha".to_string(),
            provider: "cashfree".to_string(),
            provider_order_id: Some("order_1".to_string()),
            payment_reference: None,
            amount_minor: 50000,
            currency: "INR".to_string(),
            state: "created".to_string(),
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };
        store.record_payment_attempt(&attempt1).await.unwrap();

        // 1. Attempt to change merchant_id on existing transaction_id -> Conflict
        let mut tampered_merchant = attempt1.clone();
        tampered_merchant.merchant_id = "merchant_rogue".to_string();
        let res_merchant = store.record_payment_attempt(&tampered_merchant).await;
        assert!(matches!(res_merchant, Err(WebhookStoreError::Conflict(_))));

        // 2. Attempt to change amount on existing transaction_id -> Conflict
        let mut tampered_amount = attempt1.clone();
        tampered_amount.amount_minor = 99999;
        let res_amount = store.record_payment_attempt(&tampered_amount).await;
        assert!(matches!(res_amount, Err(WebhookStoreError::Conflict(_))));

        // 3. Attempt to change currency on existing transaction_id -> Conflict
        let mut tampered_curr = attempt1.clone();
        tampered_curr.currency = "USD".to_string();
        let res_curr = store.record_payment_attempt(&tampered_curr).await;
        assert!(matches!(res_curr, Err(WebhookStoreError::Conflict(_))));

        // 4. Legitimate update (updating state and order_id/payment_ref) -> Ok
        let mut legitimate = attempt1.clone();
        legitimate.state = "captured".to_string();
        legitimate.payment_reference = Some("cf_pay_imm_1".to_string());
        assert!(store.record_payment_attempt(&legitimate).await.is_ok());

        // 5. Provider-scoped lookup
        let found = store
            .get_payment_attempt_for_provider("cashfree", "tx_immutable_1")
            .await
            .unwrap();
        assert!(found.is_some());
        assert_eq!(found.unwrap().state, "captured");

        let not_found_wrong_prov = store
            .get_payment_attempt_for_provider("payu", "tx_immutable_1")
            .await
            .unwrap();
        assert!(not_found_wrong_prov.is_none());
    }

    #[tokio::test]
    async fn test_atomic_refund_reservation_and_balance_enforcement() {
        let store = InMemoryWebhookStore::new();
        let payload = serde_json::json!({"test": true});

        // 1. Trying to reserve refund for non-existent payment -> PaymentNotFound
        let res_nonexistent = store
            .reserve_refund("cashfree", "pay_nonexistent", "rf_0", 1000, "INR")
            .await;
        assert!(matches!(
            res_nonexistent,
            Err(WebhookStoreError::PaymentNotFound(_))
        ));

        // 2. Capture a payment of 10000 paise (₹100)
        let capture_params = WebhookEventParams {
            provider: "cashfree",
            provider_event_id: "evt_cap_atomic",
            event_type: PaymentEventType::PaymentCaptured,
            payment_id: "pay_atomic_1",
            amount_minor: 10000,
            currency: "INR",
            refund_id: None,
            refund_amount_minor: None,
            refund_status: None,
            payload: &payload,
        };
        store.process_webhook_event(&capture_params).await.unwrap();

        // 3. Trying to reserve 0 paise -> ZeroRefundAmount error
        let res_zero = store
            .reserve_refund("cashfree", "pay_atomic_1", "rf_zero", 0, "INR")
            .await;
        assert!(matches!(
            res_zero,
            Err(WebhookStoreError::PaymentState(
                PaymentError::ZeroRefundAmount { .. }
            ))
        ));

        // 4. Reserve 6000 paise -> returns Reserved { remaining_balance: 4000 }
        let res1 = store
            .reserve_refund("cashfree", "pay_atomic_1", "rf_atomic_1", 6000, "INR")
            .await
            .unwrap();
        assert_eq!(
            res1,
            RefundReservationOutcome::Reserved {
                remaining_balance: 4000
            }
        );

        // 5. Idempotent repeat reservation of rf_atomic_1 -> returns AlreadyReserved
        let res_repeat = store
            .reserve_refund("cashfree", "pay_atomic_1", "rf_atomic_1", 6000, "INR")
            .await
            .unwrap();
        assert_eq!(
            res_repeat,
            RefundReservationOutcome::AlreadyReserved {
                amount_minor: 6000,
                status: "pending".to_string()
            }
        );

        // 6. Simultaneous/second request for 5000 paise exceeds remaining 4000 balance -> fails closed!
        let res_excess = store
            .reserve_refund("cashfree", "pay_atomic_1", "rf_atomic_2", 5000, "INR")
            .await;
        assert!(matches!(
            res_excess,
            Err(WebhookStoreError::RefundExceedsBalance {
                requested: 5000,
                available: 4000,
                ..
            })
        ));

        // 7. Second request for exact remaining 4000 paise -> succeeds with 0 remaining balance
        let res2 = store
            .reserve_refund("cashfree", "pay_atomic_1", "rf_atomic_2", 4000, "INR")
            .await
            .unwrap();
        assert_eq!(
            res2,
            RefundReservationOutcome::Reserved {
                remaining_balance: 0
            }
        );

        // 8. Third request for even 1 paise -> fails closed
        let res3 = store
            .reserve_refund("cashfree", "pay_atomic_1", "rf_atomic_3", 1, "INR")
            .await;
        assert!(matches!(
            res3,
            Err(WebhookStoreError::RefundExceedsBalance {
                requested: 1,
                available: 0,
                ..
            })
        ));

        // 9. Process rf_atomic_1 via webhook
        let refund_processed_params = WebhookEventParams {
            provider: "cashfree",
            provider_event_id: "evt_ref_atomic_1_proc",
            event_type: PaymentEventType::RefundProcessed,
            payment_id: "pay_atomic_1",
            amount_minor: 10000,
            currency: "INR",
            refund_id: Some("rf_atomic_1"),
            refund_amount_minor: Some(6000),
            refund_status: Some("processed"),
            payload: &payload,
        };
        store
            .process_webhook_event(&refund_processed_params)
            .await
            .unwrap();

        // 10. Reserving rf_atomic_1 after it has been processed returns AlreadyProcessed
        let res_already_proc = store
            .reserve_refund("cashfree", "pay_atomic_1", "rf_atomic_1", 6000, "INR")
            .await
            .unwrap();
        assert_eq!(
            res_already_proc,
            RefundReservationOutcome::AlreadyProcessed { amount_minor: 6000 }
        );
    }

    #[tokio::test]
    async fn test_in_memory_webhook_store_lifecycle() {
        let store = InMemoryWebhookStore::new();
        let payload = serde_json::json!({"test": true});

        // 1. Initial capture
        let p1 = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: "evt_001",
            event_type: PaymentEventType::PaymentCaptured,
            payment_id: "pay_001",
            amount_minor: 5000,
            currency: "INR",
            refund_id: None,
            refund_amount_minor: None,
            refund_status: None,
            payload: &payload,
        };
        let res1 = store
            .process_webhook_event(&p1)
            .await
            .expect("Initial webhook processing should succeed");

        match res1 {
            WebhookProcessingResult::Applied {
                payment,
                transition,
                ..
            } => {
                assert_eq!(payment.state, PaymentState::Captured);
                assert!(matches!(transition, TransitionOutcome::Applied { .. }));
            }
            _ => panic!("Expected Applied"),
        }

        // 2. Duplicate delivery of same event -> AlreadyProcessed
        let res2 = store
            .process_webhook_event(&p1)
            .await
            .expect("Duplicate event should return idempotent result");

        match res2 {
            WebhookProcessingResult::AlreadyProcessed { payment_id, .. } => {
                assert_eq!(payment_id, "pay_001");
            }
            _ => panic!("Expected AlreadyProcessed"),
        }

        // 3. Out-of-order failure event after capture -> LateEventIgnored
        let p3 = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: "evt_002",
            event_type: PaymentEventType::PaymentFailed,
            payment_id: "pay_001",
            amount_minor: 5000,
            currency: "INR",
            refund_id: None,
            refund_amount_minor: None,
            refund_status: None,
            payload: &payload,
        };
        let res3 = store
            .process_webhook_event(&p3)
            .await
            .expect("Late failure processing should succeed");

        match res3 {
            WebhookProcessingResult::Applied {
                payment,
                transition,
                ..
            } => {
                // Must remain Captured!
                assert_eq!(payment.state, PaymentState::Captured);
                assert!(matches!(
                    transition,
                    TransitionOutcome::LateEventIgnored { .. }
                ));
            }
            _ => panic!("Expected Applied with LateEventIgnored"),
        }

        // 4. Refund processed event on captured payment -> Applied / PartiallyRefunded
        let p4 = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: "evt_003",
            event_type: PaymentEventType::RefundProcessed,
            payment_id: "pay_001",
            amount_minor: 5000,
            currency: "INR",
            refund_id: Some("rfnd_001"),
            refund_amount_minor: Some(2000),
            refund_status: Some("processed"),
            payload: &payload,
        };
        let res4 = store
            .process_webhook_event(&p4)
            .await
            .expect("Partial refund should succeed");

        match res4 {
            WebhookProcessingResult::Applied { payment, .. } => {
                assert_eq!(payment.state, PaymentState::PartiallyRefunded);
                assert_eq!(payment.refunded_amount_minor, 2000);
            }
            _ => panic!("Expected Applied"),
        }

        // Verify stored records
        let inbox_record = store
            .get_inbox_record("razorpay", "evt_001")
            .await
            .unwrap()
            .expect("Inbox record must exist");
        assert_eq!(inbox_record.status, WebhookStatus::Processed);

        let payment_record = store
            .get_payment_record("pay_001")
            .await
            .unwrap()
            .expect("Payment record must exist");
        assert_eq!(payment_record.state, PaymentState::PartiallyRefunded);
    }

    #[tokio::test]
    async fn test_refund_lifecycle_and_idempotency_by_refund_id() {
        let store = InMemoryWebhookStore::new();
        let payload = serde_json::json!({"test": true});

        // 1. Initial capture
        let p_cap = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: "evt_cap_1",
            event_type: PaymentEventType::PaymentCaptured,
            payment_id: "pay_rfnd_1",
            amount_minor: 10000,
            currency: "INR",
            refund_id: None,
            refund_amount_minor: None,
            refund_status: None,
            payload: &payload,
        };
        store.process_webhook_event(&p_cap).await.unwrap();

        // 2. Pending refund (refund.created with status="pending")
        // MUST NOT increment refunded_amount_minor!
        let p_rf_pending = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: "evt_rf_pending_1",
            event_type: PaymentEventType::RefundCreated,
            payment_id: "pay_rfnd_1",
            amount_minor: 10000,
            currency: "INR",
            refund_id: Some("rfnd_001"),
            refund_amount_minor: Some(3000),
            refund_status: Some("pending"),
            payload: &payload,
        };
        let res_pending = store.process_webhook_event(&p_rf_pending).await.unwrap();
        match res_pending {
            WebhookProcessingResult::Applied { payment, .. } => {
                assert_eq!(
                    payment.refunded_amount_minor, 0,
                    "Pending refund must not change refunded balance"
                );
                assert_eq!(payment.state, PaymentState::Captured);
                assert_eq!(payment.refunds.len(), 1);
                assert_eq!(payment.refunds[0].status, "pending");
            }
            _ => panic!("Expected Applied"),
        }

        // 3. Failed refund (refund.failed)
        // MUST NOT increment refunded_amount_minor!
        let p_rf_failed = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: "evt_rf_failed_1",
            event_type: PaymentEventType::RefundFailed,
            payment_id: "pay_rfnd_1",
            amount_minor: 10000,
            currency: "INR",
            refund_id: Some("rfnd_002"),
            refund_amount_minor: Some(2000),
            refund_status: Some("failed"),
            payload: &payload,
        };
        let res_failed = store.process_webhook_event(&p_rf_failed).await.unwrap();
        match res_failed {
            WebhookProcessingResult::Applied { payment, .. } => {
                assert_eq!(
                    payment.refunded_amount_minor, 0,
                    "Failed refund must not change refunded balance"
                );
                assert_eq!(payment.state, PaymentState::Captured);
            }
            _ => panic!("Expected Applied"),
        }

        // 4. Same refund ID (rfnd_001) transitions from pending to processed (refund.processed)
        // DIFFERENT provider event ID (evt_rf_proc_1 vs evt_rf_pending_1)!
        let p_rf_proc = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: "evt_rf_proc_1",
            event_type: PaymentEventType::RefundProcessed,
            payment_id: "pay_rfnd_1",
            amount_minor: 10000,
            currency: "INR",
            refund_id: Some("rfnd_001"),
            refund_amount_minor: Some(3000),
            refund_status: Some("processed"),
            payload: &payload,
        };
        let res_proc = store.process_webhook_event(&p_rf_proc).await.unwrap();
        match res_proc {
            WebhookProcessingResult::Applied { payment, .. } => {
                assert_eq!(payment.refunded_amount_minor, 3000);
                assert_eq!(payment.state, PaymentState::PartiallyRefunded);
            }
            _ => panic!("Expected Applied"),
        }

        // 5. Duplicate delivery of processed refund with yet ANOTHER event ID (evt_rf_proc_dup)
        // MUST NOT increment refunded balance a second time!
        let p_rf_dup = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: "evt_rf_proc_dup",
            event_type: PaymentEventType::RefundProcessed,
            payment_id: "pay_rfnd_1",
            amount_minor: 10000,
            currency: "INR",
            refund_id: Some("rfnd_001"),
            refund_amount_minor: Some(3000),
            refund_status: Some("processed"),
            payload: &payload,
        };
        let res_dup = store.process_webhook_event(&p_rf_dup).await.unwrap();
        match res_dup {
            WebhookProcessingResult::Applied {
                payment,
                transition,
                ..
            } => {
                assert_eq!(
                    payment.refunded_amount_minor, 3000,
                    "Duplicate delivery of processed refund must not increment balance"
                );
                assert!(matches!(
                    transition,
                    TransitionOutcome::DuplicateIgnored { .. }
                ));
            }
            _ => panic!("Expected Applied with DuplicateIgnored"),
        }

        // 6. Out-of-order late pending/failed event for rfnd_001 (already processed!)
        // MUST NOT downgrade successfully processed refund!
        let p_rf_stale = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: "evt_rf_stale_1",
            event_type: PaymentEventType::RefundCreated,
            payment_id: "pay_rfnd_1",
            amount_minor: 10000,
            currency: "INR",
            refund_id: Some("rfnd_001"),
            refund_amount_minor: Some(3000),
            refund_status: Some("pending"),
            payload: &payload,
        };
        let res_stale = store.process_webhook_event(&p_rf_stale).await.unwrap();
        match res_stale {
            WebhookProcessingResult::Applied {
                payment,
                transition,
                ..
            } => {
                assert_eq!(payment.refunded_amount_minor, 3000);
                assert_eq!(payment.state, PaymentState::PartiallyRefunded);
                assert!(matches!(
                    transition,
                    TransitionOutcome::LateEventIgnored { .. }
                ));
            }
            _ => panic!("Expected Applied with LateEventIgnored"),
        }

        // 7. Conflicting refund details: reused refund ID (rfnd_001) with conflicting amount
        let p_rf_conflict_amt = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: "evt_rf_conflict_1",
            event_type: PaymentEventType::RefundProcessed,
            payment_id: "pay_rfnd_1",
            amount_minor: 10000,
            currency: "INR",
            refund_id: Some("rfnd_001"),
            refund_amount_minor: Some(9999), // Conflicts with existing 3000!
            refund_status: Some("processed"),
            payload: &payload,
        };
        let res_conflict = store.process_webhook_event(&p_rf_conflict_amt).await;
        assert!(matches!(
            res_conflict,
            Err(WebhookStoreError::Mismatch(_)) | Err(WebhookStoreError::PaymentState(_))
        ));

        // 8. Conflicting refund details: reused refund ID (rfnd_001) for DIFFERENT payment ID
        let p_rf_conflict_pid = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: "evt_rf_conflict_2",
            event_type: PaymentEventType::RefundProcessed,
            payment_id: "pay_different_999",
            amount_minor: 10000,
            currency: "INR",
            refund_id: Some("rfnd_001"),
            refund_amount_minor: Some(3000),
            refund_status: Some("processed"),
            payload: &payload,
        };
        let res_pid_conflict = store.process_webhook_event(&p_rf_conflict_pid).await;
        assert!(matches!(
            res_pid_conflict,
            Err(WebhookStoreError::Mismatch(_))
        ));
    }

    #[tokio::test]
    async fn test_duplicate_event_id_with_conflicting_payload_rejected() {
        let store = InMemoryWebhookStore::new();
        let payload_orig = serde_json::json!({"action": "original", "amount": 5000});
        let payload_tampered = serde_json::json!({"action": "tampered", "amount": 5000});

        let p1 = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: "evt_dup_payload_1",
            event_type: PaymentEventType::PaymentCaptured,
            payment_id: "pay_dup_1",
            amount_minor: 5000,
            currency: "INR",
            refund_id: None,
            refund_amount_minor: None,
            refund_status: None,
            payload: &payload_orig,
        };
        store.process_webhook_event(&p1).await.unwrap();

        // Duplicate event ID with exact same payload -> AlreadyProcessed
        let res_same = store.process_webhook_event(&p1).await.unwrap();
        assert!(matches!(
            res_same,
            WebhookProcessingResult::AlreadyProcessed { .. }
        ));

        // Duplicate event ID with conflicting payload, even with same payment ID -> Mismatch!
        let p_tampered = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: "evt_dup_payload_1",
            event_type: PaymentEventType::PaymentCaptured,
            payment_id: "pay_dup_1", // Same payment ID
            amount_minor: 5000,
            currency: "INR",
            refund_id: None,
            refund_amount_minor: None,
            refund_status: None,
            payload: &payload_tampered, // Different payload!
        };
        let res_tampered = store.process_webhook_event(&p_tampered).await;
        assert!(matches!(res_tampered, Err(WebhookStoreError::Mismatch(_))));

        // Duplicate event ID with conflicting event type -> Mismatch!
        let p_diff_type = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: "evt_dup_payload_1",
            event_type: PaymentEventType::PaymentFailed, // Different event type!
            payment_id: "pay_dup_1",
            amount_minor: 5000,
            currency: "INR",
            refund_id: None,
            refund_amount_minor: None,
            refund_status: None,
            payload: &payload_orig,
        };
        let res_diff_type = store.process_webhook_event(&p_diff_type).await;
        assert!(matches!(res_diff_type, Err(WebhookStoreError::Mismatch(_))));
    }

    #[tokio::test]
    async fn test_in_memory_concurrent_duplicate_delivery() {
        let store = Arc::new(InMemoryWebhookStore::new());
        let payload = serde_json::json!({"concurrent": true});

        let mut handles = Vec::new();
        for _ in 0..10 {
            let s = Arc::clone(&store);
            let p = payload.clone();
            handles.push(tokio::spawn(async move {
                let params = WebhookEventParams {
                    provider: "razorpay",
                    provider_event_id: "evt_concurrent_100",
                    event_type: PaymentEventType::PaymentCaptured,
                    payment_id: "pay_concurrent_100",
                    amount_minor: 10000,
                    currency: "INR",
                    refund_id: None,
                    refund_amount_minor: None,
                    refund_status: None,
                    payload: &p,
                };
                s.process_webhook_event(&params).await
            }));
        }

        let mut applied_count = 0;
        let mut already_processed_count = 0;

        for h in handles {
            let res = h.await.unwrap().expect("Processing must not crash");
            match res {
                WebhookProcessingResult::Applied { .. } => applied_count += 1,
                WebhookProcessingResult::AlreadyProcessed { .. } => already_processed_count += 1,
                WebhookProcessingResult::InFlight { .. } => {}
                WebhookProcessingResult::MetadataRecorded { .. } => {}
                WebhookProcessingResult::Unapplied { .. } => {}
            }
        }

        // Exactly one should have applied the transition
        assert_eq!(applied_count, 1);
        assert!(already_processed_count >= 1);

        let payment = store
            .get_payment_record("pay_concurrent_100")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(payment.state, PaymentState::Captured);
        assert_eq!(payment.events_seen.len(), 1);
    }

    #[tokio::test]
    async fn test_in_memory_mismatch_rejections() {
        let store = InMemoryWebhookStore::new();
        let payload = serde_json::json!({"test": true});

        // 1. Initial capture
        let p1 = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: "evt_mismatch_001",
            event_type: PaymentEventType::PaymentCaptured,
            payment_id: "pay_mismatch_100",
            amount_minor: 5000,
            currency: "INR",
            refund_id: None,
            refund_amount_minor: None,
            refund_status: None,
            payload: &payload,
        };
        store.process_webhook_event(&p1).await.unwrap();

        // 2. Second event for same payment with different currency -> rejected Mismatch
        let p_bad_curr = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: "evt_mismatch_002",
            event_type: PaymentEventType::RefundCreated,
            payment_id: "pay_mismatch_100",
            amount_minor: 5000,
            currency: "USD", // Mismatch!
            refund_id: Some("rfnd_bad_curr"),
            refund_amount_minor: Some(1000),
            refund_status: Some("pending"),
            payload: &payload,
        };
        let res_curr = store.process_webhook_event(&p_bad_curr).await;
        assert!(matches!(res_curr, Err(WebhookStoreError::Mismatch(_))));

        // 3. Second event for same payment with different original amount -> rejected Mismatch
        let p_bad_amt = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: "evt_mismatch_003",
            event_type: PaymentEventType::RefundCreated,
            payment_id: "pay_mismatch_100",
            amount_minor: 99999, // Mismatch!
            currency: "INR",
            refund_id: Some("rfnd_bad_amt"),
            refund_amount_minor: Some(1000),
            refund_status: Some("pending"),
            payload: &payload,
        };
        let res_amt = store.process_webhook_event(&p_bad_amt).await;
        assert!(matches!(res_amt, Err(WebhookStoreError::Mismatch(_))));

        // 4. Existing event ID claimed with a different payment_id -> rejected Mismatch
        let p_bad_pid = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: "evt_mismatch_001", // Reused event ID
            event_type: PaymentEventType::PaymentCaptured,
            payment_id: "pay_different_200", // Different payment ID!
            amount_minor: 5000,
            currency: "INR",
            refund_id: None,
            refund_amount_minor: None,
            refund_status: None,
            payload: &payload,
        };
        let res_pid = store.process_webhook_event(&p_bad_pid).await;
        assert!(matches!(res_pid, Err(WebhookStoreError::Mismatch(_))));
    }

    #[tokio::test]
    async fn test_in_memory_invalid_transition_persistence() {
        let store = InMemoryWebhookStore::new();
        let payload = serde_json::json!({"test": true});

        // 1. Initial capture for 5000 paise
        let p1 = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: "evt_inv_001",
            event_type: PaymentEventType::PaymentCaptured,
            payment_id: "pay_inv_100",
            amount_minor: 5000,
            currency: "INR",
            refund_id: None,
            refund_amount_minor: None,
            refund_status: None,
            payload: &payload,
        };
        store.process_webhook_event(&p1).await.unwrap();

        // 2. Over-refund (attempt to refund 10000 paise on 5000 paise payment)
        let p_invalid = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: "evt_inv_002",
            event_type: PaymentEventType::RefundCreated,
            payment_id: "pay_inv_100",
            amount_minor: 5000,
            currency: "INR",
            refund_id: Some("rfnd_exceeds_1"),
            refund_amount_minor: Some(10000), // Exceeds balance!
            refund_status: Some("processed"),
            payload: &payload,
        };
        let res = store.process_webhook_event(&p_invalid).await;
        assert!(matches!(res, Err(WebhookStoreError::PaymentState(_))));

        // Inbox record must be recorded as 'failed'
        let inbox = store
            .get_inbox_record("razorpay", "evt_inv_002")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(inbox.status, WebhookStatus::Failed);
        assert!(inbox.error_message.is_some());

        // Payment record must remain Captured (untampered)
        let payment = store
            .get_payment_record("pay_inv_100")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(payment.state, PaymentState::Captured);
        assert_eq!(payment.refunded_amount_minor, 0);
    }

    #[tokio::test]
    async fn test_postgres_integration_if_configured() {
        let db_url = match std::env::var("DATABASE_URL") {
            Ok(url) if !url.is_empty() && url != "memory" => url,
            _ => return, // Skip test if no live PostgreSQL is configured
        };

        let pool = match PgPool::connect(&db_url).await {
            Ok(p) => p,
            Err(_) => return, // Skip test if postgres is unreachable
        };

        PostgresWebhookStore::init_schema(&pool)
            .await
            .expect("Schema init must succeed");

        let store = Arc::new(PostgresWebhookStore::new(pool.clone()));
        let unique_event_id = format!("evt_pg_test_{}", uuid::Uuid::new_v4());
        let payment_id = format!("pay_pg_test_{}", uuid::Uuid::new_v4());
        let payload = serde_json::json!({"pg_test": true});

        // 1. Initial capture
        let params1 = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: &unique_event_id,
            event_type: PaymentEventType::PaymentCaptured,
            payment_id: &payment_id,
            amount_minor: 7500,
            currency: "INR",
            refund_id: None,
            refund_amount_minor: None,
            refund_status: None,
            payload: &payload,
        };
        let res1 = store
            .process_webhook_event(&params1)
            .await
            .expect("Postgres processing must succeed");

        match res1 {
            WebhookProcessingResult::Applied {
                payment,
                transition,
                ..
            } => {
                assert_eq!(payment.state, PaymentState::Captured);
                assert!(matches!(transition, TransitionOutcome::Applied { .. }));
            }
            _ => panic!("Expected Applied"),
        }

        // 2. Duplicate delivery -> AlreadyProcessed
        let res2 = store
            .process_webhook_event(&params1)
            .await
            .expect("Postgres duplicate delivery must succeed");

        match res2 {
            WebhookProcessingResult::AlreadyProcessed {
                provider_event_id, ..
            } => {
                assert_eq!(provider_event_id, unique_event_id);
            }
            _ => panic!("Expected AlreadyProcessed"),
        }

        // 3. Duplicate event ID with conflicting payload -> Mismatch
        let conflicting_payload = serde_json::json!({"tampered": true});
        let conflicting_payload_params = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: &unique_event_id,
            event_type: PaymentEventType::PaymentCaptured,
            payment_id: &payment_id,
            amount_minor: 7500,
            currency: "INR",
            refund_id: None,
            refund_amount_minor: None,
            refund_status: None,
            payload: &conflicting_payload,
        };
        let res_payload_conflict = store
            .process_webhook_event(&conflicting_payload_params)
            .await;
        assert!(matches!(
            res_payload_conflict,
            Err(WebhookStoreError::Mismatch(_))
        ));

        // 4. Mismatch rejection on Postgres (bad currency)
        let bad_currency_event_id = format!("evt_pg_curr_{}", uuid::Uuid::new_v4());
        let bad_currency_params = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: &bad_currency_event_id,
            event_type: PaymentEventType::RefundCreated,
            payment_id: &payment_id,
            amount_minor: 7500,
            currency: "USD", // Mismatch!
            refund_id: Some("rfnd_pg_bad_curr"),
            refund_amount_minor: Some(1000),
            refund_status: Some("pending"),
            payload: &payload,
        };
        let res_mismatch = store.process_webhook_event(&bad_currency_params).await;
        assert!(matches!(res_mismatch, Err(WebhookStoreError::Mismatch(_))));

        // 5. Invalid transition handling: deadlock-free failure persistence
        let invalid_trans_event_id = format!("evt_pg_inv_{}", uuid::Uuid::new_v4());
        let invalid_params = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: &invalid_trans_event_id,
            event_type: PaymentEventType::RefundCreated,
            payment_id: &payment_id,
            amount_minor: 7500,
            currency: "INR",
            refund_id: Some("rfnd_pg_exceeds"),
            refund_amount_minor: Some(99999), // Exceeds balance!
            refund_status: Some("processed"),
            payload: &payload,
        };
        let res_inv = store.process_webhook_event(&invalid_params).await;
        assert!(matches!(res_inv, Err(WebhookStoreError::PaymentState(_))));

        let failed_inbox = store
            .get_inbox_record("razorpay", &invalid_trans_event_id)
            .await
            .unwrap()
            .expect("Inbox record for invalid transition must be persisted as failed");
        assert_eq!(failed_inbox.status, WebhookStatus::Failed);

        // 6. Postgres refund lifecycle: pending followed by processed with DIFFERENT event IDs
        let pg_rfnd_id = format!("rfnd_pg_{}", uuid::Uuid::new_v4());
        let evt_rf_pending = format!("evt_rf_pending_{}", uuid::Uuid::new_v4());
        let params_rf_pending = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: &evt_rf_pending,
            event_type: PaymentEventType::RefundCreated,
            payment_id: &payment_id,
            amount_minor: 7500,
            currency: "INR",
            refund_id: Some(&pg_rfnd_id),
            refund_amount_minor: Some(2500),
            refund_status: Some("pending"),
            payload: &payload,
        };
        let res_rf_pending = store
            .process_webhook_event(&params_rf_pending)
            .await
            .unwrap();
        match res_rf_pending {
            WebhookProcessingResult::Applied { payment, .. } => {
                assert_eq!(
                    payment.refunded_amount_minor, 0,
                    "Postgres: pending refund must not increment balance"
                );
            }
            _ => panic!("Expected Applied"),
        }

        let evt_rf_proc = format!("evt_rf_proc_{}", uuid::Uuid::new_v4());
        let params_rf_proc = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: &evt_rf_proc,
            event_type: PaymentEventType::RefundProcessed,
            payment_id: &payment_id,
            amount_minor: 7500,
            currency: "INR",
            refund_id: Some(&pg_rfnd_id),
            refund_amount_minor: Some(2500),
            refund_status: Some("processed"),
            payload: &payload,
        };
        let res_rf_proc = store.process_webhook_event(&params_rf_proc).await.unwrap();
        match res_rf_proc {
            WebhookProcessingResult::Applied { payment, .. } => {
                assert_eq!(
                    payment.refunded_amount_minor, 2500,
                    "Postgres: processed refund must increment balance"
                );
                assert_eq!(payment.state, PaymentState::PartiallyRefunded);
            }
            _ => panic!("Expected Applied"),
        }

        // Duplicate delivery of processed refund with another event ID
        let evt_rf_proc_dup = format!("evt_rf_dup_{}", uuid::Uuid::new_v4());
        let params_rf_dup = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: &evt_rf_proc_dup,
            event_type: PaymentEventType::RefundProcessed,
            payment_id: &payment_id,
            amount_minor: 7500,
            currency: "INR",
            refund_id: Some(&pg_rfnd_id),
            refund_amount_minor: Some(2500),
            refund_status: Some("processed"),
            payload: &payload,
        };
        let res_rf_dup = store.process_webhook_event(&params_rf_dup).await.unwrap();
        match res_rf_dup {
            WebhookProcessingResult::Applied {
                payment,
                transition,
                ..
            } => {
                assert_eq!(
                    payment.refunded_amount_minor, 2500,
                    "Postgres: duplicate refund ID delivery must NOT increment balance again"
                );
                assert!(matches!(
                    transition,
                    TransitionOutcome::DuplicateIgnored { .. }
                ));
            }
            _ => panic!("Expected Applied with DuplicateIgnored"),
        }

        // 7. Concurrent event serialization when payment_records has no row yet
        let empty_payment_id = format!("pay_concurrent_empty_{}", uuid::Uuid::new_v4());
        let mut handles = Vec::new();
        for i in 0..6 {
            let s = Arc::clone(&store);
            let pid = empty_payment_id.clone();
            let eid = format!("evt_conc_empty_{}_{}", i, uuid::Uuid::new_v4());
            let p = payload.clone();
            handles.push(tokio::spawn(async move {
                let params = WebhookEventParams {
                    provider: "razorpay",
                    provider_event_id: &eid,
                    event_type: PaymentEventType::PaymentCaptured,
                    payment_id: &pid,
                    amount_minor: 12000,
                    currency: "INR",
                    refund_id: None,
                    refund_amount_minor: None,
                    refund_status: None,
                    payload: &p,
                };
                s.process_webhook_event(&params).await
            }));
        }

        for h in handles {
            let res = h.await.unwrap();
            assert!(
                res.is_ok(),
                "Concurrent processing on empty payment row must succeed without deadlock"
            );
        }

        // 8. Verify record in database
        let payment = store
            .get_payment_record(&payment_id)
            .await
            .unwrap()
            .expect("Payment record must exist in postgres");
        assert_eq!(payment.state, PaymentState::PartiallyRefunded);
        assert_eq!(payment.amount_minor, 7500);
        assert_eq!(payment.refunded_amount_minor, 2500);
        assert_eq!(payment.currency, "INR");
    }

    async fn get_test_postgres_pool() -> Option<PgPool> {
        let db_url = match std::env::var("DATABASE_URL") {
            Ok(url) if !url.is_empty() && url != "memory" => url,
            _ => return None,
        };
        let pool = PgPool::connect(&db_url)
            .await
            .expect("DATABASE_URL was specified but connecting to PostgreSQL failed");
        PostgresWebhookStore::init_schema(&pool)
            .await
            .expect("Schema init must succeed");
        Some(pool)
    }

    #[tokio::test]
    async fn test_in_memory_refund_provider_scoping_and_collision() {
        let store = InMemoryWebhookStore::new();
        let payload = serde_json::json!({"test": true});

        // Capture payment 1 on razorpay
        let p1 = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: "evt_rzp_pay_1",
            event_type: PaymentEventType::PaymentCaptured,
            payment_id: "pay_rzp_1",
            amount_minor: 10000,
            currency: "INR",
            refund_id: None,
            refund_amount_minor: None,
            refund_status: None,
            payload: &payload,
        };
        store.process_webhook_event(&p1).await.unwrap();

        // Capture payment 2 on stripe
        let p2 = WebhookEventParams {
            provider: "stripe",
            provider_event_id: "evt_str_pay_1",
            event_type: PaymentEventType::PaymentCaptured,
            payment_id: "pay_str_1",
            amount_minor: 10000,
            currency: "INR",
            refund_id: None,
            refund_amount_minor: None,
            refund_status: None,
            payload: &payload,
        };
        store.process_webhook_event(&p2).await.unwrap();

        // Refund under razorpay with shared refund ID "rfnd_shared_001"
        let r1 = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: "evt_rzp_ref_1",
            event_type: PaymentEventType::RefundProcessed,
            payment_id: "pay_rzp_1",
            amount_minor: 10000,
            currency: "INR",
            refund_id: Some("rfnd_shared_001"),
            refund_amount_minor: Some(2000),
            refund_status: Some("processed"),
            payload: &payload,
        };
        store.process_webhook_event(&r1).await.unwrap();

        // Refund under stripe with SAME refund ID "rfnd_shared_001"
        let r2 = WebhookEventParams {
            provider: "stripe",
            provider_event_id: "evt_str_ref_1",
            event_type: PaymentEventType::RefundProcessed,
            payment_id: "pay_str_1",
            amount_minor: 10000,
            currency: "INR",
            refund_id: Some("rfnd_shared_001"),
            refund_amount_minor: Some(3000),
            refund_status: Some("processed"),
            payload: &payload,
        };
        store.process_webhook_event(&r2).await.unwrap();

        // Assert both refunds exist independently without collision
        let ref_rzp = store
            .get_refund_record("razorpay", "rfnd_shared_001")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ref_rzp.payment_id, "pay_rzp_1");
        assert_eq!(ref_rzp.amount_minor, 2000);
        assert_eq!(ref_rzp.status, "processed");
        assert!(ref_rzp.applied_to_balance);

        let ref_str = store
            .get_refund_record("stripe", "rfnd_shared_001")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ref_str.payment_id, "pay_str_1");
        assert_eq!(ref_str.amount_minor, 3000);
        assert_eq!(ref_str.status, "processed");
        assert!(ref_str.applied_to_balance);

        // Attempting to claim the razorpay refund ID with a different payment ID must fail
        let r_conflict = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: "evt_rzp_ref_conflict",
            event_type: PaymentEventType::RefundProcessed,
            payment_id: "pay_str_1", // Different payment!
            amount_minor: 10000,
            currency: "INR",
            refund_id: Some("rfnd_shared_001"),
            refund_amount_minor: Some(2000),
            refund_status: Some("processed"),
            payload: &payload,
        };
        let res_conflict = store.process_webhook_event(&r_conflict).await;
        assert!(matches!(res_conflict, Err(WebhookStoreError::Mismatch(_))));
    }

    #[tokio::test]
    async fn test_in_memory_refund_lifecycle_failed_then_stale_pending_then_processed() {
        let store = InMemoryWebhookStore::new();
        let payload = serde_json::json!({"test": true});

        // 1. Initial capture
        let p_cap = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: "evt_life_cap",
            event_type: PaymentEventType::PaymentCaptured,
            payment_id: "pay_life_01",
            amount_minor: 10000,
            currency: "INR",
            refund_id: None,
            refund_amount_minor: None,
            refund_status: None,
            payload: &payload,
        };
        store.process_webhook_event(&p_cap).await.unwrap();

        // 2. Refund fails on gateway
        let p_fail = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: "evt_life_fail",
            event_type: PaymentEventType::RefundFailed,
            payment_id: "pay_life_01",
            amount_minor: 10000,
            currency: "INR",
            refund_id: Some("rfnd_life_01"),
            refund_amount_minor: Some(2500),
            refund_status: Some("failed"),
            payload: &payload,
        };
        store.process_webhook_event(&p_fail).await.unwrap();

        let pay = store
            .get_payment_record("pay_life_01")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(pay.refunded_amount_minor, 0);
        assert_eq!(pay.state, PaymentState::Captured);
        let rf = store
            .get_refund_record("razorpay", "rfnd_life_01")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(rf.status, "failed");
        assert!(!rf.applied_to_balance);

        // 3. Stale pending event arrives late -> ignored, must NOT downgrade failed to pending
        let p_stale_pending = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: "evt_life_pending",
            event_type: PaymentEventType::RefundCreated,
            payment_id: "pay_life_01",
            amount_minor: 10000,
            currency: "INR",
            refund_id: Some("rfnd_life_01"),
            refund_amount_minor: Some(2500),
            refund_status: Some("pending"),
            payload: &payload,
        };
        let res_pending = store.process_webhook_event(&p_stale_pending).await.unwrap();
        match res_pending {
            WebhookProcessingResult::Applied { transition, .. } => {
                assert!(matches!(
                    transition,
                    TransitionOutcome::LateEventIgnored { .. }
                ));
            }
            _ => panic!("Expected Applied with LateEventIgnored"),
        }

        let rf_after_stale = store
            .get_refund_record("razorpay", "rfnd_life_01")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            rf_after_stale.status, "failed",
            "Stale pending event must not downgrade failed refund"
        );
        assert!(!rf_after_stale.applied_to_balance);

        // 4. Reprocessing succeeds: processed event arrives
        let p_proc = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: "evt_life_proc",
            event_type: PaymentEventType::RefundProcessed,
            payment_id: "pay_life_01",
            amount_minor: 10000,
            currency: "INR",
            refund_id: Some("rfnd_life_01"),
            refund_amount_minor: Some(2500),
            refund_status: Some("processed"),
            payload: &payload,
        };
        store.process_webhook_event(&p_proc).await.unwrap();

        let pay_proc = store
            .get_payment_record("pay_life_01")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(pay_proc.refunded_amount_minor, 2500);
        assert_eq!(pay_proc.state, PaymentState::PartiallyRefunded);
        let rf_proc = store
            .get_refund_record("razorpay", "rfnd_life_01")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(rf_proc.status, "processed");
        assert!(rf_proc.applied_to_balance);
    }

    #[tokio::test]
    async fn test_in_memory_refund_speed_changed_lifecycle() {
        let store = InMemoryWebhookStore::new();
        let payload = serde_json::json!({"test": true});

        let p_cap = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: "evt_spd_cap",
            event_type: PaymentEventType::PaymentCaptured,
            payment_id: "pay_spd_01",
            amount_minor: 10000,
            currency: "INR",
            refund_id: None,
            refund_amount_minor: None,
            refund_status: None,
            payload: &payload,
        };
        store.process_webhook_event(&p_cap).await.unwrap();

        // 1. refund.speed_changed arrives before processed (metadata-only, raw status might say processed)
        let p_spd_1 = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: "evt_spd_1",
            event_type: PaymentEventType::RefundSpeedChanged,
            payment_id: "pay_spd_01",
            amount_minor: 10000,
            currency: "INR",
            refund_id: Some("rfnd_spd_01"),
            refund_amount_minor: Some(3000),
            refund_status: Some("processed"), // Raw status from payload
            payload: &payload,
        };
        store.process_webhook_event(&p_spd_1).await.unwrap();

        let pay_1 = store
            .get_payment_record("pay_spd_01")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            pay_1.refunded_amount_minor, 0,
            "speed_changed must not modify monetary balance"
        );
        assert_eq!(pay_1.state, PaymentState::Captured);
        assert!(
            pay_1.refunds.is_empty(),
            "speed_changed for an unknown refund must NOT create a refund entity"
        );
        let rf_1 = store
            .get_refund_record("razorpay", "rfnd_spd_01")
            .await
            .unwrap();
        assert!(
            rf_1.is_none(),
            "speed_changed for an unknown refund must NOT create a refund record"
        );

        // 2. refund.processed arrives
        let p_proc = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: "evt_spd_proc",
            event_type: PaymentEventType::RefundProcessed,
            payment_id: "pay_spd_01",
            amount_minor: 10000,
            currency: "INR",
            refund_id: Some("rfnd_spd_01"),
            refund_amount_minor: Some(3000),
            refund_status: Some("processed"),
            payload: &payload,
        };
        store.process_webhook_event(&p_proc).await.unwrap();

        let pay_2 = store
            .get_payment_record("pay_spd_01")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(pay_2.refunded_amount_minor, 3000);
        assert_eq!(pay_2.state, PaymentState::PartiallyRefunded);
        let rf_2 = store
            .get_refund_record("razorpay", "rfnd_spd_01")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(rf_2.status, "processed");
        assert!(rf_2.applied_to_balance);

        // 3. refund.speed_changed arrives after processed
        let p_spd_2 = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: "evt_spd_2",
            event_type: PaymentEventType::RefundSpeedChanged,
            payment_id: "pay_spd_01",
            amount_minor: 10000,
            currency: "INR",
            refund_id: Some("rfnd_spd_01"),
            refund_amount_minor: Some(3000),
            refund_status: Some("processed"),
            payload: &payload,
        };
        store.process_webhook_event(&p_spd_2).await.unwrap();

        let pay_3 = store
            .get_payment_record("pay_spd_01")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            pay_3.refunded_amount_minor, 3000,
            "Subsequent speed_changed must not double-apply money"
        );
        let rf_3 = store
            .get_refund_record("razorpay", "rfnd_spd_01")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(rf_3.status, "processed");
        assert!(rf_3.applied_to_balance);
    }

    #[tokio::test]
    async fn test_in_memory_refund_conflicting_details_rejection() {
        let store = InMemoryWebhookStore::new();
        let payload = serde_json::json!({"test": true});

        let p_cap = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: "evt_conf_cap",
            event_type: PaymentEventType::PaymentCaptured,
            payment_id: "pay_conf_01",
            amount_minor: 10000,
            currency: "INR",
            refund_id: None,
            refund_amount_minor: None,
            refund_status: None,
            payload: &payload,
        };
        store.process_webhook_event(&p_cap).await.unwrap();

        let p_ref = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: "evt_conf_ref_1",
            event_type: PaymentEventType::RefundProcessed,
            payment_id: "pay_conf_01",
            amount_minor: 10000,
            currency: "INR",
            refund_id: Some("rfnd_conf_01"),
            refund_amount_minor: Some(2000),
            refund_status: Some("processed"),
            payload: &payload,
        };
        store.process_webhook_event(&p_ref).await.unwrap();

        // 1. Conflicting currency
        let p_bad_curr = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: "evt_conf_bad_curr",
            event_type: PaymentEventType::RefundProcessed,
            payment_id: "pay_conf_01",
            amount_minor: 10000,
            currency: "USD", // Mismatch!
            refund_id: Some("rfnd_conf_01"),
            refund_amount_minor: Some(2000),
            refund_status: Some("processed"),
            payload: &payload,
        };
        assert!(matches!(
            store.process_webhook_event(&p_bad_curr).await,
            Err(WebhookStoreError::Mismatch(_))
        ));

        // 2. Conflicting amount
        let p_bad_amt = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: "evt_conf_bad_amt",
            event_type: PaymentEventType::RefundProcessed,
            payment_id: "pay_conf_01",
            amount_minor: 10000,
            currency: "INR",
            refund_id: Some("rfnd_conf_01"),
            refund_amount_minor: Some(4000), // Mismatch!
            refund_status: Some("processed"),
            payload: &payload,
        };
        assert!(matches!(
            store.process_webhook_event(&p_bad_amt).await,
            Err(WebhookStoreError::Mismatch(_))
        ));

        // 3. Conflicting payment ID
        let p_bad_pid = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: "evt_conf_bad_pid",
            event_type: PaymentEventType::RefundProcessed,
            payment_id: "pay_other_99", // Mismatch!
            amount_minor: 10000,
            currency: "INR",
            refund_id: Some("rfnd_conf_01"),
            refund_amount_minor: Some(2000),
            refund_status: Some("processed"),
            payload: &payload,
        };
        assert!(matches!(
            store.process_webhook_event(&p_bad_pid).await,
            Err(WebhookStoreError::Mismatch(_))
        ));
    }

    #[tokio::test]
    async fn test_postgres_refund_concurrency_two_payments_same_refund_id() {
        let pool = match get_test_postgres_pool().await {
            Some(p) => p,
            None => return,
        };
        let store = Arc::new(PostgresWebhookStore::new(pool));
        let payload = serde_json::json!({"concurrency_test": true});

        let pay_a_id = format!("pay_conc_a_{}", uuid::Uuid::new_v4());
        let pay_b_id = format!("pay_conc_b_{}", uuid::Uuid::new_v4());
        let shared_refund_id = format!("rfnd_conc_shared_{}", uuid::Uuid::new_v4());

        // Capture payment A
        let cap_a = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: &format!("evt_cap_a_{}", uuid::Uuid::new_v4()),
            event_type: PaymentEventType::PaymentCaptured,
            payment_id: &pay_a_id,
            amount_minor: 10000,
            currency: "INR",
            refund_id: None,
            refund_amount_minor: None,
            refund_status: None,
            payload: &payload,
        };
        store.process_webhook_event(&cap_a).await.unwrap();

        // Capture payment B
        let cap_b = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: &format!("evt_cap_b_{}", uuid::Uuid::new_v4()),
            event_type: PaymentEventType::PaymentCaptured,
            payment_id: &pay_b_id,
            amount_minor: 10000,
            currency: "INR",
            refund_id: None,
            refund_amount_minor: None,
            refund_status: None,
            payload: &payload,
        };
        store.process_webhook_event(&cap_b).await.unwrap();

        // Concurrently attempt to process the exact same refund ID for pay_a and pay_b
        let store_a = Arc::clone(&store);
        let pid_a = pay_a_id.clone();
        let r_id_a = shared_refund_id.clone();
        let evt_a = format!("evt_ref_a_{}", uuid::Uuid::new_v4());
        let p_a = payload.clone();
        let handle_a = tokio::spawn(async move {
            let params = WebhookEventParams {
                provider: "razorpay",
                provider_event_id: &evt_a,
                event_type: PaymentEventType::RefundProcessed,
                payment_id: &pid_a,
                amount_minor: 10000,
                currency: "INR",
                refund_id: Some(&r_id_a),
                refund_amount_minor: Some(3000),
                refund_status: Some("processed"),
                payload: &p_a,
            };
            store_a.process_webhook_event(&params).await
        });

        let store_b = Arc::clone(&store);
        let pid_b = pay_b_id.clone();
        let r_id_b = shared_refund_id.clone();
        let evt_b = format!("evt_ref_b_{}", uuid::Uuid::new_v4());
        let p_b = payload.clone();
        let handle_b = tokio::spawn(async move {
            let params = WebhookEventParams {
                provider: "razorpay",
                provider_event_id: &evt_b,
                event_type: PaymentEventType::RefundProcessed,
                payment_id: &pid_b,
                amount_minor: 10000,
                currency: "INR",
                refund_id: Some(&r_id_b),
                refund_amount_minor: Some(3000),
                refund_status: Some("processed"),
                payload: &p_b,
            };
            store_b.process_webhook_event(&params).await
        });

        let res_a = handle_a.await.unwrap();
        let res_b = handle_b.await.unwrap();

        // Exactly one transaction must win, and the other must be rejected with Mismatch!
        let (winner, loser) = match (&res_a, &res_b) {
            (Ok(_), Err(WebhookStoreError::Mismatch(_))) => (&pay_a_id, &pay_b_id),
            (Err(WebhookStoreError::Mismatch(_)), Ok(_)) => (&pay_b_id, &pay_a_id),
            _ => panic!(
                "Expected exactly one winner and one Mismatch error. Got res_a: {:?}, res_b: {:?}",
                res_a, res_b
            ),
        };

        // Verify winner's balance is updated
        let pay_winner = store.get_payment_record(winner).await.unwrap().unwrap();
        assert_eq!(pay_winner.refunded_amount_minor, 3000);
        assert_eq!(pay_winner.state, PaymentState::PartiallyRefunded);

        // Verify loser's balance was NOT modified
        let pay_loser = store.get_payment_record(loser).await.unwrap().unwrap();
        assert_eq!(
            pay_loser.refunded_amount_minor, 0,
            "Losing payment balance must not be modified"
        );
        assert_eq!(pay_loser.state, PaymentState::Captured);
        assert!(
            pay_loser.refunds.is_empty(),
            "Losing payment must have no refunds recorded"
        );

        // Verify database payment_refunds table has exactly 1 row pointing to winner
        let rf_db = store
            .get_refund_record("razorpay", &shared_refund_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(rf_db.payment_id, *winner);
        assert_eq!(rf_db.amount_minor, 3000);
        assert_eq!(rf_db.status, "processed");
        assert!(rf_db.applied_to_balance);
    }

    #[tokio::test]
    async fn test_postgres_refund_provider_scoping() {
        let pool = match get_test_postgres_pool().await {
            Some(p) => p,
            None => return,
        };
        let store = PostgresWebhookStore::new(pool);
        let payload = serde_json::json!({"scoping_test": true});

        let rzp_pay_id = format!("pay_rzp_sc_{}", uuid::Uuid::new_v4());
        let str_pay_id = format!("pay_str_sc_{}", uuid::Uuid::new_v4());
        let shared_rfnd_id = format!("rfnd_shared_sc_{}", uuid::Uuid::new_v4());

        // Capture payment on razorpay
        let cap_rzp = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: &format!("evt_rzp_cap_{}", uuid::Uuid::new_v4()),
            event_type: PaymentEventType::PaymentCaptured,
            payment_id: &rzp_pay_id,
            amount_minor: 10000,
            currency: "INR",
            refund_id: None,
            refund_amount_minor: None,
            refund_status: None,
            payload: &payload,
        };
        store.process_webhook_event(&cap_rzp).await.unwrap();

        // Capture payment on stripe
        let cap_str = WebhookEventParams {
            provider: "stripe",
            provider_event_id: &format!("evt_str_cap_{}", uuid::Uuid::new_v4()),
            event_type: PaymentEventType::PaymentCaptured,
            payment_id: &str_pay_id,
            amount_minor: 10000,
            currency: "INR",
            refund_id: None,
            refund_amount_minor: None,
            refund_status: None,
            payload: &payload,
        };
        store.process_webhook_event(&cap_str).await.unwrap();

        // Refund under razorpay
        let ref_rzp = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: &format!("evt_rzp_ref_{}", uuid::Uuid::new_v4()),
            event_type: PaymentEventType::RefundProcessed,
            payment_id: &rzp_pay_id,
            amount_minor: 10000,
            currency: "INR",
            refund_id: Some(&shared_rfnd_id),
            refund_amount_minor: Some(2500),
            refund_status: Some("processed"),
            payload: &payload,
        };
        store.process_webhook_event(&ref_rzp).await.unwrap();

        // Refund under stripe with the exact same refund ID string
        let ref_str = WebhookEventParams {
            provider: "stripe",
            provider_event_id: &format!("evt_str_ref_{}", uuid::Uuid::new_v4()),
            event_type: PaymentEventType::RefundProcessed,
            payment_id: &str_pay_id,
            amount_minor: 10000,
            currency: "INR",
            refund_id: Some(&shared_rfnd_id),
            refund_amount_minor: Some(4000),
            refund_status: Some("processed"),
            payload: &payload,
        };
        store.process_webhook_event(&ref_str).await.unwrap();

        // Verify both exist independently in payment_refunds
        let rzp_rec = store
            .get_refund_record("razorpay", &shared_rfnd_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(rzp_rec.payment_id, rzp_pay_id);
        assert_eq!(rzp_rec.amount_minor, 2500);

        let str_rec = store
            .get_refund_record("stripe", &shared_rfnd_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(str_rec.payment_id, str_pay_id);
        assert_eq!(str_rec.amount_minor, 4000);

        // Attempting to reuse razorpay's refund ID on a different payment must fail
        let ref_mismatch = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: &format!("evt_rzp_mis_{}", uuid::Uuid::new_v4()),
            event_type: PaymentEventType::RefundProcessed,
            payment_id: &str_pay_id, // Different payment!
            amount_minor: 10000,
            currency: "INR",
            refund_id: Some(&shared_rfnd_id),
            refund_amount_minor: Some(2500),
            refund_status: Some("processed"),
            payload: &payload,
        };
        let res_mis = store.process_webhook_event(&ref_mismatch).await;
        assert!(matches!(res_mis, Err(WebhookStoreError::Mismatch(_))));
    }

    #[tokio::test]
    async fn test_postgres_refund_failed_then_stale_pending_and_reprocessed() {
        let pool = match get_test_postgres_pool().await {
            Some(p) => p,
            None => return,
        };
        let store = PostgresWebhookStore::new(pool);
        let payload = serde_json::json!({"fail_test": true});

        let pay_id = format!("pay_fail_test_{}", uuid::Uuid::new_v4());
        let rfnd_id = format!("rfnd_fail_test_{}", uuid::Uuid::new_v4());

        // Capture payment
        let cap = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: &format!("evt_cap_{}", uuid::Uuid::new_v4()),
            event_type: PaymentEventType::PaymentCaptured,
            payment_id: &pay_id,
            amount_minor: 10000,
            currency: "INR",
            refund_id: None,
            refund_amount_minor: None,
            refund_status: None,
            payload: &payload,
        };
        store.process_webhook_event(&cap).await.unwrap();

        // 1. Deliver refund.failed
        let ref_failed = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: &format!("evt_fail_{}", uuid::Uuid::new_v4()),
            event_type: PaymentEventType::RefundFailed,
            payment_id: &pay_id,
            amount_minor: 10000,
            currency: "INR",
            refund_id: Some(&rfnd_id),
            refund_amount_minor: Some(3000),
            refund_status: Some("failed"),
            payload: &payload,
        };
        store.process_webhook_event(&ref_failed).await.unwrap();

        let pay1 = store.get_payment_record(&pay_id).await.unwrap().unwrap();
        assert_eq!(pay1.refunded_amount_minor, 0);
        assert_eq!(pay1.state, PaymentState::Captured);
        let rf1 = store
            .get_refund_record("razorpay", &rfnd_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(rf1.status, "failed");
        assert!(!rf1.applied_to_balance);

        // 2. Deliver stale refund.created (pending) -> ignored, must preserve failed status in database
        let ref_pending = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: &format!("evt_pend_{}", uuid::Uuid::new_v4()),
            event_type: PaymentEventType::RefundCreated,
            payment_id: &pay_id,
            amount_minor: 10000,
            currency: "INR",
            refund_id: Some(&rfnd_id),
            refund_amount_minor: Some(3000),
            refund_status: Some("pending"),
            payload: &payload,
        };
        let res_pending = store.process_webhook_event(&ref_pending).await.unwrap();
        match res_pending {
            WebhookProcessingResult::Applied { transition, .. } => {
                assert!(matches!(
                    transition,
                    TransitionOutcome::LateEventIgnored { .. }
                ));
            }
            _ => panic!("Expected Applied with LateEventIgnored"),
        }

        let rf2 = store
            .get_refund_record("razorpay", &rfnd_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            rf2.status, "failed",
            "Postgres: stale pending must not overwrite failed status"
        );
        assert!(!rf2.applied_to_balance);
        let pay2 = store.get_payment_record(&pay_id).await.unwrap().unwrap();
        assert_eq!(pay2.refunded_amount_minor, 0);

        // 3. Deliver refund.processed (reprocessing succeeded)
        let ref_proc = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: &format!("evt_proc_{}", uuid::Uuid::new_v4()),
            event_type: PaymentEventType::RefundProcessed,
            payment_id: &pay_id,
            amount_minor: 10000,
            currency: "INR",
            refund_id: Some(&rfnd_id),
            refund_amount_minor: Some(3000),
            refund_status: Some("processed"),
            payload: &payload,
        };
        store.process_webhook_event(&ref_proc).await.unwrap();

        let rf3 = store
            .get_refund_record("razorpay", &rfnd_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(rf3.status, "processed");
        assert!(rf3.applied_to_balance);
        let pay3 = store.get_payment_record(&pay_id).await.unwrap().unwrap();
        assert_eq!(pay3.refunded_amount_minor, 3000);
        assert_eq!(pay3.state, PaymentState::PartiallyRefunded);
    }

    #[tokio::test]
    async fn test_postgres_refund_speed_changed_before_and_after_processed() {
        let pool = match get_test_postgres_pool().await {
            Some(p) => p,
            None => return,
        };
        let store = PostgresWebhookStore::new(pool);
        let payload = serde_json::json!({"speed_test": true});

        let pay_id = format!("pay_spd_test_{}", uuid::Uuid::new_v4());
        let rfnd_id = format!("rfnd_spd_test_{}", uuid::Uuid::new_v4());

        // Capture payment
        let cap = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: &format!("evt_cap_{}", uuid::Uuid::new_v4()),
            event_type: PaymentEventType::PaymentCaptured,
            payment_id: &pay_id,
            amount_minor: 10000,
            currency: "INR",
            refund_id: None,
            refund_amount_minor: None,
            refund_status: None,
            payload: &payload,
        };
        store.process_webhook_event(&cap).await.unwrap();

        // 1. refund.speed_changed arrives first
        let spd_1 = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: &format!("evt_spd_1_{}", uuid::Uuid::new_v4()),
            event_type: PaymentEventType::RefundSpeedChanged,
            payment_id: &pay_id,
            amount_minor: 10000,
            currency: "INR",
            refund_id: Some(&rfnd_id),
            refund_amount_minor: Some(4000),
            refund_status: Some("processed"), // Raw status from payload
            payload: &payload,
        };
        store.process_webhook_event(&spd_1).await.unwrap();

        let pay1 = store.get_payment_record(&pay_id).await.unwrap().unwrap();
        assert_eq!(
            pay1.refunded_amount_minor, 0,
            "Postgres: speed_changed must not modify balance"
        );
        assert!(
            pay1.refunds.is_empty(),
            "Postgres: speed_changed for unknown refund must not create refund in payment record"
        );
        let rf1 = store.get_refund_record("razorpay", &rfnd_id).await.unwrap();
        assert!(
            rf1.is_none(),
            "Postgres: speed_changed for unknown refund must not create a refund record"
        );

        // 2. refund.processed arrives
        let proc = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: &format!("evt_proc_{}", uuid::Uuid::new_v4()),
            event_type: PaymentEventType::RefundProcessed,
            payment_id: &pay_id,
            amount_minor: 10000,
            currency: "INR",
            refund_id: Some(&rfnd_id),
            refund_amount_minor: Some(4000),
            refund_status: Some("processed"),
            payload: &payload,
        };
        store.process_webhook_event(&proc).await.unwrap();

        let pay2 = store.get_payment_record(&pay_id).await.unwrap().unwrap();
        assert_eq!(pay2.refunded_amount_minor, 4000);
        let rf2 = store
            .get_refund_record("razorpay", &rfnd_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(rf2.status, "processed");
        assert!(rf2.applied_to_balance);

        // 3. refund.speed_changed arrives after processed
        let spd_2 = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: &format!("evt_spd_2_{}", uuid::Uuid::new_v4()),
            event_type: PaymentEventType::RefundSpeedChanged,
            payment_id: &pay_id,
            amount_minor: 10000,
            currency: "INR",
            refund_id: Some(&rfnd_id),
            refund_amount_minor: Some(4000),
            refund_status: Some("processed"),
            payload: &payload,
        };
        store.process_webhook_event(&spd_2).await.unwrap();

        let pay3 = store.get_payment_record(&pay_id).await.unwrap().unwrap();
        assert_eq!(
            pay3.refunded_amount_minor, 4000,
            "Postgres: subsequent speed_changed must not double-apply balance"
        );
        let rf3 = store
            .get_refund_record("razorpay", &rfnd_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(rf3.status, "processed");
        assert!(rf3.applied_to_balance);
    }

    #[tokio::test]
    async fn test_postgres_refund_conflicts_and_transaction_rollback() {
        let pool = match get_test_postgres_pool().await {
            Some(p) => p,
            None => return,
        };
        let store = PostgresWebhookStore::new(pool);
        let payload = serde_json::json!({"rollback_test": true});

        let pay_a_id = format!("pay_rb_a_{}", uuid::Uuid::new_v4());
        let pay_b_id = format!("pay_rb_b_{}", uuid::Uuid::new_v4());
        let rfnd_id = format!("rfnd_rb_{}", uuid::Uuid::new_v4());

        // Capture payment A
        let cap_a = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: &format!("evt_cap_a_{}", uuid::Uuid::new_v4()),
            event_type: PaymentEventType::PaymentCaptured,
            payment_id: &pay_a_id,
            amount_minor: 10000,
            currency: "INR",
            refund_id: None,
            refund_amount_minor: None,
            refund_status: None,
            payload: &payload,
        };
        store.process_webhook_event(&cap_a).await.unwrap();

        // Capture payment B
        let cap_b = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: &format!("evt_cap_b_{}", uuid::Uuid::new_v4()),
            event_type: PaymentEventType::PaymentCaptured,
            payment_id: &pay_b_id,
            amount_minor: 10000,
            currency: "INR",
            refund_id: None,
            refund_amount_minor: None,
            refund_status: None,
            payload: &payload,
        };
        store.process_webhook_event(&cap_b).await.unwrap();

        // Process initial refund on Payment A
        let ref_a = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: &format!("evt_ref_a_{}", uuid::Uuid::new_v4()),
            event_type: PaymentEventType::RefundProcessed,
            payment_id: &pay_a_id,
            amount_minor: 10000,
            currency: "INR",
            refund_id: Some(&rfnd_id),
            refund_amount_minor: Some(2000),
            refund_status: Some("processed"),
            payload: &payload,
        };
        store.process_webhook_event(&ref_a).await.unwrap();

        // Test 1: Conflict on payment ID: deliver event for Payment B claiming the same refund ID
        let conflict_pid = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: &format!("evt_conf_pid_{}", uuid::Uuid::new_v4()),
            event_type: PaymentEventType::RefundProcessed,
            payment_id: &pay_b_id, // Conflict!
            amount_minor: 10000,
            currency: "INR",
            refund_id: Some(&rfnd_id),
            refund_amount_minor: Some(2000),
            refund_status: Some("processed"),
            payload: &payload,
        };
        let res_pid = store.process_webhook_event(&conflict_pid).await;
        assert!(matches!(res_pid, Err(WebhookStoreError::Mismatch(_))));

        // Verify transaction rollback: Payment B was NOT partially updated
        let pay_b = store.get_payment_record(&pay_b_id).await.unwrap().unwrap();
        assert_eq!(pay_b.refunded_amount_minor, 0);
        assert_eq!(pay_b.state, PaymentState::Captured);
        assert!(pay_b.refunds.is_empty());

        // Test 2: Conflict on currency for existing refund
        let conflict_curr = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: &format!("evt_conf_curr_{}", uuid::Uuid::new_v4()),
            event_type: PaymentEventType::RefundProcessed,
            payment_id: &pay_a_id,
            amount_minor: 10000,
            currency: "USD", // Mismatch!
            refund_id: Some(&rfnd_id),
            refund_amount_minor: Some(2000),
            refund_status: Some("processed"),
            payload: &payload,
        };
        let res_curr = store.process_webhook_event(&conflict_curr).await;
        assert!(matches!(res_curr, Err(WebhookStoreError::Mismatch(_))));

        // Test 3: Conflict on amount for existing refund
        let conflict_amt = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: &format!("evt_conf_amt_{}", uuid::Uuid::new_v4()),
            event_type: PaymentEventType::RefundProcessed,
            payment_id: &pay_a_id,
            amount_minor: 10000,
            currency: "INR",
            refund_id: Some(&rfnd_id),
            refund_amount_minor: Some(5000), // Mismatch!
            refund_status: Some("processed"),
            payload: &payload,
        };
        let res_amt = store.process_webhook_event(&conflict_amt).await;
        assert!(matches!(res_amt, Err(WebhookStoreError::Mismatch(_))));

        // Verify Payment A and refund ledger remain pristine
        let pay_a = store.get_payment_record(&pay_a_id).await.unwrap().unwrap();
        assert_eq!(pay_a.refunded_amount_minor, 2000);
        let rf_rec = store
            .get_refund_record("razorpay", &rfnd_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(rf_rec.amount_minor, 2000);
        assert_eq!(rf_rec.currency, "INR");
        assert_eq!(rf_rec.payment_id, pay_a_id);
    }

    #[tokio::test]
    async fn test_in_memory_contradictory_refund_event_status_rejected() {
        let store = InMemoryWebhookStore::new();
        let payload = serde_json::json!({"test": true});

        let p_cap = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: "evt_cap_contra",
            event_type: PaymentEventType::PaymentCaptured,
            payment_id: "pay_contra_mem",
            amount_minor: 10000,
            currency: "INR",
            refund_id: None,
            refund_amount_minor: None,
            refund_status: None,
            payload: &payload,
        };
        store.process_webhook_event(&p_cap).await.unwrap();

        // 1. refund.processed with status failed -> rejected
        let p_proc_failed = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: "evt_proc_fail_1",
            event_type: PaymentEventType::RefundProcessed,
            payment_id: "pay_contra_mem",
            amount_minor: 10000,
            currency: "INR",
            refund_id: Some("rfnd_contra_mem_1"),
            refund_amount_minor: Some(2500),
            refund_status: Some("failed"),
            payload: &payload,
        };
        let res1 = store.process_webhook_event(&p_proc_failed).await;
        assert!(matches!(
            res1,
            Err(WebhookStoreError::PaymentState(
                PaymentError::ContradictoryRefundStatus { .. }
            ))
        ));

        // 1b. refund.processed with status pending -> rejected
        let p_proc_pending = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: "evt_proc_pend_1",
            event_type: PaymentEventType::RefundProcessed,
            payment_id: "pay_contra_mem",
            amount_minor: 10000,
            currency: "INR",
            refund_id: Some("rfnd_contra_mem_1b"),
            refund_amount_minor: Some(2500),
            refund_status: Some("pending"),
            payload: &payload,
        };
        let res1b = store.process_webhook_event(&p_proc_pending).await;
        assert!(matches!(
            res1b,
            Err(WebhookStoreError::PaymentState(
                PaymentError::ContradictoryRefundStatus { .. }
            ))
        ));

        let pay1 = store
            .get_payment_record("pay_contra_mem")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(pay1.refunded_amount_minor, 0);
        assert!(pay1.refunds.is_empty());
        assert!(store
            .get_refund_record("razorpay", "rfnd_contra_mem_1")
            .await
            .unwrap()
            .is_none());
        assert!(store
            .get_refund_record("razorpay", "rfnd_contra_mem_1b")
            .await
            .unwrap()
            .is_none());

        // 2. refund.failed with status processed -> rejected
        let p_fail_proc = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: "evt_fail_proc_1",
            event_type: PaymentEventType::RefundFailed,
            payment_id: "pay_contra_mem",
            amount_minor: 10000,
            currency: "INR",
            refund_id: Some("rfnd_contra_mem_2"),
            refund_amount_minor: Some(2500),
            refund_status: Some("processed"),
            payload: &payload,
        };
        let res2 = store.process_webhook_event(&p_fail_proc).await;
        assert!(matches!(
            res2,
            Err(WebhookStoreError::PaymentState(
                PaymentError::ContradictoryRefundStatus { .. }
            ))
        ));

        // 2b. refund.failed with status pending -> rejected
        let p_fail_pending = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: "evt_fail_pend_1",
            event_type: PaymentEventType::RefundFailed,
            payment_id: "pay_contra_mem",
            amount_minor: 10000,
            currency: "INR",
            refund_id: Some("rfnd_contra_mem_2b"),
            refund_amount_minor: Some(2500),
            refund_status: Some("pending"),
            payload: &payload,
        };
        let res2b = store.process_webhook_event(&p_fail_pending).await;
        assert!(matches!(
            res2b,
            Err(WebhookStoreError::PaymentState(
                PaymentError::ContradictoryRefundStatus { .. }
            ))
        ));

        // 2c. refund.speed_changed with status failed -> rejected
        let p_spd_failed = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: "evt_spd_fail_1",
            event_type: PaymentEventType::RefundSpeedChanged,
            payment_id: "pay_contra_mem",
            amount_minor: 10000,
            currency: "INR",
            refund_id: Some("rfnd_contra_mem_2c"),
            refund_amount_minor: Some(2500),
            refund_status: Some("failed"),
            payload: &payload,
        };
        let res2c = store.process_webhook_event(&p_spd_failed).await;
        assert!(matches!(
            res2c,
            Err(WebhookStoreError::PaymentState(
                PaymentError::ContradictoryRefundStatus { .. }
            ))
        ));

        // 2d. Unknown/unsupported refund status string -> rejected
        let p_unknown_st = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: "evt_unknown_st_1",
            event_type: PaymentEventType::RefundProcessed,
            payment_id: "pay_contra_mem",
            amount_minor: 10000,
            currency: "INR",
            refund_id: Some("rfnd_contra_mem_2d"),
            refund_amount_minor: Some(2500),
            refund_status: Some("unknown_status"),
            payload: &payload,
        };
        let res2d = store.process_webhook_event(&p_unknown_st).await;
        assert!(matches!(
            res2d,
            Err(WebhookStoreError::PaymentState(
                PaymentError::InvalidRefundStatus { .. }
            ))
        ));

        let pay2 = store
            .get_payment_record("pay_contra_mem")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(pay2.refunded_amount_minor, 0);
        assert!(pay2.refunds.is_empty());
        assert!(store
            .get_refund_record("razorpay", "rfnd_contra_mem_2")
            .await
            .unwrap()
            .is_none());
        assert!(store
            .get_refund_record("razorpay", "rfnd_contra_mem_2b")
            .await
            .unwrap()
            .is_none());
        assert!(store
            .get_refund_record("razorpay", "rfnd_contra_mem_2c")
            .await
            .unwrap()
            .is_none());
        assert!(store
            .get_refund_record("razorpay", "rfnd_contra_mem_2d")
            .await
            .unwrap()
            .is_none());

        // 3. Valid refund.created with status "processed" (instant refund)
        let p_inst = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: "evt_inst_cre_1",
            event_type: PaymentEventType::RefundCreated,
            payment_id: "pay_contra_mem",
            amount_minor: 10000,
            currency: "INR",
            refund_id: Some("rfnd_contra_mem_3"),
            refund_amount_minor: Some(4000),
            refund_status: Some("processed"),
            payload: &payload,
        };
        store.process_webhook_event(&p_inst).await.unwrap();

        let pay3 = store
            .get_payment_record("pay_contra_mem")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(pay3.refunded_amount_minor, 4000);
        assert_eq!(pay3.state, PaymentState::PartiallyRefunded);
        let rf3 = store
            .get_refund_record("razorpay", "rfnd_contra_mem_3")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(rf3.status, "processed");
        assert!(rf3.applied_to_balance);

        // 4. Subsequent refund.processed for the instant refund is ignored as duplicate without double counting
        let p_inst_proc = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: "evt_inst_proc_1",
            event_type: PaymentEventType::RefundProcessed,
            payment_id: "pay_contra_mem",
            amount_minor: 10000,
            currency: "INR",
            refund_id: Some("rfnd_contra_mem_3"),
            refund_amount_minor: Some(4000),
            refund_status: Some("processed"),
            payload: &payload,
        };
        store.process_webhook_event(&p_inst_proc).await.unwrap();

        let pay4 = store
            .get_payment_record("pay_contra_mem")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            pay4.refunded_amount_minor, 4000,
            "Subsequent refund.processed must not double-apply balance"
        );
    }

    #[tokio::test]
    async fn test_in_memory_speed_changed_before_captured_with_different_amount() {
        let store = InMemoryWebhookStore::new();
        let payload = serde_json::json!({"test": true});

        let pay_id = "pay_speed_before_cap_mem";
        let rfnd_id = "rfnd_speed_1_mem";
        let evt_spd_1 = "evt_spd_1_mem";
        let evt_cap = "evt_cap_after_spd_mem";
        let evt_spd_2 = "evt_spd_2_mem";

        // Step 1: refund.speed_changed arrives first for unknown payment with fallback refund amount (2000 minor)
        let p_spd_1 = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: evt_spd_1,
            event_type: PaymentEventType::RefundSpeedChanged,
            payment_id: pay_id,
            amount_minor: 2000, // fallback amount when payment entity amount is missing in webhook
            currency: "INR",
            refund_id: Some(rfnd_id),
            refund_amount_minor: Some(2000),
            refund_status: Some("processed"),
            payload: &payload,
        };

        let res_spd_1 = store
            .process_webhook_event(&p_spd_1)
            .await
            .expect("Speed changed on unknown payment must succeed as metadata recorded");

        assert!(
            matches!(
                res_spd_1,
                WebhookProcessingResult::MetadataRecorded {
                    ref payment_id,
                    ..
                } if payment_id == pay_id
            ),
            "Expected MetadataRecorded result"
        );

        // Verify: NO payment or refund record was fabricated!
        assert!(
            store.get_payment_record(pay_id).await.unwrap().is_none(),
            "Payment record must NOT be created by speed_changed on unknown payment"
        );
        assert!(
            store
                .get_refund_record("razorpay", rfnd_id)
                .await
                .unwrap()
                .is_none(),
            "Refund record must NOT be created by speed_changed on unknown payment"
        );
        let inbox_spd = store
            .get_inbox_record("razorpay", evt_spd_1)
            .await
            .unwrap()
            .expect("Inbox record must exist");
        assert_eq!(inbox_spd.status, WebhookStatus::Processed);

        // Step 2: Redelivery of the same speed-changed event is recognized as AlreadyProcessed
        let res_spd_dup = store
            .process_webhook_event(&p_spd_1)
            .await
            .expect("Duplicate speed-changed event should be idempotent");
        assert!(matches!(
            res_spd_dup,
            WebhookProcessingResult::AlreadyProcessed { .. }
        ));

        // Step 3: Authoritative payment.captured arrives later with different amount (10000 minor)
        // MUST NOT be rejected with amount mismatch!
        let p_cap = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: evt_cap,
            event_type: PaymentEventType::PaymentCaptured,
            payment_id: pay_id,
            amount_minor: 10000,
            currency: "INR",
            refund_id: None,
            refund_amount_minor: None,
            refund_status: None,
            payload: &payload,
        };

        let res_cap = store.process_webhook_event(&p_cap).await.expect(
            "payment.captured must succeed and not be poisoned by prior speed-changed event",
        );

        assert!(matches!(res_cap, WebhookProcessingResult::Applied { .. }));

        let pay_after_cap = store
            .get_payment_record(pay_id)
            .await
            .unwrap()
            .expect("Payment record must exist after capture");
        assert_eq!(pay_after_cap.state, PaymentState::Captured);
        assert_eq!(pay_after_cap.amount_minor, 10000);
        assert_eq!(pay_after_cap.refunded_amount_minor, 0);
        assert!(pay_after_cap.refunds.is_empty());

        // Step 4: Subsequent refund.speed_changed arrives now that payment exists (with fallback amount 2000)
        // MUST NOT fail amount check against the 10000 payment record, and MUST NOT fabricate a refund record!
        let p_spd_2 = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: evt_spd_2,
            event_type: PaymentEventType::RefundSpeedChanged,
            payment_id: pay_id,
            amount_minor: 2000,
            currency: "INR",
            refund_id: Some("rfnd_spd_2_mem"),
            refund_amount_minor: Some(2000),
            refund_status: Some("processed"),
            payload: &payload,
        };

        let res_spd_2 = store
            .process_webhook_event(&p_spd_2)
            .await
            .expect("Subsequent speed-changed on captured payment must succeed");
        assert!(matches!(res_spd_2, WebhookProcessingResult::Applied { .. }));

        let pay_after_spd2 = store
            .get_payment_record(pay_id)
            .await
            .unwrap()
            .expect("Payment record must remain intact");
        assert_eq!(pay_after_spd2.state, PaymentState::Captured);
        assert_eq!(pay_after_spd2.amount_minor, 10000);
        assert_eq!(pay_after_spd2.refunded_amount_minor, 0);
        assert!(pay_after_spd2.refunds.is_empty());
        assert!(
            store
                .get_refund_record("razorpay", "rfnd_spd_2_mem")
                .await
                .unwrap()
                .is_none(),
            "Refund record must not be fabricated for unseen refund in speed_changed"
        );
    }

    #[tokio::test]
    async fn test_postgres_contradictory_refund_event_status_rejected() {
        let pool = match get_test_postgres_pool().await {
            Some(p) => p,
            None => return,
        };
        let store = PostgresWebhookStore::new(pool);
        let pay_id = format!("pay_contra_{}", uuid::Uuid::new_v4());
        let rfnd_1 = format!("rfnd_contra_1_{}", uuid::Uuid::new_v4());
        let rfnd_1b = format!("rfnd_contra_1b_{}", uuid::Uuid::new_v4());
        let rfnd_2 = format!("rfnd_contra_2_{}", uuid::Uuid::new_v4());
        let rfnd_2b = format!("rfnd_contra_2b_{}", uuid::Uuid::new_v4());
        let rfnd_2c = format!("rfnd_contra_2c_{}", uuid::Uuid::new_v4());
        let rfnd_2d = format!("rfnd_contra_2d_{}", uuid::Uuid::new_v4());
        let rfnd_3 = format!("rfnd_inst_{}", uuid::Uuid::new_v4());
        let payload = serde_json::json!({"test": true});

        let cap = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: &format!("evt_cap_{}", uuid::Uuid::new_v4()),
            event_type: PaymentEventType::PaymentCaptured,
            payment_id: &pay_id,
            amount_minor: 10000,
            currency: "INR",
            refund_id: None,
            refund_amount_minor: None,
            refund_status: None,
            payload: &payload,
        };
        store.process_webhook_event(&cap).await.unwrap();

        // 1. refund.processed with status failed -> rejected
        let proc_failed = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: &format!("evt_proc_fail_{}", uuid::Uuid::new_v4()),
            event_type: PaymentEventType::RefundProcessed,
            payment_id: &pay_id,
            amount_minor: 10000,
            currency: "INR",
            refund_id: Some(&rfnd_1),
            refund_amount_minor: Some(2500),
            refund_status: Some("failed"),
            payload: &payload,
        };
        let res1 = store.process_webhook_event(&proc_failed).await;
        assert!(matches!(
            res1,
            Err(WebhookStoreError::PaymentState(
                PaymentError::ContradictoryRefundStatus { .. }
            ))
        ));

        // 1b. refund.processed with status pending -> rejected
        let proc_pending = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: &format!("evt_proc_pend_{}", uuid::Uuid::new_v4()),
            event_type: PaymentEventType::RefundProcessed,
            payment_id: &pay_id,
            amount_minor: 10000,
            currency: "INR",
            refund_id: Some(&rfnd_1b),
            refund_amount_minor: Some(2500),
            refund_status: Some("pending"),
            payload: &payload,
        };
        let res1b = store.process_webhook_event(&proc_pending).await;
        assert!(matches!(
            res1b,
            Err(WebhookStoreError::PaymentState(
                PaymentError::ContradictoryRefundStatus { .. }
            ))
        ));

        let pay1 = store.get_payment_record(&pay_id).await.unwrap().unwrap();
        assert_eq!(pay1.refunded_amount_minor, 0);
        assert!(pay1.refunds.is_empty());
        assert!(store
            .get_refund_record("razorpay", &rfnd_1)
            .await
            .unwrap()
            .is_none());
        assert!(store
            .get_refund_record("razorpay", &rfnd_1b)
            .await
            .unwrap()
            .is_none());

        // 2. refund.failed with status processed -> rejected
        let fail_proc = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: &format!("evt_fail_proc_{}", uuid::Uuid::new_v4()),
            event_type: PaymentEventType::RefundFailed,
            payment_id: &pay_id,
            amount_minor: 10000,
            currency: "INR",
            refund_id: Some(&rfnd_2),
            refund_amount_minor: Some(2500),
            refund_status: Some("processed"),
            payload: &payload,
        };
        let res2 = store.process_webhook_event(&fail_proc).await;
        assert!(matches!(
            res2,
            Err(WebhookStoreError::PaymentState(
                PaymentError::ContradictoryRefundStatus { .. }
            ))
        ));

        // 2b. refund.failed with status pending -> rejected
        let fail_pending = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: &format!("evt_fail_pend_{}", uuid::Uuid::new_v4()),
            event_type: PaymentEventType::RefundFailed,
            payment_id: &pay_id,
            amount_minor: 10000,
            currency: "INR",
            refund_id: Some(&rfnd_2b),
            refund_amount_minor: Some(2500),
            refund_status: Some("pending"),
            payload: &payload,
        };
        let res2b = store.process_webhook_event(&fail_pending).await;
        assert!(matches!(
            res2b,
            Err(WebhookStoreError::PaymentState(
                PaymentError::ContradictoryRefundStatus { .. }
            ))
        ));

        // 2c. refund.speed_changed with status failed -> rejected
        let spd_failed = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: &format!("evt_spd_fail_{}", uuid::Uuid::new_v4()),
            event_type: PaymentEventType::RefundSpeedChanged,
            payment_id: &pay_id,
            amount_minor: 10000,
            currency: "INR",
            refund_id: Some(&rfnd_2c),
            refund_amount_minor: Some(2500),
            refund_status: Some("failed"),
            payload: &payload,
        };
        let res2c = store.process_webhook_event(&spd_failed).await;
        assert!(matches!(
            res2c,
            Err(WebhookStoreError::PaymentState(
                PaymentError::ContradictoryRefundStatus { .. }
            ))
        ));

        // 2d. Unknown/unsupported refund status string -> rejected
        let unknown_st = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: &format!("evt_unknown_st_{}", uuid::Uuid::new_v4()),
            event_type: PaymentEventType::RefundProcessed,
            payment_id: &pay_id,
            amount_minor: 10000,
            currency: "INR",
            refund_id: Some(&rfnd_2d),
            refund_amount_minor: Some(2500),
            refund_status: Some("unknown_status"),
            payload: &payload,
        };
        let res2d = store.process_webhook_event(&unknown_st).await;
        assert!(matches!(
            res2d,
            Err(WebhookStoreError::PaymentState(
                PaymentError::InvalidRefundStatus { .. }
            ))
        ));

        let pay2 = store.get_payment_record(&pay_id).await.unwrap().unwrap();
        assert_eq!(pay2.refunded_amount_minor, 0);
        assert!(pay2.refunds.is_empty());
        assert!(store
            .get_refund_record("razorpay", &rfnd_2)
            .await
            .unwrap()
            .is_none());
        assert!(store
            .get_refund_record("razorpay", &rfnd_2b)
            .await
            .unwrap()
            .is_none());
        assert!(store
            .get_refund_record("razorpay", &rfnd_2c)
            .await
            .unwrap()
            .is_none());
        assert!(store
            .get_refund_record("razorpay", &rfnd_2d)
            .await
            .unwrap()
            .is_none());

        // 3. Valid refund.created with status "processed" (instant refund)
        let inst = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: &format!("evt_inst_{}", uuid::Uuid::new_v4()),
            event_type: PaymentEventType::RefundCreated,
            payment_id: &pay_id,
            amount_minor: 10000,
            currency: "INR",
            refund_id: Some(&rfnd_3),
            refund_amount_minor: Some(4000),
            refund_status: Some("processed"),
            payload: &payload,
        };
        store.process_webhook_event(&inst).await.unwrap();

        let pay3 = store.get_payment_record(&pay_id).await.unwrap().unwrap();
        assert_eq!(pay3.refunded_amount_minor, 4000);
        assert_eq!(pay3.state, PaymentState::PartiallyRefunded);
        let rf3 = store
            .get_refund_record("razorpay", &rfnd_3)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(rf3.status, "processed");
        assert!(rf3.applied_to_balance);

        // 4. Subsequent refund.processed for the instant refund is ignored as duplicate without double counting
        let inst_proc = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: &format!("evt_inst_proc_{}", uuid::Uuid::new_v4()),
            event_type: PaymentEventType::RefundProcessed,
            payment_id: &pay_id,
            amount_minor: 10000,
            currency: "INR",
            refund_id: Some(&rfnd_3),
            refund_amount_minor: Some(4000),
            refund_status: Some("processed"),
            payload: &payload,
        };
        store.process_webhook_event(&inst_proc).await.unwrap();

        let pay4 = store.get_payment_record(&pay_id).await.unwrap().unwrap();
        assert_eq!(
            pay4.refunded_amount_minor, 4000,
            "Subsequent refund.processed must not double-apply balance"
        );
    }

    #[tokio::test]
    async fn test_postgres_speed_changed_before_captured_with_different_amount() {
        let pool = match get_test_postgres_pool().await {
            Some(p) => p,
            None => return,
        };
        let store = PostgresWebhookStore::new(pool);
        let pay_id = format!("pay_spd_before_cap_{}", uuid::Uuid::new_v4());
        let rfnd_id = format!("rfnd_spd_1_{}", uuid::Uuid::new_v4());
        let rfnd_id_2 = format!("rfnd_spd_2_{}", uuid::Uuid::new_v4());
        let evt_spd_1 = format!("evt_spd_1_{}", uuid::Uuid::new_v4());
        let evt_cap = format!("evt_cap_after_spd_{}", uuid::Uuid::new_v4());
        let evt_spd_2 = format!("evt_spd_2_{}", uuid::Uuid::new_v4());
        let payload = serde_json::json!({"test": true});

        // Step 1: refund.speed_changed arrives first for unknown payment with fallback refund amount (2000 minor)
        let p_spd_1 = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: &evt_spd_1,
            event_type: PaymentEventType::RefundSpeedChanged,
            payment_id: &pay_id,
            amount_minor: 2000, // fallback amount when payment entity amount is missing in webhook
            currency: "INR",
            refund_id: Some(&rfnd_id),
            refund_amount_minor: Some(2000),
            refund_status: Some("processed"),
            payload: &payload,
        };

        let res_spd_1 = store
            .process_webhook_event(&p_spd_1)
            .await
            .expect("Speed changed on unknown payment must succeed as metadata recorded");

        assert!(
            matches!(
                res_spd_1,
                WebhookProcessingResult::MetadataRecorded {
                    ref payment_id,
                    ..
                } if payment_id == &pay_id
            ),
            "Expected MetadataRecorded result"
        );

        // Verify: NO payment or refund record was fabricated in postgres!
        assert!(
            store.get_payment_record(&pay_id).await.unwrap().is_none(),
            "Payment record must NOT be created by speed_changed on unknown payment"
        );
        assert!(
            store
                .get_refund_record("razorpay", &rfnd_id)
                .await
                .unwrap()
                .is_none(),
            "Refund record must NOT be created by speed_changed on unknown payment"
        );
        let inbox_spd = store
            .get_inbox_record("razorpay", &evt_spd_1)
            .await
            .unwrap()
            .expect("Inbox record must exist");
        assert_eq!(inbox_spd.status, WebhookStatus::Processed);

        // Step 2: Redelivery of the same speed-changed event is recognized as AlreadyProcessed
        let res_spd_dup = store
            .process_webhook_event(&p_spd_1)
            .await
            .expect("Duplicate speed-changed event should be idempotent");
        assert!(matches!(
            res_spd_dup,
            WebhookProcessingResult::AlreadyProcessed { .. }
        ));

        // Step 3: Authoritative payment.captured arrives later with different amount (10000 minor)
        // MUST NOT be rejected with amount mismatch!
        let p_cap = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: &evt_cap,
            event_type: PaymentEventType::PaymentCaptured,
            payment_id: &pay_id,
            amount_minor: 10000,
            currency: "INR",
            refund_id: None,
            refund_amount_minor: None,
            refund_status: None,
            payload: &payload,
        };

        let res_cap = store.process_webhook_event(&p_cap).await.expect(
            "payment.captured must succeed and not be poisoned by prior speed-changed event",
        );

        assert!(matches!(res_cap, WebhookProcessingResult::Applied { .. }));

        let pay_after_cap = store
            .get_payment_record(&pay_id)
            .await
            .unwrap()
            .expect("Payment record must exist after capture");
        assert_eq!(pay_after_cap.state, PaymentState::Captured);
        assert_eq!(pay_after_cap.amount_minor, 10000);
        assert_eq!(pay_after_cap.refunded_amount_minor, 0);
        assert!(pay_after_cap.refunds.is_empty());

        // Step 4: Subsequent refund.speed_changed arrives now that payment exists (with fallback amount 2000)
        // MUST NOT fail amount check against the 10000 payment record, and MUST NOT fabricate a refund record!
        let p_spd_2 = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: &evt_spd_2,
            event_type: PaymentEventType::RefundSpeedChanged,
            payment_id: &pay_id,
            amount_minor: 2000,
            currency: "INR",
            refund_id: Some(&rfnd_id_2),
            refund_amount_minor: Some(2000),
            refund_status: Some("processed"),
            payload: &payload,
        };

        let res_spd_2 = store
            .process_webhook_event(&p_spd_2)
            .await
            .expect("Subsequent speed-changed on captured payment must succeed");
        assert!(matches!(res_spd_2, WebhookProcessingResult::Applied { .. }));

        let pay_after_spd2 = store
            .get_payment_record(&pay_id)
            .await
            .unwrap()
            .expect("Payment record must remain intact");
        assert_eq!(pay_after_spd2.state, PaymentState::Captured);
        assert_eq!(pay_after_spd2.amount_minor, 10000);
        assert_eq!(pay_after_spd2.refunded_amount_minor, 0);
        assert!(pay_after_spd2.refunds.is_empty());
        assert!(
            store
                .get_refund_record("razorpay", &rfnd_id_2)
                .await
                .unwrap()
                .is_none(),
            "Refund record must not be fabricated for unseen refund in speed_changed"
        );
    }

    #[tokio::test]
    async fn test_in_memory_first_seen_refund_before_capture_lifecycle_and_reconciliation() {
        let store = InMemoryWebhookStore::new();
        let payload = serde_json::json!({"test": "pre_refund"});
        let pay_id = "pay_first_seen_01";
        let rfnd_id = "rfnd_first_seen_01";
        let evt_refund = "evt_rfnd_first_seen_01";
        let evt_capture = "evt_cap_first_seen_01";

        // Step 1: Normal refund webhook arrives BEFORE corresponding payment capture.
        // Refund amount (2500) differs substantially from captured payment amount (10000).
        let p_rfnd = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: evt_refund,
            event_type: PaymentEventType::RefundProcessed,
            payment_id: pay_id,
            amount_minor: 0, // Provider omitted payment entity amount
            currency: "INR",
            refund_id: Some(rfnd_id),
            refund_amount_minor: Some(2500),
            refund_status: Some("processed"),
            payload: &payload,
        };

        let res1 = store
            .process_webhook_event(&p_rfnd)
            .await
            .expect("First-seen refund must succeed as unapplied");

        assert!(matches!(
            res1,
            WebhookProcessingResult::Unapplied {
                ref payment_id,
                ..
            } if payment_id == pay_id
        ));

        // Missing payment does NOT acquire a fabricated authoritative amount
        assert!(
            store.get_payment_record(pay_id).await.unwrap().is_none(),
            "Payment record must NOT be fabricated from refund amount"
        );

        // Refund record exists in payment_refunds with applied_to_balance = false
        let rfnd_rec = store
            .get_refund_record("razorpay", rfnd_id)
            .await
            .unwrap()
            .expect("Refund record must be preserved");
        assert_eq!(rfnd_rec.amount_minor, 2500);
        assert_eq!(rfnd_rec.status, "processed");
        assert!(!rfnd_rec.applied_to_balance);

        // Inbox record is in explicit unapplied lifecycle state
        let inbox_rec = store
            .get_inbox_record("razorpay", evt_refund)
            .await
            .unwrap()
            .expect("Inbox record must exist");
        assert_eq!(inbox_rec.status, WebhookStatus::Unapplied);

        // Step 2: Duplicate delivery before capture arrives -> idempotent Unapplied
        let res_dup = store
            .process_webhook_event(&p_rfnd)
            .await
            .expect("Duplicate unapplied delivery must succeed idempotently");
        assert!(matches!(res_dup, WebhookProcessingResult::Unapplied { .. }));
        assert!(store.get_payment_record(pay_id).await.unwrap().is_none());

        // Step 3: Authoritative payment.captured arrives later with actual amount 10000.
        // Reconciliation occurs AUTOMATICALLY triggered by the capture event path without requiring redelivery!
        let p_cap = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: evt_capture,
            event_type: PaymentEventType::PaymentCaptured,
            payment_id: pay_id,
            amount_minor: 10000,
            currency: "INR",
            refund_id: None,
            refund_amount_minor: None,
            refund_status: None,
            payload: &payload,
        };

        let res_cap = store.process_webhook_event(&p_cap).await.expect(
            "payment.captured must succeed and automatically reconcile prior unapplied refund",
        );
        assert!(matches!(res_cap, WebhookProcessingResult::Applied { .. }));

        // 1. The resulting payment immediately has the authoritative captured amount and reconciled refunded balance
        let pay_after_cap = store
            .get_payment_record(pay_id)
            .await
            .unwrap()
            .expect("Payment record must exist after capture");
        assert_eq!(pay_after_cap.state, PaymentState::PartiallyRefunded);
        assert_eq!(pay_after_cap.amount_minor, 10000);
        assert_eq!(pay_after_cap.refunded_amount_minor, 2500);

        // 2. The refund row has status 'processed' and applied_to_balance = true
        let rfnd_rec_after_recon = store
            .get_refund_record("razorpay", rfnd_id)
            .await
            .unwrap()
            .unwrap();
        assert!(rfnd_rec_after_recon.applied_to_balance);
        assert_eq!(rfnd_rec_after_recon.status, "processed");

        // 3. The inbox reaches its documented final state (Processed)
        let inbox_after_recon = store
            .get_inbox_record("razorpay", evt_refund)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(inbox_after_recon.status, WebhookStatus::Processed);

        // Step 4: Redelivery of the refund webhook after automatic reconciliation returns AlreadyProcessed
        let res_recon_dup = store
            .process_webhook_event(&p_rfnd)
            .await
            .expect("Redelivery of reconciled refund must return AlreadyProcessed");
        assert!(matches!(
            res_recon_dup,
            WebhookProcessingResult::AlreadyProcessed { .. }
        ));

        // Duplicate delivery never double-applies the refund
        let pay_final = store.get_payment_record(pay_id).await.unwrap().unwrap();
        assert_eq!(pay_final.state, PaymentState::PartiallyRefunded);
        assert_eq!(pay_final.refunded_amount_minor, 2500);
    }

    #[tokio::test]
    async fn test_in_memory_first_seen_pending_and_failed_refund_semantics() {
        let store = InMemoryWebhookStore::new();
        let payload = serde_json::json!({"test": "pending_and_failed"});
        let pay_id = "pay_pending_fail_01";
        let rfnd_pending_id = "rfnd_pending_01";
        let rfnd_failed_id = "rfnd_failed_01";
        let evt_pending = "evt_pending_01";
        let evt_failed = "evt_failed_01";
        let evt_capture = "evt_cap_pending_fail_01";

        // 1. Pending refund arrives before capture
        let p_pending = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: evt_pending,
            event_type: PaymentEventType::RefundCreated,
            payment_id: pay_id,
            amount_minor: 0,
            currency: "INR",
            refund_id: Some(rfnd_pending_id),
            refund_amount_minor: Some(1500),
            refund_status: Some("pending"),
            payload: &payload,
        };
        let res_p = store.process_webhook_event(&p_pending).await.unwrap();
        assert!(matches!(res_p, WebhookProcessingResult::Unapplied { .. }));

        // 2. Failed refund arrives before capture
        let p_failed = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: evt_failed,
            event_type: PaymentEventType::RefundFailed,
            payment_id: pay_id,
            amount_minor: 0,
            currency: "INR",
            refund_id: Some(rfnd_failed_id),
            refund_amount_minor: Some(1000),
            refund_status: Some("failed"),
            payload: &payload,
        };
        let res_f = store.process_webhook_event(&p_failed).await.unwrap();
        assert!(matches!(res_f, WebhookProcessingResult::Unapplied { .. }));

        // 3. Authoritative capture arrives
        let p_cap = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: evt_capture,
            event_type: PaymentEventType::PaymentCaptured,
            payment_id: pay_id,
            amount_minor: 5000,
            currency: "INR",
            refund_id: None,
            refund_amount_minor: None,
            refund_status: None,
            payload: &payload,
        };
        store.process_webhook_event(&p_cap).await.unwrap();

        // 4. Verification: Pending and failed refunds remain financially unapplied
        let pay_after_cap = store.get_payment_record(pay_id).await.unwrap().unwrap();
        assert_eq!(pay_after_cap.state, PaymentState::Captured);
        assert_eq!(pay_after_cap.refunded_amount_minor, 0);

        let rfnd_p = store
            .get_refund_record("razorpay", rfnd_pending_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(rfnd_p.status, "pending");
        assert!(!rfnd_p.applied_to_balance);

        let rfnd_f = store
            .get_refund_record("razorpay", rfnd_failed_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(rfnd_f.status, "failed");
        assert!(!rfnd_f.applied_to_balance);

        // 5. Subsequent valid refund.processed event for the pending refund arrives -> now transitions and updates balance
        let p_processed = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: "evt_rfnd_processed_after_pending",
            event_type: PaymentEventType::RefundProcessed,
            payment_id: pay_id,
            amount_minor: 0,
            currency: "INR",
            refund_id: Some(rfnd_pending_id),
            refund_amount_minor: Some(1500),
            refund_status: Some("processed"),
            payload: &payload,
        };
        let res_proc = store.process_webhook_event(&p_processed).await.unwrap();
        assert!(matches!(res_proc, WebhookProcessingResult::Applied { .. }));

        let pay_after_proc = store.get_payment_record(pay_id).await.unwrap().unwrap();
        assert_eq!(pay_after_proc.state, PaymentState::PartiallyRefunded);
        assert_eq!(pay_after_proc.refunded_amount_minor, 1500);

        let rfnd_proc = store
            .get_refund_record("razorpay", rfnd_pending_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(rfnd_proc.status, "processed");
        assert!(rfnd_proc.applied_to_balance);
    }

    #[tokio::test]
    async fn test_in_memory_refund_status_precedence_no_downgrade() {
        let store = InMemoryWebhookStore::new();
        let payload = serde_json::json!({"test": "status_precedence"});
        let pay_id = "pay_prec_01";
        let rfnd_id = "rfnd_prec_01";
        let evt_processed = "evt_prec_processed";
        let evt_stale_created = "evt_prec_stale_created";
        let evt_stale_failed = "evt_prec_stale_failed";
        let evt_capture = "evt_prec_capture";

        // 1. refund.processed arrives first when payment is unknown
        let p_proc = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: evt_processed,
            event_type: PaymentEventType::RefundProcessed,
            payment_id: pay_id,
            amount_minor: 0,
            currency: "INR",
            refund_id: Some(rfnd_id),
            refund_amount_minor: Some(2500),
            refund_status: Some("processed"),
            payload: &payload,
        };
        let res1 = store.process_webhook_event(&p_proc).await.unwrap();
        assert!(matches!(res1, WebhookProcessingResult::Unapplied { .. }));

        let rf1 = store
            .get_refund_record("razorpay", rfnd_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(rf1.status, "processed");

        // 2. Late out-of-order refund.created (pending) arrives before capture
        let p_stale_created = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: evt_stale_created,
            event_type: PaymentEventType::RefundCreated,
            payment_id: pay_id,
            amount_minor: 0,
            currency: "INR",
            refund_id: Some(rfnd_id),
            refund_amount_minor: Some(2500),
            refund_status: Some("pending"),
            payload: &payload,
        };
        store.process_webhook_event(&p_stale_created).await.unwrap();

        // Stale pending must NOT downgrade existing processed status
        let rf2 = store
            .get_refund_record("razorpay", rfnd_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            rf2.status, "processed",
            "Stale pending event must not downgrade processed status"
        );

        // 3. Late out-of-order refund.failed arrives before capture
        let p_stale_failed = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: evt_stale_failed,
            event_type: PaymentEventType::RefundFailed,
            payment_id: pay_id,
            amount_minor: 0,
            currency: "INR",
            refund_id: Some(rfnd_id),
            refund_amount_minor: Some(2500),
            refund_status: Some("failed"),
            payload: &payload,
        };
        store.process_webhook_event(&p_stale_failed).await.unwrap();

        // Stale failed must NOT downgrade existing processed status
        let rf3 = store
            .get_refund_record("razorpay", rfnd_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            rf3.status, "processed",
            "Stale failed event must not downgrade processed status"
        );

        // 4. Capture arrives -> automatically reconciles as completed processed refund
        let p_cap = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: evt_capture,
            event_type: PaymentEventType::PaymentCaptured,
            payment_id: pay_id,
            amount_minor: 10000,
            currency: "INR",
            refund_id: None,
            refund_amount_minor: None,
            refund_status: None,
            payload: &payload,
        };
        store.process_webhook_event(&p_cap).await.unwrap();

        let pay_after_cap = store.get_payment_record(pay_id).await.unwrap().unwrap();
        assert_eq!(pay_after_cap.state, PaymentState::PartiallyRefunded);
        assert_eq!(pay_after_cap.refunded_amount_minor, 2500);

        let rf_final = store
            .get_refund_record("razorpay", rfnd_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(rf_final.status, "processed");
        assert!(rf_final.applied_to_balance);

        // Verify all relevant inbox records reached final processed state
        let in_proc = store
            .get_inbox_record("razorpay", evt_processed)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(in_proc.status, WebhookStatus::Processed);

        let in_created = store
            .get_inbox_record("razorpay", evt_stale_created)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(in_created.status, WebhookStatus::Processed);

        let in_failed = store
            .get_inbox_record("razorpay", evt_stale_failed)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(in_failed.status, WebhookStatus::Processed);

        let in_cap = store
            .get_inbox_record("razorpay", evt_capture)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(in_cap.status, WebhookStatus::Processed);

        // 5. Test failed-to-processed recovery before capture
        let recov_pay_id = "pay_inmem_recov_01";
        let recov_rfnd_id = "rfnd_inmem_recov_01";
        let evt_recov_f = "evt_inmem_recov_failed";
        let evt_recov_p = "evt_inmem_recov_processed";
        let evt_recov_cap = "evt_inmem_recov_capture";

        // A. refund.failed arrives before capture
        let p_fail_first = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: evt_recov_f,
            event_type: PaymentEventType::RefundFailed,
            payment_id: recov_pay_id,
            amount_minor: 0,
            currency: "INR",
            refund_id: Some(recov_rfnd_id),
            refund_amount_minor: Some(2000),
            refund_status: Some("failed"),
            payload: &payload,
        };
        store.process_webhook_event(&p_fail_first).await.unwrap();

        let rf_f = store
            .get_refund_record("razorpay", recov_rfnd_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(rf_f.status, "failed");
        assert!(!rf_f.applied_to_balance);

        // B. refund.processed arrives before capture for same refund -> recovers to processed!
        let p_proc_second = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: evt_recov_p,
            event_type: PaymentEventType::RefundProcessed,
            payment_id: recov_pay_id,
            amount_minor: 0,
            currency: "INR",
            refund_id: Some(recov_rfnd_id),
            refund_amount_minor: Some(2000),
            refund_status: Some("processed"),
            payload: &payload,
        };
        store.process_webhook_event(&p_proc_second).await.unwrap();

        let rf_p = store
            .get_refund_record("razorpay", recov_rfnd_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(rf_p.status, "processed");
        assert!(!rf_p.applied_to_balance);

        // C. Capture arrives -> reconciles successfully
        let p_cap_recov = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: evt_recov_cap,
            event_type: PaymentEventType::PaymentCaptured,
            payment_id: recov_pay_id,
            amount_minor: 10000,
            currency: "INR",
            refund_id: None,
            refund_amount_minor: None,
            refund_status: None,
            payload: &payload,
        };
        store.process_webhook_event(&p_cap_recov).await.unwrap();

        let pay_recov = store
            .get_payment_record(recov_pay_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(pay_recov.refunded_amount_minor, 2000);

        let rf_recov_final = store
            .get_refund_record("razorpay", recov_rfnd_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(rf_recov_final.status, "processed");
        assert!(rf_recov_final.applied_to_balance);
    }

    #[tokio::test]
    async fn test_in_memory_reconciliation_failure_recoverable_and_retryable() {
        let store = InMemoryWebhookStore::new();
        let payload = serde_json::json!({"test": "recon_fail"});
        let pay_id = "pay_fail_rec_01";
        let rfnd_id = "rfnd_fail_rec_01";
        let evt_refund = "evt_fail_rec_refund";
        let evt_capture = "evt_fail_rec_cap";

        // 1. Refund arrives with excessive amount (15000 minor units)
        let p_excess_rfnd = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: evt_refund,
            event_type: PaymentEventType::RefundProcessed,
            payment_id: pay_id,
            amount_minor: 0,
            currency: "INR",
            refund_id: Some(rfnd_id),
            refund_amount_minor: Some(15000),
            refund_status: Some("processed"),
            payload: &payload,
        };
        let res1 = store.process_webhook_event(&p_excess_rfnd).await.unwrap();
        assert!(matches!(res1, WebhookProcessingResult::Unapplied { .. }));

        // 2. Capture arrives with authoritative amount 10000 (15000 refund exceeds 10000 balance!)
        let p_cap = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: evt_capture,
            event_type: PaymentEventType::PaymentCaptured,
            payment_id: pay_id,
            amount_minor: 10000,
            currency: "INR",
            refund_id: None,
            refund_amount_minor: None,
            refund_status: None,
            payload: &payload,
        };
        let res_cap = store.process_webhook_event(&p_cap).await.unwrap();
        assert!(matches!(res_cap, WebhookProcessingResult::Applied { .. }));

        // Authoritative payment was safely captured
        let pay = store.get_payment_record(pay_id).await.unwrap().unwrap();
        assert_eq!(pay.state, PaymentState::Captured);
        assert_eq!(pay.amount_minor, 10000);
        assert_eq!(pay.refunded_amount_minor, 0);

        // The excessive refund inbox record was safely preserved in Failed state with diagnostic error
        let inbox_rf = store
            .get_inbox_record("razorpay", evt_refund)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(inbox_rf.status, WebhookStatus::Failed);
        assert!(inbox_rf
            .error_message
            .unwrap()
            .contains("exceeds remaining captured balance"));

        // Refund record in store remains applied_to_balance = false
        let rf_rec = store
            .get_refund_record("razorpay", rfnd_id)
            .await
            .unwrap()
            .unwrap();
        assert!(!rf_rec.applied_to_balance);
    }

    #[tokio::test]
    async fn test_postgres_first_seen_refund_before_capture_lifecycle_and_reconciliation() {
        let pool = match get_test_postgres_pool().await {
            Some(p) => p,
            None => return,
        };
        let store = Arc::new(PostgresWebhookStore::new(pool.clone()));
        let unique_suffix = uuid::Uuid::new_v4();
        let pay_id = format!("pay_pg_pre_{}", unique_suffix);
        let rfnd_id = format!("rfnd_pg_pre_{}", unique_suffix);
        let evt_refund = format!("evt_pg_rfnd_{}", unique_suffix);
        let evt_capture = format!("evt_pg_cap_{}", unique_suffix);
        let payload = serde_json::json!({"pg_test": "pre_refund_reconciliation"});

        // Step 1: Normal refund webhook arrives BEFORE corresponding payment capture
        // Refund amount (3000) differs substantially from captured payment amount (12000)
        let p_rfnd = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: &evt_refund,
            event_type: PaymentEventType::RefundProcessed,
            payment_id: &pay_id,
            amount_minor: 0,
            currency: "INR",
            refund_id: Some(&rfnd_id),
            refund_amount_minor: Some(3000),
            refund_status: Some("processed"),
            payload: &payload,
        };

        let res1 = store
            .process_webhook_event(&p_rfnd)
            .await
            .expect("First-seen refund must succeed as unapplied in postgres");

        assert!(matches!(
            res1,
            WebhookProcessingResult::Unapplied {
                ref payment_id,
                ..
            } if payment_id == &pay_id
        ));

        // Missing payment does NOT acquire a fabricated authoritative amount
        assert!(
            store.get_payment_record(&pay_id).await.unwrap().is_none(),
            "Payment record must NOT be fabricated from refund amount in postgres"
        );

        // Refund record exists in payment_refunds with applied_to_balance = false
        let rfnd_rec = store
            .get_refund_record("razorpay", &rfnd_id)
            .await
            .unwrap()
            .expect("Refund record must be preserved");
        assert_eq!(rfnd_rec.amount_minor, 3000);
        assert_eq!(rfnd_rec.status, "processed");
        assert!(!rfnd_rec.applied_to_balance);

        // Inbox record is in explicit unapplied lifecycle state
        let inbox_rec = store
            .get_inbox_record("razorpay", &evt_refund)
            .await
            .unwrap()
            .expect("Inbox record must exist");
        assert_eq!(inbox_rec.status, WebhookStatus::Unapplied);

        // Step 2: Duplicate delivery before capture arrives -> idempotent Unapplied
        let res_dup = store
            .process_webhook_event(&p_rfnd)
            .await
            .expect("Duplicate unapplied delivery must succeed idempotently in postgres");
        assert!(matches!(res_dup, WebhookProcessingResult::Unapplied { .. }));
        assert!(store.get_payment_record(&pay_id).await.unwrap().is_none());

        // Step 3: Authoritative payment.captured arrives later with actual amount 12000.
        // Reconciliation occurs AUTOMATICALLY triggered by the capture event path without requiring redelivery!
        let p_cap = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: &evt_capture,
            event_type: PaymentEventType::PaymentCaptured,
            payment_id: &pay_id,
            amount_minor: 12000,
            currency: "INR",
            refund_id: None,
            refund_amount_minor: None,
            refund_status: None,
            payload: &payload,
        };

        let res_cap = store.process_webhook_event(&p_cap).await.expect(
            "payment.captured must succeed and automatically reconcile prior unapplied refund",
        );
        assert!(matches!(res_cap, WebhookProcessingResult::Applied { .. }));

        // 1. The resulting payment immediately has the authoritative captured amount and reconciled refunded balance
        let pay_after_cap = store
            .get_payment_record(&pay_id)
            .await
            .unwrap()
            .expect("Payment record must exist after capture");
        assert_eq!(pay_after_cap.state, PaymentState::PartiallyRefunded);
        assert_eq!(pay_after_cap.amount_minor, 12000);
        assert_eq!(pay_after_cap.refunded_amount_minor, 3000);

        // 2. The refund row has status 'processed' and applied_to_balance = true
        let rfnd_rec_after_recon = store
            .get_refund_record("razorpay", &rfnd_id)
            .await
            .unwrap()
            .unwrap();
        assert!(rfnd_rec_after_recon.applied_to_balance);
        assert_eq!(rfnd_rec_after_recon.status, "processed");

        // 3. The inbox reaches its documented final state (Processed)
        let inbox_after_recon = store
            .get_inbox_record("razorpay", &evt_refund)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(inbox_after_recon.status, WebhookStatus::Processed);

        // Step 4: Redelivery of the refund webhook after automatic reconciliation returns AlreadyProcessed
        let res_post_dup = store
            .process_webhook_event(&p_rfnd)
            .await
            .expect("Duplicate event after processing must return AlreadyProcessed");
        assert!(matches!(
            res_post_dup,
            WebhookProcessingResult::AlreadyProcessed { .. }
        ));

        // Duplicate delivery never double-applies the refund
        let pay_final = store.get_payment_record(&pay_id).await.unwrap().unwrap();
        assert_eq!(pay_final.state, PaymentState::PartiallyRefunded);
        assert_eq!(pay_final.refunded_amount_minor, 3000);
    }

    #[tokio::test]
    async fn test_postgres_first_seen_pending_and_failed_refund_semantics() {
        let pool = match get_test_postgres_pool().await {
            Some(p) => p,
            None => return,
        };
        let store = Arc::new(PostgresWebhookStore::new(pool));
        let unique_suffix = uuid::Uuid::new_v4();
        let pay_id = format!("pay_pg_pf_{}", unique_suffix);
        let rfnd_pending_id = format!("rfnd_pg_pend_{}", unique_suffix);
        let rfnd_failed_id = format!("rfnd_pg_fail_{}", unique_suffix);
        let evt_pending = format!("evt_pg_pend_{}", unique_suffix);
        let evt_failed = format!("evt_pg_fail_{}", unique_suffix);
        let evt_capture = format!("evt_pg_cap_{}", unique_suffix);
        let payload = serde_json::json!({"pg_test": "pending_and_failed"});

        // 1. Pending refund arrives before capture
        let p_pending = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: &evt_pending,
            event_type: PaymentEventType::RefundCreated,
            payment_id: &pay_id,
            amount_minor: 0,
            currency: "INR",
            refund_id: Some(&rfnd_pending_id),
            refund_amount_minor: Some(1500),
            refund_status: Some("pending"),
            payload: &payload,
        };
        let res_p = store.process_webhook_event(&p_pending).await.unwrap();
        assert!(matches!(res_p, WebhookProcessingResult::Unapplied { .. }));

        // 2. Failed refund arrives before capture
        let p_failed = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: &evt_failed,
            event_type: PaymentEventType::RefundFailed,
            payment_id: &pay_id,
            amount_minor: 0,
            currency: "INR",
            refund_id: Some(&rfnd_failed_id),
            refund_amount_minor: Some(1000),
            refund_status: Some("failed"),
            payload: &payload,
        };
        let res_f = store.process_webhook_event(&p_failed).await.unwrap();
        assert!(matches!(res_f, WebhookProcessingResult::Unapplied { .. }));

        // 3. Authoritative capture arrives
        let p_cap = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: &evt_capture,
            event_type: PaymentEventType::PaymentCaptured,
            payment_id: &pay_id,
            amount_minor: 6000,
            currency: "INR",
            refund_id: None,
            refund_amount_minor: None,
            refund_status: None,
            payload: &payload,
        };
        store.process_webhook_event(&p_cap).await.unwrap();

        // 4. Verification: Pending and failed refunds remain financially unapplied
        let pay_after_cap = store.get_payment_record(&pay_id).await.unwrap().unwrap();
        assert_eq!(pay_after_cap.state, PaymentState::Captured);
        assert_eq!(pay_after_cap.refunded_amount_minor, 0);

        let rfnd_p = store
            .get_refund_record("razorpay", &rfnd_pending_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(rfnd_p.status, "pending");
        assert!(!rfnd_p.applied_to_balance);

        let rfnd_f = store
            .get_refund_record("razorpay", &rfnd_failed_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(rfnd_f.status, "failed");
        assert!(!rfnd_f.applied_to_balance);

        // 5. Subsequent valid refund.processed event for the pending refund arrives -> transitions and updates balance
        let evt_proc = format!("evt_pg_proc_{}", unique_suffix);
        let p_processed = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: &evt_proc,
            event_type: PaymentEventType::RefundProcessed,
            payment_id: &pay_id,
            amount_minor: 0,
            currency: "INR",
            refund_id: Some(&rfnd_pending_id),
            refund_amount_minor: Some(1500),
            refund_status: Some("processed"),
            payload: &payload,
        };
        let res_proc = store.process_webhook_event(&p_processed).await.unwrap();
        assert!(matches!(res_proc, WebhookProcessingResult::Applied { .. }));

        let pay_after_proc = store.get_payment_record(&pay_id).await.unwrap().unwrap();
        assert_eq!(pay_after_proc.state, PaymentState::PartiallyRefunded);
        assert_eq!(pay_after_proc.refunded_amount_minor, 1500);

        let rfnd_proc = store
            .get_refund_record("razorpay", &rfnd_pending_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(rfnd_proc.status, "processed");
        assert!(rfnd_proc.applied_to_balance);
    }

    #[tokio::test]
    async fn test_postgres_refund_status_precedence_no_downgrade() {
        let pool = match get_test_postgres_pool().await {
            Some(p) => p,
            None => return,
        };
        let store = Arc::new(PostgresWebhookStore::new(pool));
        let unique_suffix = uuid::Uuid::new_v4();
        let pay_id = format!("pay_pg_prec_{}", unique_suffix);
        let rfnd_id = format!("rfnd_pg_prec_{}", unique_suffix);
        let evt_processed = format!("evt_pg_proc_{}", unique_suffix);
        let evt_stale_created = format!("evt_pg_stale_c_{}", unique_suffix);
        let evt_stale_failed = format!("evt_pg_stale_f_{}", unique_suffix);
        let evt_capture = format!("evt_pg_cap_{}", unique_suffix);
        let payload = serde_json::json!({"pg_test": "status_precedence"});

        // 1. refund.processed arrives first when payment is unknown
        let p_proc = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: &evt_processed,
            event_type: PaymentEventType::RefundProcessed,
            payment_id: &pay_id,
            amount_minor: 0,
            currency: "INR",
            refund_id: Some(&rfnd_id),
            refund_amount_minor: Some(3000),
            refund_status: Some("processed"),
            payload: &payload,
        };
        let res1 = store.process_webhook_event(&p_proc).await.unwrap();
        assert!(matches!(res1, WebhookProcessingResult::Unapplied { .. }));

        let rf1 = store
            .get_refund_record("razorpay", &rfnd_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(rf1.status, "processed");

        // 2. Late out-of-order refund.created (pending) arrives before capture
        let p_stale_created = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: &evt_stale_created,
            event_type: PaymentEventType::RefundCreated,
            payment_id: &pay_id,
            amount_minor: 0,
            currency: "INR",
            refund_id: Some(&rfnd_id),
            refund_amount_minor: Some(3000),
            refund_status: Some("pending"),
            payload: &payload,
        };
        store.process_webhook_event(&p_stale_created).await.unwrap();

        // Stale pending must NOT downgrade existing processed status in PostgreSQL
        let rf2 = store
            .get_refund_record("razorpay", &rfnd_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            rf2.status, "processed",
            "Stale pending event must not downgrade processed status in PostgreSQL"
        );

        // 3. Late out-of-order refund.failed arrives before capture
        let p_stale_failed = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: &evt_stale_failed,
            event_type: PaymentEventType::RefundFailed,
            payment_id: &pay_id,
            amount_minor: 0,
            currency: "INR",
            refund_id: Some(&rfnd_id),
            refund_amount_minor: Some(3000),
            refund_status: Some("failed"),
            payload: &payload,
        };
        store.process_webhook_event(&p_stale_failed).await.unwrap();

        // Stale failed must NOT downgrade existing processed status in PostgreSQL
        let rf3 = store
            .get_refund_record("razorpay", &rfnd_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            rf3.status, "processed",
            "Stale failed event must not downgrade processed status in PostgreSQL"
        );

        // 4. Capture arrives -> automatically reconciles as completed processed refund
        let p_cap = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: &evt_capture,
            event_type: PaymentEventType::PaymentCaptured,
            payment_id: &pay_id,
            amount_minor: 12000,
            currency: "INR",
            refund_id: None,
            refund_amount_minor: None,
            refund_status: None,
            payload: &payload,
        };
        store.process_webhook_event(&p_cap).await.unwrap();

        let pay_after_cap = store.get_payment_record(&pay_id).await.unwrap().unwrap();
        assert_eq!(pay_after_cap.state, PaymentState::PartiallyRefunded);
        assert_eq!(pay_after_cap.refunded_amount_minor, 3000);

        let rf_final = store
            .get_refund_record("razorpay", &rfnd_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(rf_final.status, "processed");
        assert!(rf_final.applied_to_balance);

        // Verify all relevant inbox records reached final processed state in PostgreSQL
        let in_proc = store
            .get_inbox_record("razorpay", &evt_processed)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(in_proc.status, WebhookStatus::Processed);

        let in_created = store
            .get_inbox_record("razorpay", &evt_stale_created)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(in_created.status, WebhookStatus::Processed);

        let in_failed = store
            .get_inbox_record("razorpay", &evt_stale_failed)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(in_failed.status, WebhookStatus::Processed);

        let in_cap = store
            .get_inbox_record("razorpay", &evt_capture)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(in_cap.status, WebhookStatus::Processed);

        // 5. Test failed-to-processed recovery before capture in PostgreSQL
        let recov_pay_id = format!("pay_pg_recov_{}", unique_suffix);
        let recov_rfnd_id = format!("rfnd_pg_recov_{}", unique_suffix);
        let evt_recov_f = format!("evt_pg_recov_f_{}", unique_suffix);
        let evt_recov_p = format!("evt_pg_recov_p_{}", unique_suffix);
        let evt_recov_cap = format!("evt_pg_recov_cap_{}", unique_suffix);

        // A. refund.failed arrives before capture
        let p_fail_first = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: &evt_recov_f,
            event_type: PaymentEventType::RefundFailed,
            payment_id: &recov_pay_id,
            amount_minor: 0,
            currency: "INR",
            refund_id: Some(&recov_rfnd_id),
            refund_amount_minor: Some(2500),
            refund_status: Some("failed"),
            payload: &payload,
        };
        store.process_webhook_event(&p_fail_first).await.unwrap();

        let rf_f = store
            .get_refund_record("razorpay", &recov_rfnd_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(rf_f.status, "failed");
        assert!(!rf_f.applied_to_balance);

        // B. refund.processed arrives before capture for same refund -> recovers to processed!
        let p_proc_second = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: &evt_recov_p,
            event_type: PaymentEventType::RefundProcessed,
            payment_id: &recov_pay_id,
            amount_minor: 0,
            currency: "INR",
            refund_id: Some(&recov_rfnd_id),
            refund_amount_minor: Some(2500),
            refund_status: Some("processed"),
            payload: &payload,
        };
        store.process_webhook_event(&p_proc_second).await.unwrap();

        let rf_p = store
            .get_refund_record("razorpay", &recov_rfnd_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(rf_p.status, "processed");
        assert!(!rf_p.applied_to_balance);

        // C. Capture arrives -> automatically reconciles as completed processed refund
        let p_cap_recov = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: &evt_recov_cap,
            event_type: PaymentEventType::PaymentCaptured,
            payment_id: &recov_pay_id,
            amount_minor: 10000,
            currency: "INR",
            refund_id: None,
            refund_amount_minor: None,
            refund_status: None,
            payload: &payload,
        };
        store.process_webhook_event(&p_cap_recov).await.unwrap();

        let pay_recov = store
            .get_payment_record(&recov_pay_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(pay_recov.refunded_amount_minor, 2500);

        let rf_recov_final = store
            .get_refund_record("razorpay", &recov_rfnd_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(rf_recov_final.status, "processed");
        assert!(rf_recov_final.applied_to_balance);
    }

    #[tokio::test]
    async fn test_postgres_reconciliation_write_failure_rollback_and_retry_recovery() {
        let pool = match get_test_postgres_pool().await {
            Some(p) => p,
            None => return,
        };
        let store = Arc::new(PostgresWebhookStore::new(pool.clone()));
        let unique_suffix = uuid::Uuid::new_v4();
        let pay_id = format!("pay_pg_wb_fail_{}", unique_suffix);
        let rfnd_id = format!("rfnd_pg_wb_sim_fail_{}", unique_suffix);
        let evt_refund = format!("evt_pg_wb_rfnd_{}", unique_suffix);
        let evt_capture = format!("evt_pg_wb_cap_{}", unique_suffix);
        let payload = serde_json::json!({"pg_test": "write_fail"});

        // 1. Deliver unapplied refund before capture
        let p_rfnd = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: &evt_refund,
            event_type: PaymentEventType::RefundProcessed,
            payment_id: &pay_id,
            amount_minor: 0,
            currency: "INR",
            refund_id: Some(&rfnd_id),
            refund_amount_minor: Some(3000),
            refund_status: Some("processed"),
            payload: &payload,
        };
        let res1 = store.process_webhook_event(&p_rfnd).await.unwrap();
        assert!(matches!(res1, WebhookProcessingResult::Unapplied { .. }));

        let rf_initial = store
            .get_refund_record("razorpay", &rfnd_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(rf_initial.status, "processed");
        assert!(!rf_initial.applied_to_balance);

        let inbox_rf_initial = store
            .get_inbox_record("razorpay", &evt_refund)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(inbox_rf_initial.status, WebhookStatus::Unapplied);

        // 2. Install a test-only trigger on payment_refunds that fails updates on this simulated refund ID
        let fn_name = format!("fail_recon_wb_{}", unique_suffix.simple());
        let trg_name = format!("trg_fail_wb_{}", unique_suffix.simple());
        sqlx::query(&format!(
            r#"
            CREATE OR REPLACE FUNCTION {}() RETURNS TRIGGER AS $$
            BEGIN
                IF NEW.refund_id = '{}' AND NEW.applied_to_balance = true THEN
                    RAISE EXCEPTION 'Simulated reconciliation database write failure for test';
                END IF;
                RETURN NEW;
            END;
            $$ LANGUAGE plpgsql;
            "#,
            fn_name, rfnd_id
        ))
        .execute(&pool)
        .await
        .expect("Function setup must succeed");

        sqlx::query(&format!(
            r#"
            CREATE TRIGGER {}
            BEFORE UPDATE OR INSERT ON payment_refunds
            FOR EACH ROW EXECUTE FUNCTION {}();
            "#,
            trg_name, fn_name
        ))
        .execute(&pool)
        .await
        .expect("Trigger setup must succeed");

        // 3. Deliver payment.captured -> reconciliation write fails
        let p_cap = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: &evt_capture,
            event_type: PaymentEventType::PaymentCaptured,
            payment_id: &pay_id,
            amount_minor: 10000,
            currency: "INR",
            refund_id: None,
            refund_amount_minor: None,
            refund_status: None,
            payload: &payload,
        };
        let res_cap = store.process_webhook_event(&p_cap).await;

        // Transaction reports failure (propagated from database write failure)
        assert!(
            matches!(res_cap, Err(WebhookStoreError::Database(ref msg)) if msg.contains("Simulated reconciliation database write failure")),
            "Expected Database error from write failure, got: {:?}",
            res_cap
        );

        // Verify transaction rolled back completely:
        // Payment record was NOT committed
        let pay_record = store.get_payment_record(&pay_id).await.unwrap();
        assert!(
            pay_record.is_none(),
            "Payment record must NOT be committed on write failure"
        );

        // Refund row was NOT left inconsistent (still status 'processed', applied_to_balance = false)
        let rf_after_fail = store
            .get_refund_record("razorpay", &rfnd_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(rf_after_fail.status, "processed");
        assert!(
            !rf_after_fail.applied_to_balance,
            "Refund must NOT be left applied_to_balance = true"
        );

        // Refund inbox record is NOT incorrectly marked processed (remains unapplied)
        let inbox_rf_after_fail = store
            .get_inbox_record("razorpay", &evt_refund)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(inbox_rf_after_fail.status, WebhookStatus::Unapplied);

        // Capture inbox record was not committed as processed
        let inbox_cap_after_fail = store
            .get_inbox_record("razorpay", &evt_capture)
            .await
            .unwrap();
        assert!(
            inbox_cap_after_fail.is_none()
                || inbox_cap_after_fail.unwrap().status != WebhookStatus::Processed,
            "Capture inbox record must not be committed as processed"
        );

        // 4. Remove the failure trigger
        let _ = sqlx::query(&format!(
            "DROP TRIGGER IF EXISTS {} ON payment_refunds;",
            trg_name
        ))
        .execute(&pool)
        .await;
        let _ = sqlx::query(&format!("DROP FUNCTION IF EXISTS {}();", fn_name))
            .execute(&pool)
            .await;

        // 5. Retry the capture delivery -> succeeds and cleanly reconciles
        let retry_res = store.process_webhook_event(&p_cap).await.unwrap();
        assert!(matches!(retry_res, WebhookProcessingResult::Applied { .. }));

        let pay_recovered = store.get_payment_record(&pay_id).await.unwrap().unwrap();
        assert_eq!(pay_recovered.state, PaymentState::PartiallyRefunded);
        assert_eq!(pay_recovered.amount_minor, 10000);
        assert_eq!(pay_recovered.refunded_amount_minor, 3000);

        let rf_recovered = store
            .get_refund_record("razorpay", &rfnd_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(rf_recovered.status, "processed");
        assert!(rf_recovered.applied_to_balance);

        let inbox_rf_final = store
            .get_inbox_record("razorpay", &evt_refund)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(inbox_rf_final.status, WebhookStatus::Processed);

        let inbox_cap_final = store
            .get_inbox_record("razorpay", &evt_capture)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(inbox_cap_final.status, WebhookStatus::Processed);
    }

    #[tokio::test]
    async fn test_postgres_reconciliation_failure_recoverable_and_retryable() {
        let pool = match get_test_postgres_pool().await {
            Some(p) => p,
            None => return,
        };
        let store = Arc::new(PostgresWebhookStore::new(pool));
        let unique_suffix = uuid::Uuid::new_v4();
        let pay_id = format!("pay_pg_fail_rec_{}", unique_suffix);
        let rfnd_id = format!("rfnd_pg_fail_rec_{}", unique_suffix);
        let evt_refund = format!("evt_pg_fail_rfnd_{}", unique_suffix);
        let evt_capture = format!("evt_pg_fail_cap_{}", unique_suffix);
        let payload = serde_json::json!({"pg_test": "recon_fail"});

        // 1. Refund arrives with excessive amount (18000 minor units)
        let p_excess_rfnd = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: &evt_refund,
            event_type: PaymentEventType::RefundProcessed,
            payment_id: &pay_id,
            amount_minor: 0,
            currency: "INR",
            refund_id: Some(&rfnd_id),
            refund_amount_minor: Some(18000),
            refund_status: Some("processed"),
            payload: &payload,
        };
        let res1 = store.process_webhook_event(&p_excess_rfnd).await.unwrap();
        assert!(matches!(res1, WebhookProcessingResult::Unapplied { .. }));

        // 2. Capture arrives with authoritative amount 12000 (18000 refund exceeds 12000 balance!)
        let p_cap = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: &evt_capture,
            event_type: PaymentEventType::PaymentCaptured,
            payment_id: &pay_id,
            amount_minor: 12000,
            currency: "INR",
            refund_id: None,
            refund_amount_minor: None,
            refund_status: None,
            payload: &payload,
        };
        let res_cap = store.process_webhook_event(&p_cap).await.unwrap();
        assert!(matches!(res_cap, WebhookProcessingResult::Applied { .. }));

        // Authoritative payment was safely captured
        let pay = store.get_payment_record(&pay_id).await.unwrap().unwrap();
        assert_eq!(pay.state, PaymentState::Captured);
        assert_eq!(pay.amount_minor, 12000);
        assert_eq!(pay.refunded_amount_minor, 0);

        // The excessive refund inbox record was safely preserved in Failed state with diagnostic error
        let inbox_rf = store
            .get_inbox_record("razorpay", &evt_refund)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(inbox_rf.status, WebhookStatus::Failed);
        assert!(inbox_rf
            .error_message
            .unwrap()
            .contains("exceeds remaining captured balance"));

        // Refund record in store remains applied_to_balance = false
        let rf_rec = store
            .get_refund_record("razorpay", &rfnd_id)
            .await
            .unwrap()
            .unwrap();
        assert!(!rf_rec.applied_to_balance);
    }

    #[tokio::test]
    async fn test_postgres_legacy_schema_migration_and_upgrade() {
        let pool = match get_test_postgres_pool().await {
            Some(p) => p,
            None => return,
        };

        // Simulate legacy schema: single column PK on refund_id, missing applied_to_balance
        // Drop constraints and columns to recreate legacy state
        let _ = sqlx::query("DROP TABLE IF EXISTS payment_refunds_legacy_test;")
            .execute(&pool)
            .await;
        sqlx::query(
            r#"
            CREATE TABLE payment_refunds_legacy_test (
                provider VARCHAR(64) NOT NULL,
                refund_id VARCHAR(255) PRIMARY KEY,
                payment_id VARCHAR(255) NOT NULL,
                amount_minor BIGINT NOT NULL,
                currency VARCHAR(10) NOT NULL,
                status VARCHAR(50) NOT NULL,
                created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
                updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
            );
            "#,
        )
        .execute(&pool)
        .await
        .expect("Creating legacy test table must succeed");

        // Insert legacy row into legacy test table
        sqlx::query(
            r#"
            INSERT INTO payment_refunds_legacy_test (
                provider, refund_id, payment_id, amount_minor, currency, status
            ) VALUES ('razorpay', 'rfnd_legacy_01', 'pay_legacy_01', 5000, 'INR', 'processed');
            "#,
        )
        .execute(&pool)
        .await
        .expect("Inserting legacy row must succeed");

        // Run upgrade migration block targeting the table
        let upgrade_sql = r#"
            DO $$
            DECLARE
                v_pk_name TEXT;
            BEGIN
                SELECT tc.constraint_name INTO v_pk_name
                FROM information_schema.table_constraints tc
                JOIN information_schema.key_column_usage kcu 
                  ON tc.constraint_name = kcu.constraint_name AND tc.table_schema = kcu.table_schema
                WHERE tc.table_name = 'payment_refunds_legacy_test' 
                  AND tc.constraint_type = 'PRIMARY KEY'
                GROUP BY tc.constraint_name
                HAVING COUNT(*) = 1 AND MAX(kcu.column_name) = 'refund_id';

                IF v_pk_name IS NOT NULL THEN
                    EXECUTE 'ALTER TABLE payment_refunds_legacy_test DROP CONSTRAINT ' || quote_ident(v_pk_name);
                    ALTER TABLE payment_refunds_legacy_test ADD PRIMARY KEY (provider, refund_id);
                END IF;

                IF NOT EXISTS (
                    SELECT 1 FROM information_schema.columns 
                    WHERE table_name = 'payment_refunds_legacy_test' AND column_name = 'applied_to_balance'
                ) THEN
                    ALTER TABLE payment_refunds_legacy_test ADD COLUMN applied_to_balance BOOLEAN NOT NULL DEFAULT FALSE;
                END IF;
            END $$;
        "#;
        sqlx::query(upgrade_sql)
            .execute(&pool)
            .await
            .expect("Legacy upgrade script must succeed");

        // Verify primary key is now composite (provider, refund_id)
        let pk_cols: Vec<String> = sqlx::query(
            r#"
            SELECT kcu.column_name
            FROM information_schema.table_constraints tc
            JOIN information_schema.key_column_usage kcu 
              ON tc.constraint_name = kcu.constraint_name AND tc.table_schema = kcu.table_schema
            WHERE tc.table_name = 'payment_refunds_legacy_test' AND tc.constraint_type = 'PRIMARY KEY'
            ORDER BY kcu.ordinal_position;
            "#
        )
        .map(|r: sqlx::postgres::PgRow| r.get("column_name"))
        .fetch_all(&pool)
        .await
        .expect("Querying PK columns must succeed");

        assert_eq!(
            pk_cols,
            vec!["provider".to_string(), "refund_id".to_string()]
        );

        // Verify applied_to_balance column exists and preserved existing row with FALSE
        let row = sqlx::query(
            "SELECT amount_minor, status, applied_to_balance FROM payment_refunds_legacy_test WHERE refund_id = 'rfnd_legacy_01';"
        )
        .fetch_one(&pool)
        .await
        .expect("Querying legacy row must succeed");

        let amt: i64 = row.get("amount_minor");
        let st: String = row.get("status");
        let applied: bool = row.get("applied_to_balance");
        assert_eq!(amt, 5000);
        assert_eq!(st, "processed");
        assert!(!applied);

        // Clean up legacy test table
        let _ = sqlx::query("DROP TABLE payment_refunds_legacy_test;")
            .execute(&pool)
            .await;
    }

    #[tokio::test]
    async fn test_in_memory_durable_webhook_delivery_audit_and_merchant_isolation() {
        let store = InMemoryWebhookStore::new();
        let now = Utc::now();

        store
            .record_payment_attempt(&PaymentAttemptRecord {
                transaction_id: "tx_dlv_1".to_string(),
                merchant_id: "merch_alpha".to_string(),
                provider: "razorpay".to_string(),
                provider_order_id: Some("order_dlv_1".to_string()),
                payment_reference: Some("pay_dlv_1".to_string()),
                amount_minor: 50000,
                currency: "INR".to_string(),
                state: "created".to_string(),
                created_at: now,
                updated_at: now,
            })
            .await
            .unwrap();

        let payload = serde_json::json!({ "event": "payment.captured" });
        let params = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: "evt_dlv_1",
            event_type: PaymentEventType::PaymentCaptured,
            payment_id: "pay_dlv_1",
            amount_minor: 50000,
            currency: "INR",
            refund_id: None,
            refund_amount_minor: None,
            refund_status: None,
            payload: &payload,
        };

        let r1 = store.process_webhook_event(&params).await.unwrap();
        assert!(matches!(r1, WebhookProcessingResult::Applied { .. }));

        let r2 = store.process_webhook_event(&params).await.unwrap();
        assert!(matches!(
            r2,
            WebhookProcessingResult::AlreadyProcessed { .. }
        ));

        // Merchant alpha sees both deliveries with full duplicate linkage
        let audits_alpha = store
            .list_webhook_delivery_audits_for_payment("merch_alpha", "pay_dlv_1", 20)
            .await
            .unwrap();
        assert_eq!(audits_alpha.len(), 2);
        assert_eq!(audits_alpha[0].attempt_number, 1);
        assert!(!audits_alpha[0].is_duplicate);
        assert_eq!(audits_alpha[0].deduplication_result, "unique_accepted");
        assert_eq!(audits_alpha[0].final_disposition, "accepted");
        assert!(audits_alpha[0].original_delivery_id.is_none());

        assert_eq!(audits_alpha[1].attempt_number, 2);
        assert!(audits_alpha[1].is_duplicate);
        assert_eq!(audits_alpha[1].deduplication_result, "duplicate_suppressed");
        assert_eq!(audits_alpha[1].final_disposition, "deduplicated_noop");
        assert_eq!(
            audits_alpha[1].original_delivery_id.as_deref(),
            Some(audits_alpha[0].delivery_id.as_str())
        );

        // Merchant beta cannot see merchant alpha's delivery audits
        let audits_beta = store
            .list_webhook_delivery_audits_for_payment("merch_beta", "pay_dlv_1", 20)
            .await
            .unwrap();
        assert!(audits_beta.is_empty());

        // Signature failure is also durably recorded
        store
            .record_webhook_delivery_attempt(&WebhookDeliveryAuditRecord {
                delivery_id: String::new(),
                merchant_id: Some("merch_alpha".to_string()),
                provider: "razorpay".to_string(),
                provider_event_id: "evt_bad_sig".to_string(),
                payment_id: Some("pay_dlv_1".to_string()),
                inbox_id: None,
                original_delivery_id: None,
                attempt_number: 1,
                first_received_at: now,
                received_at: now,
                signature_verified: false,
                processing_result: "signature_failed".to_string(),
                deduplication_result: "not_applicable".to_string(),
                is_duplicate: false,
                final_disposition: "rejected_signature".to_string(),
                error_message: Some("invalid signature".to_string()),
            })
            .await
            .unwrap();

        let all_alpha = store
            .list_webhook_delivery_audits_for_merchant("merch_alpha", Some("evt_bad_sig"), 10)
            .await
            .unwrap();
        assert_eq!(all_alpha.len(), 1);
        assert!(!all_alpha[0].signature_verified);
        assert_eq!(all_alpha[0].final_disposition, "rejected_signature");
    }

    #[tokio::test]
    async fn test_postgres_durable_webhook_delivery_audit_and_concurrent_duplicates() {
        let Ok(db_url) = std::env::var("DATABASE_URL") else {
            return;
        };
        let pool = PgPool::connect(&db_url).await.unwrap();
        PostgresWebhookStore::init_schema(&pool).await.unwrap();
        let store = PostgresWebhookStore::new(pool.clone());

        let suffix = &uuid::Uuid::new_v4().simple().to_string()[..10];
        let tx_id = format!("tx_pg_dlv_{}", suffix);
        let pay_id = format!("pay_pg_dlv_{}", suffix);
        let evt_id = format!("evt_pg_dlv_{}", suffix);
        let m_a = format!("merch_pg_a_{}", suffix);
        let m_b = format!("merch_pg_b_{}", suffix);
        let now = Utc::now();

        store
            .record_payment_attempt(&PaymentAttemptRecord {
                transaction_id: tx_id,
                merchant_id: m_a.clone(),
                provider: "razorpay".to_string(),
                provider_order_id: None,
                payment_reference: Some(pay_id.clone()),
                amount_minor: 25000,
                currency: "INR".to_string(),
                state: "created".to_string(),
                created_at: now,
                updated_at: now,
            })
            .await
            .unwrap();

        let payload = serde_json::json!({ "event": "payment.captured", "id": evt_id });
        let params1 = WebhookEventParams {
            provider: "razorpay",
            provider_event_id: &evt_id,
            event_type: PaymentEventType::PaymentCaptured,
            payment_id: &pay_id,
            amount_minor: 25000,
            currency: "INR",
            refund_id: None,
            refund_amount_minor: None,
            refund_status: None,
            payload: &payload,
        };
        let params2 = params1.clone();

        let (res1, res2) = tokio::join!(
            store.process_webhook_event(&params1),
            store.process_webhook_event(&params2)
        );
        let r1 = res1.unwrap();
        let r2 = res2.unwrap();
        assert!(
            (matches!(r1, WebhookProcessingResult::Applied { .. })
                && matches!(r2, WebhookProcessingResult::AlreadyProcessed { .. }))
                || (matches!(r2, WebhookProcessingResult::Applied { .. })
                    && matches!(r1, WebhookProcessingResult::AlreadyProcessed { .. }))
        );

        // Simulate restart with a fresh PostgresWebhookStore instance
        let restarted_store = PostgresWebhookStore::new(pool.clone());
        let audits = restarted_store
            .list_webhook_delivery_audits_for_payment(&m_a, &pay_id, 20)
            .await
            .unwrap();
        assert_eq!(audits.len(), 2);
        assert_eq!(audits[0].attempt_number, 1);
        assert!(!audits[0].is_duplicate);
        assert_eq!(audits[0].deduplication_result, "unique_accepted");
        assert_eq!(audits[1].attempt_number, 2);
        assert!(audits[1].is_duplicate);
        assert_eq!(audits[1].deduplication_result, "duplicate_suppressed");
        assert_eq!(
            audits[1].original_delivery_id.as_deref(),
            Some(audits[0].delivery_id.as_str())
        );

        // Cross-merchant isolation check
        let cross = restarted_store
            .list_webhook_delivery_audits_for_payment(&m_b, &pay_id, 20)
            .await
            .unwrap();
        assert!(cross.is_empty());
    }

    #[tokio::test]
    async fn test_postgres_init_schema_migrates_legacy_refund_pk_and_partial_tables() {
        let db_url = match std::env::var("DATABASE_URL") {
            Ok(v) if !v.trim().is_empty() => v,
            _ => return,
        };

        let admin_pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(2)
            .connect(&db_url)
            .await
            .expect("DATABASE_URL was set but connecting to PostgreSQL failed");

        let schema_name = format!(
            "test_wh_mig_{}",
            &uuid::Uuid::new_v4().simple().to_string()[..12]
        );
        sqlx::query(&format!("CREATE SCHEMA {};", schema_name))
            .execute(&admin_pool)
            .await
            .unwrap();

        let schema_for_hook = schema_name.clone();
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(2)
            .after_connect(move |conn, _meta| {
                let s = schema_for_hook.clone();
                Box::pin(async move {
                    sqlx::query(&format!("SET search_path TO {};", s))
                        .execute(conn)
                        .await?;
                    Ok(())
                })
            })
            .connect(&db_url)
            .await
            .unwrap();

        // Seed legacy schema:
        // - payment_refunds with single-column PK (refund_id) and NO applied_to_balance column
        // - webhook_inbox WITHOUT refund_id column
        // - payment_records WITHOUT refunds column
        // - missing payment_attempts & webhook_delivery_audit tables
        sqlx::query(
            r#"
            CREATE TABLE payment_refunds (
                provider VARCHAR(64) NOT NULL,
                refund_id VARCHAR(255) PRIMARY KEY,
                payment_id VARCHAR(255) NOT NULL,
                amount_minor BIGINT NOT NULL,
                currency VARCHAR(10) NOT NULL,
                status VARCHAR(50) NOT NULL,
                created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
                updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
            );
            "#,
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            r#"
            INSERT INTO payment_refunds (provider, refund_id, payment_id, amount_minor, currency, status)
            VALUES ('razorpay', 'rf_legacy_1', 'pay_legacy_1', 5000, 'INR', 'processed');
            "#,
        )
        .execute(&pool)
        .await
        .unwrap();

        sqlx::query(
            r#"
            CREATE TABLE webhook_inbox (
                id BIGSERIAL PRIMARY KEY,
                provider VARCHAR(64) NOT NULL,
                provider_event_id VARCHAR(255) NOT NULL,
                event_type VARCHAR(100) NOT NULL,
                payment_id VARCHAR(255),
                payload JSONB NOT NULL,
                status VARCHAR(50) NOT NULL,
                error_message TEXT,
                received_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
                processed_at TIMESTAMPTZ,
                CONSTRAINT uq_webhook_inbox_provider_event UNIQUE (provider, provider_event_id)
            );
            "#,
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            r#"
            INSERT INTO webhook_inbox (provider, provider_event_id, event_type, payment_id, payload, status)
            VALUES ('razorpay', 'evt_legacy_1', 'PaymentCaptured', 'pay_legacy_1', '{}'::jsonb, 'processed');
            "#,
        )
        .execute(&pool)
        .await
        .unwrap();

        sqlx::query(
            r#"
            CREATE TABLE payment_records (
                payment_id VARCHAR(255) PRIMARY KEY,
                provider VARCHAR(64) NOT NULL,
                state VARCHAR(50) NOT NULL,
                amount_minor BIGINT NOT NULL,
                currency VARCHAR(10) NOT NULL,
                refunded_amount_minor BIGINT NOT NULL DEFAULT 0,
                events_seen JSONB NOT NULL DEFAULT '[]'::jsonb,
                created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
                updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
            );
            "#,
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            r#"
            INSERT INTO payment_records (payment_id, provider, state, amount_minor, currency, refunded_amount_minor)
            VALUES ('pay_legacy_1', 'razorpay', 'CAPTURED', 10000, 'INR', 5000);
            "#,
        )
        .execute(&pool)
        .await
        .unwrap();

        // Run real init_schema() -> must NOT take fast-path; must migrate PK, columns, tables, and indexes
        PostgresWebhookStore::init_schema(&pool).await.unwrap();

        // Verify composite PK (provider, refund_id) on payment_refunds
        let pk_cols: Vec<(String, i32)> = sqlx::query_as(
            r#"
            SELECT kcu.column_name::text, kcu.ordinal_position::int
            FROM information_schema.table_constraints tc
            JOIN information_schema.key_column_usage kcu
              ON tc.constraint_name = kcu.constraint_name
             AND tc.table_schema = kcu.table_schema
             AND tc.table_name = kcu.table_name
            WHERE tc.table_schema = current_schema()
              AND tc.table_name = 'payment_refunds'
              AND tc.constraint_type = 'PRIMARY KEY'
            ORDER BY kcu.ordinal_position ASC;
            "#,
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(
            pk_cols,
            vec![("provider".to_string(), 1), ("refund_id".to_string(), 2)]
        );

        // Verify existing data preserved & applied_to_balance added
        let preserved_refund: (String, String, i64, bool) = sqlx::query_as(
            "SELECT provider, refund_id, amount_minor, applied_to_balance FROM payment_refunds WHERE refund_id = 'rf_legacy_1';",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(
            preserved_refund,
            (
                "razorpay".to_string(),
                "rf_legacy_1".to_string(),
                5000,
                false
            )
        );

        // Same refund_id under a different provider is now allowed by composite PK
        sqlx::query(
            r#"
            INSERT INTO payment_refunds (provider, refund_id, payment_id, amount_minor, currency, status)
            VALUES ('cashfree', 'rf_legacy_1', 'pay_cf_1', 2500, 'INR', 'pending');
            "#,
        )
        .execute(&pool)
        .await
        .unwrap();

        // Missing tables & columns were created
        let has_audit_tbl: bool = sqlx::query_scalar(
            "SELECT to_regclass(current_schema() || '.webhook_delivery_audit') IS NOT NULL;",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(has_audit_tbl);

        // Second init_schema() call cleanly takes fast-path
        PostgresWebhookStore::init_schema(&pool).await.unwrap();

        pool.close().await;
        sqlx::query(&format!("DROP SCHEMA {} CASCADE;", schema_name))
            .execute(&admin_pool)
            .await
            .unwrap();
    }
}
