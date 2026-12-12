//! Agent narrative generation and reconciliation stage (T2c).
//!
//! `narrative_update` turns the dynamic relation components that touch the
//! current item into many-to-many "possible purposes" and reconciles them with
//! the Agent narratives that already exist.
//!
//! ## Scope
//!
//! The affected item range comes from the `relation_build` stage result of the
//! **same job attempt**: `affected_item_ids` is the old adjacency ∪ the new
//! adjacency ∪ the current item
//! ([`crate::store::find_stage_run`]). When that stage is disabled or has no
//! such field, only the current item is in scope. A de-duplicated BFS over the
//! current `item_relations` edges then splits the visible items into connected
//! components; every old neighbour remains in scope even after the rebuild
//! disconnected it, which is exactly what the cleanup pass needs.
//!
//! ## Agent input
//!
//! Each component with at least two visible, cloud-eligible items triggers one
//! `chat(messages, None)` call — no tools, no streaming, and all model calls
//! happen **outside** any database transaction. The prompt is one explicitly
//! untrusted JSON envelope containing, per item, the stable item id, title, its
//! single category, tags, current revision, a bounded (≤1000 scalar) excerpt of
//! the latest current-revision document and the relation evidence. A remote
//! provider additionally requires the stage's `allow_cloud`, a `cloud_allowed`
//! subject and per-reference `cloud_allowed`; local-only references never enter
//! the prompt at all. The target item and the component members are always
//! explicit, and one component sends at most `max_items` items (the target is
//! always included).
//!
//! A target without any dynamic relation is still worth one narrative. Its
//! one-item component therefore triggers a single **standalone** call: the
//! prompt holds only the target, and the model is asked for exactly one
//! narrative that references only that target id. Only the target's own
//! one-item component is promoted this way; an isolated *other* affected item
//! keeps the historical `insufficient_eligible_items` skip, so one item's job
//! never writes another item's narrative. An ineligible target (remote provider
//! and `local_only`) still takes the cloud-denied skip instead of a call.
//!
//! ## Agent output
//!
//! The model must call the single controlled tool `submit_narratives` exactly
//! once; `ChatReply.text` is never parsed (a valid JSON object in the text is
//! still the retryable `invalid_json` protocol failure). The tool arguments are
//! one closed object:
//!
//! ```json
//! {"narratives":[{"purpose_key":"software_project","title":"...","purpose":"...",
//!   "summary":"...","item_ids":["..."]}]}
//! ```
//!
//! The declared schema follows the component: a normal component allows up to
//! `max_narratives` proposals (no `minItems`, so an empty array is a legitimate
//! "no purpose" answer) whose `item_ids` hold 2..=`max_items` unique uuids, while
//! a standalone component allows exactly one proposal referencing exactly its
//! target. The schema only declares the contract: unknown/missing fields, empty
//! title/purpose, too many narratives, unknown/duplicate/out-of-range item ids,
//! fewer members than the prompt allows (two, or exactly one for a standalone
//! prompt) and oversized fields are still rejected by the core without any
//! write. A reply without that tool call is a **retryable** `invalid_json`;
//! multiple calls or a different name are a non-retryable `validation_error`
//! with `details.field = "tool_calls"`; every other violation is a non-retryable
//! `validation_error`. A provider failure is a retryable `llm_provider_error`
//! with a fixed safe message; diagnostics, prompt text, the model text and the
//! tool arguments never reach a result or a log line.
//!
//! ## Reconciliation
//!
//! In one short `Db::write` transaction that first rechecks the job's
//! `running + attempts` and compares a SHA-256 snapshot of the target revision,
//! component membership, relations, member revisions and prompt metadata with
//! the pre-call snapshot (any change is a retryable `revision_conflict`):
//!
//! 1. proposals are matched in order to an unmatched `origin='agent'`
//!    narrative that touches the affected range — same `purpose_key` with the
//!    largest member overlap first, then the largest overlap overall, and the
//!    intersection must be non-empty. A single-member standalone proposal only
//!    reuses a narrative whose complete membership is that same single target,
//!    so it never overwrites a multi-member narrative;
//! 2. a matched narrative keeps its UUID and is updated (members replaced,
//!    revision + 1); an unmatched proposal gets a new UUIDv7;
//! 3. every unmatched Agent narrative only loses members inside the writable
//!    affected range: a multi-member narrative that still contains the target
//!    is therefore detached from it (and deleted when no member remains, in
//!    which case the standalone proposal has already created the new one);
//!    members outside that range keep it `stale`, and `origin='user'`
//!    narratives are never touched;
//! 4. when the provider is missing/unavailable or the cloud policy denies the
//!    call, the old members are preserved and every affected Agent narrative is
//!    only marked `stale`, never cleared.
//!
//! This is what lets one item belong to both a "software project" and a "travel
//! plan" narrative while a growing, shrinking or splitting component keeps or
//! drops the right UUIDs.

