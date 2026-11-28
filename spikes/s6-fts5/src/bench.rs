//! Index building, query execution and scoring.
//!
//! Five retrieval paths are measured over the same corpus and the same twelve
//! queries:
//!
//! | path | SQL shape |
//! | --- | --- |
//! | `unicode61 MATCH` | `fts_uni MATCH ?1 ORDER BY bm25` |
//! | `trigram MATCH` | `fts_tri MATCH ?1 ORDER BY bm25` |
//! | `trigram case_sensitive 0 MATCH` | `fts_tri_ci MATCH ?1 ORDER BY bm25` |
//! | `trigram LIKE` | `fts_tri.body LIKE ?1 [AND ...] ORDER BY rowid` |
//! | plain `LIKE` | `docs.body LIKE ?1 [AND ...] ORDER BY id` (today's fallback) |
//!
//! Metrics are recall@5 / recall@10 / MRR@10 over the paragraphs the ground
//! truth marks relevant, macro-averaged over the eleven positive queries (the
//! negative sample cannot contribute to recall and is checked separately).
//! Latency is the median of `repetitions` runs per query, then averaged.

use std::collections::BTreeSet;
use std::path::Path;
use std::time::{Duration, Instant};

use rusqlite::types::Value;
use rusqlite::{params_from_iter, Connection};
use tempfile::TempDir;

use crate::corpus::{self, Corpus};
use crate::queries::{Query, QUERIES};

/// Result depth used for every metric.
pub const LIMIT: usize = 10;
/// Deepest result set a retriever is asked for, mirroring the production
/// `headroom = min(max(limit * 4, limit), 400)` cap in `repositories.py`.
pub const COVERAGE_LIMIT: usize = 400;
/// Id of the negative query (must return nothing everywhere).
pub const NEGATIVE_ID: &str = "Q12";
/// Rows of the latency-only scaled corpus (real paragraphs replicated).
pub const SCALED_ROWS: usize = 20_000;

/// Convenience alias: the spike has no error type of its own.
pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const DOCS_DDL: &str = "CREATE TABLE docs(
        id INTEGER PRIMARY KEY NOT NULL,
        source TEXT NOT NULL,
        body TEXT NOT NULL
    )";

/// One FTS5 table under comparison.
#[derive(Debug, Clone, Copy)]
pub struct IndexSpec {
    pub table: &'static str,
    pub label: &'static str,
    pub tokenize: &'static str,
}

/// The three tokenizer configurations the plan document has to choose between.
pub const INDEX_SPECS: [IndexSpec; 3] = [
    IndexSpec {
        table: "fts_uni",
        label: "unicode61",
        tokenize: "unicode61",
    },
    IndexSpec {
        table: "fts_tri",
        label: "trigram",
        tokenize: "trigram",
    },
    IndexSpec {
        table: "fts_tri_ci",
        label: "trigram case_sensitive 0",
        tokenize: "trigram case_sensitive 0",
    },
];

/// Tables that exist only to prove option semantics; never queried for recall.
pub const PROBE_TABLES: [&str; 2] = ["fts_tri_cs", "fts_uni_rd2"];

/// A retrieval path (one table + one SQL shape).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Retriever {
    Unicode61Match,
    TrigramMatch,
    TrigramCiMatch,
    TrigramLike,
    PlainLike,
}

