#!/usr/bin/env node
// Render the entity-vector before/after fixture as a self-contained HTML report.
//
//   node scripts/entity-demo-report.mjs target/entity-demo/result.json target/entity-demo/report.html
//
// The report is a demo artifact: it reads the JSON produced by
// `crates/inflow-core/tests/entity_demo.rs` and never touches the application
// database or the network.

import { readFileSync, writeFileSync } from "node:fs";

const [, , inputPath, outputPath] = process.argv;
if (!inputPath || !outputPath) {
  console.error(
    "usage: node scripts/entity-demo-report.mjs <result.json> <report.html>",
  );
  process.exit(2);
}

const data = JSON.parse(readFileSync(inputPath, "utf8"));
const escape = (value) =>
  String(value ?? "")
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;");

const KIND_LABELS = {
  category: "分类",
  tag: "标签",
  narrative: "叙事",
};
const KIND_ORDER = ["category", "tag", "narrative"];

// Cosine similarity above which a vector-only candidate is worth calling a
// semantic gain. bge-m3 scores unrelated short Chinese phrases around
// 0.35–0.55, so "top-4 with no floor" says little about precision on its own.
const STRONG_SCORE = 0.6;

const totals = (() => {
  let before = 0;
  let after = 0;
  let gains = 0;
  let strongGains = 0;
  for (const entry of data.queries ?? []) {
    for (const kind of KIND_ORDER) {
      const beforeHits = entry.before[kind] ?? [];
      const afterHits = entry.after[kind] ?? [];
      const known = new Set(beforeHits.map((hit) => hit.key));
      before += beforeHits.length;
      after += afterHits.length;
      const gained = afterHits.filter((hit) => !known.has(hit.key));
      gains += gained.length;
      strongGains += gained.filter(
        (hit) => Number(hit.score ?? 0) >= STRONG_SCORE,
      ).length;
    }
  }
  return { before, after, gains, strongGains };
})();

function beforeBlock(before, kind) {
  const hits = before[kind] ?? [];
  if (hits.length === 0) {
    return '<p class="empty">无匹配</p>';
  }
  return `<ul class="compact">${hits
    .map(
      (hit) =>
        `<li><span class="label">${escape(hit.label)}</span><span class="badge muted">${escape(hit.match)}</span></li>`,
    )
    .join("")}</ul>`;
}

function afterBlock(after, kind, before) {
  const hits = after[kind] ?? [];
  if (hits.length === 0) {
    return '<p class="empty">无近邻</p>';
  }
  const known = new Set((before[kind] ?? []).map((hit) => hit.key));
  return `<ul class="compact">${hits
    .map((hit) => {
      const gained = !known.has(hit.key);
      const score = Number(hit.score ?? 0);
      const weak = score < STRONG_SCORE;
      const badge = gained
        ? weak
          ? '<span class="badge weak">语义新增 · 低分</span>'
          : '<span class="badge gain">语义新增</span>'
        : '<span class="badge muted">关键词命中</span>';
      return `<li class="${gained ? "gained" : ""}${weak ? " weak" : ""}">
        <div class="line">
          <span class="label">${escape(hit.label)}</span>
          <span class="score">${score.toFixed(3)}</span>
          ${badge}
        </div>
        <div class="bar"><span style="width:${Math.max(2, score * 100).toFixed(1)}%"></span></div>
      </li>`;
    })
    .join("")}</ul>`;
}

function queryCard(entry, index) {
  const kinds = KIND_ORDER.map((kind) => {
    const beforeCount = (entry.before[kind] ?? []).length;
    const afterCount = (entry.after[kind] ?? []).length;
    return `<section class="kind">
      <header>
        <h3>${KIND_LABELS[kind]}</h3>
        <span class="count">关键词 ${beforeCount} → 向量 ${afterCount}</span>
      </header>
      <div class="part before">
        <h4>之前 · 关键词 / 精确匹配</h4>
        ${beforeBlock(entry.before, kind)}
      </div>
      <div class="part after">
        <h4>之后 · 实体向量最近邻</h4>
        ${afterBlock(entry.after, kind, entry.before)}
      </div>
    </section>`;
  }).join("");

  return `<article class="query-card">
    <div class="query-head">
      <span class="query-index">Q${index + 1}</span>
      <h2>“${escape(entry.query)}”</h2>
    </div>
    <div class="kind-grid">${kinds}</div>
  </article>`;
}

