//! The handwritten query set and its ground truth.
//!
//! Twelve queries cover the shapes a Chinese user actually types: two-, three-
//! and four-character terms, a sentence fragment, mixed Chinese/ASCII, an FTS5
//! prefix query, a spaced multi-term query and one clearly absent negative
//! sample.
//!
//! Ground truth is *not* taken from any of the benchmarked indexes: for each
//! query it is the set of paragraphs whose lowercased body contains every
//! lowercased term as a substring (`LIKE '%term%'` semantics, AND-joined, which
//! is what `src/infoworld/storage/search.py` treats as a match). That keeps the
//! reference independent from `MATCH`, so a tokenizer cannot score itself.
//!
//! The `fts_expr` field is what the current Python code would send to FTS5
//! (quoted tokens AND-joined by `build_fts_match`), plus the one explicit `*`
//! prefix query that the Python helper never emits but Chinese users do type.

use crate::corpus::Corpus;

/// Coarse shape label, used for grouping in the report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueryKind {
    TwoCjk,
    ThreeCjk,
    FourCjk,
    Sentence,
    Mixed,
    Prefix,
    MultiWord,
    Negative,
}

impl QueryKind {
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::TwoCjk => "2 字",
            Self::ThreeCjk => "3 字",
            Self::FourCjk => "4 字",
            Self::Sentence => "整句片段",
            Self::Mixed => "中英混排",
            Self::Prefix => "前缀 *",
            Self::MultiWord => "含空格多词",
            Self::Negative => "负样本",
        }
    }
}

/// One benchmark query.
#[derive(Debug, Clone, Copy)]
pub struct Query {
    /// Stable id (`Q01`…`Q12`) used by the tables.
    pub id: &'static str,
    /// The query exactly as a user would type it.
    pub text: &'static str,
    pub kind: QueryKind,
    /// Literal terms the ground truth requires (all of them, case-insensitive).
    pub terms: &'static [&'static str],
    /// FTS5 `MATCH` expression the current query builder would emit.
    pub fts_expr: &'static str,
}

impl Query {
    /// Shortest term in the query; a trigram index cannot answer below three.
    #[must_use]
    pub fn min_term_chars(&self) -> usize {
        self.terms
            .iter()
            .map(|term| term.chars().count())
            .min()
            .unwrap_or(0)
    }

    /// Whether every term is long enough for the trigram tokenizer to index it.
    #[must_use]
    pub fn trigram_feasible(&self) -> bool {
        self.min_term_chars() >= 3
    }

    /// Paragraph ids that literally contain every term.
    #[must_use]
    pub fn ground_truth(&self, corpus: &Corpus) -> Vec<i64> {
        let needles: Vec<String> = self.terms.iter().map(|term| term.to_lowercase()).collect();
        corpus
            .paragraphs
            .iter()
            .filter(|paragraph| {
                let body = paragraph.body.to_lowercase();
                needles.iter().all(|needle| body.contains(needle))
            })
            .map(|paragraph| paragraph.id)
            .collect()
    }
}

/// The twelve queries, in report order.
pub static QUERIES: &[Query] = &[
    Query {
        id: "Q01",
        text: "记忆",
        kind: QueryKind::TwoCjk,
        terms: &["记忆"],
        fts_expr: "\"记忆\"",
    },
    Query {
        id: "Q02",
        text: "索引",
        kind: QueryKind::TwoCjk,
        terms: &["索引"],
        fts_expr: "\"索引\"",
    },
    Query {
        id: "Q03",
        text: "向量",
        kind: QueryKind::TwoCjk,
        terms: &["向量"],
        fts_expr: "\"向量\"",
    },
    Query {
        id: "Q04",
        text: "数据库",
        kind: QueryKind::ThreeCjk,
        terms: &["数据库"],
        fts_expr: "\"数据库\"",
    },
    Query {
        id: "Q05",
        text: "对象库",
        kind: QueryKind::ThreeCjk,
        terms: &["对象库"],
        fts_expr: "\"对象库\"",
    },
    Query {
        id: "Q06",
        text: "全文检索",
        kind: QueryKind::FourCjk,
        terms: &["全文检索"],
        fts_expr: "\"全文检索\"",
    },
    Query {
        id: "Q07",
        text: "索引代际",
        kind: QueryKind::FourCjk,
        terms: &["索引代际"],
        fts_expr: "\"索引代际\"",
    },
    Query {
        id: "Q08",
        text: "向量检索为暴力余弦扫描",
        kind: QueryKind::Sentence,
        terms: &["向量检索为暴力余弦扫描"],
        fts_expr: "\"向量检索为暴力余弦扫描\"",
    },
    Query {
        id: "Q09",
        text: "SQLite 数据库",
        kind: QueryKind::Mixed,
        terms: &["SQLite", "数据库"],
        fts_expr: "\"SQLite\" AND \"数据库\"",
    },
    Query {
        id: "Q10",
        text: "数据库*",
        kind: QueryKind::Prefix,
        terms: &["数据库"],
        fts_expr: "\"数据库\"*",
    },
    Query {
        id: "Q11",
        text: "索引 代际",
        kind: QueryKind::MultiWord,
        terms: &["索引", "代际"],
        fts_expr: "\"索引\" AND \"代际\"",
    },
    Query {
        id: "Q12",
        text: "量子纠缠",
        kind: QueryKind::Negative,
        terms: &["量子纠缠"],
        fts_expr: "\"量子纠缠\"",
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_unique_and_ordered() {
        assert_eq!(QUERIES.len(), 12);
        let ids: Vec<&str> = QUERIES.iter().map(|query| query.id).collect();
        let mut sorted = ids.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), ids.len());
    }

    #[test]
    fn all_shapes_are_covered() {
        for kind in [
            QueryKind::TwoCjk,
            QueryKind::ThreeCjk,
            QueryKind::FourCjk,
            QueryKind::Sentence,
            QueryKind::Mixed,
            QueryKind::Prefix,
            QueryKind::MultiWord,
            QueryKind::Negative,
        ] {
            assert!(
                QUERIES.iter().any(|query| query.kind == kind),
                "missing shape {kind:?}"
            );
        }
        let sentence = QUERIES
            .iter()
            .find(|q| q.kind == QueryKind::Sentence)
            .unwrap();
        let chars = sentence.text.chars().count();
        assert!(
            (10..=20).contains(&chars),
            "sentence fragment must be 10-20 chars"
        );
    }

    #[test]
    fn trigram_feasibility_tracks_term_length() {
        for query in QUERIES {
            assert_eq!(
                query.trigram_feasible(),
                query.min_term_chars() >= 3,
                "{query:?}"
            );
        }
    }
}