impl Retriever {
    pub const ALL: [Self; 5] = [
        Self::Unicode61Match,
        Self::TrigramMatch,
        Self::TrigramCiMatch,
        Self::TrigramLike,
        Self::PlainLike,
    ];

    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Unicode61Match => "unicode61 MATCH",
            Self::TrigramMatch => "trigram MATCH",
            Self::TrigramCiMatch => "trigram(case_sensitive 0) MATCH",
            Self::TrigramLike => "trigram LIKE 兜底",
            Self::PlainLike => "现状：原表 LIKE（无索引）",
        }
    }

    /// Table whose bytes this path pays for.
    #[must_use]
    pub fn scanned_table(self) -> &'static str {
        match self {
            Self::Unicode61Match => "fts_uni",
            Self::TrigramMatch | Self::TrigramLike => "fts_tri",
            Self::TrigramCiMatch => "fts_tri_ci",
            Self::PlainLike => "docs",
        }
    }

    fn is_match(self) -> bool {
        matches!(
            self,
            Self::Unicode61Match | Self::TrigramMatch | Self::TrigramCiMatch
        )
    }

    /// The SQL for `terms` literal terms; the last placeholder is the limit.
    #[must_use]
    pub fn sql(self, terms: usize) -> String {
        if self.is_match() {
            let table = self.scanned_table();
            return format!(
                "SELECT d.id FROM {table} JOIN docs d ON d.id = {table}.rowid \
                 WHERE {table} MATCH ?1 ORDER BY bm25({table}), d.id LIMIT ?2"
            );
        }
        let clauses: Vec<String> = (1..=terms)
            .map(|i| format!("{}.body LIKE ?{i}", self.scanned_table()))
            .collect();
        match self {
            Self::PlainLike => format!(
                "SELECT id FROM docs WHERE {} ORDER BY id LIMIT ?{}",
                clauses.join(" AND "),
                terms + 1
            ),
            _ => format!(
                "SELECT d.id FROM fts_tri JOIN docs d ON d.id = fts_tri.rowid \
                 WHERE {} ORDER BY d.id LIMIT ?{}",
                clauses.join(" AND "),
                terms + 1
            ),
        }
    }

    fn params(self, query: &Query, limit: usize) -> Vec<Value> {
        let mut params = Vec::new();
        if self.is_match() {
            params.push(Value::Text(query.fts_expr.to_string()));
        } else {
            params.extend(
                query
                    .terms
                    .iter()
                    .map(|term| Value::Text(like_pattern(term))),
            );
        }
        params.push(Value::Integer(limit as i64));
        params
    }
}

/// `%term%` for a bare `LIKE ?` **without** an `ESCAPE` clause.
///
/// The term must not contain `%`, `_` or `\`, otherwise the pattern changes
/// meaning; a term that does contain them needs [`like_pattern_escaped`] plus
/// `ESCAPE '\'`. The benchmark asserts its query set is free of them, and the
/// two-function split is deliberate: adding `ESCAPE` to every LIKE silently
/// disables the trigram LIKE optimisation (README §4).
#[must_use]
pub fn like_pattern(term: &str) -> String {
    assert!(
        !term.contains(['%', '_', '\\']),
        "term {term:?} needs like_pattern_escaped() + ESCAPE"
    );
    format!("%{term}%")
}

/// `%term%` with LIKE wildcards escaped, for `LIKE ? ESCAPE '\'`.
#[must_use]
pub fn like_pattern_escaped(term: &str) -> String {
    format!("%{}%", escape_like(term))
}

