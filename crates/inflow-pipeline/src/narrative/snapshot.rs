//! Canonical snapshot of everything the model saw, hashed for the commit-phase
//! compare-and-set.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use inflow_domain::ids::ItemId;
use inflow_domain::models::JsonMap;
use inflow_domain::Result;

use super::plan::{PlannedComponent, PromptMember};

#[derive(Serialize)]
struct SnapshotEnvelope {
    target_item_id: String,
    input_revision: u32,
    components: Vec<SnapshotComponent>,
    blocked_affected_item_ids: Vec<String>,
    withheld_item_ids: Vec<String>,
    excluded_affected_item_ids: Vec<String>,
}

#[derive(Serialize)]
struct SnapshotComponent {
    member_ids: Vec<String>,
    prompt_item_ids: Vec<String>,
    members: Vec<SnapshotMember>,
    relations: Vec<SnapshotRelation>,
}

#[derive(Serialize)]
struct SnapshotMember {
    item_id: String,
    revision: u32,
    security_level: String,
    cloud_policy: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    prompt: Option<SnapshotPrompt>,
}

#[derive(Serialize)]
struct SnapshotPrompt {
    title: String,
    category: Option<String>,
    tags: Vec<String>,
    body_excerpt: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    has_secret: bool,
}

#[derive(Serialize)]
struct SnapshotRelation {
    from_item_id: String,
    to_item_id: String,
    kind: String,
    origin: String,
    score: f64,
    evidence: JsonMap,
}

/// Canonical SHA-256 of the exact data the model saw. Any change to component
/// membership, relations, member revisions, visibility, cloud policy or prompt
/// metadata makes the commit fail with `revision_conflict`.
pub(super) fn snapshot_hash(
    target: ItemId,
    input_revision: u32,
    components: &[PlannedComponent],
    blocked_affected: &BTreeSet<ItemId>,
    withheld_item_ids: &BTreeSet<ItemId>,
    excluded_affected: &BTreeSet<ItemId>,
) -> Result<String> {
    let mut snapshot_components = Vec::with_capacity(components.len());
    for component in components {
        let prompt_lookup: BTreeMap<ItemId, &PromptMember> = component
            .prompt_members
            .iter()
            .map(|member| (member.item_id, member))
            .collect();
        let members: Vec<SnapshotMember> = component
            .members
            .iter()
            .map(|member| SnapshotMember {
                item_id: member.item_id.to_string(),
                revision: member.revision,
                security_level: member.security_level.as_str().to_owned(),
                cloud_policy: member.cloud_policy.as_str().to_owned(),
                prompt: prompt_lookup
                    .get(&member.item_id)
                    .map(|prompt| SnapshotPrompt {
                        title: prompt.title.clone(),
                        category: prompt.category.clone(),
                        tags: prompt.tags.clone(),
                        body_excerpt: prompt.body.clone(),
                        has_secret: prompt.has_secret,
                    }),
            })
            .collect();
        let mut relations: Vec<SnapshotRelation> = component
            .relations
            .iter()
            .map(|relation| SnapshotRelation {
                from_item_id: relation.from_item_id.clone(),
                to_item_id: relation.to_item_id.clone(),
                kind: relation.kind.clone(),
                origin: relation.origin.clone(),
                score: if relation.score == 0.0 {
                    0.0
                } else {
                    relation.score
                },
                evidence: relation.evidence.clone(),
            })
            .collect();
        relations.sort_by(|left, right| {
            left.from_item_id
                .cmp(&right.from_item_id)
                .then_with(|| left.to_item_id.cmp(&right.to_item_id))
                .then_with(|| left.kind.cmp(&right.kind))
                .then_with(|| left.origin.cmp(&right.origin))
                .then_with(|| left.score.total_cmp(&right.score))
        });
        snapshot_components.push(SnapshotComponent {
            member_ids: component
                .members
                .iter()
                .map(|member| member.item_id.to_string())
                .collect(),
            prompt_item_ids: component
                .prompt_item_ids
                .iter()
                .map(ToString::to_string)
                .collect(),
            members,
            relations,
        });
    }
    let snapshot = SnapshotEnvelope {
        target_item_id: target.to_string(),
        input_revision,
        components: snapshot_components,
        blocked_affected_item_ids: blocked_affected.iter().map(ToString::to_string).collect(),
        withheld_item_ids: withheld_item_ids.iter().map(ToString::to_string).collect(),
        excluded_affected_item_ids: excluded_affected.iter().map(ToString::to_string).collect(),
    };
    crate::runner::checkpoint_hash(&snapshot)
}
