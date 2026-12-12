//! Validated values shared by the queue, worker and repository.

use chrono::{DateTime, Utc};
use inflow_domain::enums::{JobStatus, JobSubjectType, JobType};
use inflow_domain::ids::{ItemId, JobId};
use inflow_domain::limits;
use inflow_domain::{IwError, Result};

const MAX_IDEMPOTENCY_KEY_LENGTH: usize = 300;
const MAX_SUBJECT_ID_LENGTH: usize = 300;
const MAX_ERROR_CODE_LENGTH: usize = 100;
const MAX_ERROR_MESSAGE_LENGTH: usize = 1000;
const MAX_JOB_LIST_LIMIT: u32 = 500;

/// Complete, public construction input for a validated [`Job`].
///
/// Keeping this separate from `Job` avoids a many-argument constructor while
/// ensuring the repository and tests use exactly the same validation path.
#[derive(Debug, Clone)]
pub struct JobParts {
    pub id: JobId,
    pub item_id: Option<ItemId>,
    pub job_type: JobType,
    pub status: JobStatus,
    pub idempotency_key: String,
    pub priority: i32,
    pub attempts: u32,
    pub max_attempts: u32,
    pub subject_type: JobSubjectType,
    pub subject_id: String,
    pub item_revision: Option<u32>,
    pub index_generation: Option<i64>,
    pub embedding_generation: Option<i64>,
    pub lease_expires_at: Option<DateTime<Utc>>,
    pub next_attempt_at: Option<DateTime<Utc>>,
    pub progress: u8,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
}

/// One durable unit of work. Fields are private; every instance was validated.
#[derive(Debug, Clone, PartialEq)]
pub struct Job {
    id: JobId,
    item_id: Option<ItemId>,
    job_type: JobType,
    status: JobStatus,
    idempotency_key: String,
    priority: i32,
    attempts: u32,
    max_attempts: u32,
    subject_type: JobSubjectType,
    subject_id: String,
    item_revision: Option<u32>,
    index_generation: Option<i64>,
    embedding_generation: Option<i64>,
    lease_expires_at: Option<DateTime<Utc>>,
    next_attempt_at: Option<DateTime<Utc>>,
    progress: u8,
    error_code: Option<String>,
    error_message: Option<String>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    started_at: Option<DateTime<Utc>>,
    finished_at: Option<DateTime<Utc>>,
}

impl Job {
    /// Build a queued job with zero attempts and no lease/error/timestamps beyond
    /// `now`. The subject kind is derived from the closed `JobType` enum.
    pub fn new(
        item_id: Option<ItemId>,
        job_type: JobType,
        subject_id: &str,
        idempotency_key: &str,
        priority: i32,
        max_attempts: u32,
        item_revision: Option<u32>,
        now: DateTime<Utc>,
    ) -> Result<Self> {
        // The subject kind is static metadata of the closed `JobType` enum:
        // take it from the domain table instead of re-deriving it here.
        let subject_type = job_type.spec().subject;
        Self::from_parts(JobParts {
            id: JobId::new_v7(),
            item_id,
            job_type,
            status: JobStatus::Queued,
            idempotency_key: idempotency_key.to_owned(),
            priority,
            attempts: 0,
            max_attempts,
            subject_type,
            subject_id: subject_id.to_owned(),
            item_revision,
            index_generation: None,
            embedding_generation: None,
            lease_expires_at: None,
            next_attempt_at: None,
            progress: 0,
            error_code: None,
            error_message: None,
            created_at: now,
            updated_at: now,
            started_at: None,
            finished_at: None,
        })
    }

