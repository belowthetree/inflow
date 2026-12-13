//! Planning one `narrative_update` pass: BFS components, bounded prompt
//! membership and the snapshot inputs the commit phase rechecks.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use rusqlite::Connection;

use inflow_domain::enums::{CloudPolicy, SecurityLevel};
use inflow_domain::ids::ItemId;
use inflow_domain::models::JsonMap;
use inflow_domain::{IwError, Result};
use inflow_storage::{repositories, vault};

use crate::contracts::ItemRelation;
use crate::store;

use super::snapshot::snapshot_hash;
use super::MAX_BODY_CHARS;

/// Result of planning one narrative pass.
pub(super) enum PlanBuild {
    /// The target revision is no longer current; no model call or write.
    Superseded { actual_revision: u32 },
    /// The target no longer allows remote processing; the caller skips safely.
    CloudDenied,
    /// A complete, bounded plan ready for model calls.
    Ready(Box<NarrativePlan>),
}

/// One bounded, fully snapshotted narrative pass.
pub(super) struct NarrativePlan {
    pub(super) target: ItemId,
    pub(super) affected: Vec<ItemId>,
    pub(super) components: Vec<PlannedComponent>,
    pub(super) blocked_affected: BTreeSet<ItemId>,
    /// Every item id belonging to a multi-member component that was not
    /// included in the model prompt (due to cloud policy filtering, too few
    /// eligible items, or `max_items` truncation).
    pub(super) withheld_item_ids: BTreeSet<ItemId>,
    pub(super) relation_count: usize,
    /// Whether at least one target-only component asked the model for one
    /// standalone narrative.
    pub(super) standalone: bool,
    pub(super) snapshot_hash: String,
}

/// One connected component of visible items.
pub(super) struct PlannedComponent {
    /// All visible members, sorted by item id.
    pub(super) members: Vec<PlannedMember>,
    /// The members that may appear in the prompt, target first then id order.
    pub(super) prompt_members: Vec<PromptMember>,
    /// The item ids the model is allowed to reference, sorted.
    pub(super) prompt_item_ids: BTreeSet<ItemId>,
    /// The current edges whose two ends are both component members.
    pub(super) relations: Vec<ItemRelation>,
    /// Number of visible members eligible for the provider.
    pub(super) eligible_count: usize,
    /// Whether this component may call the model.
    pub(super) call_model: bool,
    /// Whether this component is only the current target and the model is asked
    /// for exactly one narrative that references only that target.
    pub(super) standalone: bool,
}

/// One visible component member as read for the plan.
pub(super) struct PlannedMember {
    pub(super) item_id: ItemId,
    pub(super) revision: u32,
    pub(super) updated_at: chrono::DateTime<chrono::Utc>,
    pub(super) security_level: SecurityLevel,
    pub(super) cloud_policy: CloudPolicy,
    title: String,
    category: Option<String>,
    tags: Vec<String>,
}

/// One member that is actually sent to the model.
pub(super) struct PromptMember {
    pub(super) item_id: ItemId,
    pub(super) title: String,
    pub(super) category: Option<String>,
    pub(super) tags: Vec<String>,
    pub(super) revision: u32,
    pub(super) body: Option<String>,
    pub(super) has_secret: bool,
    pub(super) relations: Vec<PromptRelation>,
}

/// Relation evidence attached to one prompt member.
pub(super) struct PromptRelation {
    pub(super) other_item_id: String,
    pub(super) score: f64,
    pub(super) evidence: JsonMap,
}

