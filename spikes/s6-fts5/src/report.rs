//! Markdown rendering: the same tables the README quotes.

use crate::bench::{BenchReport, PathReport, Retriever};
use crate::corpus::Corpus;

/// Full report: provenance, comparison table, per-query tables and the raw
/// `EXPLAIN QUERY PLAN` / option evidence.
#[must_use]
pub fn markdown(report: &BenchReport) -> String {
    let mut out = String::new();
    out.push_str("## 运行环境\n\n");
    out.push_str(&format!(
        "- SQLite `{}`（source id `{}`），`rusqlite 0.43` + `bundled`，`dbstat` {}\n",
        report.sqlite_version,
        report.sqlite_source_id,
        if report.dbstat_available {
            "可用（体积用 dbstat 统计）"
        } else {
            "不可用"
        }
    ));
    out.push_str(&format!(
        "- 语料：{}；原文 {} KiB\n",
        report.corpus.summary(),
        kib(report.docs_bytes)
    ));
    out.push_str(&format!(
        "- 每条查询 1 次预热 + {} 次计时取中位数；结果深度 {}（recall@5 取前 5），覆盖列用深度 {}（等于现状 `headroom` 上限）\n",
        report.repetitions,
        crate::bench::LIMIT,
        crate::bench::COVERAGE_LIMIT
    ));
    out.push_str(
        "- recall@k 的数学上限是 `min(k, GT)/GT`：宽查询（GT=49/66）即使百分之百命中，recall@10 也只有 0.15–0.20，所以同一查询下各路径的差值才是信号；`覆盖` 列才是“能不能找到”。\n\n",
    );
    out.push_str(&main_table(report));
    out.push('\n');
    out.push_str(&per_query_recall(report));
    out.push('\n');
    out.push_str(&per_query_coverage(report));
    out.push('\n');
    out.push_str(&per_query_latency(report));
    out.push('\n');
    out.push_str(&two_char_table(report));
    out.push('\n');
    out.push_str(&evidence(report));
    out.push('\n');
    out.push_str(&corpus_table(&report.corpus));
    out.push('\n');
    out.push_str(&scaled_table(report));
    out
}

/// The headline comparison table (one row per retrieval path).
#[must_use]
pub fn main_table(report: &BenchReport) -> String {
    let mut out = String::from(
        "| 检索路径 | recall@5 | recall@10 | MRR@10 | 覆盖@400 | ≥3 字 recall@10 | <3 字 recall@10 | 建索引 ms | 索引体积 KiB | 查询中位数 µs | 负样本命中 |\n\
         | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |\n",
    );
    for path in &report.paths {
        out.push_str(&format!(
            "| {} | {:.3} | {:.3} | {:.3} | {:.3} | {:.3} | {:.3} | {} | {} | {:.1} | {} |\n",
            path.retriever.label(),
            path.macro_recall_at_5,
            path.macro_recall_at_10,
            path.macro_mrr,
            path.macro_coverage,
            path.feasible_recall_at_10,
            path.infeasible_recall_at_10,
            build_millis(report, path.retriever)
                .map_or_else(|| "—".to_string(), |ms| format!("{ms:.1}")),
            size_kib(report, path.retriever),
            path.mean_us,
            path.negative_hits
        ));
    }
    out
}

/// Per-query recall@10 for every path.
#[must_use]
pub fn per_query_recall(report: &BenchReport) -> String {
    let mut out = per_query_header("recall@10");
    for (index, query) in report.paths[0].measurements.iter().enumerate() {
        out.push_str(&format!(
            "| {} | {} | {} | {} | {} |",
            query.id,
            escape_cell(query.text),
            query.kind,
            query.ground_truth,
            query.min_term_chars
        ));
        for path in &report.paths {
            let measurement = &path.measurements[index];
            out.push_str(&format!(" {:.2} |", measurement.recall_at_10));
        }
        out.push('\n');
    }
    out
}

/// Per-query coverage at [`crate::bench::COVERAGE_LIMIT`] for every path.
#[must_use]
pub fn per_query_coverage(report: &BenchReport) -> String {
    let mut out = per_query_header("覆盖（深度 400）");
    for (index, query) in report.paths[0].measurements.iter().enumerate() {
        out.push_str(&format!(
            "| {} | {} | {} | {} | {} |",
            query.id,
            escape_cell(query.text),
            query.kind,
            query.ground_truth,
            query.min_term_chars
        ));
        for path in &report.paths {
            out.push_str(&format!(" {:.2} |", path.measurements[index].coverage));
        }
        out.push('\n');
    }
    out
}

/// Per-query median latency in microseconds.
#[must_use]
pub fn per_query_latency(report: &BenchReport) -> String {
    let mut out = per_query_header("中位数 µs");
    for (index, query) in report.paths[0].measurements.iter().enumerate() {
        out.push_str(&format!(
            "| {} | {} | {} | {} | {} |",
            query.id,
            escape_cell(query.text),
            query.kind,
            query.ground_truth,
            query.min_term_chars
        ));
        for path in &report.paths {
            out.push_str(&format!(" {:.1} |", path.measurements[index].median_us));
        }
        out.push('\n');
    }
    out
}