const catalog = data.catalog ?? {};
const model = data.model ?? {};

const html = `<!doctype html>
<html lang="zh-CN">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width, initial-scale=1" />
<title>分类 / 标签 / 叙事向量化 · 前后对比</title>
<style>
  :root {
    --ink: #172026;
    --muted: #64727c;
    --line: #dce3e8;
    --paper: #f4f1ea;
    --card: #ffffff;
    --green: #1d6f4f;
    --green-soft: #eaf4ef;
    --amber: #9a6a18;
    --amber-soft: #fbf0d9;
  }
  * { box-sizing: border-box; }
  body { margin: 0; background: var(--paper); color: var(--ink); font-family: "Segoe UI", "Microsoft YaHei", "PingFang SC", sans-serif; line-height: 1.4; }
  .page { width: 1480px; margin: 0 auto; padding: 36px 44px 40px; }
  .eyebrow { color: var(--green); font-weight: 700; letter-spacing: .14em; font-size: 11px; text-transform: uppercase; }
  h1 { margin: 7px 0 5px; font-size: 34px; letter-spacing: -0.02em; }
  .lede { margin: 0; color: var(--muted); font-size: 14px; max-width: 1080px; }
  .meta { display: flex; flex-wrap: wrap; gap: 8px; margin: 16px 0 16px; }
  .meta span { background: var(--card); border: 1px solid var(--line); border-radius: 999px; padding: 5px 12px; font-size: 12px; color: var(--muted); }
  .meta b { color: var(--ink); }
  .stats { display: grid; grid-template-columns: repeat(4, 1fr); gap: 12px; margin-bottom: 12px; }
  .stat { background: var(--card); border: 1px solid var(--line); border-radius: 12px; padding: 12px 16px; }
  .stat .num { font-size: 26px; font-weight: 700; line-height: 1; }
  .stat .label { margin-top: 5px; color: var(--muted); font-size: 12px; }
  .insight { background: #233039; color: #e9eff3; border-radius: 12px; padding: 11px 16px; margin-bottom: 16px; font-size: 13px; }
  .insight b { color: #fff; }
  .query-card { background: var(--card); border: 1px solid var(--line); border-radius: 16px; padding: 16px 18px 14px; margin-bottom: 14px; box-shadow: 0 10px 22px rgba(23, 32, 38, .04); }
  .query-head { display: flex; align-items: center; gap: 12px; margin-bottom: 10px; }
  .query-index { display: inline-grid; place-items: center; width: 32px; height: 32px; border-radius: 50%; background: var(--green-soft); color: var(--green); font-weight: 700; font-size: 12px; }
  .query-head h2 { margin: 0; font-size: 21px; }
  .kind-grid { display: grid; grid-template-columns: repeat(3, 1fr); gap: 12px; }
  .kind { background: #fbfbfa; border: 1px solid var(--line); border-radius: 12px; padding: 10px 12px; }
  .kind header { display: flex; align-items: baseline; justify-content: space-between; margin-bottom: 6px; }
  .kind h3 { margin: 0; font-size: 13px; letter-spacing: .08em; color: var(--muted); }
  .count { color: var(--muted); font-size: 11px; }
  .part { border-radius: 8px; padding: 7px 9px; }
  .part + .part { margin-top: 6px; }
  .before { background: #f7f8f9; border: 1px dashed var(--line); }
  .after { background: var(--green-soft); border: 1px solid #c9e2d6; }
  .part h4 { margin: 0 0 5px; font-size: 10px; color: var(--muted); font-weight: 600; }
  .compact { list-style: none; margin: 0; padding: 0; display: grid; gap: 5px; }
  .compact li { display: grid; gap: 3px; }
  .line { display: flex; align-items: center; gap: 6px; }
  .label { font-weight: 600; font-size: 12px; flex: 1; }
  .score { font-variant-numeric: tabular-nums; color: var(--green); font-weight: 700; font-size: 11px; }
  .bar { height: 4px; border-radius: 999px; background: rgba(29, 111, 79, .14); overflow: hidden; }
  .bar span { display: block; height: 100%; border-radius: inherit; background: linear-gradient(90deg, #3f9a72, var(--green)); }
  .badge { border-radius: 999px; padding: 0 6px; font-size: 9px; font-weight: 600; white-space: nowrap; }
  .badge.muted { background: #eceff1; color: var(--muted); }
  .badge.gain { background: var(--amber-soft); color: var(--amber); }
  .badge.weak { background: #eceff1; color: var(--muted); }
  .gained .label { color: var(--green); }
  .weak .label { color: var(--ink); }
  .weak .score { color: var(--muted); }
  .weak .bar span { background: #b9c2c8; }
  .empty { margin: 0; color: var(--muted); font-size: 11px; font-style: italic; }
  .foot { margin-top: 16px; padding: 13px 18px; border-radius: 12px; background: #233039; color: #e9eff3; font-size: 12px; }
  .foot b { color: #fff; }
  .foot p { margin: 5px 0 0; color: #b9c6ce; }
</style>
</head>
<body>
  <main class="page">
    <div class="eyebrow">inflow · pipeline semantic index</div>
    <h1>分类 / 标签 / 叙事向量化：前后对比</h1>
    <p class="lede">同一条查询，在只有关键词/精确匹配时可能一无所获；把流水线产出的分类、标签和叙事变成实体向量后，语义近邻可以被召回。</p>
    <div class="meta">
      <span>模型 <b>${escape(model.name)}</b> · ${escape(model.dimensions)} 维</span>
      <span>设备 <b>${escape(model.device)}</b></span>
      <span>生成时间 <b>${escape(data.generated_at)}</b></span>
      <span><b>演示夹具</b> · 真实 bge-m3 向量</span>
    </div>
    <div class="stats">
      <div class="stat"><div class="num">${catalog.categories ?? 0}</div><div class="label">分类向量</div></div>
      <div class="stat"><div class="num">${catalog.tags ?? 0}</div><div class="label">标签向量</div></div>
      <div class="stat"><div class="num">${catalog.narratives ?? 0}</div><div class="label">叙事向量</div></div>
      <div class="stat"><div class="num">${(data.queries ?? []).length}</div><div class="label">对比查询</div></div>
    </div>
    <div class="insight">
      ${(data.queries ?? []).length} 条查询：关键词/精确匹配共命中 <b>${totals.before}</b> 条；
      实体向量每类固定取前 4 条候选，共 <b>${totals.after}</b> 条，其中 <b>${totals.gains}</b> 条未被关键词命中。
      候选没有相似度下限，低分项多为不相关实体：按余弦 ≥ ${STRONG_SCORE} 统计，高分新增只有 <b>${totals.strongGains}</b> 条。
    </div>
    ${(data.queries ?? []).map(queryCard).join("")}
    <div class="foot">
      <b>口径说明</b>
      <p>“之前”模拟没有实体向量时的关键词/精确匹配：分类、标签按子串命中，叙事按标题/摘要子串命中。“之后”是 bge-m3 对实体文本的余弦相似度近邻（每类固定取前 4 条，没有相似度下限）。“语义新增”表示该实体没有被关键词命中，只靠向量进入候选；余弦低于 ${STRONG_SCORE} 的候选标为“低分”，在真实库里通常应被阈值过滤掉。数据为可复现演示夹具，不是你的真实资料库。</p>
    </div>
  </main>
</body>
</html>`;

writeFileSync(outputPath, html, "utf8");
console.log(`wrote ${outputPath}`);
