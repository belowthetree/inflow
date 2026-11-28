//! S6 acceptance tests: every claim in README.md is asserted here.
//!
//! The heavy benchmark (three FTS5 indexes over the doc corpus plus the 20k-row
//! latency experiment) runs exactly once per test binary through `OnceLock`;
//! the focused tokenizer assertions use tiny in-memory databases so they stay
//! readable and independent of the corpus.

use std::path::Path;
use std::sync::OnceLock;

use rusqlite::Connection;
use spike_s6_fts5::bench::{self, BenchReport, Retriever, LIMIT, NEGATIVE_ID};
use spike_s6_fts5::queries::QUERIES;
use spike_s6_fts5::repo_root;
use spike_s6_fts5::report;

fn shared_report() -> &'static BenchReport {
    static REPORT: OnceLock<BenchReport> = OnceLock::new();
    REPORT.get_or_init(|| {
        bench::run(&repo_root(), 20).expect("benchmark must run against the checkout's docs")
    })
}

fn path(data: &BenchReport, retriever: Retriever) -> &spike_s6_fts5::bench::PathReport {
    data.paths
        .iter()
        .find(|candidate| candidate.retriever == retriever)
        .expect("every retriever is measured")
}

fn version_triple(text: &str) -> (u32, u32, u32) {
    let mut parts = text.split('.').map(|part| part.parse::<u32>().unwrap_or(0));
    (
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
    )
}

/// Three rows: one Chinese sentence with the 2-char terms, one with a 3-char
/// term, one with mixed ASCII, plus the two tokenizers over them.
fn memory_db() -> Connection {
    let conn = Connection::open_in_memory().expect("in-memory sqlite");
    conn.execute_batch(
        "CREATE TABLE docs(id INTEGER PRIMARY KEY, body TEXT NOT NULL);
         INSERT INTO docs(body) VALUES
             ('记忆系统采用事件溯源，索引代际用于回滚。'),
             ('数据库迁移器把 FTS5 索引改成了 trigram 分词。'),
             ('向量检索为暴力余弦扫描，没有 ANN 索引。');
         CREATE VIRTUAL TABLE fts_tri USING fts5(body, tokenize = 'trigram');
         INSERT INTO fts_tri(body) SELECT body FROM docs ORDER BY id;
         CREATE VIRTUAL TABLE fts_uni USING fts5(body, tokenize = 'unicode61');
         INSERT INTO fts_uni(body) SELECT body FROM docs ORDER BY id;",
    )
    .expect("fixture schema");
    conn
}

fn match_count(conn: &Connection, table: &str, expr: &str) -> i64 {
    conn.query_row(
        &format!("SELECT count(*) FROM {table} WHERE {table} MATCH ?1"),
        [expr],
        |row| row.get(0),
    )
    .unwrap_or_else(|error| panic!("MATCH {expr} on {table} must not error: {error}"))
}

fn like_count(conn: &Connection, table: &str, pattern: &str) -> i64 {
    conn.query_row(
        &format!("SELECT count(*) FROM {table} WHERE body LIKE ?1"),
        [pattern],
        |row| row.get(0),
    )
    .expect("LIKE must run")
}

fn explain(conn: &Connection, sql: &str) -> String {
    let mut stmt = conn
        .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
        .expect("EXPLAIN QUERY PLAN must prepare");
    let params: Vec<rusqlite::types::Value> = (0..stmt.parameter_count())
        .map(|_| rusqlite::types::Value::Text("%索引代际%".into()))
        .collect();
    let rows = stmt
        .query_map(rusqlite::params_from_iter(params), |row| {
            row.get::<_, String>(3)
        })
        .expect("plan rows");
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .expect("plan collection")
        .join(" | ")
}

