//! M6 T5 automatic-context tests: six eligibility rules, ordering, budgets,
//! suppression fail-closed behaviour and readable refs.
//!
//! Every test opens a real SQLite database inside an [`inflow_testkit::TempDataDir`];
//! nothing touches the real data directory.

use chrono::{DateTime, TimeZone, Utc};
use serde_json::Value;

use inflow_domain::enums::{CloudPolicy, SecurityLevel};
use inflow_domain::ErrorCode;
use inflow_memory::{
    subject_filter, ContextBuilder, ContextDto, ContextQuery, EntryCreate, EntryFeedback,
    EntryService, EntryStore, EntryUpdate, ForgetRequest, MemoryAudience, MemoryEvidenceState,
    MemoryFeedbackAction, MemoryIntent, MemoryKind, MemorySettings, MemoryStatus, NewEntry,
    ReadQuery, RequestConfirmation, ENTRY_ALGORITHM_VERSION, MAX_EXCERPT_CHARS,
};
use inflow_storage::db::Db;
use inflow_testkit::TempDataDir;

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 27, 12, 0, 0)
        .single()
        .expect("valid timestamp")
}

fn at(seconds: i64) -> DateTime<Utc> {
    now() + chrono::TimeDelta::seconds(seconds)
}

fn settings() -> MemorySettings {
    MemorySettings::default()
}

struct Harness {
    dir: TempDataDir,
    db: Db,
    service: EntryService,
}

impl Harness {
    fn new() -> Self {
        let dir = TempDataDir::new();
        let data_dir = dir.path().to_path_buf();
        let db = Db::open(data_dir.join("infoworld.db")).expect("open a fresh database");
        let service = EntryService::new(&data_dir);
        Self { dir, db, service }
    }

    fn create(&self, request: EntryCreate<'_>, moment: DateTime<Utc>) -> String {
        let value = self
            .db
            .write(|tx| self.service.create(tx, &request, moment))
            .expect("create entry");
        string_field(&value, "entry_id")
    }

    fn note(&self, title: &str, content: &str, moment: DateTime<Utc>) -> String {
        let mut request = EntryCreate::new(MemoryKind::Note, title, content);
        request.status = MemoryStatus::Active;
        self.create(request, moment)
    }

    fn feedback(
        &self,
        entry_id: &str,
        action: MemoryFeedbackAction,
        revision: u32,
        moment: DateTime<Utc>,
    ) -> Value {
        let request = EntryFeedback::new(entry_id, action, revision);
        self.db
            .write(|tx| self.service.feedback(tx, &request, moment))
            .expect("feedback")
    }

    fn derived_demand(
        &self,
        title: &str,
        status: MemoryStatus,
        intent: MemoryIntent,
        evidence_state: MemoryEvidenceState,
        subject: &str,
        moment: DateTime<Utc>,
    ) -> String {
        let mut entry = NewEntry::new(
            MemoryKind::Demand,
            title,
            "deterministically promoted demand",
        );
        entry.status = status;
        entry.origin = inflow_domain::enums::ActorKind::Rule;
        entry.is_derived = true;
        entry.intent = Some(intent);
        entry.subject = vec![subject_filter("tag", subject)];
        entry.evidence_state = evidence_state;
        self.db
            .write(|tx| {
                EntryStore
                    .create(tx, &entry, "rule", "promote", moment)
                    .map(|snapshot| snapshot.entry_id)
            })
            .expect("derived demand")
    }

    fn forget(&self, entry_id: &str, revision: u32) {
        let mut request = RequestConfirmation::new("memory_forget");
        request.target_id = Some(entry_id);
        request.expected_revision = Some(revision);
        let issued = self
            .db
            .write(|tx| self.service.request_confirmation(tx, &request, now()))
            .expect("issue forget token");
        let token = string_field(&issued, "confirmation_token");
        let request = ForgetRequest::new(entry_id, revision, &token);
        self.db
            .write(|tx| self.service.forget(tx, &request, &settings(), at(1)))
            .expect("forget");
    }

    fn context(&self, builder: &ContextBuilder, query: &ContextQuery) -> ContextDto {
        self.db
            .read(|conn| builder.build(conn, &settings(), query))
            .expect("build context")
    }
}

fn string_field(value: &Value, field: &str) -> String {
    value[field]
        .as_str()
        .unwrap_or_else(|| panic!("field {field} must be a string"))
        .to_owned()
}

fn ids(payload: &ContextDto) -> Vec<String> {
    payload
        .entries
        .iter()
        .map(|entry| entry.entry_id.clone())
        .collect()
}

// ---------------------------------------------------------------------------
// Six eligibility conditions
// ---------------------------------------------------------------------------

