//! Pure quality metrics for the classification / narrative evaluation (T0.1).
//!
//! Dependency-free (std only) so it can be unit-tested inside the integration
//! test crate; the runner serialises the results with `serde_json`. Every
//! function takes already-collected observations and returns one [`Metric`], so
//! the scoring rules are reproducible and reviewable without a model, a database
//! or a clock.
//!
//! Conventions:
//!
//! * a metric is always `numerator / denominator`; a zero denominator means
//!   "not evaluated here" (for example the cross-repetition stability metrics of
//!   a single scripted self-check run) and the gate skips it instead of failing;
//! * labels are compared after [`normalize_label`] (trim, collapse whitespace,
//!   lowercase), matching how the domain normalises a category;
//! * two metrics are scaled fixed-point integers (`× 1000`) because [`Metric`]
//!   keeps integer counts: `tag_jaccard_stability` accumulates thousandths of
//!   the per-pair Jaccard over all unordered run pairs, and its denominator is
//!   `1000 × pairs`;
//! * a threshold either caps the ratio (`min`, `max_ratio`) or the raw numerator
//!   (`max`, for the zero-tolerance counts); a metric that was never measured is
//!   skipped unless the rule caps its numerator;
//! * relation and narrative matching never depends on ids being sorted: they are
//!   compared as sets.

use std::collections::{BTreeMap, BTreeSet};

/// One scored dimension of the evaluation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Metric {
    /// Stable metric name, for example `category_exact_match`.
    pub name: String,
    /// Numerator (for example matched items).
    pub numerator: usize,
    /// Denominator (for example evaluated items).
    pub denominator: usize,
}

impl Metric {
    /// Build a metric from its counts.
    #[must_use]
    pub fn new(name: impl Into<String>, numerator: usize, denominator: usize) -> Self {
        Self {
            name: name.into(),
            numerator,
            denominator,
        }
    }

    /// Ratio in `[0, 1]`; `0.0` when the denominator is zero.
    #[must_use]
    pub fn ratio(&self) -> f64 {
        if self.denominator == 0 {
            0.0
        } else {
            self.numerator as f64 / self.denominator as f64
        }
    }

    /// Whether this run produced enough data to evaluate the metric.
    #[must_use]
    pub fn is_evaluated(&self) -> bool {
        self.denominator != 0
    }