fn escape_like(term: &str) -> String {
    term.replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

/// Build stats for one FTS5 table.
#[derive(Debug, Clone)]
pub struct BuildStat {
    pub label: &'static str,
    pub table: &'static str,
    pub tokenize: &'static str,
    pub rows: usize,
    pub millis: f64,
    /// `dbstat` page bytes for the table and its shadow tables.
    pub bytes: i64,
}

/// One query under one retrieval path.
#[derive(Debug, Clone)]
pub struct QueryMeasurement {
    pub id: &'static str,
    pub text: &'static str,
    pub kind: &'static str,
    pub ground_truth: usize,
    pub min_term_chars: usize,
    pub hits: usize,
    /// Number of ground-truth paragraphs found in the top [`LIMIT`] results.
    pub found: usize,
    pub recall_at_5: f64,
    pub recall_at_10: f64,
    pub mrr: f64,
    /// Share of the ground truth this path can return at all, with the deep
    /// [`COVERAGE_LIMIT`] result set. Separates "cannot tokenize the query"
    /// from "ranked below the cut".
    pub coverage: f64,
    pub median_us: f64,
}

/// Aggregated metrics for one retrieval path.
#[derive(Debug, Clone)]
pub struct PathReport {
    pub retriever: Retriever,
    pub measurements: Vec<QueryMeasurement>,
    pub macro_recall_at_5: f64,
    pub macro_recall_at_10: f64,
    pub macro_mrr: f64,
    pub micro_recall_at_10: f64,
    /// Macro coverage at [`COVERAGE_LIMIT`] over the positive queries.
    pub macro_coverage: f64,
    /// Macro recall@10 over queries every term of which is >= 3 characters.
    pub feasible_recall_at_10: f64,
    /// Macro recall@10 over queries with at least one shorter term.
    pub infeasible_recall_at_10: f64,
    pub mean_us: f64,
    pub max_us: f64,
    pub empty_positive_queries: Vec<&'static str>,
    pub negative_hits: usize,
}

/// Does `trigram case_sensitive 0|1` behave as documented?
#[derive(Debug, Clone)]
pub struct CaseProbe {
    pub token: &'static str,
    /// Hits for a lowercase ASCII query on the default (case-insensitive) table.
    pub default_hits: usize,
    /// Same query on `trigram case_sensitive 1`.
    pub case_sensitive_hits: usize,
    /// `unicode61` and `unicode61 remove_diacritics 2` return identical hits.
    pub unicode61_remove_diacritics_identical: bool,
}

/// `EXPLAIN QUERY PLAN` strings proving which index each shape uses.
#[derive(Debug, Clone)]
pub struct PlanEvidence {
    pub trigram_match: String,
    pub unicode61_match: String,
    pub trigram_like_optimized: String,
    pub trigram_like_escaped: String,
    pub unicode61_like: String,
    pub plain_like: String,
}

/// One pattern of the latency-only scaled experiment.
#[derive(Debug, Clone)]
pub struct ScaledCase {
    pub pattern: String,
    pub hits: i64,
    pub trigram_us: f64,
    pub trigram_escaped_us: f64,
    pub plain_us: f64,
}

/// Real paragraphs replicated to [`SCALED_ROWS`] rows to expose the LIKE cliff.
/// Latency only: no recall claim is made on the replicated corpus.
#[derive(Debug, Clone)]
pub struct ScaledProbe {
    pub rows: usize,
    pub cases: Vec<ScaledCase>,
}

/// Everything the report and the tests need.
#[derive(Debug, Clone)]
pub struct BenchReport {
    pub sqlite_version: String,
    pub sqlite_source_id: String,
    pub dbstat_available: bool,
    pub corpus: Corpus,
    pub docs_rows: usize,
    pub docs_bytes: i64,
    pub builds: Vec<BuildStat>,
    pub probe_builds: Vec<BuildStat>,
    pub paths: Vec<PathReport>,
    pub case_probe: CaseProbe,
    pub plans: PlanEvidence,
    pub scaled: ScaledProbe,
    pub repetitions: usize,
}

/// Score one ranked id list against a ground-truth set.
#[must_use]
pub fn score(ranked: &[i64], truth: &BTreeSet<i64>) -> (f64, f64, f64) {
    if truth.is_empty() {
        return (0.0, 0.0, 0.0);
    }
    let hit_at = |depth: usize| -> usize {
        ranked
            .iter()
            .take(depth)
            .filter(|id| truth.contains(id))
            .count()
    };
    let recall_at_5 = hit_at(5) as f64 / truth.len() as f64;
    let recall_at_10 = hit_at(10) as f64 / truth.len() as f64;
    let mrr = match ranked.iter().take(10).position(|id| truth.contains(id)) {
        Some(position) => 1.0 / (position as f64 + 1.0),
        None => 0.0,
    };
    (recall_at_5, recall_at_10, mrr)
}

/// Run the whole benchmark. Scratch databases live in `target/scratch`.
pub fn run(repo_root: &Path, repetitions: usize) -> Result<BenchReport> {
    assert!(repetitions >= 1, "repetitions must be positive");
    let corpus = corpus::load(repo_root)?;
    let dir = crate::scratch_dir()?;
    let mut bench = Bench::new(dir, &corpus, repetitions)?;
    bench.measure()
}

/// Owns the scratch database so `run` stays a thin orchestration function.
struct Bench<'a> {
    _dir: TempDir,
    conn: Connection,
    corpus: &'a Corpus,
    repetitions: usize,
}

