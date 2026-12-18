//! Enumerated domain values shared by every crate.
//!
//! Wire form, `Display`, `as_str()` and the persisted values are all the same
//! snake_case string. Parsing mirrors the legacy `InfoEnum.parse`: surrounding
//! whitespace is trimmed, matching is ASCII-case-insensitive, and failures are
//! `validation_error` with the full `allowed` list in `details`.

use crate::error::{IwError, Result};
use crate::limits;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

/// Declare one string enum with a strict structured parser.
///
/// `ALL` is generated from the same pairs as `as_str()` and the serde wire
/// form, so the three views cannot drift apart.
macro_rules! info_enum {
    (
        $(#[$meta:meta])*
        $name:ident { $($variant:ident => $code:literal),+ $(,)? }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
        pub enum $name {
            $(
                #[serde(rename = $code)]
                $variant,
            )+
        }

        impl $name {
            /// Every variant, in declaration order.
            pub const ALL: &'static [Self] = &[$(Self::$variant),+];

            /// The persisted/wire string for this value.
            pub fn as_str(&self) -> &'static str {
                match self {
                    $(Self::$variant => $code,)+
                }
            }

            /// Coerce `value` to this enum or fail with a field-scoped
            /// `validation_error` listing every allowed value.
            pub fn parse(value: &str, field: &str) -> Result<Self> {
                let candidate = value.trim().to_lowercase();
                let matched = match candidate.as_str() {
                    $($code => Some(Self::$variant),)+
                    _ => None,
                };
                matched.ok_or_else(|| {
                    let allowed: Vec<&str> =
                        Self::ALL.iter().map(|variant| variant.as_str()).collect();
                    IwError::validation(
                        field,
                        format!("{field} must be one of: {}", allowed.join(", ")),
                    )
                    .with_detail("allowed", allowed)
                })
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl FromStr for $name {
            type Err = IwError;

            /// Parse with `field = "value"`.
            fn from_str(value: &str) -> Result<Self> {
                Self::parse(value, "value")
            }
        }
    };
}

info_enum! {
    /// How the original bytes of an item are retained.
    StorageMode {
        Inline => "inline",
        Managed => "managed",
        Reference => "reference",
    }
}

info_enum! {
    /// Primary semantic type; other views may still present the same item.
    ItemType {
        Note => "note",
        Document => "document",
        Webpage => "webpage",
        Email => "email",
        Image => "image",
        Audio => "audio",
        Video => "video",
        File => "file",
        Folder => "folder",
        Model3d => "model_3d",
        Other => "other",
    }
}

info_enum! {
    /// Intrinsic content format of an item, independent of keyword tags.
    ItemFormat {
        Pdf => "pdf",
        Word => "word",
        Excel => "excel",
        Ppt => "ppt",
        Html => "html",
        Markdown => "markdown",
        Json => "json",
        Text => "text",
        Image => "image",
        Audio => "audio",
        Video => "video",
        Folder => "folder",
        Model3d => "model_3d",
    }
}

info_enum! {
    /// Data classification used by search and model-routing policy.
    SecurityLevel {
        Normal => "normal",
        Private => "private",
        Secret => "secret",
    }
}

info_enum! {
    /// Whether item content may leave the machine for model processing.
    CloudPolicy {
        LocalOnly => "local_only",
        CloudAllowed => "cloud_allowed",
    }
}

info_enum! {
    /// Describes where captured information came from.
    SourceKind {
        Text => "text",
        File => "file",
        Folder => "folder",
        Url => "url",
    }
}

info_enum! {
    /// Who created a revision.
    ActorKind {
        User => "user",
        Rule => "rule",
        Parser => "parser",
        Model => "model",
        Agent => "agent",
        System => "system",
    }
}

info_enum! {
    /// Lifecycle state of a background job.
    JobStatus {
        Queued => "queued",
        Running => "running",
        RetryWait => "retry_wait",
        Succeeded => "succeeded",
        Failed => "failed",
        Cancelled => "cancelled",
    }
}

info_enum! {
    /// The work a job performs.
    JobType {
        ParseDocument => "parse_document",
        AnalyzeFolder => "analyze_folder",
        FetchWebpage => "fetch_webpage",
        EmbedDocument => "embed_document",
        ProcessPipeline => "process_pipeline",
        MemoryBootstrap => "memory_bootstrap",
        MemoryRebuild => "memory_rebuild",
        MemoryVerify => "memory_verify",
        MemoryCleanup => "memory_cleanup",
    }
}

info_enum! {
    /// What a job's `subject_id` points at.
    JobSubjectType {
        Item => "item",
        MemoryGlobal => "memory_global",
    }
}

info_enum! {
    /// Protocol / connector kind for an external subscription source.
    SubscriptionKind {
        RssAtom => "rss_atom",
        JsonFeed => "json_feed",
        EmailImap => "email_imap",
        WebPage => "web_page",
        LocalMaildir => "local_maildir",
    }
}

info_enum! {
    /// Lifecycle and health status of a configured subscription source.
    SubscriptionStatus {
        Active => "active",
        Paused => "paused",
        Error => "error",
        AuthRequired => "auth_required",
        Gone => "gone",
    }
}

info_enum! {
    /// Automatic pipeline policy applied to items ingested from a subscription.
    SubscriptionAutoPipelineMode {
        FollowGlobal => "follow_global",
        LocalOnly => "local_only",
        Always => "always",
    }
}

info_enum! {
    /// What initiated one recorded subscription synchronization run.
    SubscriptionRunTrigger {
        Schedule => "schedule",
        Manual => "manual",
        Wake => "wake",
    }
}

info_enum! {
    /// Outcome status of one recorded subscription synchronization run.
    SubscriptionRunStatus {
        Running => "running",
        Succeeded => "succeeded",
        Partial => "partial",
        Failed => "failed",
        SkippedPower => "skipped_power",
    }
}

info_enum! {
    /// Scope selector determining which subscriptions feed into a periodic digest.
    SubscriptionDigestScopeKind {
        All => "all",
        Subscriptions => "subscriptions",
        Category => "category",
        Tag => "tag",
    }
}

info_enum! {
    /// Delivery cadence for a scheduled subscription digest.
    SubscriptionDigestCadence {
        Daily => "daily",
        Weekly => "weekly",
    }
}

info_enum! {
    /// Outcome status of one recorded subscription digest run.
    SubscriptionDigestRunStatus {
        Running => "running",
        Succeeded => "succeeded",
        SkippedEmpty => "skipped_empty",
        Failed => "failed",
        SkippedPower => "skipped_power",
    }
}

info_enum! {
    /// Engine mode used to produce one subscription digest run.
    SubscriptionDigestGenerationMode {
        Llm => "llm",
        LocalExtractive => "local_extractive",
    }
}

/// Static metadata for one [`JobType`].
///
/// [`JOB_TYPE_SPECS`] is the single source of truth for the subject a job type
/// points at, the priority its work uses and whether the desktop worker
/// registers a handler for it. [`JobType::is_item_job`],
/// [`JobType::is_memory_job`], the subject derivation in `inflow-jobs` and the
/// worker registration in `inflow-core` are all derived from it, so a new job type
/// cannot be half-registered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JobTypeSpec {
    /// The job type this row describes.
    pub job_type: JobType,
    /// What the job's `subject_id` column points at.
    pub subject: JobSubjectType,
    /// Canonical priority of this type's work (higher runs first): a user
    /// request parses at the neutral `0`, embedding is derived work at `-1`,
    /// the semantic pipeline runs after both at `-2`, and memory maintenance is
    /// neutral. The queue API still takes an explicit priority per enqueue;
    /// this is the documented default for new call sites.
    pub priority: i32,
    /// Whether the desktop worker must register a real handler for this type.
    pub worker: bool,
}

/// One row per [`JobType`], in declaration order.
///
/// Adding a variant to [`JobType`] without a row here fails the
/// `job_type_specs_cover_every_job_type` test, and the derived views
/// ([`JobType::is_item_job`], [`JobType::is_memory_job`]) follow these rows
/// rather than their own `matches!` lists.
pub const JOB_TYPE_SPECS: &[JobTypeSpec] = &[
    JobTypeSpec {
        job_type: JobType::ParseDocument,
        subject: JobSubjectType::Item,
        // A parse is the user-requested work itself, so it keeps the neutral
        // priority the capture facade has always passed to `enqueue_in`.
        priority: 0,
        worker: true,
    },
    JobTypeSpec {
        job_type: JobType::AnalyzeFolder,
        subject: JobSubjectType::Item,
        priority: 0,
        worker: true,
    },
    JobTypeSpec {
        job_type: JobType::FetchWebpage,
        subject: JobSubjectType::Item,
        priority: 0,
        worker: true,
    },
    JobTypeSpec {
        job_type: JobType::EmbedDocument,
        subject: JobSubjectType::Item,
        priority: limits::DERIVED_JOB_PRIORITY,
        worker: true,
    },
    JobTypeSpec {
        job_type: JobType::ProcessPipeline,
        subject: JobSubjectType::Item,
        priority: limits::PIPELINE_JOB_PRIORITY,
        worker: true,
    },
    JobTypeSpec {
        job_type: JobType::MemoryBootstrap,
        subject: JobSubjectType::MemoryGlobal,
        priority: 0,
        worker: true,
    },
    JobTypeSpec {
        job_type: JobType::MemoryRebuild,
        subject: JobSubjectType::MemoryGlobal,
        priority: 0,
        worker: true,
    },
    JobTypeSpec {
        job_type: JobType::MemoryVerify,
        subject: JobSubjectType::MemoryGlobal,
        priority: 0,
        worker: true,
    },
    JobTypeSpec {
        job_type: JobType::MemoryCleanup,
        subject: JobSubjectType::MemoryGlobal,
        priority: 0,
        worker: true,
    },
];

impl JobStatus {
    /// Statuses a job can never leave (legacy `TERMINAL_JOB_STATUSES`).
    pub const TERMINAL: &'static [JobStatus] = &[
        JobStatus::Succeeded,
        JobStatus::Failed,
        JobStatus::Cancelled,
    ];

    /// Statuses that still have work pending (legacy `ACTIVE_JOB_STATUSES`).
    pub const ACTIVE: &'static [JobStatus] =
        &[JobStatus::Queued, JobStatus::Running, JobStatus::RetryWait];
}