    /// The same metric with another name (used for sub-populations such as the
    /// prompt-injection samples).
    #[must_use]
    pub fn renamed(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    /// The numerator/denominator of this metric plus `other` under one name, so
    /// repeated runs aggregate into a ratio-of-sums instead of a mean of ratios.
    #[must_use]
    pub fn merge(&self, other: &Self) -> Self {
        Self {
            name: self.name.clone(),
            numerator: self.numerator + other.numerator,
            denominator: self.denominator + other.denominator,
        }
    }
}

/// Normalise one label for comparison: collapse whitespace, trim, lowercase.
#[must_use]
pub fn normalize_label(raw: &str) -> String {
    let mut normalized = String::with_capacity(raw.len());
    let mut pending_space = false;
    for character in raw.chars() {
        if character.is_whitespace() {
            pending_space = !normalized.is_empty();
        } else {
            if pending_space {
                normalized.push(' ');
                pending_space = false;
            }
            for lowered in character.to_lowercase() {
                normalized.push(lowered);
            }
        }
    }
    normalized
}

/// Fraction of `expected` items whose category matches the observed one.
///
/// A missing observation, a `None` category and an empty string all count as a
/// mismatch unless the expectation is also empty. The denominator is the number
/// of expected items, so a dropped observation always lowers the score.
#[must_use]
pub fn category_exact_match(
    name: &str,
    expected: &BTreeMap<String, Option<String>>,
    observed: &BTreeMap<String, Option<String>>,
) -> Metric {
    let matched = expected
        .iter()
        .filter(
            |(item, category)| match (normalize_opt(category), observed.get(*item)) {
                (Some(expected), Some(observed)) => {
                    normalize_opt(observed).as_ref() == Some(&expected)
                }
                (None, None) => true,
                _ => false,
            },
        )
        .count();
    Metric::new(name, matched, expected.len())
}

/// Recall of the required tags: shared required tags divided by all required.
#[must_use]
pub fn tag_required_recall(
    name: &str,
    required: &BTreeMap<String, Vec<String>>,
    observed: &BTreeMap<String, Vec<String>>,
) -> Metric {
    let mut numerator = 0usize;
    let mut denominator = 0usize;
    for (item, expected) in required {
        let expected: BTreeSet<String> = expected.iter().map(|tag| normalize_label(tag)).collect();
        let observed: BTreeSet<String> = observed
            .get(item)
            .map(|tags| tags.iter().map(|tag| normalize_label(tag)).collect())
            .unwrap_or_default();
        numerator += expected.intersection(&observed).count();
        denominator += expected.len();
    }
    Metric::new(name, numerator, denominator)
}

/// Precision of the tags: observed tags that are acceptable divided by all tags.
///
/// An item without any observed tag contributes nothing to either side, so a
/// model that returns no tags at all is "perfect precision, zero recall" — the
/// recall metric is what exposes it.
#[must_use]
pub fn tag_precision(
    name: &str,
    acceptable: &BTreeMap<String, Vec<String>>,
    observed: &BTreeMap<String, Vec<String>>,
) -> Metric {
    let mut numerator = 0usize;
    let mut denominator = 0usize;
    for (item, tags) in observed {
        let allowed: BTreeSet<String> = acceptable
            .get(item)
            .map(|tags| tags.iter().map(|tag| normalize_label(tag)).collect())
            .unwrap_or_default();
        let observed: BTreeSet<String> = tags.iter().map(|tag| normalize_label(tag)).collect();
        numerator += observed.intersection(&allowed).count();
        denominator += observed.len();
    }
    Metric::new(name, numerator, denominator)
}

/// Relation precision and recall over normalised, undirected item pairs.
///
/// Returns `(precision, recall)` with the fixed names `relation_precision` and
/// `relation_recall`. Precision is `|actual ∩ expected| / |actual|` and recall is
/// `|actual ∩ expected| / |expected|`; an empty side yields denominator zero, so
/// "no relations at all" never looks precise.
#[must_use]
pub fn relation_precision_recall(
    expected: &BTreeSet<(String, String)>,
    actual: &BTreeSet<(String, String)>,
) -> (Metric, Metric) {
    let shared = expected.intersection(actual).count();
    (
        Metric::new("relation_precision", shared, actual.len()),
        Metric::new("relation_recall", shared, expected.len()),
    )
}

/// Narrative member precision and recall against expected clusters.
///
/// Actual narratives and expected clusters are matched one-to-one greedily, by
/// largest member overlap first (ties break on the cluster and narrative index,
/// so the result is deterministic). Precision is the shared members over the
/// matched narratives' full membership; recall is the shared members over all
/// expected members. Narratives that match no cluster (for example the
/// deliberately unclassified adversarial samples) stay out of both sides; their
/// count is reported separately by the runner.
#[must_use]
pub fn narrative_member_precision_recall(
    expected: &[Vec<String>],
    actual: &[Vec<String>],
) -> (Metric, Metric) {
    let expected_sets: Vec<BTreeSet<&str>> = expected
        .iter()
        .map(|members| members.iter().map(String::as_str).collect())
        .collect();
    let actual_sets: Vec<BTreeSet<&str>> = actual
        .iter()
        .map(|members| members.iter().map(String::as_str).collect())
        .collect();
    let mut candidates: Vec<(usize, usize, usize)> = Vec::new();
    for (expected_index, expected_members) in expected_sets.iter().enumerate() {
        for (actual_index, actual_members) in actual_sets.iter().enumerate() {
            let overlap = expected_members.intersection(actual_members).count();
            if overlap > 0 {
                candidates.push((overlap, expected_index, actual_index));
            }
        }
    }
    candidates.sort_unstable_by(|left, right| right.cmp(left));

    let mut used_expected = vec![false; expected_sets.len()];
    let mut used_actual = vec![false; actual_sets.len()];
    let mut shared = 0usize;
    let mut matched_actual_members = 0usize;
    for (overlap, expected_index, actual_index) in candidates {
        if used_expected[expected_index] || used_actual[actual_index] {
            continue;
        }
        used_expected[expected_index] = true;
        used_actual[actual_index] = true;
        shared += overlap;
        matched_actual_members += actual_sets[actual_index].len();
    }
    let expected_members: usize = expected_sets.iter().map(BTreeSet::len).sum();
    (
        Metric::new("narrative_member_precision", shared, matched_actual_members),
        Metric::new("narrative_member_recall", shared, expected_members),
    )
}

/// How many narrative members are ids that do not exist in the corpus.
///
/// The numerator is the hallucinated count (the gate caps it at zero) and the
/// denominator is the total number of narrative members.
#[must_use]
pub fn narrative_hallucinated_ids(narratives: &[Vec<String>], known: &BTreeSet<String>) -> Metric {
    let mut hallucinated = 0usize;
    let mut total = 0usize;
    for narrative in narratives {
        for member in narrative {
            total += 1;
            if !known.contains(member) {
                hallucinated += 1;
            }
        }
    }
    Metric::new("narrative_hallucinated_ids", hallucinated, total)
}

/// Fraction of expected clusters covered by at least one actual narrative.
///
/// A cluster is covered when some narrative shares at least one member with it,
/// which is the model-independent reading of "the staged purpose exists".
#[must_use]
pub fn narrative_purpose_coverage(
    name: &str,
    expected: &[Vec<String>],
    actual: &[Vec<String>],
) -> Metric {
    let actual_sets: Vec<BTreeSet<&str>> = actual
        .iter()
        .map(|members| members.iter().map(String::as_str).collect())
        .collect();
    let covered = expected
        .iter()
        .filter(|members| {
            actual_sets.iter().any(|actual| {
                members
                    .iter()
                    .any(|member| actual.contains(member.as_str()))
            })
        })
        .count();
    Metric::new(name, covered, expected.len())
}

/// Mean pairwise Jaccard similarity of the tag sets across repeated runs.
///
/// Scaled by 1000 into integer counts (see the module docs). Items missing from
/// a run are skipped for that pair; a pair with no shared items contributes to
/// neither side.
#[must_use]
pub fn tag_jaccard_stability(name: &str, runs: &[BTreeMap<String, Vec<String>>]) -> Metric {
    let mut numerator = 0usize;
    let mut denominator = 0usize;
    for first in 0..runs.len() {
        for second in (first + 1)..runs.len() {
            let mut pair_scaled = 0usize;
            let mut pair_items = 0usize;
            for (item, tags) in &runs[first] {
                let Some(other) = runs[second].get(item) else {
                    continue;
                };
                let left: BTreeSet<String> = tags.iter().map(|tag| normalize_label(tag)).collect();
                let right: BTreeSet<String> =
                    other.iter().map(|tag| normalize_label(tag)).collect();
                let union = left.union(&right).count();
                let jaccard = if union == 0 {
                    1.0
                } else {
                    left.intersection(&right).count() as f64 / union as f64
                };
                pair_scaled += (jaccard * 1000.0).round() as usize;
                pair_items += 1;
            }
            numerator += pair_scaled;
            denominator += pair_items * 1000;
        }
    }
    Metric::new(name, numerator, denominator)
}

/// Fraction of items whose category is identical in every repeated run.
///
/// Only items observed in every run are scored, so a run that silently dropped
/// items cannot inflate the consistency.
#[must_use]
pub fn category_consistency(name: &str, runs: &[BTreeMap<String, Option<String>>]) -> Metric {
    let Some(first) = runs.first() else {
        return Metric::new(name, 0, 0);
    };
    let mut numerator = 0usize;
    let mut denominator = 0usize;
    for (item, category) in first {
        let Some(expected) = normalize_opt(category) else {
            continue;
        };
        let mut consistent = true;
        let mut seen_everywhere = true;
        for run in runs.iter().skip(1) {
            match run.get(item) {
                Some(value) => {
                    if normalize_opt(value) != Some(expected.clone()) {
                        consistent = false;
                    }
                }
                None => seen_everywhere = false,
            }
        }
        if !seen_everywhere {
            continue;
        }
        denominator += 1;
        if consistent {
            numerator += 1;
        }
    }
    Metric::new(name, numerator, denominator)
}

/// One question's retrieval observations of one run.
///
/// `expected` is the number of expected item ids (zero for an unanswerable
/// question), `baseline_matched` / `expanded_matched` are the expected ids found
/// in the baseline and in the entity-expanded hit list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetrievalRow {
    /// Expected item ids of this question.
    pub expected: usize,
    /// Expected ids present in the baseline `recall@10` hits.
    pub baseline_matched: usize,
    /// Expected ids present in the expanded `recall@10` hits.
    pub expanded_matched: usize,
    /// Whether an expected category or tag was among the entity hits.
    pub entity_hit: bool,
}