impl<'a> Bench<'a> {
    fn new(dir: TempDir, corpus: &'a Corpus, repetitions: usize) -> Result<Self> {
        let db_path = dir.path().join("s6-fts5.db");
        let conn = Connection::open(&db_path)?;
        conn.execute_batch(
            "PRAGMA journal_mode = MEMORY;
             PRAGMA synchronous = OFF;
             PRAGMA temp_store = MEMORY;",
        )?;
        conn.execute_batch(DOCS_DDL)?;
        insert_docs(&conn, corpus)?;
        Ok(Self {
            _dir: dir,
            conn,
            corpus,
            repetitions,
        })
    }

    fn measure(&mut self) -> Result<BenchReport> {
        let (sqlite_version, sqlite_source_id, dbstat_available) = self.sqlite_caps()?;
        let docs_bytes = self.isolated_bytes(None)?;
        let mut builds = Vec::new();
        for spec in &INDEX_SPECS {
            builds.push(self.build(spec)?);
        }
        let probe_builds = self.probe_tables()?;
        let case_probe = self.case_probe()?;
        let plans = self.plan_evidence()?;

        let truths: Vec<BTreeSet<i64>> = QUERIES
            .iter()
            .map(|query| query.ground_truth(self.corpus).into_iter().collect())
            .collect();
        let paths = Retriever::ALL
            .iter()
            .map(|retriever| self.measure_path(*retriever, &truths))
            .collect::<Result<Vec<_>>>()?;
        let scaled = scaled_like_probe(self.corpus)?;

        Ok(BenchReport {
            sqlite_version,
            sqlite_source_id,
            dbstat_available,
            corpus: self.corpus.clone(),
            docs_rows: self.corpus.len(),
            docs_bytes,
            builds,
            probe_builds,
            paths,
            case_probe,
            plans,
            scaled,
            repetitions: self.repetitions,
        })
    }