/// Build the plan from one read-only connection view.
pub(super) fn build_plan(
    connection: &Connection,
    target: ItemId,
    input_revision: u32,
    affected: &[ItemId],
    remote_provider: bool,
    max_items: usize,
) -> Result<PlanBuild> {
    let Some(target_item) = repositories::get_item(connection, target, true)? else {
        return Err(IwError::item_not_found(target).with_detail("stage_id", "narrative_update"));
    };
    if target_item.deleted_at().is_some() {
        return Err(IwError::item_not_found(target)
            .with_detail("deleted", true)
            .with_detail("stage_id", "narrative_update"));
    }
    if target_item.security_level() == SecurityLevel::Secret {
        return Err(IwError::secret_not_supported(
            "narrative update never sends secret items to a model",
        )
        .with_detail("stage_id", "narrative_update"));
    }
    if target_item.current_revision() != input_revision {
        return Ok(PlanBuild::Superseded {
            actual_revision: target_item.current_revision(),
        });
    }
    if remote_provider && target_item.cloud_policy() != CloudPolicy::CloudAllowed {
        return Ok(PlanBuild::CloudDenied);
    }

    let affected_set: BTreeSet<ItemId> = affected.iter().copied().collect();
    let mut visited: BTreeSet<ItemId> = BTreeSet::new();
    let mut excluded_affected: BTreeSet<ItemId> = BTreeSet::new();
    let mut edge_index: BTreeMap<String, ItemRelation> = BTreeMap::new();
    let mut raw_components: Vec<Vec<PlannedMember>> = Vec::new();

    for start in affected {
        if visited.contains(start) {
            continue;
        }
        let mut queue = VecDeque::new();
        queue.push_back(*start);
        let mut members: Vec<PlannedMember> = Vec::new();
        while let Some(current_id) = queue.pop_front() {
            if !visited.insert(current_id) {
                continue;
            }
            let Some(current) = repositories::get_item(connection, current_id, true)? else {
                if affected_set.contains(&current_id) {
                    excluded_affected.insert(current_id);
                }
                continue;
            };
            if current.deleted_at().is_some() || current.security_level() == SecurityLevel::Secret {
                if affected_set.contains(&current_id) {
                    excluded_affected.insert(current_id);
                }
                continue;
            }
            for relation in store::relations_for_item(connection, current_id)? {
                let other = other_end(&relation, current_id)?;
                edge_index.insert(relation.id.clone(), relation);
                if !visited.contains(&other) {
                    queue.push_back(other);
                }
            }
            members.push(PlannedMember {
                item_id: current.id(),
                revision: current.current_revision(),
                updated_at: current.updated_at(),
                security_level: current.security_level(),
                cloud_policy: current.cloud_policy(),
                title: current.title().to_owned(),
                category: current.category().map(ToOwned::to_owned),
                tags: current.tags().to_vec(),
            });
        }
        if !members.is_empty() {
            members.sort_by_key(|member| member.item_id);
            raw_components.push(members);
        }
    }
    raw_components.sort_by(|left, right| {
        left.first()
            .map(|member| member.item_id)
            .cmp(&right.first().map(|member| member.item_id))
    });

    let mut components: Vec<PlannedComponent> = Vec::with_capacity(raw_components.len());
    let mut blocked_affected: BTreeSet<ItemId> = BTreeSet::new();
    let mut withheld_item_ids: BTreeSet<ItemId> = BTreeSet::new();
    let mut relation_count = 0usize;
    for members in raw_components {
        let member_ids: BTreeSet<ItemId> = members.iter().map(|member| member.item_id).collect();
        let relations: Vec<ItemRelation> = edge_index
            .values()
            .filter(|relation| {
                relation_endpoints(relation).is_some_and(|(from, to)| {
                    member_ids.contains(&from) && member_ids.contains(&to)
                })
            })
            .cloned()
            .collect();
        relation_count += relations.len();

        let contains_target = member_ids.contains(&target);
        if contains_target
            && remote_provider
            && !members.iter().any(|member| {
                member.item_id == target && member.cloud_policy == CloudPolicy::CloudAllowed
            })
        {
            return Ok(PlanBuild::CloudDenied);
        }

        let eligible: Vec<&PlannedMember> = members
            .iter()
            .filter(|member| !remote_provider || member.cloud_policy == CloudPolicy::CloudAllowed)
            .collect();

        // A local-only reference never enters the prompt. Its existing
        // narratives are preserved (marked stale) because the model was not
        // allowed to consider that member, not silently cleaned up.
        if remote_provider {
            for member in &members {
                if member.cloud_policy != CloudPolicy::CloudAllowed
                    && affected_set.contains(&member.item_id)
                {
                    blocked_affected.insert(member.item_id);
                }
            }
        }

        // A target with no dynamic relation still gets one narrative: its
        // one-item component becomes a standalone prompt. Only the target's own
        // component is promoted — an isolated *other* affected item keeps the
        // historical skip so one item's job never writes another item's story.
        let standalone = contains_target
            && members.len() == 1
            && eligible.len() == 1
            && eligible
                .first()
                .is_some_and(|member| member.item_id == target);
        if standalone {
            let member = eligible[0];
            let prompt_item_ids: BTreeSet<ItemId> = BTreeSet::from([member.item_id]);
            let prompt_members = vec![build_prompt_member(
                connection,
                member,
                &relations,
                &prompt_item_ids,
            )?];
            components.push(PlannedComponent {
                members,
                prompt_members,
                prompt_item_ids,
                relations,
                eligible_count: 1,
                call_model: true,
                standalone: true,
            });
            continue;
        }

        if eligible.len() < 2 {
            if members.len() >= 2 {
                for member in &members {
                    withheld_item_ids.insert(member.item_id);
                    if affected_set.contains(&member.item_id) {
                        blocked_affected.insert(member.item_id);
                    }
                }
            }
            let eligible_count = eligible.len();
            components.push(PlannedComponent {
                members,
                prompt_members: Vec::new(),
                prompt_item_ids: BTreeSet::new(),
                relations,
                eligible_count,
                call_model: false,
                standalone: false,
            });
            continue;
        }

        let mut selected: Vec<&PlannedMember> = Vec::with_capacity(eligible.len().min(max_items));
        if contains_target {
            // The component that owns the current item must always send that
            // item as the explicit target; a target that became ineligible
            // between the two reads falls back to the safe cloud-denied path.
            let Some(target_member) = eligible.iter().find(|member| member.item_id == target)
            else {
                return Ok(PlanBuild::CloudDenied);
            };
            selected.push(*target_member);
        }
        let mut ranked: Vec<(f64, &PlannedMember)> = eligible
            .iter()
            .copied()
            .filter(|member| !contains_target || member.item_id != target)
            .map(|member| {
                let relevance =
                    member_relevance(member.item_id, target, contains_target, &relations);
                (relevance, member)
            })
            .collect();
        ranked.sort_by(|left, right| {
            right
                .0
                .total_cmp(&left.0)
                .then_with(|| right.1.updated_at.cmp(&left.1.updated_at))
                .then_with(|| left.1.item_id.cmp(&right.1.item_id))
        });
        let remaining_cap = max_items.saturating_sub(selected.len());
        let mut tail: Vec<&PlannedMember> = ranked
            .into_iter()
            .take(remaining_cap)
            .map(|(_, member)| member)
            .collect();
        // Keep prompt ordering deterministic by item_id after selecting top-K.
        tail.sort_by_key(|member| member.item_id);
        selected.extend(tail);
        if selected.len() < 2 {
            return Ok(PlanBuild::CloudDenied);
        }
        let prompt_item_ids: BTreeSet<ItemId> =
            selected.iter().map(|member| member.item_id).collect();
        for member in &members {
            if !prompt_item_ids.contains(&member.item_id) {
                withheld_item_ids.insert(member.item_id);
            }
        }
        let mut prompt_members = Vec::with_capacity(selected.len());
        for member in selected {
            prompt_members.push(build_prompt_member(
                connection,
                member,
                &relations,
                &prompt_item_ids,
            )?);
        }
        let eligible_count = eligible.len();
        components.push(PlannedComponent {
            members,
            prompt_members,
            prompt_item_ids,
            relations,
            eligible_count,
            call_model: true,
            standalone: false,
        });
    }

    let snapshot_hash = snapshot_hash(
        target,
        input_revision,
        &components,
        &blocked_affected,
        &withheld_item_ids,
        &excluded_affected,
    )?;
    let standalone = components
        .iter()
        .any(|component| component.call_model && component.standalone);
    Ok(PlanBuild::Ready(Box::new(NarrativePlan {
        target,
        affected: affected.to_vec(),
        components,
        blocked_affected,
        withheld_item_ids,
        relation_count,
        standalone,
        snapshot_hash,
    })))
}