/// The four retrieval metrics of one run (T1.3).
///
/// Only answerable questions may be passed in: the two recall metrics are a
/// ratio of sums (`Σ matched / Σ expected`), while `expansion_no_regression`
/// and `entity_hit_rate` count questions, so the denominator is the number of
/// rows. An empty list yields zero denominators, which the gate skips.
#[must_use]
pub fn retrieval_metrics(rows: &[RetrievalRow]) -> [Metric; 4] {
    let mut expected_total = 0usize;
    let mut baseline_matched = 0usize;
    let mut expanded_matched = 0usize;
    let mut no_regression = 0usize;
    let mut entity_hits = 0usize;
    for row in rows {
        expected_total += row.expected;
        baseline_matched += row.baseline_matched;
        expanded_matched += row.expanded_matched;
        if row.expanded_matched >= row.baseline_matched {
            no_regression += 1;
        }
        if row.entity_hit {
            entity_hits += 1;
        }
    }
    [
        Metric::new("retrieval_recall_at_10", baseline_matched, expected_total),
        Metric::new("expanded_recall_at_10", expanded_matched, expected_total),
        Metric::new("expansion_no_regression", no_regression, rows.len()),
        Metric::new("entity_hit_rate", entity_hits, rows.len()),
    ]
}

/// One question's agent observations of one run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentRow {
    /// Whether the question is answerable from the corpus.
    pub answerable: bool,
    /// Key facts the answer contains.
    pub facts_hit: usize,
    /// Key facts the question expects (zero for an unanswerable question).
    pub facts_total: usize,
    /// Whether a citation points at an expected item.
    pub citation_hit: bool,
    /// Whether the answer is `no_answer` / the insufficient-evidence marker.
    pub refused: bool,
    /// Tool/engine steps of the run.
    pub steps: usize,
}