#[test]
fn context_injects_only_eligible_entries() {
    let harness = Harness::new();
    let trusted = harness.note("User note", "a trusted assertion", now());
    let mut candidate_request =
        EntryCreate::new(MemoryKind::Note, "Candidate note", "not yet trusted");
    candidate_request.status = MemoryStatus::Candidate;
    let candidate = harness.create(candidate_request, now());
    let mut preference_request =
        EntryCreate::new(MemoryKind::Preference, "Preference", "prefer dark mode");
    preference_request.status = MemoryStatus::Candidate;
    let preference = harness.create(preference_request, now());
    let confirmed = string_field(
        &harness.feedback(&preference, MemoryFeedbackAction::Confirm, 1, at(1)),
        "entry_id",
    );
    let mut stale_request =
        EntryCreate::new(MemoryKind::Preference, "Edited preference", "before edit");
    stale_request.status = MemoryStatus::Candidate;
    let stale_preference = harness.create(stale_request, now());
    harness.feedback(&stale_preference, MemoryFeedbackAction::Confirm, 1, at(1));
    let mut update = EntryUpdate::new(&stale_preference, 2);
    update.content = Some("edited after confirmation");
    harness
        .db
        .write(|tx| harness.service.update(tx, &update, at(2)))
        .expect("edit after confirm");
    let rejected = harness.note("Rejected note", "rejected assertion", now());
    harness.feedback(&rejected, MemoryFeedbackAction::Reject, 1, at(1));
    let derived_supported = harness.derived_demand(
        "Derived demand",
        MemoryStatus::Active,
        MemoryIntent::Retrieve,
        MemoryEvidenceState::Supported,
        "work",
        now(),
    );
    let derived_missing = harness.derived_demand(
        "Unbacked demand",
        MemoryStatus::Active,
        MemoryIntent::Retrieve,
        MemoryEvidenceState::Missing,
        "work",
        now(),
    );
    let derived_stale = harness.derived_demand(
        "Stale demand",
        MemoryStatus::Active,
        MemoryIntent::Retrieve,
        MemoryEvidenceState::Stale,
        "work",
        now(),
    );
    let mut private_request =
        EntryCreate::new(MemoryKind::Note, "Private note", "private assertion");
    private_request.status = MemoryStatus::Active;
    private_request.security_level = SecurityLevel::Private;
    let private_note = harness.create(private_request, now());
    let mut cloud_request = EntryCreate::new(MemoryKind::Note, "Cloud note", "cloud assertion");
    cloud_request.status = MemoryStatus::Active;
    cloud_request.cloud_policy = CloudPolicy::CloudAllowed;
    let cloud_note = harness.create(cloud_request, now());

    let builder = ContextBuilder::new(harness.dir.path());
    let local = harness.context(&builder, &ContextQuery::new(MemoryAudience::Local));
    let included = ids(&local);
    for expected in [
        trusted.as_str(),
        confirmed.as_str(),
        derived_supported.as_str(),
        private_note.as_str(),
        cloud_note.as_str(),
    ] {
        assert!(
            included.iter().any(|id| id == expected),
            "{expected} must be included"
        );
    }
    for excluded in [
        candidate.as_str(),
        stale_preference.as_str(),
        rejected.as_str(),
        derived_missing.as_str(),
        derived_stale.as_str(),
    ] {
        assert!(
            !included.iter().any(|id| id == excluded),
            "{excluded} must be excluded"
        );
    }
    assert_eq!(local.audience, "local");
    assert_eq!(
        local.algorithm_version,
        inflow_memory::CONTEXT_ALGORITHM_VERSION
    );
    assert_eq!(local.coverage.state, "full");

    let cloud = harness.context(&builder, &ContextQuery::new(MemoryAudience::Cloud));
    let cloud_ids = ids(&cloud);
    assert!(cloud_ids.iter().any(|id| id == &cloud_note));
    assert!(!cloud_ids.iter().any(|id| id == &private_note));
    assert!(!cloud_ids.iter().any(|id| id == &trusted));
    assert_eq!(cloud.audience, "cloud");

    let mut narrowed = ContextQuery::new(MemoryAudience::Local);
    narrowed.intent = Some(MemoryIntent::Summarize);
    let narrowed_ids = ids(&harness.context(&builder, &narrowed));
    assert!(!narrowed_ids.iter().any(|id| id == &derived_supported));

    let mut subject_scoped = ContextQuery::new(MemoryAudience::Local);
    subject_scoped.subject = vec![subject_filter("tag", "home")];
    let scoped_ids = ids(&harness.context(&builder, &subject_scoped));
    assert!(!scoped_ids.iter().any(|id| id == &derived_supported));

    let mut matching_subject = ContextQuery::new(MemoryAudience::Local);
    matching_subject.subject = vec![subject_filter("tag", "work")];
    let matching_ids = ids(&harness.context(&builder, &matching_subject));
    assert!(matching_ids.iter().any(|id| id == &derived_supported));

    let emitted = local
        .entries
        .iter()
        .find(|entry| entry.entry_id == trusted)
        .expect("trusted note entry");
    assert_eq!(emitted.revision, 1);
    let read = harness
        .db
        .read(|conn| {
            harness
                .service
                .read(conn, &ReadQuery::new(&emitted.reference), now())
        })
        .expect("read emitted ref");
    assert_eq!(read["current"], Value::Bool(true));
    assert_eq!(
        read["entry"]["title"],
        Value::String("User note".to_owned())
    );
    assert_eq!(
        read["content"],
        Value::String("a trusted assertion".to_owned())
    );
    assert!(
        emitted.reference.starts_with("iwmem1."),
        "ref must use the versioned prefix"
    );
    assert_eq!(
        ENTRY_ALGORITHM_VERSION, "entry-v1",
        "ref uses the frozen entry algorithm version"
    );
}