/// Read the current-revision body excerpt and the in-prompt relation evidence of
/// one selected component member.
fn build_prompt_member(
    connection: &Connection,
    member: &PlannedMember,
    relations: &[ItemRelation],
    prompt_item_ids: &BTreeSet<ItemId>,
) -> Result<PromptMember> {
    let body = repositories::latest_document(connection, member.item_id)?
        .filter(|document| document.revision() == member.revision)
        .and_then(|document| body_excerpt(document.canonical_text()));
    let has_secret = vault::secret_for_item(connection, &member.item_id.to_string())?.is_some();
    let prompt_id_strings: BTreeSet<String> =
        prompt_item_ids.iter().map(ToString::to_string).collect();
    let mut relation_refs = Vec::new();
    for relation in relations {
        let Some(other) = other_end_string(relation, member.item_id) else {
            continue;
        };
        if prompt_id_strings.contains(other) {
            relation_refs.push(PromptRelation {
                other_item_id: other.to_owned(),
                score: relation.score,
                evidence: relation.evidence.clone(),
            });
        }
    }
    relation_refs.sort_by(|left, right| left.other_item_id.cmp(&right.other_item_id));
    Ok(PromptMember {
        item_id: member.item_id,
        title: member.title.clone(),
        category: member.category.clone(),
        tags: member.tags.clone(),
        revision: member.revision,
        body,
        has_secret,
        relations: relation_refs,
    })
}