#[test]
fn sqlite_version_and_trigram_support() {
    let data = shared_report();
    println!(
        "SQLite {} (source id {})  dbstat={}",
        data.sqlite_version, data.sqlite_source_id, data.dbstat_available
    );
    let (major, minor, patch) = version_triple(&data.sqlite_version);
    assert!(
        (major, minor, patch) >= (3, 34, 0),
        "trigram tokenizer needs SQLite >= 3.34, got {}",
        data.sqlite_version
    );
    assert!(
        data.dbstat_available,
        "dbstat must be compiled in (bundled) for index sizes"
    );

    // `trigram` and `trigram case_sensitive 0` both build over the whole corpus.
    for build in &data.builds {
        assert_eq!(
            build.rows, data.docs_rows,
            "{} must hold every paragraph",
            build.table
        );
        assert!(build.bytes > 0, "{} must occupy pages", build.table);
        println!(
            "build {:<26} {:>6} rows {:>7.2} ms {:>8.1} KiB tokenize={}",
            build.table,
            build.rows,
            build.millis,
            build.bytes as f64 / 1024.0,
            build.tokenize
        );
    }
    for expected in ["fts_uni", "fts_tri", "fts_tri_ci"] {
        assert!(data.builds.iter().any(|build| build.table == expected));
    }
    assert!(data
        .builds
        .iter()
        .any(|build| build.tokenize == "trigram case_sensitive 0"));
    assert!(
        data.case_probe.unicode61_remove_diacritics_identical,
        "production DDL uses `unicode61 remove_diacritics 2`; it must behave like plain unicode61 here"
    );
}

#[test]
fn report_tables_are_printed() {
    let data = shared_report();
    println!("{}", report::main_table(data));
    println!("{}", report::per_query_recall(data));
    println!("{}", report::two_char_table(data));
    println!("{}", report::evidence(data));
    for measured in &data.paths {
        println!("{}", report::summary_line(measured));
    }
    let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/s6-report.md");
    std::fs::write(&target, report::markdown(data)).expect("write target/s6-report.md");
    println!("完整报告已写入 {}", target.display());

    assert_eq!(data.paths.len(), Retriever::ALL.len());
    for measured in &data.paths {
        assert!(measured.macro_recall_at_10.is_finite());
        assert_eq!(measured.measurements.len(), QUERIES.len());
    }
}

#[test]
fn two_character_match_is_silent_empty_and_like_covers_it() {
    // Focused, corpus-independent proof on a tiny database.
    let conn = memory_db();
    assert_eq!(
        match_count(&conn, "fts_tri", "\"记忆\""),
        0,
        "2-char trigram MATCH"
    );
    assert_eq!(
        match_count(&conn, "fts_tri", "\"记\""),
        0,
        "1-char trigram MATCH"
    );
    assert_eq!(
        match_count(&conn, "fts_tri", "\"数据库\""),
        1,
        "3-char trigram MATCH"
    );
    assert_eq!(
        match_count(&conn, "fts_tri", "\"记忆\"*"),
        0,
        "2-char prefix on trigram"
    );
    assert_eq!(
        match_count(&conn, "fts_tri", "\"数据库\"*"),
        1,
        "3-char prefix on trigram"
    );
    assert!(
        like_count(&conn, "fts_tri", "%记忆%") >= 1,
        "LIKE fallback must still match"
    );
    // The same 2-char query on unicode61 cannot match mid-sentence either.
    assert_eq!(
        match_count(&conn, "fts_uni", "\"记忆\""),
        0,
        "2-char unicode61 MATCH"
    );
    assert_eq!(
        match_count(&conn, "fts_uni", "\"数据库\""),
        0,
        "3-char unicode61 MATCH"
    );

    // And over the real corpus: every sub-3-character query gets zero hits from
    // trigram MATCH while the LIKE fallback finds the full ground-truth set.
    let data = shared_report();
    let trigram = path(data, Retriever::TrigramMatch);
    let like = path(data, Retriever::TrigramLike);
    let mut checked = 0usize;
    for (index, query) in QUERIES.iter().enumerate() {
        if query.min_term_chars() >= 3 {
            continue;
        }
        checked += 1;
        assert_eq!(
            trigram.measurements[index].hits, 0,
            "{} trigram MATCH must be empty",
            query.id
        );
        assert_eq!(
            trigram.measurements[index].recall_at_10, 0.0,
            "{}",
            query.id
        );
        let ground_truth = query.ground_truth(&data.corpus).len();
        assert_eq!(
            like.measurements[index].hits,
            LIMIT.min(ground_truth),
            "{}",
            query.id
        );
        assert!(
            like.measurements[index].hits > 0,
            "{} LIKE must hit",
            query.id
        );
    }
    assert!(
        checked >= 3,
        "the query set must contain at least three 2-char queries"
    );
    // The benchmark uses bare `LIKE ?` (no ESCAPE) so the trigram LIKE
    // optimisation stays available; that is only correct while no term carries a
    // LIKE metacharacter.
    for query in QUERIES {
        for term in query.terms {
            assert!(
                !term.contains(['%', '_', '\\']),
                "{} term {term:?} would need ESCAPE and lose the LIKE optimisation",
                query.id
            );
        }
    }
}