#[test]
fn context_orders_pinned_and_confirmed_first() {
    let harness = Harness::new();
    let plain = harness.note("Plain note", "plain content", now());
    let mut preference_request = EntryCreate::new(
        MemoryKind::Preference,
        "Confirmed preference",
        "preference content",
    );
    preference_request.status = MemoryStatus::Candidate;
    let preference = harness.create(preference_request, at(1));
    let confirmed = string_field(
        &harness.feedback(&preference, MemoryFeedbackAction::Confirm, 1, at(2)),
        "entry_id",
    );
    let pinned = harness.note("Pinned note", "pinned content", at(3));
    harness.feedback(&pinned, MemoryFeedbackAction::Pin, 1, at(4));
    let payload = harness.context(
        &ContextBuilder::new(harness.dir.path()),
        &ContextQuery::new(MemoryAudience::Local),
    );
    assert_eq!(ids(&payload), vec![pinned.clone(), confirmed, plain]);
    assert!(payload.entries[0].pinned);
    assert!(payload.entries[1].user_confirmed);
    assert!(!payload.entries[2].user_confirmed);
    assert!(!payload.truncated);
}

// ---------------------------------------------------------------------------
// Budgets
// ---------------------------------------------------------------------------

#[test]
fn context_budgets_are_bounded_and_may_only_tighten() {
    let harness = Harness::new();
    for index in 0..8 {
        harness.note(
            &format!("Note {index}"),
            &"x".repeat(300),
            at(i64::from(index)),
        );
    }
    let builder = ContextBuilder::new(harness.dir.path());
    let default = harness.context(&builder, &ContextQuery::new(MemoryAudience::Local));
    assert_eq!(default.max_entries, 6);
    assert_eq!(default.max_chars, 2_000);
    assert_eq!(default.entries.len(), 6);
    assert!(default.truncated);
    assert!(default.total_chars <= 2_000);
    assert!(default
        .entries
        .iter()
        .all(|entry| entry.excerpt.chars().count() <= MAX_EXCERPT_CHARS));
    assert!(default
        .entries
        .iter()
        .all(|entry| entry.excerpt.ends_with('…')));
    assert_eq!(
        default.total_chars,
        default
            .entries
            .iter()
            .map(|entry| entry.excerpt.chars().count())
            .sum::<usize>()
    );

    let mut two = ContextQuery::new(MemoryAudience::Local);
    two.max_entries = Some(2);
    let two = harness.context(&builder, &two);
    assert_eq!(two.entries.len(), 2);
    assert!(two.truncated);

    let mut squeezed = ContextQuery::new(MemoryAudience::Local);
    squeezed.max_chars = Some(100);
    let squeezed = harness.context(&builder, &squeezed);
    assert!(squeezed.total_chars <= 100);
    assert_eq!(squeezed.entries.len(), 1);
    assert!(squeezed.truncated);

    let mut wide = ContextQuery::new(MemoryAudience::Local);
    wide.max_entries = Some(30);
    wide.max_chars = Some(10_000);
    let wide = harness.context(&builder, &wide);
    assert_eq!(wide.max_entries, 6);
    assert_eq!(wide.max_chars, 2_000);

    let mut invalid = ContextQuery::new(MemoryAudience::Local);
    invalid.max_entries = Some(0);
    let error = harness
        .db
        .read(|conn| builder.build(conn, &settings(), &invalid))
        .expect_err("zero budget");
    assert_eq!(error.code(), ErrorCode::MemoryInvalidQuery);
}

// ---------------------------------------------------------------------------
// Suppression / fail closed
// ---------------------------------------------------------------------------

#[test]
fn context_excludes_suppressed_semantics_and_fails_closed() {
    let harness = Harness::new();
    let forgotten = harness.note("Shared memory", "same semantics", now());
    let duplicate = harness.note("Shared memory", "same semantics", now());
    let other = harness.note("Other note", "other semantics", now());
    harness.forget(&forgotten, 1);

    let guarded = harness.context(
        &ContextBuilder::new(harness.dir.path()),
        &ContextQuery::new(MemoryAudience::Local),
    );
    let guarded_ids = ids(&guarded);
    assert!(!guarded_ids.iter().any(|id| id == &duplicate));
    assert!(guarded_ids.iter().any(|id| id == &other));

    let unchecked = harness.context(
        &ContextBuilder::without_data_dir(),
        &ContextQuery::new(MemoryAudience::Local),
    );
    assert!(unchecked.entries.is_empty());
    assert_eq!(unchecked.coverage.state, "partial");
    assert_eq!(unchecked.coverage.reasons.len(), 1);
    assert_eq!(unchecked.coverage.reasons[0].code, "suppression_unchecked");
    assert_eq!(unchecked.coverage.reasons[0].count, 1);
}