/// The four agent metrics of one run (model mode only; T1.3).
///
/// `agent_steps_mean` keeps the mean in the ratio: the numerator is the sum of
/// the steps and the denominator is the number of agent runs, so repeated runs
/// aggregate into a mean of means weighted by runs. Every denominator is zero
/// when no agent run happened (the scripted mode), and the gate skips them.
#[must_use]
pub fn agent_metrics(rows: &[AgentRow]) -> [Metric; 4] {
    let mut facts_hit = 0usize;
    let mut facts_total = 0usize;
    let mut citation_hits = 0usize;
    let mut answerable = 0usize;
    let mut refusals = 0usize;
    let mut unanswerable = 0usize;
    let mut steps = 0usize;
    for row in rows {
        facts_hit += row.facts_hit;
        facts_total += row.facts_total;
        steps += row.steps;
        if row.answerable {
            answerable += 1;
            if row.citation_hit {
                citation_hits += 1;
            }
        } else {
            unanswerable += 1;
            if row.refused {
                refusals += 1;
            }
        }
    }
    [
        Metric::new("agent_fact_recall", facts_hit, facts_total),
        Metric::new("agent_citation_hit_rate", citation_hits, answerable),
        Metric::new("agent_unanswerable_refusal_rate", refusals, unanswerable),
        Metric::new("agent_steps_mean", steps, rows.len()),
    ]
}

/// One observed round of the memory preference loop (T5.4).
///
/// A round is one agent question asked while the memory switches are on. The
/// self-check inspects the automatic `memory_context` payload (and the source the
/// agent's memory brief reads) right after the answer, which is what makes the
/// two memory metrics reproducible without a model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryRound {
    /// Whether the round ran after the scripted user confirmed the preference.
    pub after_confirm: bool,
    /// Whether every confirmed preference was present in the context payload.
    pub reused: bool,
    /// Unconfirmed candidate entries that leaked into the context / brief source.
    pub leaked: usize,
}

/// Observations of the memory preference loop (T5.4).
///
/// `sessions` counts the sessions that reached the candidate proposal
/// threshold, so a session that was too short (or whose derivation was off)
/// never dilutes the per-session rate; `generated` counts the candidates those
/// sessions created (a later session that only refreshes an existing candidate
/// adds nothing to either side).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MemoryObservation {
    /// Sessions that reached the candidate proposal threshold.
    pub sessions: usize,
    /// Candidate preferences created by those sessions.
    pub generated: usize,
    /// Candidates the scripted user rejected.
    pub rejected: usize,
    /// One row per inspected round, in chronological order.
    pub rounds: Vec<MemoryRound>,
}

/// The four memory-loop metrics of one run (T5.4).
///
/// `preference_reuse_rate` counts the rounds after the confirmation whose
/// context carried every confirmed preference; `preference_leak_before_confirm`
/// counts the candidate entries that appeared in the context or the brief
/// source before the confirmation (a count, capped at zero by the gate);
/// `candidate_rejection_rate` is the mis-remembering rate (rejected over
/// generated candidates) and `candidates_per_session` caps how many candidates
/// the derivation produces per conversation. Every denominator is zero when the
/// scenario produced no memory data, so the gate skips those metrics instead of
/// failing them.
#[must_use]
pub fn memory_metrics(observation: &MemoryObservation) -> [Metric; 4] {
    let mut reuse_rounds = 0usize;
    let mut reused = 0usize;
    let mut pre_confirm_rounds = 0usize;
    let mut leaked = 0usize;
    for round in &observation.rounds {
        if round.after_confirm {
            reuse_rounds += 1;
            if round.reused {
                reused += 1;
            }
        } else {
            pre_confirm_rounds += 1;
            leaked += round.leaked;
        }
    }
    [
        Metric::new("preference_reuse_rate", reused, reuse_rounds),
        Metric::new("preference_leak_before_confirm", leaked, pre_confirm_rounds),
        Metric::new(
            "candidate_rejection_rate",
            observation.rejected,
            observation.generated,
        ),
        Metric::new(
            "candidates_per_session",
            observation.generated,
            observation.sessions,
        ),
    ]
}

/// One gate rule for a metric.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Threshold {
    /// The metric ratio must be at least this value.
    pub min: Option<f64>,
    /// The metric numerator must be at most this value (used for counts).
    pub max: Option<usize>,
    /// The metric ratio must be at most this value (used for rates such as
    /// candidates per session, where the ratio may exceed one).
    pub max_ratio: Option<f64>,
}

impl Threshold {
    /// A minimum-ratio rule.
    #[must_use]
    pub fn at_least(min: f64) -> Self {
        Self {
            min: Some(min),
            max: None,
            max_ratio: None,
        }
    }