/// The first [`MAX_BODY_CHARS`] scalars of a non-empty canonical text.
fn body_excerpt(text: &str) -> Option<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(trimmed.chars().take(MAX_BODY_CHARS).collect())
}

fn other_end(relation: &ItemRelation, item_id: ItemId) -> Result<ItemId> {
    let current = item_id.to_string();
    let other = if relation.from_item_id == current {
        relation.to_item_id.as_str()
    } else if relation.to_item_id == current {
        relation.from_item_id.as_str()
    } else {
        return Err(IwError::storage(
            "a stored relation does not touch the item being traversed",
        ));
    };
    ItemId::parse(other, "item_id")
        .map_err(|_| IwError::storage("a stored relation has an invalid endpoint id"))
}

fn other_end_string(relation: &ItemRelation, item_id: ItemId) -> Option<&str> {
    let current = item_id.to_string();
    if relation.from_item_id == current {
        Some(relation.to_item_id.as_str())
    } else if relation.to_item_id == current {
        Some(relation.from_item_id.as_str())
    } else {
        None
    }
}

fn relation_endpoints(relation: &ItemRelation) -> Option<(ItemId, ItemId)> {
    let from = ItemId::parse(&relation.from_item_id, "item_id").ok()?;
    let to = ItemId::parse(&relation.to_item_id, "item_id").ok()?;
    Some((from, to))
}

fn member_relevance(
    member_id: ItemId,
    target: ItemId,
    contains_target: bool,
    relations: &[ItemRelation],
) -> f64 {
    let member_str = member_id.to_string();
    let target_str = target.to_string();
    let mut best = 0.0_f64;
    for relation in relations {
        let touches_member =
            relation.from_item_id == member_str || relation.to_item_id == member_str;
        if !touches_member {
            continue;
        }
        if contains_target {
            let touches_target =
                relation.from_item_id == target_str || relation.to_item_id == target_str;
            if touches_target {
                best = best.max(relation.score);
            }
        } else {
            best = best.max(relation.score);
        }
    }
    best
}

/// Minimum number of referenced item ids for one prompt: one for a standalone
/// (target-only) prompt, two otherwise.
pub(super) fn minimum_members(prompt_item_ids: &BTreeSet<ItemId>) -> usize {
    if prompt_item_ids.len() == 1 {
        1
    } else {
        2
    }
}
