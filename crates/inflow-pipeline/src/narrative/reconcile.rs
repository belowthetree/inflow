//! Commit-phase reconciliation of validated proposals against the stored Agent
//! narratives.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;
use uuid::Uuid;

use inflow_domain::validate::utc_now;
use inflow_domain::Result;

use crate::contracts::{Narrative, PIPELINE_ALGORITHM_VERSION};
use crate::store;

use super::parse::Proposal;
use super::plan::NarrativePlan;
use super::{ORIGIN_AGENT, STATUS_ACTIVE, STATUS_STALE};

/// What the commit transaction did.
pub(super) enum CommitDecision {
    /// Snapshot/revision/job changed; the caller turns this into a retryable
    /// `revision_conflict`.
    Conflict,
    /// The reconciliation was committed.
    Applied(NarrativeReport),
}

/// Safe summary of one narrative used in results/log counts.
pub(super) struct NarrativeSummary {
    pub(super) id: String,
    purpose_key: String,
    item_ids: Vec<String>,
}

impl NarrativeSummary {
    pub(super) fn from_narrative(narrative: &Narrative) -> Self {
        Self {
            id: narrative.id.clone(),
            purpose_key: narrative.purpose_key.clone(),
            item_ids: narrative.item_ids.clone(),
        }
    }

    pub(super) fn to_value(&self) -> Value {
        serde_json::json!({
            "id": self.id,
            "purpose_key": self.purpose_key,
            "item_ids": self.item_ids,
        })
    }
}

/// Counts and safe summaries of one reconciliation pass.
pub(super) struct NarrativeReport {
    pub(super) created: usize,
    pub(super) updated: usize,
    pub(super) staled: usize,
    pub(super) deleted: usize,
    pub(super) summaries: BTreeMap<String, NarrativeSummary>,
}

impl NarrativeReport {
    fn new() -> Self {
        Self {
            created: 0,
            updated: 0,
            staled: 0,
            deleted: 0,
            summaries: BTreeMap::new(),
        }
    }

    pub(super) fn changed(&self) -> bool {
        self.created + self.updated + self.staled + self.deleted > 0
    }

    fn record(&mut self, summary: &Narrative) {
        self.summaries.insert(
            summary.id.clone(),
            NarrativeSummary::from_narrative(summary),
        );
    }
}

/// Apply one reconciled component set to the stored Agent narratives.
///
/// Callers must already have rechecked the job attempt and the input snapshot.
pub(super) fn reconcile(
    transaction: &rusqlite::Transaction<'_>,
    plan: &NarrativePlan,
    proposals: &[Vec<Proposal>],
) -> Result<NarrativeReport> {
    let now = utc_now();
    let mut withheld_strings: BTreeSet<String> = plan
        .blocked_affected
        .iter()
        .map(ToString::to_string)
        .collect();
    withheld_strings.extend(plan.withheld_item_ids.iter().map(ToString::to_string));
    let clean_strings: BTreeSet<String> = plan
        .affected
        .iter()
        .filter(|item_id| {
            !plan.blocked_affected.contains(item_id) && !plan.withheld_item_ids.contains(item_id)
        })
        .map(ToString::to_string)
        .collect();

    let narratives: Vec<Narrative> = store::narratives_for_items(transaction, &plan.affected)?
        .into_iter()
        .filter(|narrative| narrative.origin == ORIGIN_AGENT)
        .collect();
    let mut report = NarrativeReport::new();
    let mut matched: BTreeSet<usize> = BTreeSet::new();

    for component_proposals in proposals {
        for proposal in component_proposals {
            match select_match(&narratives, &matched, proposal, &withheld_strings) {
                Some(index) => {
                    matched.insert(index);
                    let updated = updated_narrative(&narratives[index], proposal, now);
                    if narrative_changed(&narratives[index], &updated) {
                        store::update_narrative(transaction, &updated)?;
                        report.updated += 1;
                        report.record(&updated);
                    } else {
                        report.record(&narratives[index]);
                    }
                }
                None => {
                    let created = new_narrative(proposal, now);
                    store::insert_narrative(transaction, &created)?;
                    report.created += 1;
                    report.record(&created);
                }
            }
        }
    }

    for (index, narrative) in narratives.iter().enumerate() {
        if matched.contains(&index) {
            continue;
        }
        if narrative
            .item_ids
            .iter()
            .any(|item_id| withheld_strings.contains(item_id))
        {
            // This narrative overlaps a member that was withheld from the model
            // (cloud filtering or max_items truncation). Preserve every member;
            // only mark it stale.
            if narrative.status != STATUS_STALE {
                store::set_narrative_status(transaction, &narrative.id, STATUS_STALE, now)?;
                let mut staled = narrative.clone();
                staled.status = STATUS_STALE.to_owned();
                staled.updated_at = now;
                report.staled += 1;
                report.record(&staled);
            }
            continue;
        }

        let remaining: Vec<String> = narrative
            .item_ids
            .iter()
            .filter(|item_id| !clean_strings.contains(*item_id))
            .cloned()
            .collect();
        if remaining.is_empty() {
            store::delete_narrative(transaction, &narrative.id)?;
            report.deleted += 1;
        } else if remaining.len() != narrative.item_ids.len() {
            let mut updated = narrative.clone();
            updated.item_ids = remaining;
            updated.status = STATUS_STALE.to_owned();
            updated.updated_at = now;
            store::update_narrative(transaction, &updated)?;
            report.staled += 1;
            report.record(&updated);
        } else if narrative.status != STATUS_STALE {
            store::set_narrative_status(transaction, &narrative.id, STATUS_STALE, now)?;
            let mut staled = narrative.clone();
            staled.status = STATUS_STALE.to_owned();
            staled.updated_at = now;
            report.staled += 1;
            report.record(&staled);
        }
    }

    Ok(report)
}