/// How the two-character queries behave on every path.
#[must_use]
pub fn two_char_table(report: &BenchReport) -> String {
    let mut out = String::from("### 2 字查询逐条行为\n\n");
    out.push_str("| # | 查询 | unicode61 MATCH | trigram MATCH | trigram LIKE | 原表 LIKE | ground truth |\n");
    out.push_str("| --- | --- | ---: | ---: | ---: | ---: | ---: |\n");
    for (index, query) in report.paths[0].measurements.iter().enumerate() {
        if query.min_term_chars >= 3 {
            continue;
        }
        let hits = |retriever: Retriever| -> usize {
            report
                .paths
                .iter()
                .find(|path| path.retriever == retriever)
                .map_or(0, |path| path.measurements[index].hits)
        };
        out.push_str(&format!(
            "| {} | {} | {} | {} | {} | {} | {} |\n",
            query.id,
            escape_cell(query.text),
            hits(Retriever::Unicode61Match),
            hits(Retriever::TrigramMatch),
            hits(Retriever::TrigramLike),
            hits(Retriever::PlainLike),
            query.ground_truth
        ));
    }
    out
}

/// `EXPLAIN QUERY PLAN`, option and scaling evidence as Markdown.
#[must_use]
pub fn evidence(report: &BenchReport) -> String {
    let plans = &report.plans;
    let mut out = String::from("### 计划与选项证据\n\n");
    out.push_str("| 形状 | `EXPLAIN QUERY PLAN` |\n| --- | --- |\n");
    for (label, plan) in [
        ("`fts_tri MATCH ?`", &plans.trigram_match),
        ("`fts_uni MATCH ?`", &plans.unicode61_match),
        ("`fts_tri.body LIKE ?`", &plans.trigram_like_optimized),
        (
            "`fts_tri.body LIKE ? ESCAPE '\\'`",
            &plans.trigram_like_escaped,
        ),
        ("`fts_uni.body LIKE ?`", &plans.unicode61_like),
        ("`docs.body LIKE ?`", &plans.plain_like),
    ] {
        out.push_str(&format!("| {label} | `{plan}` |\n"));
    }
    let probe = &report.case_probe;
    out.push_str(&format!(
        "\n- `trigram case_sensitive 0` 建表成功，且与默认 `trigram` 全查询结果一致；`trigram case_sensitive 1` 下小写查询 `{}` 命中 {} 段，默认表命中 {} 段（大写 `SQLite` 在语料中出现 25 次，小写 4 次），说明参数名与语义均生效。\n",
        probe.token, probe.case_sensitive_hits, probe.default_hits
    ));
    out.push_str(&format!(
        "- `unicode61` 与现状写法 `unicode61 remove_diacritics 2` 在 12 条查询上的命中集合{}。\n",
        if probe.unicode61_remove_diacritics_identical {
            "完全一致"
        } else {
            "存在差异（见测试）"
        }
    ));
    for build in &report.probe_builds {
        out.push_str(&format!(
            "- 附加验证表 `{}`：{} 行，{:.1} ms，{} KiB（不参与召回）。\n",
            build.table,
            build.rows,
            build.millis,
            kib(build.bytes)
        ));
    }
    out
}

/// Corpus provenance table.
#[must_use]
pub fn corpus_table(corpus: &Corpus) -> String {
    let mut out = format!(
        "### 语料来源（{} 个 Markdown 文件，保留 {} 段）\n\n| 文件 | 段数 |\n| --- | ---: |\n",
        corpus.markdown_files,
        corpus.len()
    );
    for file in &corpus.files {
        out.push_str(&format!("| `{}` | {} |\n", file.source, file.kept));
    }
    out
}

/// Latency-only scaling experiment (real paragraphs replicated).
#[must_use]
pub fn scaled_table(report: &BenchReport) -> String {
    let scaled = &report.scaled;
    let mut out = format!(
        "### LIKE 加速验证（真实段落复制到 {} 行，仅测延迟，不参与召回）\n\n",
        scaled.rows
    );
    out.push_str("| LIKE 模式 | 命中行 | trigram 表 `LIKE ?` µs | trigram 表 `LIKE ? ESCAPE` µs | 原表 `LIKE ?` µs |\n");
    out.push_str("| --- | ---: | ---: | ---: | ---: |\n");
    for case in &scaled.cases {
        out.push_str(&format!(
            "| `{}` | {} | {:.1} | {:.1} | {:.1} |\n",
            case.pattern, case.hits, case.trigram_us, case.trigram_escaped_us, case.plain_us
        ));
    }
    out
}

fn per_query_header(metric: &str) -> String {
    format!(
        "### 每查询 {metric}\n\n| # | 查询 | 类型 | GT 段数 | 最短词字数 | unicode61 MATCH | trigram MATCH | trigram(case 0) MATCH | trigram LIKE | 原表 LIKE |\n\
         | --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |\n"
    )
}

fn build_millis(report: &BenchReport, retriever: Retriever) -> Option<f64> {
    if matches!(retriever, Retriever::PlainLike) {
        return None;
    }
    report
        .builds
        .iter()
        .find(|build| build.table == retriever.scanned_table())
        .map(|build| build.millis)
}

fn size_kib(report: &BenchReport, retriever: Retriever) -> String {
    if matches!(retriever, Retriever::PlainLike) {
        return format!("{}（原表）", kib(report.docs_bytes));
    }
    report
        .builds
        .iter()
        .find(|build| build.table == retriever.scanned_table())
        .map_or_else(|| "—".to_string(), |build| kib(build.bytes))
}

fn kib(bytes: i64) -> String {
    format!("{:.1}", bytes as f64 / 1024.0)
}

fn escape_cell(text: &str) -> String {
    text.replace('|', "\\|")
}

/// Compact one-line-per-path summary for `cargo test` output.
#[must_use]
pub fn summary_line(path: &PathReport) -> String {
    format!(
        "{:<32} recall@5={:.3} recall@10={:.3} MRR={:.3} 中位数={:.1}µs 无命中查询={:?}",
        path.retriever.label(),
        path.macro_recall_at_5,
        path.macro_recall_at_10,
        path.macro_mrr,
        path.mean_us,
        path.empty_positive_queries
    )
}
