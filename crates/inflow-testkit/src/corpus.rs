//! Deterministic synthetic corpus generator for the scale benchmark (T0.2).
//!
//! This module must stay dependency-free (std only): `inflow-testkit` is a
//! dev-dependency of every `inflow-*` crate, so it cannot depend on any of them.
//! It produces plain data; the benchmark inserts it through the public
//! `inflow-storage` / `inflow-pipeline` APIs.
//!
//! ## Determinism
//!
//! [`generate`] is a pure function of [`CorpusSpec`]: the same spec always
//! yields the same sequence of [`CorpusItem`]s on every machine and every run.
//! Randomness comes from an inline SplitMix64 generator seeded with
//! [`CorpusSpec::seed`] and every draw is integer arithmetic, so no floating
//! point or `HashMap` iteration order can leak into the result. A benchmark run
//! is therefore reproducible and two runs are directly comparable.
//!
//! ## Shape of the data
//!
//! * **Titles and bodies** are assembled from a small bilingual (Chinese /
//!   English) word list, so the corpus exercises the trigram full-text tokenizer
//!   and the hashing embedder with realistic mixed-script text.
//! * **Categories and tags** follow a heavy-tailed (Zipf-like) distribution:
//!   label `i` is picked with weight `1 / (i + 1)`, which mirrors a real library
//!   where a handful of labels dominate. `categories == 0` falls back to one
//!   `未分类` label; `tags == 0` produces no tags.
//! * **Timestamps** are spread uniformly over a fixed two-year window starting
//!   at 2024-01-01 UTC, so a run does not depend on the current clock.
//! * **Ids** are 36-character UUID-shaped strings (version 4 / RFC 4122
//!   variant) derived from the same generator.
//!
//! ## Boundary behaviour
//!
//! `items == 0` yields an empty vector. An inverted body range
//! (`min_body_chars > max_body_chars`) is normalised by swapping the two bounds
//! instead of panicking, so a mistyped env var still produces a usable run.

/// One generated item, ready to be inserted by a benchmark.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CorpusItem {
    /// UUID-shaped identifier (36 characters).
    pub id: String,
    /// Item title.
    pub title: String,
    /// Canonical text body.
    pub body: String,
    /// Category label.
    pub category: String,
    /// Tag labels.
    pub tags: Vec<String>,
    /// Creation timestamp in UTC microseconds.
    pub created_at_micros: i64,
}

/// Knobs for [`generate`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CorpusSpec {
    /// Number of items to generate.
    pub items: usize,
    /// Seed of the deterministic generator.
    pub seed: u64,
    /// Number of distinct category labels.
    pub categories: usize,
    /// Number of distinct tag labels.
    pub tags: usize,
    /// Minimum body length in characters.
    pub min_body_chars: usize,
    /// Maximum body length in characters.
    pub max_body_chars: usize,
}

impl Default for CorpusSpec {
    fn default() -> Self {
        Self {
            items: 1_000,
            seed: 0x5EED,
            categories: 50,
            tags: 500,
            min_body_chars: 200,
            max_body_chars: 4_000,
        }
    }
}

impl CorpusSpec {
    /// The 1 000-item smoke scale (the default shape).
    #[must_use]
    pub fn preset_1k() -> Self {
        Self::default()
    }

    /// The 10 000-item scale used for the first real budget comparison.
    #[must_use]
    pub fn preset_10k() -> Self {
        Self {
            items: 10_000,
            ..Self::default()
        }
    }

    /// The 100 000-item scale used for the upper-bound budget comparison.
    #[must_use]
    pub fn preset_100k() -> Self {
        Self {
            items: 100_000,
            ..Self::default()
        }
    }
}

/// UTC microseconds of 2024-01-01T00:00:00Z; the start of the corpus window.
const EPOCH_MICROS: i64 = 1_704_067_200_000_000;

/// Length of the corpus window: two years (730 days) in microseconds.
const SPAN_MICROS: i64 = 730 * 24 * 60 * 60 * 1_000_000;

/// Upper bound of the sampled tags per item (the domain allows up to 12).
const MAX_TAGS_PER_ITEM: usize = 4;

/// Weight multiplier of the Zipf-like label distribution.
const ZIPF_SCALE: u64 = 1_000_000;