/// Choose the unmatched narrative to reuse for `proposal`.
///
/// Same `purpose_key` wins over a larger unrelated overlap; within each group
/// the largest member intersection wins, with the narrative id as a stable
/// tie-break. An empty intersection is never a match.
///
/// A narrative that contains any member in `withheld` is **never** a candidate:
/// that member was withheld from the model (cloud policy or `max_items`
/// truncation), so replacing the full membership with the proposal would
/// delete a reference the model never saw. Such narratives instead reach the
/// unmatched withheld branch below, which preserves every member and only marks
/// them `stale`.
///
/// A single-member (standalone) proposal is equally restricted: it may only
/// reuse a narrative whose complete membership is that same single target, so
/// it can never overwrite a multi-member narrative that happens to contain the
/// target.
fn select_match(
    narratives: &[Narrative],
    matched: &BTreeSet<usize>,
    proposal: &Proposal,
    withheld: &BTreeSet<String>,
) -> Option<usize> {
    let mut best_same: Option<(usize, usize)> = None;
    let mut best_any: Option<(usize, usize)> = None;
    for (index, narrative) in narratives.iter().enumerate() {
        if matched.contains(&index) {
            continue;
        }
        if narrative
            .item_ids
            .iter()
            .any(|item_id| withheld.contains(item_id))
        {
            continue;
        }
        if proposal.item_ids.len() == 1
            && !(narrative.item_ids.len() == 1 && narrative.item_ids == proposal.item_ids)
        {
            continue;
        }
        let overlap = proposal
            .item_ids
            .iter()
            .filter(|item_id| narrative.item_ids.contains(item_id))
            .count();
        if overlap == 0 {
            continue;
        }
        if is_better_match(overlap, narrative, &best_any, narratives) {
            best_any = Some((overlap, index));
        }
        if narrative.purpose_key == proposal.purpose_key
            && is_better_match(overlap, narrative, &best_same, narratives)
        {
            best_same = Some((overlap, index));
        }
    }
    best_same.or(best_any).map(|(_, index)| index)
}

fn is_better_match(
    overlap: usize,
    narrative: &Narrative,
    best: &Option<(usize, usize)>,
    narratives: &[Narrative],
) -> bool {
    match best {
        None => true,
        Some((best_overlap, best_index)) => {
            overlap > *best_overlap
                || (overlap == *best_overlap
                    && narratives
                        .get(*best_index)
                        .is_some_and(|current| narrative.id < current.id))
        }
    }
}

fn updated_narrative(
    existing: &Narrative,
    proposal: &Proposal,
    now: chrono::DateTime<chrono::Utc>,
) -> Narrative {
    Narrative {
        id: existing.id.clone(),
        title: proposal.title.clone(),
        purpose_key: proposal.purpose_key.clone(),
        purpose: proposal.purpose.clone(),
        summary: proposal.summary.clone(),
        status: STATUS_ACTIVE.to_owned(),
        origin: ORIGIN_AGENT.to_owned(),
        algorithm_version: PIPELINE_ALGORITHM_VERSION,
        revision: existing.revision.saturating_add(1),
        item_ids: proposal.item_ids.clone(),
        created_at: existing.created_at,
        updated_at: now,
    }
}

fn new_narrative(proposal: &Proposal, now: chrono::DateTime<chrono::Utc>) -> Narrative {
    Narrative {
        id: Uuid::now_v7().to_string(),
        title: proposal.title.clone(),
        purpose_key: proposal.purpose_key.clone(),
        purpose: proposal.purpose.clone(),
        summary: proposal.summary.clone(),
        status: STATUS_ACTIVE.to_owned(),
        origin: ORIGIN_AGENT.to_owned(),
        algorithm_version: PIPELINE_ALGORITHM_VERSION,
        revision: 1,
        item_ids: proposal.item_ids.clone(),
        created_at: now,
        updated_at: now,
    }
}

fn narrative_changed(existing: &Narrative, updated: &Narrative) -> bool {
    existing.title != updated.title
        || existing.purpose_key != updated.purpose_key
        || existing.purpose != updated.purpose
        || existing.summary != updated.summary
        || existing.status != updated.status
        || existing.item_ids != updated.item_ids
        || existing.algorithm_version != updated.algorithm_version
}