    /// Validate and normalize a complete value, including every cross-field rule.
    pub fn from_parts(mut parts: JobParts) -> Result<Self> {
        parts.idempotency_key = required_text(
            &parts.idempotency_key,
            "idempotency_key",
            MAX_IDEMPOTENCY_KEY_LENGTH,
        )?;
        parts.subject_id = required_text(&parts.subject_id, "subject_id", MAX_SUBJECT_ID_LENGTH)?;
        parts.error_code = optional_text(parts.error_code, "error_code", MAX_ERROR_CODE_LENGTH)?;
        parts.error_message = optional_text(
            parts.error_message,
            "error_message",
            MAX_ERROR_MESSAGE_LENGTH,
        )?;

        if !(-1000..=1000).contains(&parts.priority) {
            return Err(range_error("priority", -1000, 1000));
        }
        if !(1..=limits::MAX_ATTEMPTS).contains(&parts.max_attempts) {
            return Err(range_error(
                "max_attempts",
                1,
                i64::from(limits::MAX_ATTEMPTS),
            ));
        }
        if parts.attempts > parts.max_attempts {
            return Err(IwError::validation(
                "attempts",
                "attempts must not exceed max_attempts",
            ));
        }
        if parts.progress > 100 {
            return Err(range_error("progress", 0, 100));
        }
        if parts.updated_at < parts.created_at {
            return Err(IwError::validation(
                "updated_at",
                "updated_at must not be earlier than created_at",
            ));
        }
        for (field, value) in [
            ("item_revision", parts.item_revision.map(i64::from)),
            ("index_generation", parts.index_generation),
            ("embedding_generation", parts.embedding_generation),
        ] {
            if value.is_some_and(|generation| generation < 1) {
                return Err(IwError::validation(
                    field,
                    format!("{field} must be a positive integer"),
                ));
            }
        }

        if parts.job_type.is_item_job() {
            if parts.subject_type != JobSubjectType::Item {
                return Err(IwError::validation(
                    "subject_type",
                    "item jobs must use subject_type='item'",
                ));
            }
            let item_id = parts
                .item_id
                .ok_or_else(|| IwError::validation("item_id", "item jobs require an item_id"))?;
            if parts.subject_id != item_id.to_string() {
                return Err(IwError::validation(
                    "subject_id",
                    "subject_id must equal item_id for item jobs",
                ));
            }
        } else {
            if parts.subject_type != JobSubjectType::MemoryGlobal {
                return Err(IwError::validation(
                    "subject_type",
                    "memory jobs must use subject_type='memory_global'",
                ));
            }
            if parts.item_id.is_some() {
                return Err(IwError::validation(
                    "item_id",
                    "memory jobs must not claim an item_id",
                ));
            }
            if parts.item_revision.is_some()
                || parts.index_generation.is_some()
                || parts.embedding_generation.is_some()
            {
                return Err(IwError::validation(
                    "item_revision",
                    "memory jobs must not claim item capability versions",
                ));
            }
        }

        Ok(Self {
            id: parts.id,
            item_id: parts.item_id,
            job_type: parts.job_type,
            status: parts.status,
            idempotency_key: parts.idempotency_key,
            priority: parts.priority,
            attempts: parts.attempts,
            max_attempts: parts.max_attempts,
            subject_type: parts.subject_type,
            subject_id: parts.subject_id,
            item_revision: parts.item_revision,
            index_generation: parts.index_generation,
            embedding_generation: parts.embedding_generation,
            lease_expires_at: parts.lease_expires_at,
            next_attempt_at: parts.next_attempt_at,
            progress: parts.progress,
            error_code: parts.error_code,
            error_message: parts.error_message,
            created_at: parts.created_at,
            updated_at: parts.updated_at,
            started_at: parts.started_at,
            finished_at: parts.finished_at,
        })
    }

    #[must_use]
    pub fn is_terminal(&self) -> bool {
        JobStatus::TERMINAL.contains(&self.status)
    }

    #[must_use]
    pub fn is_active(&self) -> bool {
        JobStatus::ACTIVE.contains(&self.status)
    }

    pub fn id(&self) -> JobId {
        self.id
    }
    pub fn item_id(&self) -> Option<ItemId> {
        self.item_id
    }
    pub fn job_type(&self) -> JobType {
        self.job_type
    }
    pub fn status(&self) -> JobStatus {
        self.status
    }
    pub fn idempotency_key(&self) -> &str {
        &self.idempotency_key
    }
    pub fn priority(&self) -> i32 {
        self.priority
    }
    pub fn attempts(&self) -> u32 {
        self.attempts
    }
    pub fn max_attempts(&self) -> u32 {
        self.max_attempts
    }
    pub fn subject_type(&self) -> JobSubjectType {
        self.subject_type
    }
    pub fn subject_id(&self) -> &str {
        &self.subject_id
    }
    pub fn item_revision(&self) -> Option<u32> {
        self.item_revision
    }
    pub fn index_generation(&self) -> Option<i64> {
        self.index_generation
    }
    pub fn embedding_generation(&self) -> Option<i64> {
        self.embedding_generation
    }
    pub fn lease_expires_at(&self) -> Option<DateTime<Utc>> {
        self.lease_expires_at
    }
    pub fn next_attempt_at(&self) -> Option<DateTime<Utc>> {
        self.next_attempt_at
    }
    pub fn progress(&self) -> u8 {
        self.progress
    }
    pub fn error_code(&self) -> Option<&str> {
        self.error_code.as_deref()
    }
    pub fn error_message(&self) -> Option<&str> {
        self.error_message.as_deref()
    }
    pub fn created_at(&self) -> DateTime<Utc> {
        self.created_at
    }
    pub fn updated_at(&self) -> DateTime<Utc> {
        self.updated_at
    }
    pub fn started_at(&self) -> Option<DateTime<Utc>> {
        self.started_at
    }
    pub fn finished_at(&self) -> Option<DateTime<Utc>> {
        self.finished_at
    }
}