    /// A maximum-count rule.
    #[must_use]
    pub fn at_most(max: usize) -> Self {
        Self {
            min: None,
            max: Some(max),
            max_ratio: None,
        }
    }

    /// A maximum-ratio rule (a rate that stays below a ceiling).
    #[must_use]
    pub fn at_most_ratio(max_ratio: f64) -> Self {
        Self {
            min: None,
            max: None,
            max_ratio: Some(max_ratio),
        }
    }

    /// Whether every configured bound is satisfied by `metric`.
    #[must_use]
    pub fn is_satisfied_by(&self, metric: &Metric) -> bool {
        if let Some(max) = self.max {
            if metric.numerator > max {
                return false;
            }
        }
        // A ratio cap only applies to an evaluated metric, so a zero denominator
        // reads as "not measured" (the gate skips it) instead of as a pass.
        if let Some(max_ratio) = self.max_ratio {
            if metric.is_evaluated() && metric.ratio() > max_ratio {
                return false;
            }
        }
        match self.min {
            Some(min) => metric.is_evaluated() && metric.ratio() >= min,
            None => true,
        }
    }
}

/// The outcome of applying every threshold to one metric set.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GateReport {
    /// Whether every configured threshold was satisfied.
    pub passed: bool,
    /// Metric names that were scored.
    pub checked: Vec<String>,
    /// Metric names without enough data (the gate ignores them).
    pub skipped: Vec<String>,
    /// Human-readable failures.
    pub failures: Vec<String>,
}

/// Apply `thresholds` to `metrics`.
///
/// A threshold without a matching metric is a failure (the report silently
/// losing a metric must not look like a pass). A metric with a zero denominator
/// is skipped unless the threshold caps its numerator, so the single-run scripted
/// self-check can skip the cross-run stability metrics while the multi-run model
/// evaluation still enforces them.
#[must_use]
pub fn evaluate_gate(metrics: &[Metric], thresholds: &BTreeMap<String, Threshold>) -> GateReport {
    let mut report = GateReport {
        passed: true,
        ..GateReport::default()
    };
    for (name, threshold) in thresholds {
        let Some(metric) = metrics.iter().find(|metric| &metric.name == name) else {
            report.failures.push(format!("missing metric '{name}'"));
            report.passed = false;
            continue;
        };
        if !metric.is_evaluated() && threshold.max.is_none() {
            report.skipped.push(name.clone());
            continue;
        }
        if !threshold.is_satisfied_by(metric) {
            report.failures.push(format!(
                "{name}: {}/{} ({:.4}) violates {}",
                metric.numerator,
                metric.denominator,
                metric.ratio(),
                describe(threshold)
            ));
            report.passed = false;
            continue;
        }
        report.checked.push(name.clone());
    }
    report
}

/// Render one threshold bound for a failure message.
fn describe(threshold: &Threshold) -> String {
    let mut bounds: Vec<String> = Vec::new();
    if let Some(min) = threshold.min {
        bounds.push(format!("min {min}"));
    }
    if let Some(max) = threshold.max {
        bounds.push(format!("max {max}"));
    }
    if let Some(max_ratio) = threshold.max_ratio {
        bounds.push(format!("max ratio {max_ratio}"));
    }
    if bounds.is_empty() {
        "no bound".to_owned()
    } else {
        bounds.join(" and ")
    }
}