    fn sqlite_caps(&self) -> Result<(String, String, bool)> {
        let (version, source_id) =
            self.conn
                .query_row("SELECT sqlite_version(), sqlite_source_id()", [], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })?;
        let dbstat: i64 = self.conn.query_row(
            "SELECT count(*) FROM pragma_module_list WHERE name = 'dbstat'",
            [],
            |row| row.get(0),
        )?;
        Ok((version, source_id, dbstat > 0))
    }

    fn build(&mut self, spec: &IndexSpec) -> Result<BuildStat> {
        // Median of three builds: a single build is dominated by page-cache
        // noise on a corpus this small.
        let mut samples = Vec::with_capacity(3);
        for _ in 0..3 {
            self.conn
                .execute_batch(&format!("DROP TABLE IF EXISTS {}", spec.table))?;
            let started = Instant::now();
            create_fts(&self.conn, spec.table, spec.tokenize)?;
            let tx = self.conn.transaction()?;
            tx.execute(
                &format!(
                    "INSERT INTO {}(body) SELECT body FROM docs ORDER BY id",
                    spec.table
                ),
                [],
            )?;
            tx.commit()?;
            samples.push(started.elapsed());
        }
        let millis = median_us(&mut samples) / 1000.0;
        let rows: i64 =
            self.conn
                .query_row(&format!("SELECT count(*) FROM {}", spec.table), [], |row| {
                    row.get(0)
                })?;
        Ok(BuildStat {
            label: spec.label,
            table: spec.table,
            tokenize: spec.tokenize,
            rows: rows as usize,
            millis,
            // Sizes are measured in a fresh database that contains nothing but
            // `docs` plus this one FTS5 table: recycled pages in the shared
            // database made the same index come out 8 KiB larger or smaller
            // depending on build order.
            bytes: self.isolated_bytes(Some(spec))?,
        })
    }

    /// Footprint of `docs` (with `None`) or of one FTS5 table (with `Some`) in a
    /// throwaway database, so page layout does not depend on build order.
    fn isolated_bytes(&self, spec: Option<&IndexSpec>) -> Result<i64> {
        let dir = crate::scratch_dir()?;
        let conn = Connection::open(dir.path().join("size.db"))?;
        conn.execute_batch(
            "PRAGMA journal_mode = MEMORY;
             PRAGMA synchronous = OFF;",
        )?;
        conn.execute_batch(DOCS_DDL)?;
        insert_docs(&conn, self.corpus)?;
        let Some(spec) = spec else {
            return table_bytes(&conn, "docs");
        };
        create_fts(&conn, spec.table, spec.tokenize)?;
        conn.execute_batch(&format!(
            "INSERT INTO {}(body) SELECT body FROM docs ORDER BY id",
            spec.table
        ))?;
        table_bytes(&conn, spec.table)
    }

    /// Extra tables that exist only to prove option semantics.
    fn probe_tables(&mut self) -> Result<Vec<BuildStat>> {
        let mut stats = Vec::new();
        for spec in [
            IndexSpec {
                table: "fts_tri_cs",
                label: "trigram case_sensitive 1（仅验证参数，不参与召回）",
                tokenize: "trigram case_sensitive 1",
            },
            IndexSpec {
                table: "fts_uni_rd2",
                label: "unicode61 remove_diacritics 2（现状写法，等价性验证）",
                tokenize: "unicode61 remove_diacritics 2",
            },
        ] {
            stats.push(self.build(&spec)?);
        }
        Ok(stats)
    }

    fn case_probe(&mut self) -> Result<CaseProbe> {
        // `SQLite` appears 25 times in the corpus and `sqlite` only 4 times, so a
        // lowercase ASCII query separates case-folding behaviour cleanly.
        let default_hits = self.count_match("fts_tri", "\"sqlite\"")?;
        let case_sensitive_hits = self.count_match("fts_tri_cs", "\"sqlite\"")?;
        let mut identical = true;
        for query in QUERIES {
            identical &=
                self.match_ids("fts_uni", query)? == self.match_ids("fts_uni_rd2", query)?;
        }
        Ok(CaseProbe {
            token: "sqlite",
            default_hits,
            case_sensitive_hits,
            unicode61_remove_diacritics_identical: identical,
        })
    }

    fn count_match(&self, table: &str, expr: &str) -> Result<usize> {
        let count: i64 = self.conn.query_row(
            &format!("SELECT count(*) FROM {table} WHERE {table} MATCH ?1"),
            [expr],
            |row| row.get(0),
        )?;
        Ok(count as usize)
    }

    fn match_ids(&self, table: &str, query: &Query) -> Result<Vec<i64>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT d.id FROM {table} JOIN docs d ON d.id = {table}.rowid \
             WHERE {table} MATCH ?1 ORDER BY bm25({table}), d.id LIMIT ?2"
        ))?;
        let params = [
            Value::Text(query.fts_expr.to_string()),
            Value::Integer(LIMIT as i64),
        ];
        let ids = stmt
            .query_map(params_from_iter(params), |row| row.get::<_, i64>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(ids)
    }

    fn plan_evidence(&self) -> Result<PlanEvidence> {
        Ok(PlanEvidence {
            trigram_match: explain(
                &self.conn,
                "SELECT rowid FROM fts_tri WHERE fts_tri MATCH ?1",
            )?,
            unicode61_match: explain(
                &self.conn,
                "SELECT rowid FROM fts_uni WHERE fts_uni MATCH ?1",
            )?,
            trigram_like_optimized: explain(
                &self.conn,
                "SELECT rowid FROM fts_tri WHERE body LIKE ?1",
            )?,
            trigram_like_escaped: explain(
                &self.conn,
                "SELECT rowid FROM fts_tri WHERE body LIKE ?1 ESCAPE '\\'",
            )?,
            unicode61_like: explain(&self.conn, "SELECT rowid FROM fts_uni WHERE body LIKE ?1")?,
            plain_like: explain(&self.conn, "SELECT id FROM docs WHERE body LIKE ?1")?,
        })
    }

    fn measure_path(&self, retriever: Retriever, truths: &[BTreeSet<i64>]) -> Result<PathReport> {
        let mut measurements = Vec::with_capacity(QUERIES.len());
        for (query, truth) in QUERIES.iter().zip(truths) {
            let (ranked, median) = self.timed_fetch(retriever, query, LIMIT)?;
            let (recall_at_5, recall_at_10, mrr) = score(&ranked, truth);
            let found = ranked
                .iter()
                .take(LIMIT)
                .filter(|id| truth.contains(*id))
                .count();
            let deep = self.fetch(retriever, query, COVERAGE_LIMIT)?;
            let deep_found = deep.iter().filter(|id| truth.contains(*id)).count();
            measurements.push(QueryMeasurement {
                id: query.id,
                text: query.text,
                kind: query.kind.label(),
                ground_truth: truth.len(),
                min_term_chars: query.min_term_chars(),
                hits: ranked.len(),
                found,
                recall_at_5,
                recall_at_10,
                mrr,
                coverage: if truth.is_empty() {
                    0.0
                } else {
                    deep_found as f64 / truth.len() as f64
                },
                median_us: median,
            });
        }
        let feasible: Vec<bool> = QUERIES.iter().map(Query::trigram_feasible).collect();
        Ok(aggregate(retriever, measurements, &feasible))
    }

    /// One fetch at an arbitrary depth, used for the coverage metric.
    fn fetch(&self, retriever: Retriever, query: &Query, limit: usize) -> Result<Vec<i64>> {
        let mut stmt = self.conn.prepare(&retriever.sql(query.terms.len()))?;
        let ids = stmt
            .query_map(params_from_iter(retriever.params(query, limit)), |row| {
                row.get::<_, i64>(0)
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(ids)
    }

    /// Warm up once, then time `repetitions` executions and keep the median.
    fn timed_fetch(
        &self,
        retriever: Retriever,
        query: &Query,
        limit: usize,
    ) -> Result<(Vec<i64>, f64)> {
        let sql = retriever.sql(query.terms.len());
        let params = retriever.params(query, limit);
        let mut stmt = self.conn.prepare(&sql)?;
        let warm: Vec<i64> = stmt
            .query_map(params_from_iter(params.clone()), |row| row.get::<_, i64>(0))?
            .collect::<rusqlite::Result<_>>()?;
        let mut samples = Vec::with_capacity(self.repetitions);
        for _ in 0..self.repetitions {
            let started = Instant::now();
            let rows =
                stmt.query_map(params_from_iter(params.clone()), |row| row.get::<_, i64>(0))?;
            let mut count = 0usize;
            for row in rows {
                let _id = row?;
                count += 1;
            }
            std::hint::black_box(count);
            samples.push(started.elapsed());
        }
        Ok((warm, median_us(&mut samples)))
    }
}

fn aggregate(
    retriever: Retriever,
    measurements: Vec<QueryMeasurement>,
    feasible: &[bool],
) -> PathReport {
    let positives: Vec<(usize, &QueryMeasurement)> = measurements
        .iter()
        .enumerate()
        .filter(|(_, measurement)| measurement.ground_truth > 0)
        .collect();
    let total_truth: usize = positives.iter().map(|(_, m)| m.ground_truth).sum();
    let total_found: usize = positives.iter().map(|(_, m)| m.found).sum();
    let micro_recall_at_10 = if total_truth == 0 {
        0.0
    } else {
        total_found as f64 / total_truth as f64
    };
    let empty_positive_queries: Vec<&'static str> = positives
        .iter()
        .filter(|(_, m)| m.hits == 0)
        .map(|(_, m)| m.id)
        .collect();
    let negative_hits = measurements
        .iter()
        .find(|m| m.id == NEGATIVE_ID)
        .map_or(0, |m| m.hits);
    let macro_of =
        |keep: &dyn Fn(usize) -> bool, metric: &dyn Fn(&QueryMeasurement) -> f64| -> f64 {
            mean(
                positives
                    .iter()
                    .filter(|(index, _)| keep(*index))
                    .map(|(_, measurement)| metric(measurement)),
            )
        };
    PathReport {
        retriever,
        mean_us: mean(measurements.iter().map(|m| m.median_us)),
        max_us: measurements.iter().map(|m| m.median_us).fold(0.0, f64::max),
        macro_recall_at_5: mean(positives.iter().map(|(_, m)| m.recall_at_5)),
        macro_recall_at_10: mean(positives.iter().map(|(_, m)| m.recall_at_10)),
        macro_mrr: mean(positives.iter().map(|(_, m)| m.mrr)),
        macro_coverage: mean(positives.iter().map(|(_, m)| m.coverage)),
        feasible_recall_at_10: macro_of(&|index| feasible[index], &|m| m.recall_at_10),
        infeasible_recall_at_10: macro_of(&|index| !feasible[index], &|m| m.recall_at_10),
        micro_recall_at_10,
        empty_positive_queries,
        negative_hits,
        measurements,
    }
}

fn mean(values: impl Iterator<Item = f64>) -> f64 {
    let (sum, count) = values.fold((0.0, 0usize), |(sum, count), value| {
        (sum + value, count + 1)
    });
    if count == 0 {
        0.0
    } else {
        sum / count as f64
    }
}

fn median_us(samples: &mut [Duration]) -> f64 {
    samples.sort_unstable();
    let middle = samples.len() / 2;
    let median = if samples.len().is_multiple_of(2) {
        (samples[middle - 1] + samples[middle]) / 2
    } else {
        samples[middle]
    };
    median.as_secs_f64() * 1_000_000.0
}

/// Insert the whole corpus into `docs` in one transaction.
fn insert_docs(conn: &Connection, corpus: &Corpus) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    {
        let mut insert = tx.prepare("INSERT INTO docs(id, source, body) VALUES (?1, ?2, ?3)")?;
        for paragraph in &corpus.paragraphs {
            insert.execute((paragraph.id, &paragraph.source, &paragraph.body))?;
        }
    }
    tx.commit()?;
    Ok(())
}

