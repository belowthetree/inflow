//! One-time migration of the pre-cloud-default library.
//!
//! Before the cloud default moved to "allowed", every capture was stored as
//! `local_only` and both remote pipeline stages defaulted to `allow_cloud =
//! false`. That combination silently kept remote models out of the library, so
//! a single migration brings an existing data directory to the new default:
//!
//! 1. the persisted pipeline settings (`app_metadata["pipeline_settings"]`) get
//!    `allow_cloud = true` for `semantic_classification` and `narrative_update`,
//!    keeping every other option and both enable flags untouched;
//! 2. every non-secret, non-deleted `local_only` item becomes `cloud_allowed`
//!    (revision and timestamps untouched — routing is not a metadata edit) and
//!    gets one fresh `process_pipeline` job unless an active pipeline job
//!    already exists for it;
//! 3. the marker `app_metadata["cloud_policy_default_v1"] = "done"` commits in
//!    the **same** transaction as the item rewrites and enqueues, so a failed
//!    migration rolls back completely and retries on the next open.
//!
//! ## Failure policy
//!
//! * A stored settings payload that does not parse (or does not validate against
//!   the built-in definitions) is left **untouched**: [`load_settings`] already
//!   fails closed on it, and the migration must never replace corrupt or
//!   unknown-version settings with the permissive defaults.
//! * A missing settings row needs no write: the definitions already default to
//!   `allow_cloud = true`.
//! * Every storage/queue failure is returned to the caller; the open fails
//!   instead of leaving the library in a half-migrated state.
//!
//! Re-running is safe: the marker short-circuits, the item update only matches
//! `local_only` rows, and the fixed migration job key is idempotent.
//!
//! ## Follow-up migration: `private_local_only_v1`
//!
//! The widening migration above runs first and does not look at
//! `security_level = private` (it only skips `secret`), so an existing private
//! row that the old permissive default stored as `cloud_allowed` would stay
//! routable. [`IwCore::migrate_private_items_to_local_only`] runs immediately
//! after it, in its own transaction with its own marker, and narrows exactly
//! those rows back to `local_only` (soft-deleted rows included, no revision or
//! timestamp change, no job enqueued). It is independent of the widening
//! migration so an already-migrated library still gets the invariant, and its
//! marker is written in the same transaction as the rewrite.

use inflow_domain::enums::JobType;
use inflow_domain::limits;
use inflow_domain::validate::utc_now;
use inflow_domain::Result;
use inflow_jobs::queue::JobQueue;
use inflow_pipeline::settings::{save_settings, validate_settings, PIPELINE_SETTINGS_KEY};
use inflow_pipeline::{PipelineRegistry, PipelineSettingValue, PipelineSettings};
use inflow_storage::db::{read_metadata, write_metadata};
use inflow_storage::repositories::{
    migrate_local_items_to_cloud, migrate_private_items_to_local_only as narrow_private_items,
    migrate_secret_descriptions_to_cloud as promote_secret_descriptions,
};

use crate::core::IwCore;

/// `app_metadata` key holding the one-time migration marker.
pub(crate) const CLOUD_POLICY_DEFAULT_MIGRATION_KEY: &str = "cloud_policy_default_v1";

/// Value written once the migration has completed.
const CLOUD_POLICY_DEFAULT_MIGRATION_VALUE: &str = "done";

/// `app_metadata` key holding the one-time private-policy migration marker.
pub(crate) const PRIVATE_LOCAL_ONLY_MIGRATION_KEY: &str = "private_local_only_v1";

/// Value written once the private-policy migration has completed.
const PRIVATE_LOCAL_ONLY_MIGRATION_VALUE: &str = "done";

/// `app_metadata` key holding the one-time password-description cloud migration marker.
pub(crate) const SECRET_DESCRIPTION_CLOUD_MIGRATION_KEY: &str = "secret_description_cloud_v1";

/// Value written once the password-description cloud migration has completed.
const SECRET_DESCRIPTION_CLOUD_MIGRATION_VALUE: &str = "done";

/// Prefix of the idempotency key of the pipeline job enqueued for legacy
/// password descriptions promoted to cloud-capable processing.
const SECRET_DESCRIPTION_JOB_KEY_PREFIX: &str = "process_pipeline:secret-desc-cloud-v1:";

/// Prefix of the idempotency key of the pipeline job enqueued per migrated item.
///
/// The key is deliberately independent from the revision-based capture key, so
/// an item whose capture pipeline already succeeded still gets one pass under
/// the new defaults while a second migration cannot queue a duplicate.
const MIGRATION_JOB_KEY_PREFIX: &str = "process_pipeline:cloud-migrate-v1:";

/// Stages whose `allow_cloud` default moved from `false` to `true`.
const CLOUD_GATED_STAGE_IDS: [&str; 2] = ["semantic_classification", "narrative_update"];

impl IwCore {
    /// Apply the one-time cloud-default migration, if it has not run yet.
    ///
    /// The settings rewrite happens before the item transaction because
    /// [`save_settings`] owns its own transaction. Both steps are idempotent, so
    /// a failure after the settings write but before the marker simply retries
    /// the same work on the next open.
    ///
    /// # Errors
    ///
    /// `storage_error` when the marker or the settings row cannot be read or
    /// written, `validation_error`/`internal_error` from the pipeline contracts,
    /// and queue failures from the per-item `process_pipeline` enqueue.
    pub(crate) fn migrate_cloud_defaults(&self) -> Result<()> {
        if self.cloud_default_migration_marker()?.is_some() {
            return Ok(());
        }
        self.migrate_stored_pipeline_settings()?;
        self.migrate_items_and_write_marker()
    }