impl JobType {
    /// The static metadata row for this type.
    ///
    /// Every variant has exactly one row, which the
    /// `job_type_specs_cover_every_job_type` test enforces, so this lookup
    /// cannot fail for a value of this enum.
    #[must_use]
    pub fn spec(&self) -> &'static JobTypeSpec {
        JOB_TYPE_SPECS
            .iter()
            .find(|spec| spec.job_type == *self)
            .expect("every JobType has exactly one JOB_TYPE_SPECS row")
    }

    /// Job types bound to one item revision (`subject_type = "item"`).
    ///
    /// Derived from [`JobTypeSpec::subject`] instead of a second hand-written
    /// list, so the table is the only place the classification lives.
    pub fn is_item_job(&self) -> bool {
        self.spec().subject == JobSubjectType::Item
    }

    /// Job types bound to a global memory subject (`subject_type = "memory_global"`).
    ///
    /// Derived from [`JobTypeSpec::subject`] for the same reason as
    /// [`JobType::is_item_job`].
    pub fn is_memory_job(&self) -> bool {
        self.spec().subject == JobSubjectType::MemoryGlobal
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::de::DeserializeOwned;
    use serde_json::Value;

    /// Round-trip invariants shared by every enum, plus exact ordered values.
    fn assert_invariants<E>(all: &[E])
    where
        E: Copy
            + PartialEq
            + fmt::Debug
            + fmt::Display
            + Serialize
            + DeserializeOwned
            + FromStr<Err = IwError>,
    {
        for value in all {
            assert_eq!(
                serde_json::to_string(value).expect("serialise"),
                format!("\"{}\"", value)
            );
            assert_eq!(
                serde_json::from_str::<E>(&serde_json::to_string(value).expect("serialise"))
                    .expect("deserialise"),
                *value
            );
            assert_eq!(value.to_string().parse::<E>().expect("from_str"), *value);
        }
    }

    macro_rules! assert_values {
        ($ty:ty, $($code:literal),+ $(,)?) => {{
            let actual: Vec<&str> = <$ty>::ALL.iter().map(|value| value.as_str()).collect();
            assert_eq!(actual, vec![$($code),+]);
            for value in <$ty>::ALL {
                assert_eq!(value.to_string(), value.as_str());
            }
            assert_invariants(<$ty>::ALL);
        }};
    }

    #[test]
    fn storage_mode_values() {
        assert_values!(StorageMode, "inline", "managed", "reference");
    }

    #[test]
    fn item_type_values() {
        assert_values!(
            ItemType, "note", "document", "webpage", "email", "image", "audio", "video", "file",
            "folder", "model_3d", "other"
        );
    }

    #[test]
    fn item_format_values() {
        assert_values!(
            ItemFormat, "pdf", "word", "excel", "ppt", "html", "markdown", "json", "text", "image",
            "audio", "video", "folder", "model_3d"
        );
    }

    #[test]
    fn security_level_values() {
        assert_values!(SecurityLevel, "normal", "private", "secret");
    }

    #[test]
    fn cloud_policy_values() {
        assert_values!(CloudPolicy, "local_only", "cloud_allowed");
    }

    #[test]
    fn source_kind_values() {
        assert_values!(SourceKind, "text", "file", "folder", "url");
    }

    #[test]
    fn actor_kind_values() {
        assert_values!(ActorKind, "user", "rule", "parser", "model", "agent", "system");
    }

    #[test]
    fn job_status_values() {
        assert_values!(
            JobStatus,
            "queued",
            "running",
            "retry_wait",
            "succeeded",
            "failed",
            "cancelled"
        );
    }

    #[test]
    fn job_type_values() {
        assert_values!(
            JobType,
            "parse_document",
            "analyze_folder",
            "fetch_webpage",
            "embed_document",
            "process_pipeline",
            "memory_bootstrap",
            "memory_rebuild",
            "memory_verify",
            "memory_cleanup"
        );
    }

    #[test]
    fn job_subject_type_values() {
        assert_values!(JobSubjectType, "item", "memory_global");
    }

    #[test]
    fn parse_is_case_and_space_tolerant() {
        assert_eq!(
            StorageMode::parse(" MANAGED ", "mode").expect("parse"),
            StorageMode::Managed
        );
        assert_eq!(
            ItemType::parse("WebPage", "type").expect("parse"),
            ItemType::Webpage
        );
        assert_eq!(
            ItemFormat::parse(" Markdown ", "format").expect("parse"),
            ItemFormat::Markdown
        );
        assert_eq!(
            SecurityLevel::parse("private", "level").expect("parse"),
            SecurityLevel::Private
        );
        assert_eq!(
            CloudPolicy::parse("LOCAL_ONLY", "policy").expect("parse"),
            CloudPolicy::LocalOnly
        );
        assert_eq!(
            JobStatus::parse("\tRetry_Wait\n", "status").expect("parse"),
            JobStatus::RetryWait
        );
    }

    #[test]
    fn parse_rejects_empty_whitespace_and_near_misses() {
        for bad in ["", "   ", "\t\n"] {
            let error = ItemType::parse(bad, "item_type").expect_err("must reject");
            assert_eq!(error.code(), crate::ErrorCode::ValidationError);
        }
        for bad in ["notes", "pdf2", "local_onlyx", "web page"] {
            assert!(
                ItemType::parse(bad, "item_type").is_err(),
                "{bad} must not parse as an item type"
            );
        }
        assert!(CloudPolicy::parse("local-only", "policy").is_err());
        assert!(JobStatus::parse("done", "status").is_err());
    }

    #[test]
    fn parse_error_message_matches_python_shape() {
        let error = ItemType::parse("unsupported", "item_type").expect_err("must reject");
        assert_eq!(error.code(), crate::ErrorCode::ValidationError);
        assert_eq!(
            error.message(),
            "item_type must be one of: note, document, webpage, email, image, audio, video, file, folder, model_3d, other"
        );
        assert_eq!(error.details()["field"], "item_type");
        assert_eq!(
            error.details()["allowed"],
            serde_json::json!([
                "note", "document", "webpage", "email", "image", "audio", "video", "file",
                "folder", "model_3d", "other"
            ])
        );
    }

    #[test]
    fn parse_allowed_list_covers_every_value() {
        let error = JobType::parse("nope", "job_type").expect_err("must reject");
        let allowed = error.details()["allowed"].as_array().expect("array");
        assert_eq!(allowed.len(), JobType::ALL.len());
        let listed: Vec<String> = allowed
            .iter()
            .map(|value| value.as_str().expect("string").to_owned())
            .collect();
        assert_eq!(
            listed,
            vec![
                "parse_document",
                "analyze_folder",
                "fetch_webpage",
                "embed_document",
                "process_pipeline",
                "memory_bootstrap",
                "memory_rebuild",
                "memory_verify",
                "memory_cleanup"
            ]
        );
    }

    #[test]
    fn from_str_uses_the_value_field() {
        let error = "nope".parse::<ItemFormat>().expect_err("must reject");
        assert_eq!(error.details()["field"], "value");
        assert!(error
            .message()
            .starts_with("value must be one of: pdf, word"));
    }

    #[test]
    fn serde_deserialization_is_strict() {
        assert!(serde_json::from_str::<ItemType>("\"note\"").is_ok());
        // The wire form is the persisted string: case must match exactly.
        assert!(serde_json::from_str::<ItemType>("\"Note\"").is_err());
        assert!(serde_json::from_str::<ItemType>("\" pdf\"").is_err());
        assert!(serde_json::from_str::<CloudPolicy>("\"local-only\"").is_err());
    }

    #[test]
    fn job_status_terminal_and_active_partition_every_status() {
        let mut all: Vec<&str> = JobStatus::TERMINAL.iter().map(|s| s.as_str()).collect();
        all.extend(JobStatus::ACTIVE.iter().map(|s| s.as_str()));
        let mut sorted = all.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(
            sorted.len(),
            all.len(),
            "terminal and active must not overlap"
        );
        assert_eq!(all.len(), JobStatus::ALL.len());
        for status in JobStatus::ALL {
            assert!(all.contains(&status.as_str()));
        }
        assert!(JobStatus::TERMINAL.contains(&JobStatus::Failed));
        assert!(!JobStatus::ACTIVE.contains(&JobStatus::Succeeded));
        assert_eq!(JobStatus::TERMINAL.len(), 3);
        assert_eq!(JobStatus::ACTIVE.len(), 3);
    }

    #[test]
    fn job_type_classification_matches_subject_kind() {
        for job_type in JobType::ALL {
            assert!(
                job_type.is_item_job() ^ job_type.is_memory_job(),
                "{job_type} must be exactly one subject kind"
            );
        }
        assert!(JobType::ParseDocument.is_item_job());
        assert!(JobType::AnalyzeFolder.is_item_job());
        assert!(JobType::FetchWebpage.is_item_job());
        assert!(JobType::EmbedDocument.is_item_job());
        assert!(JobType::ProcessPipeline.is_item_job());
        assert!(JobType::MemoryCleanup.is_memory_job());
        assert!(!JobType::MemoryCleanup.is_item_job());
        assert_eq!(JobType::ALL.iter().filter(|t| t.is_item_job()).count(), 5);
        assert_eq!(JobType::ALL.iter().filter(|t| t.is_memory_job()).count(), 4);
    }

    #[test]
    fn job_type_specs_cover_every_job_type_exactly_once() {
        assert_eq!(
            JOB_TYPE_SPECS.len(),
            JobType::ALL.len(),
            "JOB_TYPE_SPECS must have exactly one row per job type"
        );
        for job_type in JobType::ALL {
            let rows: Vec<&JobTypeSpec> = JOB_TYPE_SPECS
                .iter()
                .filter(|spec| spec.job_type == *job_type)
                .collect();
            assert_eq!(
                rows.len(),
                1,
                "{job_type} must appear exactly once in JOB_TYPE_SPECS"
            );
            assert_eq!(
                rows[0].job_type.as_str(),
                job_type.as_str(),
                "{job_type} wire name must match its spec row"
            );
        }
        for spec in JOB_TYPE_SPECS {
            let job_type = spec.job_type;
            assert_eq!(
                spec.subject == JobSubjectType::Item,
                job_type.is_item_job(),
                "{job_type}: is_item_job must follow the spec subject"
            );
            assert_eq!(
                spec.subject == JobSubjectType::MemoryGlobal,
                job_type.is_memory_job(),
                "{job_type}: is_memory_job must follow the spec subject"
            );
        }
    }

    #[test]
    fn job_type_specs_encode_the_documented_priorities() {
        for spec in JOB_TYPE_SPECS {
            // Exhaustive on purpose: a new variant fails to compile here until
            // its canonical priority is decided.
            let expected = match spec.job_type {
                JobType::ParseDocument | JobType::AnalyzeFolder | JobType::FetchWebpage => 0,
                JobType::EmbedDocument => limits::DERIVED_JOB_PRIORITY,
                JobType::ProcessPipeline => limits::PIPELINE_JOB_PRIORITY,
                JobType::MemoryBootstrap
                | JobType::MemoryRebuild
                | JobType::MemoryVerify
                | JobType::MemoryCleanup => 0,
            };
            assert_eq!(
                spec.priority, expected,
                "{}: JOB_TYPE_SPECS priority must stay documented",
                spec.job_type
            );
        }
    }

    #[test]
    fn enum_all_lists_are_unique() {
        fn assert_unique<E: PartialEq + fmt::Debug>(all: &[E]) {
            for (index, value) in all.iter().enumerate() {
                assert!(
                    !all[index + 1..].contains(value),
                    "duplicate value in ALL: {value:?}"
                );
            }
        }
        assert_unique(StorageMode::ALL);
        assert_unique(ItemType::ALL);
        assert_unique(ItemFormat::ALL);
        assert_unique(SecurityLevel::ALL);
        assert_unique(CloudPolicy::ALL);
        assert_unique(SourceKind::ALL);
        assert_unique(ActorKind::ALL);
        assert_unique(JobStatus::ALL);
        assert_unique(JobType::ALL);
        assert_unique(JobSubjectType::ALL);
        assert_unique(SubscriptionKind::ALL);
        assert_unique(SubscriptionStatus::ALL);
        assert_unique(SubscriptionAutoPipelineMode::ALL);
        assert_unique(SubscriptionRunTrigger::ALL);
        assert_unique(SubscriptionRunStatus::ALL);
        assert_unique(SubscriptionDigestScopeKind::ALL);
        assert_unique(SubscriptionDigestCadence::ALL);
        assert_unique(SubscriptionDigestRunStatus::ALL);
        assert_unique(SubscriptionDigestGenerationMode::ALL);
    }

    #[test]
    fn subscription_digest_enum_values() {
        assert_values!(
            SubscriptionKind,
            "rss_atom",
            "json_feed",
            "email_imap",
            "web_page",
            "local_maildir"
        );
        assert_values!(
            SubscriptionDigestScopeKind,
            "all",
            "subscriptions",
            "category",
            "tag"
        );
        assert_values!(SubscriptionDigestCadence, "daily", "weekly");
        assert_values!(
            SubscriptionDigestRunStatus,
            "running",
            "succeeded",
            "skipped_empty",
            "failed",
            "skipped_power"
        );
        assert_values!(SubscriptionDigestGenerationMode, "llm", "local_extractive");
    }

    #[test]
    fn serde_serializes_one_of_every_enum() {
        let values = [
            serde_json::to_value(StorageMode::Reference).expect("serialise"),
            serde_json::to_value(JobSubjectType::MemoryGlobal).expect("serialise"),
            serde_json::to_value(ActorKind::System).expect("serialise"),
        ];
        assert_eq!(values[0], Value::String("reference".to_owned()));
        assert_eq!(values[1], Value::String("memory_global".to_owned()));
        assert_eq!(values[2], Value::String("system".to_owned()));
    }
}