/// Chinese noun phrases; every entry is at least three characters long so a
/// query built from one of them takes the trigram full-text path.
const CN_NOUNS: [&str; 24] = [
    "项目预算",
    "产品设计",
    "学习计划",
    "会议纪要",
    "技术方案",
    "市场调研",
    "数据分析",
    "客户反馈",
    "招聘流程",
    "旅行攻略",
    "家庭支出",
    "阅读笔记",
    "健康管理",
    "时间安排",
    "季度目标",
    "团队协作",
    "接口文档",
    "性能优化",
    "代码评审",
    "风险清单",
    "供应商评估",
    "培训材料",
    "运营指标",
    "用户访谈",
];

/// Chinese verbs used inside sentences.
const CN_VERBS: [&str; 12] = [
    "复盘", "整理", "规划", "记录", "对齐", "评估", "拆解", "跟进", "验证", "归档", "推进", "总结",
];

/// English nouns.
const EN_NOUNS: [&str; 24] = [
    "roadmap",
    "budget",
    "design",
    "meeting",
    "analysis",
    "research",
    "planning",
    "review",
    "release",
    "customer",
    "feedback",
    "hiring",
    "travel",
    "reading",
    "health",
    "schedule",
    "quarterly",
    "collaboration",
    "interface",
    "performance",
    "refactor",
    "risk",
    "vendor",
    "training",
];

/// English verbs.
const EN_VERBS: [&str; 12] = [
    "review",
    "update",
    "draft",
    "align",
    "assess",
    "split",
    "follow",
    "verify",
    "archive",
    "advance",
    "summarise",
    "record",
];

/// Category label used when [`CorpusSpec::categories`] is zero.
const FALLBACK_CATEGORY: &str = "未分类";

/// Lower-case hexadecimal digits used to render ids.
const HEX: [u8; 16] = *b"0123456789abcdef";

/// Generate `spec.items` deterministic items.
///
/// The same spec always yields the same sequence, so a benchmark run can be
/// reproduced and two runs can be compared.
#[must_use]
pub fn generate(spec: &CorpusSpec) -> Vec<CorpusItem> {
    if spec.items == 0 {
        return Vec::new();
    }
    let categories = category_labels(spec.categories);
    let tags = tag_labels(spec.tags);
    let category_weights = zipf_weights(categories.len());
    let tag_weights = zipf_weights(tags.len());
    let (min_body, max_body) = body_bounds(spec);
    let body_span = max_body.saturating_sub(min_body);

    let span = u64::try_from(SPAN_MICROS).unwrap_or(1);
    let mut rng = Rng::new(spec.seed);
    let mut items = Vec::with_capacity(spec.items);
    for _ in 0..spec.items {
        let category = categories[weighted_index(&mut rng, &category_weights)].clone();
        let item_tags = sample_tags(&mut rng, &tags, &tag_weights);
        let target = min_body + rng.below(body_span.saturating_add(1));
        items.push(CorpusItem {
            id: uuid_like(&mut rng),
            title: build_title(&mut rng),
            body: build_body(&mut rng, target),
            category,
            tags: item_tags,
            created_at_micros: EPOCH_MICROS
                + i64::try_from(rng.below_u64(span)).unwrap_or_default(),
        });
    }
    items
}

// ---------------------------------------------------------------------------
// labels
// ---------------------------------------------------------------------------

/// The category labels a spec produces, in weight order.
fn category_labels(count: usize) -> Vec<String> {
    if count == 0 {
        return vec![FALLBACK_CATEGORY.to_owned()];
    }
    (0..count).map(|index| format!("主题-{index:02}")).collect()
}

/// The tag labels a spec produces, in weight order.
fn tag_labels(count: usize) -> Vec<String> {
    (0..count).map(|index| format!("标签-{index:03}")).collect()
}

/// Zipf-like weights: label `i` receives `1 / (i + 1)` of the probability mass.
fn zipf_weights(count: usize) -> Vec<u64> {
    (0..count)
        .map(|index| {
            let divisor = u64::try_from(index).unwrap_or(u64::MAX).saturating_add(1);
            (ZIPF_SCALE / divisor).max(1)
        })
        .collect()
}

/// Pick one weighted index.
fn weighted_index(rng: &mut Rng, weights: &[u64]) -> usize {
    let total: u64 = weights.iter().copied().sum();
    let mut pick = rng.below_u64(total);
    for (index, weight) in weights.iter().enumerate() {
        if pick < *weight {
            return index;
        }
        pick -= *weight;
    }
    weights.len().saturating_sub(1)
}