mod parse;
mod plan;
mod prompt;
mod reconcile;
mod snapshot;
mod stage;
mod tool;

pub use stage::NarrativeUpdateStage;

/// Number of narratives kept when the stage setting is absent (declared default).
const DEFAULT_MAX_NARRATIVES: usize = 4;
/// Declared upper bound of `max_narratives`.
const MAX_NARRATIVES_OPTION: f64 = 8.0;
/// Number of items per component kept when the stage setting is absent.
const DEFAULT_MAX_ITEMS: usize = 12;
/// Declared lower bound of `max_items`.
const MIN_ITEMS_OPTION: f64 = 2.0;
/// Declared upper bound of `max_items`.
const MAX_ITEMS_OPTION: f64 = 50.0;

/// Maximum Unicode scalars of one item body excerpt in the prompt.
const MAX_BODY_CHARS: usize = 1000;
/// Maximum Unicode scalars of a normalised `purpose_key`.
const MAX_PURPOSE_KEY_CHARS: usize = 100;
/// Maximum Unicode scalars of a narrative title.
const MAX_TITLE_CHARS: usize = 200;
/// Maximum Unicode scalars of a narrative purpose when the stage setting is absent.
pub(crate) const DEFAULT_MAX_PURPOSE_CHARS: usize = 2000;
/// Declared lower bound of `max_purpose_chars`.
pub(crate) const MIN_PURPOSE_CHARS_OPTION: f64 = 100.0;
/// Declared upper bound of `max_purpose_chars`.
pub(crate) const MAX_PURPOSE_CHARS_OPTION: f64 = 10_000.0;
/// Maximum Unicode scalars of a narrative summary.
const MAX_SUMMARY_CHARS: usize = 2000;
/// Maximum Unicode scalars kept from a provider id in results/logs.
const MAX_PROVIDER_ID_CHARS: usize = 64;
/// Maximum Unicode scalars kept from a model name in results/logs.
const MAX_MODEL_CHARS: usize = 200;

/// `stage_id` of the relation stage whose result defines the affected range.
const RELATION_STAGE_ID: &str = "relation_build";
/// Skip reason: no configured or available chat provider.
const REASON_MODEL_UNAVAILABLE: &str = "model_unavailable";
/// Skip reason: a remote provider is not allowed for the stage or an item.
const REASON_CLOUD_POLICY_DENIED: &str = "cloud_policy_denied";
/// Stop reason: a newer item revision took the item over.
const REASON_SUPERSEDED: &str = "superseded";

const OUTCOME_UPDATED: &str = "updated";
const OUTCOME_UNCHANGED: &str = "unchanged";
const OUTCOME_NO_RELATIONS: &str = "no_relations";
const OUTCOME_SKIPPED: &str = "skipped";

const STATUS_ACTIVE: &str = "active";
const STATUS_STALE: &str = "stale";
const ORIGIN_AGENT: &str = "agent";