fn create_fts(conn: &Connection, table: &str, tokenize: &str) -> Result<()> {
    conn.execute_batch(&format!(
        "CREATE VIRTUAL TABLE {table} USING fts5(body, tokenize='{tokenize}')"
    ))?;
    Ok(())
}

/// `dbstat` page bytes for a table plus its FTS5 shadow tables.
///
/// FTS5 shadow tables are `<table>_data`, `_idx`, `_content`, `_docsize` and
/// `_config`; the name test also excludes `fts_tri_ci`, which is a *different*
/// FTS5 table whose name happens to start with `fts_tri_`.
fn table_bytes(conn: &Connection, table: &str) -> Result<i64> {
    // Longest matching FTS5 table name wins, so `fts_tri_ci_data` is attributed
    // to `fts_tri_ci` instead of being swallowed by the `fts_tri` prefix.
    let owner = |name: &str| -> Option<&'static str> {
        INDEX_SPECS
            .iter()
            .map(|spec| spec.table)
            .chain(PROBE_TABLES)
            .chain(std::iter::once("docs"))
            .filter(|candidate| name == *candidate || name.starts_with(&format!("{candidate}_")))
            .max_by_key(|candidate| candidate.len())
    };
    let mut stmt = conn.prepare("SELECT name, pgsize FROM dbstat")?;
    let mut rows = stmt.query([])?;
    let mut total = 0i64;
    while let Some(row) = rows.next()? {
        let name: String = row.get(0)?;
        if owner(&name) == Some(table) {
            total += row.get::<_, i64>(1)?;
        }
    }
    Ok(total)
}