/// Sample between one and [`MAX_TAGS_PER_ITEM`] distinct tag labels.
fn sample_tags(rng: &mut Rng, tags: &[String], weights: &[u64]) -> Vec<String> {
    if tags.is_empty() {
        return Vec::new();
    }
    let wanted = rng.below(MAX_TAGS_PER_ITEM.min(tags.len())) + 1;
    let mut chosen: Vec<usize> = Vec::with_capacity(wanted);
    // Bounded sampling: a heavy-tailed distribution can keep returning an
    // already chosen label, so give up after a fixed number of tries and fill
    // the remainder from the front of the label list.
    let mut attempts = 0;
    while chosen.len() < wanted && attempts < wanted * 16 {
        attempts += 1;
        let index = weighted_index(rng, weights);
        if !chosen.contains(&index) {
            chosen.push(index);
        }
    }
    for index in 0..tags.len() {
        if chosen.len() >= wanted {
            break;
        }
        if !chosen.contains(&index) {
            chosen.push(index);
        }
    }
    chosen.sort_unstable();
    chosen
        .into_iter()
        .map(|index| tags[index].clone())
        .collect()
}

// ---------------------------------------------------------------------------
// text
// ---------------------------------------------------------------------------

/// Normalised body bounds: an inverted range is swapped instead of panicking.
fn body_bounds(spec: &CorpusSpec) -> (usize, usize) {
    if spec.min_body_chars <= spec.max_body_chars {
        (spec.min_body_chars, spec.max_body_chars)
    } else {
        (spec.max_body_chars, spec.min_body_chars)
    }
}

/// Three words from the bilingual list, always including English.
fn build_title(rng: &mut Rng) -> String {
    let first = pick(rng, &CN_NOUNS);
    let middle = pick(rng, &EN_NOUNS);
    let last = pick(rng, &CN_NOUNS);
    format!("{first} {middle} {last}")
}

/// One sentence from a small set of bilingual templates.
fn sentence(rng: &mut Rng) -> String {
    match rng.below(4) {
        0 => format!(
            "{}的{}需要先{}，{}已经{}。",
            pick(rng, &CN_NOUNS),
            pick(rng, &CN_NOUNS),
            pick(rng, &CN_VERBS),
            pick(rng, &CN_NOUNS),
            pick(rng, &CN_VERBS),
        ),
        1 => format!(
            "The {} of the {} needs a {} before the {} review.",
            pick(rng, &EN_NOUNS),
            pick(rng, &EN_NOUNS),
            pick(rng, &EN_VERBS),
            pick(rng, &EN_NOUNS),
        ),
        2 => format!(
            "我们{}了{}，并记录了{}与{}的差异。",
            pick(rng, &CN_VERBS),
            pick(rng, &CN_NOUNS),
            pick(rng, &CN_NOUNS),
            pick(rng, &CN_NOUNS),
        ),
        _ => format!(
            "{}: {} the {} and {} the {}.",
            pick(rng, &EN_NOUNS),
            pick(rng, &EN_VERBS),
            pick(rng, &EN_NOUNS),
            pick(rng, &EN_VERBS),
            pick(rng, &EN_NOUNS),
        ),
    }
}

/// Join sentences until `target` characters are reached, then truncate exactly.
///
/// The running length is tracked arithmetically instead of rescanning the
/// buffer, so generating a 100 000-item corpus stays linear.
fn build_body(rng: &mut Rng, target: usize) -> String {
    if target == 0 {
        return String::new();
    }
    let mut body = String::with_capacity(target * 2);
    let mut length = 0_usize;
    while length < target {
        if length > 0 {
            body.push(' ');
            length += 1;
        }
        let next = sentence(rng);
        length += next.chars().count();
        body.push_str(&next);
    }
    if length > target {
        body = body.chars().take(target).collect();
    }
    body
}

/// Pick one element from a word list.
fn pick<'a>(rng: &mut Rng, words: &[&'a str]) -> &'a str {
    words[rng.below(words.len())]
}

// ---------------------------------------------------------------------------
// ids and timestamps
// ---------------------------------------------------------------------------

/// A 36-character UUID-shaped id (version 4, RFC 4122 variant).
fn uuid_like(rng: &mut Rng) -> String {
    let mut bytes = [0_u8; 16];
    bytes[..8].copy_from_slice(&rng.next_u64().to_be_bytes());
    bytes[8..].copy_from_slice(&rng.next_u64().to_be_bytes());
    bytes[6] = (bytes[6] & 0x0F) | 0x40;
    bytes[8] = (bytes[8] & 0x3F) | 0x80;
    let mut text = String::with_capacity(36);
    for (index, byte) in bytes.iter().enumerate() {
        if matches!(index, 4 | 6 | 8 | 10) {
            text.push('-');
        }
        text.push(char::from(HEX[usize::from(byte >> 4)]));
        text.push(char::from(HEX[usize::from(byte & 0x0F)]));
    }
    text
}