/// Result of an idempotent enqueue.
#[derive(Debug, Clone, PartialEq)]
pub struct EnqueueResult {
    pub job: Job,
    pub created: bool,
}

/// Exact counts for all six persisted states.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JobCounts {
    pub queued: u64,
    pub running: u64,
    pub retry_wait: u64,
    pub succeeded: u64,
    pub failed: u64,
    pub cancelled: u64,
}

impl JobCounts {
    pub fn increment(&mut self, status: JobStatus) {
        match status {
            JobStatus::Queued => self.queued += 1,
            JobStatus::Running => self.running += 1,
            JobStatus::RetryWait => self.retry_wait += 1,
            JobStatus::Succeeded => self.succeeded += 1,
            JobStatus::Failed => self.failed += 1,
            JobStatus::Cancelled => self.cancelled += 1,
        }
    }
}

/// Filters and pagination for queue inspection.
#[derive(Debug, Clone)]
pub struct JobListQuery {
    pub status: Option<JobStatus>,
    pub item_id: Option<ItemId>,
    pub job_type: Option<JobType>,
    pub subject_type: Option<JobSubjectType>,
    pub limit: u32,
    pub offset: u32,
}

impl Default for JobListQuery {
    fn default() -> Self {
        Self {
            status: None,
            item_id: None,
            job_type: None,
            subject_type: None,
            limit: 100,
            offset: 0,
        }
    }
}

impl JobListQuery {
    #[must_use]
    pub fn with_status(mut self, value: JobStatus) -> Self {
        self.status = Some(value);
        self
    }
    #[must_use]
    pub fn with_item_id(mut self, value: ItemId) -> Self {
        self.item_id = Some(value);
        self
    }
    #[must_use]
    pub fn with_job_type(mut self, value: JobType) -> Self {
        self.job_type = Some(value);
        self
    }
    #[must_use]
    pub fn with_subject_type(mut self, value: JobSubjectType) -> Self {
        self.subject_type = Some(value);
        self
    }
    #[must_use]
    pub fn with_limit(mut self, value: u32) -> Self {
        self.limit = value;
        self
    }
    #[must_use]
    pub fn with_offset(mut self, value: u32) -> Self {
        self.offset = value;
        self
    }

    pub fn validate(&self) -> Result<()> {
        if self.limit == 0 || self.limit > MAX_JOB_LIST_LIMIT {
            return Err(range_error("limit", 1, i64::from(MAX_JOB_LIST_LIMIT)));
        }
        Ok(())
    }
}

fn required_text(value: &str, field: &str, maximum: usize) -> Result<String> {
    let cleaned = value.trim();
    if cleaned.is_empty() {
        return Err(IwError::validation(
            field,
            format!("{field} must be non-empty text"),
        ));
    }
    if cleaned.chars().count() > maximum {
        return Err(IwError::validation(
            field,
            format!("{field} must be at most {maximum} characters"),
        ));
    }
    Ok(cleaned.to_owned())
}

fn optional_text(value: Option<String>, field: &str, maximum: usize) -> Result<Option<String>> {
    match value {
        Some(text) if text.trim().is_empty() => Ok(None),
        Some(text) => required_text(&text, field, maximum).map(Some),
        None => Ok(None),
    }
}

fn range_error(field: &str, minimum: i64, maximum: i64) -> IwError {
    IwError::validation(
        field,
        format!("{field} must be between {minimum} and {maximum}"),
    )
    .with_detail("max", maximum)
}