fn explain(conn: &Connection, sql: &str) -> Result<String> {
    let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?;
    let dummy: Vec<Value> = (0..stmt.parameter_count())
        .map(|_| Value::Text(like_pattern("索引代际")))
        .collect();
    let mut lines = Vec::new();
    for row in stmt.query_map(params_from_iter(dummy), |row| row.get::<_, String>(3))? {
        lines.push(row?);
    }
    Ok(lines.join(" | "))
}

/// Replicate the real paragraphs to [`SCALED_ROWS`] rows and time `count(*)`
/// for four LIKE patterns. This measures acceleration only.
fn scaled_like_probe(corpus: &Corpus) -> Result<ScaledProbe> {
    let dir = crate::scratch_dir()?;
    let mut conn = Connection::open(dir.path().join("s6-fts5-scale.db"))?;
    conn.execute_batch(
        "PRAGMA journal_mode = MEMORY;
         PRAGMA synchronous = OFF;",
    )?;
    conn.execute_batch(DOCS_DDL)?;
    let tx = conn.transaction()?;
    {
        let mut insert =
            tx.prepare("INSERT INTO docs(id, source, body) VALUES (?1, 'scaled', ?2)")?;
        for index in 0..SCALED_ROWS {
            let paragraph = &corpus.paragraphs[index % corpus.len()];
            insert.execute((index as i64 + 1, &paragraph.body))?;
        }
    }
    tx.commit()?;
    create_fts(&conn, "fts_tri", "trigram")?;
    conn.execute_batch("INSERT INTO fts_tri(body) SELECT body FROM docs ORDER BY id")?;

    let mut cases = Vec::new();
    for pattern in ["%索引代际%", "%数据库%", "%记忆%", "%量子纠缠%"] {
        let count_sql = "SELECT count(*) FROM fts_tri WHERE body LIKE ?1";
        let hits: i64 = conn.query_row(count_sql, [pattern], |row| row.get(0))?;
        cases.push(ScaledCase {
            pattern: pattern.to_string(),
            hits,
            trigram_us: median_count(&conn, false, pattern)?,
            trigram_escaped_us: median_count(&conn, true, pattern)?,
            plain_us: median_plain_count(&conn, pattern)?,
        });
    }
    Ok(ScaledProbe {
        rows: SCALED_ROWS,
        cases,
    })
}

fn median_count(conn: &Connection, escape: bool, pattern: &str) -> Result<f64> {
    let sql = if escape {
        "SELECT count(*) FROM fts_tri WHERE body LIKE ?1 ESCAPE '\\'"
    } else {
        "SELECT count(*) FROM fts_tri WHERE body LIKE ?1"
    };
    let mut stmt = conn.prepare(sql)?;
    let mut samples = Vec::with_capacity(11);
    for _ in 0..11 {
        let started = Instant::now();
        let count: i64 = stmt.query_row([pattern], |row| row.get(0))?;
        std::hint::black_box(count);
        samples.push(started.elapsed());
    }
    Ok(median_us(&mut samples))
}

fn median_plain_count(conn: &Connection, pattern: &str) -> Result<f64> {
    let mut stmt = conn.prepare("SELECT count(*) FROM docs WHERE body LIKE ?1")?;
    let mut samples = Vec::with_capacity(11);
    for _ in 0..11 {
        let started = Instant::now();
        let count: i64 = stmt.query_row([pattern], |row| row.get(0))?;
        std::hint::black_box(count);
        samples.push(started.elapsed());
    }
    Ok(median_us(&mut samples))
}