    /// The stored marker value, if the migration already ran.
    fn cloud_default_migration_marker(&self) -> Result<Option<String>> {
        self.db()
            .read(|connection| read_metadata(connection, CLOUD_POLICY_DEFAULT_MIGRATION_KEY))
    }

    /// Widen the persisted `allow_cloud` options while keeping everything else.
    ///
    /// A missing row means "the new defaults", and an unreadable or invalid
    /// payload is preserved verbatim so the fail-closed load path keeps working.
    fn migrate_stored_pipeline_settings(&self) -> Result<()> {
        let Some(raw) = self
            .db()
            .read(|connection| read_metadata(connection, PIPELINE_SETTINGS_KEY))?
        else {
            return Ok(());
        };
        let Ok(stored) = serde_json::from_str::<PipelineSettings>(&raw) else {
            // Corrupt JSON: keep it fail-closed instead of overwriting it.
            return Ok(());
        };
        let definitions = PipelineRegistry::builtin()?.definitions();
        let Ok(mut settings) = validate_settings(&stored, &definitions) else {
            // A structurally invalid payload is equally unreadable for the
            // background loader; do not replace it with permissive defaults.
            return Ok(());
        };
        for stage in &mut settings.stages {
            if CLOUD_GATED_STAGE_IDS.contains(&stage.id.as_str()) {
                stage
                    .options
                    .insert("allow_cloud".to_owned(), PipelineSettingValue::Bool(true));
            }
        }
        save_settings(self.db(), &settings, &definitions)?;
        Ok(())
    }

    /// Rewrite the items, enqueue their fresh pipeline pass and set the marker.
    ///
    /// All three steps share one `Db::write` transaction: a failure leaves the
    /// items, the job ledger and the marker exactly as they were.
    fn migrate_items_and_write_marker(&self) -> Result<()> {
        let now = utc_now();
        self.db().write(|transaction| {
            for item_id in migrate_local_items_to_cloud(transaction)? {
                // An active pipeline job will run under the new defaults on its
                // own; only a settled (or absent) job needs a fresh pass.
                if JobQueue::has_active_item_job(transaction, item_id, JobType::ProcessPipeline)? {
                    continue;
                }
                let key = format!("{MIGRATION_JOB_KEY_PREFIX}{item_id}");
                JobQueue::enqueue_in(
                    transaction,
                    item_id,
                    JobType::ProcessPipeline,
                    limits::PIPELINE_JOB_PRIORITY,
                    limits::DEFAULT_MAX_ATTEMPTS,
                    Some(&key),
                    now,
                )?;
            }
            write_metadata(
                transaction,
                CLOUD_POLICY_DEFAULT_MIGRATION_KEY,
                CLOUD_POLICY_DEFAULT_MIGRATION_VALUE,
            )
        })
    }

    /// Apply the one-time `private => local_only` migration, if needed.
    ///
    /// Runs after [`IwCore::migrate_cloud_defaults`] on every open. The rewrite
    /// and the marker share one transaction: a failure rolls both back and the
    /// open fails, so the next open retries. The rewritten rows do not get a
    /// fresh pipeline pass because routing is not a metadata edit; an item that
    /// was private already never reached a remote model.
    ///
    /// # Errors
    ///
    /// `storage_error` when the marker or the items cannot be read or written.
    pub(crate) fn migrate_private_items_to_local_only(&self) -> Result<()> {
        if self
            .db()
            .read(|connection| read_metadata(connection, PRIVATE_LOCAL_ONLY_MIGRATION_KEY))?
            .is_some()
        {
            return Ok(());
        }
        self.db().write(|transaction| {
            narrow_private_items(transaction)?;
            write_metadata(
                transaction,
                PRIVATE_LOCAL_ONLY_MIGRATION_KEY,
                PRIVATE_LOCAL_ONLY_MIGRATION_VALUE,
            )
        })
    }

    /// Apply the one-time `secret_description_cloud_v1` migration, if needed.
    ///
    /// Legacy password captures were forced to `security_level = private` and
    /// `cloud_policy = local_only`, which blocked cloud pipeline classification
    /// of their non-sensitive descriptions. This migration promotes only active
    /// items that own a `secrets` row to `normal + cloud_allowed`, enqueues one
    /// `process_pipeline` pass per migrated item (when none is active), and
    /// writes its marker in the same transaction. Plain `private` items stay
    /// untouched, and secret material itself never leaves the local vault.
    ///
    /// # Errors
    ///
    /// `storage_error` when the marker or items cannot be read/written, plus
    /// queue errors when enqueueing the follow-up pipeline pass.
    pub(crate) fn migrate_secret_descriptions_to_cloud(&self) -> Result<()> {
        if self
            .db()
            .read(|connection| read_metadata(connection, SECRET_DESCRIPTION_CLOUD_MIGRATION_KEY))?
            .is_some()
        {
            return Ok(());
        }
        let now = utc_now();
        self.db().write(|transaction| {
            for item_id in promote_secret_descriptions(transaction)? {
                if JobQueue::has_active_item_job(transaction, item_id, JobType::ProcessPipeline)? {
                    continue;
                }
                let key = format!("{SECRET_DESCRIPTION_JOB_KEY_PREFIX}{item_id}");
                JobQueue::enqueue_in(
                    transaction,
                    item_id,
                    JobType::ProcessPipeline,
                    limits::PIPELINE_JOB_PRIORITY,
                    limits::DEFAULT_MAX_ATTEMPTS,
                    Some(&key),
                    now,
                )?;
            }
            write_metadata(
                transaction,
                SECRET_DESCRIPTION_CLOUD_MIGRATION_KEY,
                SECRET_DESCRIPTION_CLOUD_MIGRATION_VALUE,
            )
        })
    }
}