impl From<Job> for JobParts {
    fn from(job: Job) -> Self {
        Self {
            id: job.id,
            item_id: job.item_id,
            job_type: job.job_type,
            status: job.status,
            idempotency_key: job.idempotency_key,
            priority: job.priority,
            attempts: job.attempts,
            max_attempts: job.max_attempts,
            subject_type: job.subject_type,
            subject_id: job.subject_id,
            item_revision: job.item_revision,
            index_generation: job.index_generation,
            embedding_generation: job.embedding_generation,
            lease_expires_at: job.lease_expires_at,
            next_attempt_at: job.next_attempt_at,
            progress: job.progress,
            error_code: job.error_code,
            error_message: job.error_message,
            created_at: job.created_at,
            updated_at: job.updated_at,
            started_at: job.started_at,
            finished_at: job.finished_at,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item_job() -> Job {
        let item = ItemId::new_v7();
        Job::new(
            Some(item),
            JobType::ParseDocument,
            &item.to_string(),
            "parse:key",
            0,
            3,
            Some(1),
            Utc::now(),
        )
        .expect("valid item job")
    }

    fn memory_job() -> Job {
        Job::new(
            None,
            JobType::MemoryRebuild,
            "global",
            "memory:global:v1",
            0,
            3,
            None,
            Utc::now(),
        )
        .expect("valid memory job")
    }

    #[test]
    fn constructors_derive_subjects_and_defaults() {
        let item = item_job();
        assert_eq!(item.subject_type(), JobSubjectType::Item);
        assert_eq!(item.status(), JobStatus::Queued);
        assert_eq!(item.attempts(), 0);
        assert!(item.is_active() && !item.is_terminal());
        let memory = memory_job();
        assert_eq!(memory.subject_type(), JobSubjectType::MemoryGlobal);
        assert!(memory.item_id().is_none());
    }

    #[test]
    fn item_subject_must_match_the_item() {
        let mut parts = JobParts::from(item_job());
        parts.subject_id = ItemId::new_v7().to_string();
        let error = Job::from_parts(parts).expect_err("mismatch");
        assert_eq!(error.details()["field"], "subject_id");
    }

    #[test]
    fn memory_jobs_cannot_claim_item_or_capability_versions() {
        let mut parts = JobParts::from(memory_job());
        parts.item_id = Some(ItemId::new_v7());
        assert!(Job::from_parts(parts).is_err());
        let mut parts = JobParts::from(memory_job());
        parts.item_revision = Some(1);
        let error = Job::from_parts(parts).expect_err("capability");
        assert_eq!(error.details()["field"], "item_revision");
    }

    #[test]
    fn text_is_trimmed_and_bounded() {
        let mut parts = JobParts::from(item_job());
        parts.idempotency_key = "  key  ".to_owned();
        parts.error_code = Some("  parse_failed  ".to_owned());
        let job = Job::from_parts(parts).expect("normalized");
        assert_eq!(job.idempotency_key(), "key");
        assert_eq!(job.error_code(), Some("parse_failed"));
        let mut parts = JobParts::from(item_job());
        parts.subject_id = "x".repeat(301);
        assert!(Job::from_parts(parts).is_err());
        let mut parts = JobParts::from(item_job());
        parts.error_message = Some("x".repeat(1001));
        assert!(Job::from_parts(parts).is_err());
    }

    #[test]
    fn numeric_and_time_boundaries_are_enforced() {
        let mut parts = JobParts::from(item_job());
        parts.priority = 1001;
        assert!(Job::from_parts(parts).is_err());
        let mut parts = JobParts::from(item_job());
        parts.attempts = 4;
        assert!(Job::from_parts(parts).is_err());
        let mut parts = JobParts::from(item_job());
        parts.updated_at = parts.created_at - chrono::Duration::microseconds(1);
        assert!(Job::from_parts(parts).is_err());
    }

    #[test]
    fn query_supports_combined_filters_and_limit_validation() {
        let item = ItemId::new_v7();
        let query = JobListQuery::default()
            .with_status(JobStatus::Running)
            .with_item_id(item)
            .with_job_type(JobType::ParseDocument)
            .with_subject_type(JobSubjectType::Item)
            .with_limit(500)
            .with_offset(3);
        query.validate().expect("valid query");
        assert_eq!(query.limit, 500);
        assert_eq!(query.offset, 3);
        assert!(JobListQuery::default().with_limit(0).validate().is_err());
        assert!(JobListQuery::default().with_limit(501).validate().is_err());
    }

    #[test]
    fn counts_cover_every_status() {
        let mut counts = JobCounts::default();
        for status in [
            JobStatus::Queued,
            JobStatus::Running,
            JobStatus::RetryWait,
            JobStatus::Succeeded,
            JobStatus::Failed,
            JobStatus::Cancelled,
        ] {
            counts.increment(status);
        }
        assert_eq!(
            counts,
            JobCounts {
                queued: 1,
                running: 1,
                retry_wait: 1,
                succeeded: 1,
                failed: 1,
                cancelled: 1
            }
        );
    }
}