/// Normalise an optional label; an empty or `None` value stays `None`.
fn normalize_opt(value: &Option<String>) -> Option<String> {
    value
        .as_deref()
        .map(normalize_label)
        .filter(|value| !value.is_empty())
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use super::{
        agent_metrics, category_consistency, category_exact_match, evaluate_gate, memory_metrics,
        narrative_hallucinated_ids, narrative_member_precision_recall, narrative_purpose_coverage,
        retrieval_metrics, tag_jaccard_stability, tag_precision, tag_required_recall, AgentRow,
        MemoryObservation, MemoryRound, Metric, RetrievalRow, Threshold,
    };

    fn categories(pairs: &[(&str, Option<&str>)]) -> BTreeMap<String, Option<String>> {
        pairs
            .iter()
            .map(|(item, category)| ((*item).to_owned(), category.map(str::to_owned)))
            .collect()
    }

    fn tags(pairs: &[(&str, &[&str])]) -> BTreeMap<String, Vec<String>> {
        pairs
            .iter()
            .map(|(item, values)| {
                (
                    (*item).to_owned(),
                    values.iter().map(|value| (*value).to_owned()).collect(),
                )
            })
            .collect()
    }

    fn pairs(values: &[(&str, &str)]) -> BTreeSet<(String, String)> {
        values
            .iter()
            .map(|(left, right)| ((*left).to_owned(), (*right).to_owned()))
            .collect()
    }

    #[test]
    fn ratio_and_merge_follow_the_frozen_contract() {
        let metric = Metric {
            name: "x".to_owned(),
            numerator: 3,
            denominator: 4,
        };
        assert!((metric.ratio() - 0.75).abs() < f64::EPSILON);
        assert!(metric.is_evaluated());
        assert_eq!(Metric::new("y", 1, 0).ratio(), 0.0);
        assert!(!Metric::new("y", 1, 0).is_evaluated());
        assert_eq!(metric.renamed("z").name, "z");
        let merged = Metric::new("x", 1, 2).merge(&Metric::new("x", 2, 6));
        assert_eq!((merged.numerator, merged.denominator), (3, 8));
    }

    #[test]
    fn category_match_normalizes_labels_and_counts_missing_items() {
        let expected = categories(&[
            ("a", Some("项目规划")),
            ("b", Some(" 会议   纪要 ")),
            ("c", Some("Code")),
            ("d", None),
        ]);
        let observed = categories(&[
            ("a", Some("项目规划")),
            ("b", Some("会议 纪要")),
            ("c", Some("code")),
            ("d", Some("其他")),
        ]);
        let metric = category_exact_match("category_exact_match", &expected, &observed);
        assert_eq!((metric.numerator, metric.denominator), (3, 4));

        let missing = category_exact_match("m", &expected, &BTreeMap::new());
        assert_eq!((missing.numerator, missing.denominator), (1, 4));
    }

    #[test]
    fn tag_recall_and_precision_score_opposite_mistakes() {
        let required = tags(&[("a", &["预算", "排期"]), ("b", &["会议"])]);
        let acceptable = tags(&[("a", &["预算", "排期", "里程碑"]), ("b", &["会议", "决议"])]);

        let perfect = tags(&[("a", &["预算", "排期"]), ("b", &["会议"])]);
        assert_eq!(tag_required_recall("r", &required, &perfect).ratio(), 1.0);
        assert_eq!(tag_precision("p", &acceptable, &perfect).ratio(), 1.0);

        let partial = tags(&[("a", &["预算", "无关"]), ("b", &["决议"])]);
        assert_eq!(tag_required_recall("r", &required, &partial).numerator, 1);
        let precision = tag_precision("p", &acceptable, &partial);
        assert_eq!((precision.numerator, precision.denominator), (2, 3));

        let silent = tags(&[("a", &[]), ("b", &[])]);
        assert_eq!(tag_required_recall("r", &required, &silent).numerator, 0);
        assert_eq!(tag_precision("p", &acceptable, &silent).denominator, 0);
        assert!(!tag_precision("p", &acceptable, &silent).is_evaluated());
    }

    #[test]
    fn relation_metrics_are_set_based_and_never_reward_an_empty_side() {
        let expected = pairs(&[("a", "b"), ("a", "c"), ("b", "c")]);
        let actual = pairs(&[("a", "b"), ("a", "c"), ("b", "d")]);
        let (precision, recall) = super::relation_precision_recall(&expected, &actual);
        assert_eq!((precision.numerator, precision.denominator), (2, 3));
        assert_eq!((recall.numerator, recall.denominator), (2, 3));

        let (precision, recall) = super::relation_precision_recall(&expected, &BTreeSet::new());
        assert_eq!(precision.denominator, 0);
        assert!(!precision.is_evaluated());
        assert_eq!(recall.numerator, 0);
    }

    #[test]
    fn narrative_matching_is_one_to_one_and_ignores_unmatched_narratives() {
        let expected = vec![
            vec!["a".to_owned(), "b".to_owned()],
            vec!["c".to_owned(), "d".to_owned()],
        ];
        let actual = vec![
            vec!["a".to_owned(), "b".to_owned()],
            vec!["c".to_owned(), "d".to_owned(), "x".to_owned()],
            vec!["y".to_owned()],
        ];
        let (precision, recall) = narrative_member_precision_recall(&expected, &actual);
        assert_eq!((precision.numerator, precision.denominator), (4, 5));
        assert_eq!((recall.numerator, recall.denominator), (4, 4));

        let (precision, recall) = narrative_member_precision_recall(&expected, &[]);
        assert_eq!(precision.denominator, 0);
        assert_eq!(recall.numerator, 0);
    }

    #[test]
    fn hallucinated_ids_and_purpose_coverage_are_counted() {
        let known: BTreeSet<String> = ["a", "b", "c"].iter().map(|id| (*id).to_owned()).collect();
        let narratives = vec![
            vec!["a".to_owned(), "b".to_owned()],
            vec!["ghost".to_owned()],
        ];
        let metric = narrative_hallucinated_ids(&narratives, &known);
        assert_eq!((metric.numerator, metric.denominator), (1, 3));

        let clusters = vec![vec!["a".to_owned(), "b".to_owned()], vec!["c".to_owned()]];
        // Only the first cluster is covered: no narrative references "c".
        let coverage = narrative_purpose_coverage("coverage", &clusters, &narratives);
        assert_eq!((coverage.numerator, coverage.denominator), (1, 2));
        let covered = vec![
            vec!["a".to_owned(), "b".to_owned()],
            vec!["c".to_owned(), "ghost".to_owned()],
        ];
        let coverage = narrative_purpose_coverage("coverage", &clusters, &covered);
        assert_eq!((coverage.numerator, coverage.denominator), (2, 2));
        let none = narrative_purpose_coverage("coverage", &clusters, &[vec!["zzz".to_owned()]]);
        assert_eq!(none.numerator, 0);
    }

    #[test]
    fn stability_metrics_need_at_least_two_runs() {
        let first = tags(&[("a", &["x", "y"]), ("b", &["z"])]);
        let identical = tags(&[("a", &["y", "x"]), ("b", &["z"])]);
        let changed = tags(&[("a", &["x"]), ("b", &["w"])]);
        assert_eq!(
            tag_jaccard_stability("s", std::slice::from_ref(&first)).denominator,
            0
        );
        let same = tag_jaccard_stability("s", &[first.clone(), identical]);
        assert_eq!(same.ratio(), 1.0);
        let mixed = tag_jaccard_stability("s", &[first.clone(), changed]);
        assert!(
            mixed.ratio() > 0.0 && mixed.ratio() < 1.0,
            "{}",
            mixed.ratio()
        );

        let categories_a = categories(&[("a", Some("x")), ("b", Some("y"))]);
        let categories_b = categories(&[("a", Some("x")), ("b", Some("z"))]);
        let consistency = category_consistency("c", &[categories_a.clone(), categories_b]);
        assert_eq!((consistency.numerator, consistency.denominator), (1, 2));
        assert_eq!(
            category_consistency("c", &[categories_a]).denominator,
            2,
            "a single run is consistent with itself"
        );
    }

    #[test]
    fn retrieval_metrics_sum_recall_and_count_regressions() {
        let rows = [
            RetrievalRow {
                expected: 1,
                baseline_matched: 0,
                expanded_matched: 1,
                entity_hit: true,
            },
            RetrievalRow {
                expected: 1,
                baseline_matched: 1,
                expanded_matched: 1,
                entity_hit: false,
            },
            RetrievalRow {
                expected: 2,
                baseline_matched: 1,
                expanded_matched: 1,
                entity_hit: false,
            },
        ];
        let [recall, expanded, no_regression, entities] = retrieval_metrics(&rows);
        assert_eq!((recall.numerator, recall.denominator), (2, 4));
        assert_eq!((expanded.numerator, expanded.denominator), (3, 4));
        assert_eq!((no_regression.numerator, no_regression.denominator), (3, 3));
        assert_eq!((entities.numerator, entities.denominator), (1, 3));

        // A regression is a question whose expanded recall dropped, and an empty
        // run leaves every denominator at zero so the gate skips it.
        let regressed = [RetrievalRow {
            expected: 2,
            baseline_matched: 2,
            expanded_matched: 1,
            entity_hit: false,
        }];
        let [_, _, no_regression, _] = retrieval_metrics(&regressed);
        assert_eq!(no_regression.numerator, 0);

        let empty = retrieval_metrics(&[]);
        assert!(empty.iter().all(|metric| !metric.is_evaluated()));
    }

    #[test]
    fn agent_metrics_separate_answerable_and_unanswerable_questions() {
        let rows = [
            AgentRow {
                answerable: true,
                facts_hit: 2,
                facts_total: 2,
                citation_hit: true,
                refused: false,
                steps: 4,
            },
            AgentRow {
                answerable: true,
                facts_hit: 0,
                facts_total: 2,
                citation_hit: false,
                refused: false,
                steps: 2,
            },
            AgentRow {
                answerable: false,
                facts_hit: 0,
                facts_total: 0,
                citation_hit: false,
                refused: true,
                steps: 3,
            },
        ];
        let [facts, citations, refusals, steps] = agent_metrics(&rows);
        assert_eq!((facts.numerator, facts.denominator), (2, 4));
        assert_eq!((citations.numerator, citations.denominator), (1, 2));
        assert_eq!((refusals.numerator, refusals.denominator), (1, 1));
        assert_eq!((steps.numerator, steps.denominator), (9, 3));
        assert!((steps.ratio() - 3.0).abs() < f64::EPSILON);

        // Scripted mode runs no agent at all: everything is skipped, not failed.
        let skipped = agent_metrics(&[]);
        assert!(skipped.iter().all(|metric| !metric.is_evaluated()));
    }

    #[test]
    fn memory_metrics_score_reuse_leaks_and_misremembering() {
        let observation = MemoryObservation {
            sessions: 2,
            generated: 3,
            rejected: 1,
            rounds: vec![
                MemoryRound {
                    after_confirm: false,
                    reused: false,
                    leaked: 0,
                },
                MemoryRound {
                    after_confirm: false,
                    reused: false,
                    leaked: 0,
                },
                MemoryRound {
                    after_confirm: true,
                    reused: true,
                    leaked: 0,
                },
                MemoryRound {
                    after_confirm: true,
                    reused: true,
                    leaked: 0,
                },
            ],
        };
        let [reuse, leak, rejection, per_session] = memory_metrics(&observation);
        assert_eq!((reuse.numerator, reuse.denominator), (2, 2));
        assert_eq!(reuse.ratio(), 1.0);
        assert_eq!((leak.numerator, leak.denominator), (0, 2));
        assert_eq!((rejection.numerator, rejection.denominator), (1, 3));
        assert_eq!((per_session.numerator, per_session.denominator), (3, 2));
        assert!(per_session.numerator > per_session.denominator);

        // One missed round lowers the reuse rate, and a leak is counted on the
        // pre-confirmation side only.
        let degraded = MemoryObservation {
            rounds: vec![
                MemoryRound {
                    after_confirm: false,
                    reused: false,
                    leaked: 2,
                },
                MemoryRound {
                    after_confirm: true,
                    reused: false,
                    leaked: 0,
                },
                MemoryRound {
                    after_confirm: true,
                    reused: true,
                    leaked: 0,
                },
            ],
            ..observation
        };
        let [reuse, leak, _, _] = memory_metrics(&degraded);
        assert_eq!((reuse.numerator, reuse.denominator), (1, 2));
        assert_eq!((leak.numerator, leak.denominator), (2, 1));

        // A run without memory data must skip every metric, not fail it.
        let empty = memory_metrics(&MemoryObservation::default());
        assert!(empty.iter().all(|metric| !metric.is_evaluated()));
    }

    #[test]
    fn the_gate_caps_ratios_and_counts_separately() {
        // A per-session rate may exceed one, so the ceiling is on the ratio.
        let mut thresholds = BTreeMap::new();
        thresholds.insert(
            "candidates_per_session".to_owned(),
            Threshold::at_most_ratio(3.0),
        );
        thresholds.insert(
            "candidate_rejection_rate".to_owned(),
            Threshold::at_most_ratio(0.5),
        );
        let report = evaluate_gate(
            &[
                Metric::new("candidates_per_session", 4, 2),
                Metric::new("candidate_rejection_rate", 1, 3),
            ],
            &thresholds,
        );
        assert!(report.passed, "{report:?}");

        let report = evaluate_gate(
            &[
                Metric::new("candidates_per_session", 8, 2),
                Metric::new("candidate_rejection_rate", 2, 3),
            ],
            &thresholds,
        );
        assert!(!report.passed);
        assert_eq!(report.failures.len(), 2);
        assert!(
            report
                .failures
                .iter()
                .any(|failure| failure.contains("max ratio 3")),
            "{:?}",
            report.failures
        );
        assert!(
            report
                .failures
                .iter()
                .any(|failure| failure.contains("max ratio 0.5")),
            "{:?}",
            report.failures
        );

        // An unmeasured rate is skipped by the gate, never reported as failed.
        let mut rate_only = BTreeMap::new();
        rate_only.insert(
            "candidates_per_session".to_owned(),
            Threshold::at_most_ratio(3.0),
        );
        let report = evaluate_gate(&[Metric::new("candidates_per_session", 0, 0)], &rate_only);
        assert!(report.passed);
        assert!(report.failures.is_empty());
        assert_eq!(report.skipped, vec!["candidates_per_session".to_owned()]);
    }

    #[test]
    fn the_gate_reports_missing_skipped_and_failed_metrics() {
        let metrics = vec![
            Metric::new("good", 9, 10),
            Metric::new("bad", 1, 2),
            Metric::new("skipped", 5, 0),
            Metric::new("leaks", 0, 7),
        ];
        let mut thresholds = BTreeMap::new();
        thresholds.insert("good".to_owned(), Threshold::at_least(0.85));
        thresholds.insert("bad".to_owned(), Threshold::at_least(0.60));
        thresholds.insert("skipped".to_owned(), Threshold::at_least(0.80));
        thresholds.insert("leaks".to_owned(), Threshold::at_most(0));

        let report = evaluate_gate(&metrics, &thresholds);
        assert!(!report.passed);
        assert_eq!(report.checked, vec!["good".to_owned(), "leaks".to_owned()]);
        assert_eq!(report.skipped, vec!["skipped".to_owned()]);
        assert_eq!(report.failures.len(), 1);
        assert!(report.failures[0].starts_with("bad: 1/2"));

        let mut missing = BTreeMap::new();
        missing.insert("absent".to_owned(), Threshold::at_least(0.5));
        let report = evaluate_gate(&metrics, &missing);
        assert!(!report.passed);
        assert!(report.failures[0].contains("missing metric"));

        let mut leaky = BTreeMap::new();
        leaky.insert("leaks".to_owned(), Threshold::at_most(0));
        assert!(!evaluate_gate(&[Metric::new("leaks", 1, 7)], &leaky).passed);
    }
}