// ---------------------------------------------------------------------------
// deterministic RNG (SplitMix64)
// ---------------------------------------------------------------------------

/// SplitMix64: tiny, fast and identical on every platform.
struct Rng {
    state: u64,
}

impl Rng {
    fn new(seed: u64) -> Self {
        Self {
            state: seed.wrapping_add(0x9E37_79B9_7F4A_7C15),
        }
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut value = self.state;
        value = (value ^ (value >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        value ^ (value >> 31)
    }

    /// A uniform value in `0..bound`; `0` when `bound` is zero.
    fn below(&mut self, bound: usize) -> usize {
        let bound = u64::try_from(bound).unwrap_or(u64::MAX);
        usize::try_from(self.below_u64(bound)).unwrap_or(0)
    }

    /// A uniform value in `0..bound`; `0` when `bound` is zero.
    fn below_u64(&mut self, bound: u64) -> u64 {
        if bound == 0 {
            0
        } else {
            self.next_u64() % bound
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::collections::BTreeSet;

    fn spec(items: usize) -> CorpusSpec {
        CorpusSpec {
            items,
            seed: 0x00C0_FFEE,
            ..CorpusSpec::default()
        }
    }

    #[test]
    fn the_same_spec_generates_the_same_corpus() {
        let first = generate(&spec(64));
        let second = generate(&spec(64));
        assert_eq!(
            first, second,
            "generation must be a pure function of the spec"
        );
    }

    #[test]
    fn a_different_seed_changes_the_corpus() {
        let first = generate(&spec(16));
        let mut other = spec(16);
        other.seed ^= 0xFFFF;
        let second = generate(&other);
        assert_ne!(first, second);
        assert_ne!(first[0].id, second[0].id);
    }

    #[test]
    fn the_requested_number_of_items_is_generated() {
        assert_eq!(generate(&spec(0)).len(), 0);
        assert_eq!(generate(&spec(1)).len(), 1);
        assert_eq!(generate(&spec(333)).len(), 333);
    }

    #[test]
    fn ids_are_uuid_shaped_and_unique() {
        let items = generate(&spec(200));
        let mut seen = BTreeSet::new();
        for item in &items {
            assert_eq!(item.id.len(), 36, "id is a 36-character uuid: {}", item.id);
            assert!(
                item.id
                    .chars()
                    .all(|character| character == '-' || character.is_ascii_hexdigit()),
                "id must be hexadecimal with dashes: {}",
                item.id
            );
            let dashes: Vec<usize> = item
                .id
                .char_indices()
                .filter(|(_, character)| *character == '-')
                .map(|(index, _)| index)
                .collect();
            assert_eq!(dashes, vec![8, 13, 18, 23], "uuid dash positions");
            assert_eq!(item.id.as_bytes()[14], b'4', "uuid version nibble");
            assert!(
                matches!(item.id.as_bytes()[19], b'8' | b'9' | b'a' | b'b'),
                "uuid variant nibble: {}",
                item.id
            );
            assert!(seen.insert(item.id.clone()), "ids must be unique");
        }
    }

    #[test]
    fn categories_follow_a_skewed_distribution() {
        let spec = CorpusSpec {
            items: 2_000,
            categories: 50,
            ..CorpusSpec::default()
        };
        let items = generate(&spec);
        let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
        for item in &items {
            *counts.entry(item.category.as_str()).or_default() += 1;
            let index: usize = item
                .category
                .strip_prefix("主题-")
                .expect("category label shape")
                .parse()
                .expect("category index");
            assert!(index < spec.categories, "category label within the spec");
        }
        assert_eq!(
            counts.len(),
            spec.categories,
            "every category label must appear at least once"
        );
        let mean = items.len() as f64 / spec.categories as f64;
        let top = *counts.values().max().expect("a largest category");
        assert!(
            top as f64 > 3.0 * mean,
            "top category {top} must clearly exceed the mean {mean}"
        );
    }

    #[test]
    fn tags_follow_the_spec_distribution() {
        let spec = CorpusSpec {
            items: 2_000,
            tags: 500,
            ..CorpusSpec::default()
        };
        let items = generate(&spec);
        let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
        let mut slots = 0_usize;
        for item in &items {
            assert!(
                (1..=MAX_TAGS_PER_ITEM).contains(&item.tags.len()),
                "one to four tags per item: {:?}",
                item.tags
            );
            let unique: BTreeSet<&str> = item.tags.iter().map(String::as_str).collect();
            assert_eq!(unique.len(), item.tags.len(), "tags must be distinct");
            for tag in &item.tags {
                slots += 1;
                *counts.entry(tag.as_str()).or_default() += 1;
                let index: usize = tag
                    .strip_prefix("标签-")
                    .expect("tag label shape")
                    .parse()
                    .expect("tag index");
                assert!(index < spec.tags, "tag label within the spec");
            }
        }
        assert!(
            counts.len() > spec.tags / 2,
            "the skewed tail still uses most labels: {} of {}",
            counts.len(),
            spec.tags
        );
        let mean = slots as f64 / spec.tags as f64;
        let top = *counts.values().max().expect("a largest tag");
        assert!(
            top as f64 > 3.0 * mean,
            "top tag {top} must clearly exceed the mean {mean}"
        );
    }

    #[test]
    fn timestamps_span_the_two_year_window() {
        let items = generate(&spec(500));
        let earliest = items
            .iter()
            .map(|item| item.created_at_micros)
            .min()
            .expect("items");
        let latest = items
            .iter()
            .map(|item| item.created_at_micros)
            .max()
            .expect("items");
        assert!(earliest >= EPOCH_MICROS, "window starts at 2024-01-01");
        assert!(
            latest < EPOCH_MICROS + SPAN_MICROS,
            "window ends two years later"
        );
        assert!(
            latest - earliest > SPAN_MICROS / 2,
            "timestamps must spread across the window: {} us",
            latest - earliest
        );
    }

    #[test]
    fn bodies_and_titles_respect_the_spec() {
        let spec = CorpusSpec {
            items: 120,
            min_body_chars: 200,
            max_body_chars: 900,
            ..CorpusSpec::default()
        };
        for item in generate(&spec) {
            let length = item.body.chars().count();
            assert!(
                (spec.min_body_chars..=spec.max_body_chars).contains(&length),
                "body length {length} outside the requested range"
            );
            assert!(!item.title.trim().is_empty());
            assert!(item.title.chars().count() <= 500);
            assert!(
                item.title
                    .chars()
                    .any(|character| character.is_ascii_alphabetic()),
                "titles mix both scripts: {}",
                item.title
            );
        }
    }

    #[test]
    fn an_inverted_body_range_is_normalised_instead_of_panicking() {
        let spec = CorpusSpec {
            items: 40,
            min_body_chars: 700,
            max_body_chars: 300,
            ..CorpusSpec::default()
        };
        let items = generate(&spec);
        assert_eq!(items.len(), 40);
        for item in &items {
            let length = item.body.chars().count();
            assert!(
                (300..=700).contains(&length),
                "the swapped range is honoured: {length}"
            );
        }
    }

    #[test]
    fn zero_categories_and_tags_are_safe() {
        let spec = CorpusSpec {
            items: 20,
            categories: 0,
            tags: 0,
            ..CorpusSpec::default()
        };
        for item in generate(&spec) {
            assert_eq!(item.category, FALLBACK_CATEGORY);
            assert!(item.tags.is_empty());
        }
    }

    #[test]
    fn presets_have_the_documented_sizes() {
        assert_eq!(CorpusSpec::preset_1k().items, 1_000);
        assert_eq!(CorpusSpec::preset_10k().items, 10_000);
        assert_eq!(CorpusSpec::preset_100k().items, 100_000);
        assert_eq!(CorpusSpec::preset_1k().categories, 50);
        assert_eq!(CorpusSpec::preset_1k().tags, 500);
    }

    #[test]
    fn generated_text_is_never_empty_and_stays_bounded() {
        let items = generate(&spec(30));
        for item in &items {
            assert!(!item.body.is_empty());
            assert!(item.body.chars().count() >= CorpusSpec::default().min_body_chars);
            assert!(item.body.chars().count() <= CorpusSpec::default().max_body_chars);
        }
    }

    #[test]
    fn a_zero_length_body_is_allowed() {
        let spec = CorpusSpec {
            items: 3,
            min_body_chars: 0,
            max_body_chars: 0,
            ..CorpusSpec::default()
        };
        for item in generate(&spec) {
            assert!(item.body.is_empty());
        }
    }
}
