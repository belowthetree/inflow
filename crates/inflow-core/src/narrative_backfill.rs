//! One-time backfill for the standalone-narrative behavior.
//!
//! Before the narrative stage learned to write a single-item narrative, an
//! item with no dynamic relations produced `outcome=no_relations` and no
//! narrative row. That was also the settled state for the items migrated by
//! [`crate::cloud_migration`], so simply enabling the new behavior is not
//! enough: those items need one fresh `process_pipeline` pass.
//!
//! The migration is deliberately narrower than the cloud migration:
//!
//! 1. only non-secret, non-deleted items with **no narrative membership** are
//!    selected (an item already in a narrative already has one);
//! 2. a single custom-key `process_pipeline` job is enqueued unless an active
//!    pipeline job already exists for the item;
//! 3. the marker `app_metadata["standalone_narrative_backfill_v1"] = "done"`
//!    commits in the same transaction as the enqueues, so a failed migration
//!    rolls back and retries on the next open.
//!
//! Re-running is safe: the marker short-circuits, the key is idempotent, and
//! the pipeline itself is idempotent for the same revision.

use inflow_domain::enums::JobType;
use inflow_domain::limits;
use inflow_domain::validate::utc_now;
use inflow_domain::Result;
use inflow_jobs::queue::JobQueue;
use inflow_storage::db::{read_metadata, write_metadata};
use inflow_storage::repositories::items_without_narratives;

use crate::core::IwCore;

/// `app_metadata` key holding the one-time backfill marker.
pub(crate) const STANDALONE_NARRATIVE_BACKFILL_KEY: &str = "standalone_narrative_backfill_v1";

/// Value written once the backfill has completed.
const STANDALONE_NARRATIVE_BACKFILL_VALUE: &str = "done";

/// Prefix of the idempotency key of the pipeline job enqueued per item.
const BACKFILL_JOB_KEY_PREFIX: &str = "process_pipeline:standalone-narrative-v1:";

impl IwCore {
    /// Queue one pipeline pass for every item that still has no narrative.
    ///
    /// # Errors
    ///
    /// `storage_error` when the marker or the item list cannot be read or the
    /// marker cannot be written, plus queue failures from the enqueue.
    pub(crate) fn backfill_standalone_narratives(&self) -> Result<()> {
        if self
            .db()
            .read(|connection| read_metadata(connection, STANDALONE_NARRATIVE_BACKFILL_KEY))?
            .is_some()
        {
            return Ok(());
        }
        let now = utc_now();
        self.db().write(|transaction| {
            for item_id in items_without_narratives(transaction)? {
                // An active pipeline job will produce the narrative under the
                // new behavior; do not queue a duplicate.
                if JobQueue::has_active_item_job(transaction, item_id, JobType::ProcessPipeline)? {
                    continue;
                }
                let key = format!("{BACKFILL_JOB_KEY_PREFIX}{item_id}");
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
                STANDALONE_NARRATIVE_BACKFILL_KEY,
                STANDALONE_NARRATIVE_BACKFILL_VALUE,
            )
        })
    }
}