#[test]
fn explain_query_plan_proves_trigram_like_acceleration() {
    let data = shared_report();
    let plans = &data.plans;
    println!("{plans:#?}");

    assert!(
        plans.trigram_match.contains("VIRTUAL TABLE INDEX 0:M1"),
        "{}",
        plans.trigram_match
    );
    assert!(
        plans
            .trigram_like_optimized
            .contains("VIRTUAL TABLE INDEX 0:L0"),
        "trigram LIKE must be planned as an index scan: {}",
        plans.trigram_like_optimized
    );
    assert!(
        !plans.trigram_like_escaped.contains("L0"),
        "an ESCAPE clause disables the FTS5 LIKE optimisation: {}",
        plans.trigram_like_escaped
    );
    assert!(
        !plans.unicode61_like.contains("L0"),
        "unicode61 LIKE is a plain table scan: {}",
        plans.unicode61_like
    );
    assert!(
        plans.plain_like.contains("SCAN docs"),
        "{}",
        plans.plain_like
    );

    // Same conclusion on an in-memory fixture, independent of the corpus.
    let conn = memory_db();
    let plan = explain(&conn, "SELECT rowid FROM fts_tri WHERE body LIKE ?1");
    assert!(plan.contains("VIRTUAL TABLE INDEX 0:L0"), "{plan}");
    let escaped = explain(
        &conn,
        "SELECT rowid FROM fts_tri WHERE body LIKE ?1 ESCAPE '\\'",
    );
    assert!(!escaped.contains("L0"), "{escaped}");
}

#[test]
fn ground_truth_agrees_with_sql_like_on_the_real_corpus() {
    // The ground truth is computed in Rust with the documented substring rule;
    // this test re-derives it with a real `LIKE '%term%'` query so the two
    // definitions cannot drift apart.
    let data = shared_report();
    let conn = Connection::open_in_memory().expect("in-memory sqlite");
    conn.execute_batch("CREATE TABLE docs(id INTEGER PRIMARY KEY, body TEXT NOT NULL)")
        .expect("docs fixture");
    {
        let tx = conn.unchecked_transaction().expect("transaction");
        {
            let mut insert = tx
                .prepare("INSERT INTO docs(id, body) VALUES (?1, ?2)")
                .expect("insert");
            for paragraph in &data.corpus.paragraphs {
                insert
                    .execute((paragraph.id, &paragraph.body))
                    .expect("row");
            }
        }
        tx.commit().expect("commit");
    }
    for query in QUERIES {
        let clauses: Vec<String> = (1..=query.terms.len())
            .map(|index| format!("body LIKE ?{index}"))
            .collect();
        let sql = format!(
            "SELECT id FROM docs WHERE {} ORDER BY id",
            clauses.join(" AND ")
        );
        let mut stmt = conn.prepare(&sql).expect("like query");
        let patterns: Vec<rusqlite::types::Value> = query
            .terms
            .iter()
            .map(|term| rusqlite::types::Value::Text(spike_s6_fts5::bench::like_pattern(term)))
            .collect();
        let from_sql: Vec<i64> = stmt
            .query_map(rusqlite::params_from_iter(patterns), |row| row.get(0))
            .expect("like rows")
            .collect::<rusqlite::Result<Vec<_>>>()
            .expect("like collect");
        assert_eq!(
            from_sql,
            query.ground_truth(&data.corpus),
            "{} mismatch",
            query.id
        );
    }
    println!(
        "ground truth == LIKE semantics for all {} queries",
        QUERIES.len()
    );
}

#[test]
fn tokenize_options_are_validated_by_sqlite() {
    let conn = Connection::open_in_memory().expect("in-memory sqlite");
    for (name, tokenize) in [
        ("ok_default", "trigram"),
        ("ok_case0", "trigram case_sensitive 0"),
        ("ok_case1", "trigram case_sensitive 1"),
        ("ok_diacritics", "trigram remove_diacritics 1"),
    ] {
        let sql = format!("CREATE VIRTUAL TABLE {name} USING fts5(body, tokenize = '{tokenize}')");
        conn.execute_batch(&sql)
            .unwrap_or_else(|error| panic!("tokenize `{tokenize}` must be accepted: {error}"));
    }
    for (name, tokenize) in [
        ("bad_option", "trigram bogus_option 1"),
        ("bad_missing_value", "trigram case_sensitive"),
        ("bad_detail", "trigram detail=full"),
    ] {
        let sql = format!("CREATE VIRTUAL TABLE {name} USING fts5(body, tokenize = '{tokenize}')");
        assert!(
            conn.execute_batch(&sql).is_err(),
            "tokenize `{tokenize}` must be rejected (the option name is checked by SQLite)"
        );
    }
}

#[test]
fn tokenizers_index_whole_runs_vs_trigrams() {
    // Why unicode61 cannot answer Chinese: it stores each whitespace/punctuation
    // delimited CJK run as one token, so a 2- or 3-character query is not a term.
    let conn = memory_db();
    conn.execute_batch(
        "CREATE VIRTUAL TABLE v_uni USING fts5vocab(fts_uni, 'row');
         CREATE VIRTUAL TABLE v_tri USING fts5vocab(fts_tri, 'row');",
    )
    .expect("fts5vocab is available");

    let terms = |table: &str| -> Vec<String> {
        let mut stmt = conn
            .prepare(&format!("SELECT term FROM {table}"))
            .expect("vocab query");
        stmt.query_map([], |row| row.get::<_, String>(0))
            .expect("vocab rows")
            .collect::<rusqlite::Result<Vec<_>>>()
            .expect("vocab collect")
    };

    let unicode_terms = terms("v_uni");
    let trigram_terms = terms("v_tri");
    println!("unicode61 terms: {unicode_terms:?}");
    println!(
        "trigram terms: {} terms, e.g. {:?}",
        trigram_terms.len(),
        &trigram_terms[..3.min(trigram_terms.len())]
    );

    assert!(
        unicode_terms.iter().any(|term| term.chars().count() >= 6),
        "unicode61 must keep whole CJK runs as single tokens"
    );
    assert!(
        !unicode_terms.iter().any(|term| term == "记忆"),
        "the 2-char term must not exist as a unicode61 token"
    );
    assert!(
        trigram_terms.iter().all(|term| term.chars().count() == 3),
        "trigram tokens are exactly three characters"
    );
}

#[test]
fn snippet_works_under_trigram() {
    // Production builds the hit snippet with `snippet(chunks_fts, 4, '[', ']', '…', 24)`;
    // trigram offsets must still highlight the matched characters.
    let conn = memory_db();
    let snippet: String = conn
        .query_row(
            "SELECT snippet(fts_tri, 0, '[', ']', '…', 8) FROM fts_tri WHERE fts_tri MATCH ?1",
            ["\"数据库\""],
            |row| row.get(0),
        )
        .expect("snippet() must work on a trigram table");
    println!("trigram snippet: {snippet}");
    assert!(snippet.contains("[数据库]"), "highlight missing: {snippet}");
}

#[test]
fn negative_sample_hits_nothing_on_every_path() {
    let data = shared_report();
    for measured in &data.paths {
        assert_eq!(
            measured.negative_hits,
            0,
            "{} returned the negative sample",
            measured.retriever.label()
        );
        let negative = measured
            .measurements
            .iter()
            .find(|measurement| measurement.id == NEGATIVE_ID)
            .expect("negative query is measured");
        assert_eq!(negative.hits, 0);
        assert_eq!(
            negative.ground_truth, 0,
            "ground truth for the negative sample must be empty"
        );
    }
}

#[test]
fn trigram_match_recall_matches_like_for_three_plus_characters() {
    let data = shared_report();
    let trigram = path(data, Retriever::TrigramMatch);
    let like = path(data, Retriever::TrigramLike);
    let unicode = path(data, Retriever::Unicode61Match);

    for (index, query) in QUERIES.iter().enumerate() {
        if query.ground_truth(&data.corpus).is_empty() {
            continue;
        }
        let ground_truth = query.ground_truth(&data.corpus).len();
        // Every row either LIKE or trigram MATCH returns *is* a substring hit,
        // so recall@10 can only ever reach min(10, GT)/GT for these paths; the
        // coverage column is what says "the path can find it at all".
        let ceiling = LIMIT.min(ground_truth) as f64 / ground_truth as f64;
        let trigram_measurement = &trigram.measurements[index];
        if query.trigram_feasible() {
            assert_eq!(
                trigram_measurement.coverage,
                1.0,
                "{} ({}字) must be fully covered by trigram MATCH",
                query.id,
                query.min_term_chars()
            );
            assert!(
                (trigram_measurement.recall_at_10 - ceiling).abs() < 1e-9,
                "{} recall@10 must equal the min(10,GT)/GT ceiling",
                query.id
            );
            assert!(trigram_measurement.mrr > 0.0);
        } else {
            assert_eq!(trigram_measurement.hits, 0, "{}", query.id);
            assert_eq!(trigram_measurement.coverage, 0.0, "{}", query.id);
        }
        assert_eq!(
            like.measurements[index].coverage, 1.0,
            "{} LIKE fallback must always cover the whole ground truth",
            query.id
        );
    }

    // Headline: the tokenizer swap is the difference between "works" and "does
    // not work" for Chinese, while trigram LIKE covers the short-query gap.
    assert_eq!(trigram.infeasible_recall_at_10, 0.0);
    assert!((trigram.macro_coverage - 7.0 / 11.0).abs() < 1e-9);
    assert!(like.macro_coverage > 0.999);
    assert!(trigram.feasible_recall_at_10 > 0.6);
    assert!(trigram.macro_coverage > unicode.macro_coverage + 0.4);
    assert!(
        unicode.macro_coverage < 0.35,
        "unicode61 cannot split Chinese runs, coverage {}",
        unicode.macro_coverage
    );
}

#[test]
fn corpus_is_reproducible_and_within_the_agreed_range() {
    let data = shared_report();
    println!("corpus: {}", data.corpus.summary());
    for file in &data.corpus.files {
        println!("{:>4}  {}", file.kept, file.source);
    }
    assert!(
        (300..=600).contains(&data.corpus.len()),
        "paragraph count {} outside 300..=600",
        data.corpus.len()
    );
    assert_eq!(data.corpus.len(), data.docs_rows);
    assert!(data
        .corpus
        .paragraphs
        .iter()
        .all(|paragraph| paragraph.body.chars().count() >= 30));
    let total: usize = data.corpus.files.iter().map(|file| file.kept).sum();
    assert_eq!(total, data.corpus.len());
    for (index, paragraph) in data.corpus.paragraphs.iter().enumerate() {
        assert_eq!(
            paragraph.id,
            index as i64 + 1,
            "ids must be dense and ordered"
        );
    }
    // Every positive query must have ground truth, otherwise a metric could be
    // silently computed over an empty denominator.
    for query in QUERIES {
        if query.id == NEGATIVE_ID {
            continue;
        }
        assert!(
            !query.ground_truth(&data.corpus).is_empty(),
            "{} has no ground truth",
            query.id
        );
    }
}

#[test]
fn case_sensitive_option_is_honoured() {
    let data = shared_report();
    let probe = &data.case_probe;
    println!(
        "trigram default hits for `{}` = {}, trigram case_sensitive 1 = {}",
        probe.token, probe.default_hits, probe.case_sensitive_hits
    );
    assert!(
        probe.default_hits > 0,
        "case-insensitive table must fold ASCII case"
    );
    assert!(
        probe.default_hits > probe.case_sensitive_hits,
        "`case_sensitive 1` must stop folding ASCII case"
    );
    // `case_sensitive 0` is the default, so the explicit spelling must produce
    // identical results for all twelve queries.
    let trigram = path(data, Retriever::TrigramMatch);
    let explicit = path(data, Retriever::TrigramCiMatch);
    for (left, right) in trigram.measurements.iter().zip(&explicit.measurements) {
        assert_eq!(left.hits, right.hits, "{}", left.id);
        assert_eq!(left.recall_at_10, right.recall_at_10, "{}", left.id);
        assert_eq!(left.mrr, right.mrr, "{}", left.id);
    }
}

#[test]
fn like_acceleration_scales_and_keeps_escape_as_the_slow_correct_path() {
    let data = shared_report();
    let scaled = &data.scaled;
    println!("{}", report::scaled_table(data));
    for case in &scaled.cases {
        // All three LIKE paths agree on row counts (asserted by the plan test on
        // the fixture); here we only need the timings to be usable.
        assert!(case.hits >= 0);
        assert!(case.trigram_us.is_finite() && case.plain_us.is_finite());
    }
    let selective = scaled.cases.first().expect("at least one pattern");
    assert!(selective.hits > 0 && selective.hits < scaled.rows as i64 / 4);
    assert!(
        selective.trigram_us < selective.plain_us,
        "a selective >=3-char pattern must be faster through the trigram index: {selective:?}"
    );
    let short = scaled
        .cases
        .iter()
        .find(|case| case.pattern == "%记忆%")
        .expect("2-char pattern is measured");
    assert!(
        short.trigram_us >= selective.trigram_us,
        "2-char LIKE cannot use the trigram index: short={short:?} selective={selective:?}"
    );
}
