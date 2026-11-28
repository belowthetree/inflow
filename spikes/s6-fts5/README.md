# S6 · FTS5 `trigram` vs `unicode61` 中文召回对比（M0.5 技术验证）

对应 `docs/rust-core-rewrite-plan.md` §6「中文全文检索」一行、§8 M0.5 的 S6 行、§9 第 4/6 条。

**结论：采用 `trigram` + 「查询词 < 3 字退回 LIKE」的混合策略**（决策表里的「通过」分支）。

一句话理由：在 11 条正样本上，`unicode61` 即使把结果深度放到 400 也只能覆盖 **19.9%** 的正确答案
（它把整段中文当成一个 token），`trigram` 对 **≥3 字查询覆盖 100%**、对 2 字查询恒为空；
把 2 字查询交给 LIKE 后，混合路径的召回与现状完全一致、且 ≥3 字查询多出 BM25 排序与索引加速。

| S6 通过标准 | 实测 | 判定 |
| --- | --- | --- |
| 召回率不劣于现状 | 推荐混合路径（≥3 字 MATCH + <3 字 LIKE）的覆盖 = **1.000**，由两行合成：trigram MATCH 在 7 条 ≥3 字查询上覆盖 1.00、LIKE 在 4 条短词查询上覆盖 1.00；现状原表 LIKE 也是 1.000（同一份 ground truth、同为子串语义），但 unicode61 MATCH 只有 0.199。≥3 字子集 recall@10：**0.701** vs unicode61 **0.245** | **通过（严格优于现状）** |

---

## 1. 语料、查询集与度量口径

**语料**（脚本从 checkout 现场抽取，不提交）：

- 来源：`docs/*.md` + `docs/modules/*.md`，共 36 个 Markdown 文件，按相对路径排序。
- 切段：删掉围栏代码块、标题行、表格行，其余按空行切段。
- 过滤：去掉空白后的字符数 ≥ 30，且 CJK 字符占比 > 30%。
- 去重（完全相同的段落）后若超过 600 段则按固定 stride 抽样；本次**不需要抽样**。
- 结果：**472 段 / 125,038 个非空白字符 / 原文 320.0 KiB**（原始段落 944，重复 0，抽样丢弃 0），语料指纹 `4d760ab1638b55dc`。
  每段 `docs.id == fts.rowid`，来源分布由测试打印。

**12 条手写查询**（`src/queries.rs`，覆盖 2/3/4 字、整句片段、中英混排、`*` 前缀、含空格多词、负样本）：

| # | 查询 | 类型 | GT 段数 | 最短词字数 | trigram 可答 |
| --- | --- | --- | ---: | ---: | --- |
| Q01 | 记忆 | 2 字 | 51 | 2 | 否 |
| Q02 | 索引 | 2 字 | 66 | 2 | 否 |
| Q03 | 向量 | 2 字 | 47 | 2 | 否 |
| Q04 | 数据库 | 3 字 | 49 | 3 | 是 |
| Q05 | 对象库 | 3 字 | 11 | 3 | 是 |
| Q06 | 全文检索 | 4 字 | 2 | 4 | 是 |
| Q07 | 索引代际 | 4 字 | 17 | 4 | 是 |
| Q08 | 向量检索为暴力余弦扫描 | 整句片段（11 字） | 2 | 11 | 是 |
| Q09 | SQLite 数据库 | 中英混排 | 9 | 3 | 是 |
| Q10 | 数据库* | 前缀 `*` | 49 | 3 | 是 |
| Q11 | 索引 代际 | 含空格多词 | 23 | 2 | 否 |
| Q12 | 量子纠缠 | 负样本 | 0 | — | — |

**ground truth 怎么来的**（不依赖任何被测索引）：对每条查询，取「段落小写文本按 AND 包含查询全部
小写词（子串）」的段落集合 —— 即 `LIKE '%词%'` 语义，也正是 `src/infoworld/storage/search.py`
的匹配定义。负样本的 GT 为空集，因此「负样本在两条路径上都返回 0」是可断言的。

GT 在 Rust 里按该规则算出后，测试 `ground_truth_agrees_with_sql_like_on_the_real_corpus` 会用一次真实的
`SELECT id FROM docs WHERE body LIKE '%词%' …` 重算并逐条比对，确保「文档里写的规则」和「SQL 的 LIKE 语义」不会漂移。

**指标口径**：recall@5 / recall@10 / MRR@10 在 11 条正样本上做宏平均（负样本无召回可言，单独断言）。
`覆盖@400` = 把结果深度放宽到 400（等于现状 `repositories.py` 的 `headroom` 上限）时能返回的
GT 比例，用来区分「查不到」和「排得低」。查询延迟 = 每条 1 次预热 + 20 次计时取中位数，再对 12 条取平均。

> **recall@k 的上限是 `min(k, GT)/GT`**：Q02 的 GT 有 66 段，任何检索器 recall@10 最多 0.15。
> 所以主表里 recall 的绝对值偏小是分母造成的，同一查询下的**路径差值**才是信号；判断「能不能找到」请看覆盖列。

公平性说明：语料是仓库现有文档的全量（没有按查询挑选），查询是手写的形态覆盖（没有按结果调参），
没有伪造或裁剪 ground truth；下面所有数字都可由 `cargo test` 复现。

---

## 2. 对比数据表（SQLite 3.54.1，`rusqlite 0.43` + `bundled`，`cargo run --release`）

| 检索路径 | recall@5 | recall@10 | MRR@10 | 覆盖@400 | ≥3 字 recall@10 | <3 字 recall@10 | 建索引 ms | 索引体积 KiB | 查询中位数 µs | 负样本命中 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| unicode61 MATCH | 0.168 | 0.190 | 0.636 | **0.199** | 0.245 | 0.094 | 8.3 | 528.0 | 32.5 | 0 |
| trigram MATCH | 0.319 | 0.446 | 0.636 | **0.636** | **0.701** | 0.000 | 35.6 | 1244.0 | 107.2 | 0 |
| trigram(case_sensitive 0) MATCH | 0.319 | 0.446 | 0.636 | 0.636 | 0.701 | 0.000 | 34.6 | 1244.0 | 107.0 | 0 |
| trigram LIKE 兜底 | 0.364 | 0.536 | 1.000 | **1.000** | 0.701 | 0.249 | 35.6 | 1244.0 | 203.1 | 0 |
| 现状：原表 LIKE（无索引） | 0.364 | 0.536 | 1.000 | **1.000** | 0.701 | 0.249 | — | 320.0（原表） | 189.7 | 0 |

读法：

- **trigram MATCH 只答得出 ≥3 字的查询**：`≥3 字 recall@10 = 0.701` 是这 7 条查询各自
  `min(10,GT)/GT` 天花板的均值（即**全部命中，只是被深度 10 截断**，见下表的覆盖列）；`<3 字 = 0.000`。
- **unicode61 对中文基本不可用**：整段中文被切成一个 token（§4 词表实证），覆盖 19.9%。
  它只在这两种情况下命中：查询词恰好是一个**完整 token**（Q01/Q02/Q03 覆盖 6%/11%/23%），
  或加 `*` 后某个 token **以它开头**（Q10 覆盖 29%）；同 GT 的等值查询 Q04 是 0%，其余查询也是 0%。
  这说明「现状靠 LIKE 兜底」不是保守，而是必需。
- **LIKE 路径（原表 / trigram 表）召回相同**：同为子串语义，覆盖恒为 1.000；两者差别只在成本（§5）。
  它没有相关性排序，所以 66 段 GT 的 Q02 只拿回 10 段 —— recall@10 低是排序问题，不是漏检。
- **`trigram case_sensitive 0` 与默认 `trigram` 完全等价**（12 条查询命中/召回/MRR 逐条相等），
  因为 `case_sensitive 0` 就是 trigram 的默认值；显式写它没有副作用，但也没有收益。

### 每查询 recall@10

| # | 查询 | 类型 | GT 段数 | unicode61 MATCH | trigram MATCH | trigram(case 0) MATCH | trigram LIKE | 原表 LIKE |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Q01 | 记忆 | 2 字 | 51 | 0.06 | 0.00 | 0.00 | 0.20 | 0.20 |
| Q02 | 索引 | 2 字 | 66 | 0.11 | 0.00 | 0.00 | 0.15 | 0.15 |
| Q03 | 向量 | 2 字 | 47 | 0.21 | 0.00 | 0.00 | 0.21 | 0.21 |
| Q04 | 数据库 | 3 字 | 49 | 0.00 | 0.20 | 0.20 | 0.20 | 0.20 |
| Q05 | 对象库 | 3 字 | 11 | 0.27 | 0.91 | 0.91 | 0.91 | 0.91 |
| Q06 | 全文检索 | 4 字 | 2 | 0.00 | 1.00 | 1.00 | 1.00 | 1.00 |
| Q07 | 索引代际 | 4 字 | 17 | 0.24 | 0.59 | 0.59 | 0.59 | 0.59 |
| Q08 | 向量检索为暴力余弦扫描 | 整句片段 | 2 | 1.00 | 1.00 | 1.00 | 1.00 | 1.00 |
| Q09 | SQLite 数据库 | 中英混排 | 9 | 0.00 | 1.00 | 1.00 | 1.00 | 1.00 |
| Q10 | 数据库* | 前缀 `*` | 49 | 0.20 | 0.20 | 0.20 | 0.20 | 0.20 |
| Q11 | 索引 代际 | 含空格多词 | 23 | 0.00 | 0.00 | 0.00 | 0.43 | 0.43 |
| Q12 | 量子纠缠 | 负样本 | 0 | 0.00 | 0.00 | 0.00 | 0.00 | 0.00 |

注：同一查询下 trigram MATCH / trigram LIKE / 原表 LIKE 的 recall 相等是**构造性结论**——三条路径
返回的每一行都必然是子串命中（GT 定义），差别只在能否命中以及排序。Q08 让 unicode61 拿到 1.00，
只能说明该 11 字短语在原文里恰好是一个完整的 unicode61 token（否则它不可能命中）——这是偶然，不是能力。

### 每查询覆盖（深度 400，判断「能不能找到」）

| # | 查询 | GT 段数 | unicode61 MATCH | trigram MATCH | trigram LIKE | 原表 LIKE |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| Q01 | 记忆（2 字） | 51 | 0.06 | **0.00** | 1.00 | 1.00 |
| Q02 | 索引（2 字） | 66 | 0.11 | **0.00** | 1.00 | 1.00 |
| Q03 | 向量（2 字） | 47 | 0.23 | **0.00** | 1.00 | 1.00 |
| Q04 | 数据库（3 字） | 49 | 0.00 | **1.00** | 1.00 | 1.00 |
| Q05 | 对象库（3 字） | 11 | 0.27 | **1.00** | 1.00 | 1.00 |
| Q06 | 全文检索（4 字） | 2 | 0.00 | **1.00** | 1.00 | 1.00 |
| Q07 | 索引代际（4 字） | 17 | 0.24 | **1.00** | 1.00 | 1.00 |
| Q08 | 整句片段（11 字） | 2 | 1.00 | **1.00** | 1.00 | 1.00 |
| Q09 | SQLite 数据库 | 9 | 0.00 | **1.00** | 1.00 | 1.00 |
| Q10 | 数据库* | 49 | 0.29 | **1.00** | 1.00 | 1.00 |
| Q11 | 索引 代际（2 字） | 23 | 0.00 | **0.00** | 1.00 | 1.00 |
| Q12 | 量子纠缠（负样本） | 0 | 0.00 | 0.00 | 0.00 | 0.00 |

### 每查询延迟（中位数 µs）

| # | 查询 | unicode61 MATCH | trigram MATCH | trigram(case 0) MATCH | trigram LIKE | 原表 LIKE |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| Q01 | 记忆（2 字） | 30.0 | 18.9 | 18.7 | 362.7 | 138.9 |
| Q02 | 索引（2 字） | 31.9 | 18.9 | 18.6 | 370.3 | 88.0 |
| Q03 | 向量（2 字） | 35.0 | 18.8 | 18.7 | 369.8 | 92.5 |
| Q04 | 数据库（3 字） | 22.3 | 103.2 | 100.1 | 115.6 | 95.0 |
| Q05 | 对象库（3 字） | 29.3 | 79.6 | 78.3 | 75.1 | 219.5 |
| Q06 | 全文检索（4 字） | 22.3 | 108.8 | 105.7 | 83.6 | 334.0 |
| Q07 | 索引代际（4 字） | 29.8 | 118.5 | 117.6 | 104.2 | 132.8 |
| Q08 | 整句片段（11 字） | 28.4 | 337.9 | 345.5 | 202.8 | 333.6 |
| Q09 | SQLite 数据库 | 24.2 | 218.8 | 218.9 | 156.8 | 267.6 |
| Q10 | 数据库* | 89.2 | 196.0 | 196.1 | 114.6 | 95.1 |
| Q11 | 索引 代际（2 字） | 24.6 | 19.0 | 19.2 | 422.6 | 142.8 |
| Q12 | 量子纠缠（负样本） | 22.5 | 47.8 | 48.0 | 59.6 | 334.8 |

472 段的规模下这些数字都在几十~几百微秒，**相对关系**有意义、绝对值不能外推（见 §7）：
trigram MATCH 因为要交叠多个 3-gram 倒排，比 unicode61 的精确 token 查表慢约 3–5 倍（查询越长越慢）；
2 字查询在 trigram 表上做 LIKE 会走虚拟表全扫，比直接扫原表还慢 2.6–4.2 倍。

---

## 3. 2 字中文查询：明确结论与 workaround

**结论：`trigram` 对 < 3 个字符的查询恒返回空集，且不报错（静默失败）。** 这是 tokenizer 语义
（3 字符窗口）决定的，不是配置问题；1 字、2 字、2 字前缀 `"记忆"*` 一律 0 行。

| # | 查询 | unicode61 MATCH | trigram MATCH | trigram LIKE | 原表 LIKE | ground truth |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| Q01 | 记忆 | 3（恰好是独立 token） | **0** | 10 | 10 | 51 |
| Q02 | 索引 | 7 | **0** | 10 | 10 | 66 |
| Q03 | 向量 | 10 | **0** | 10 | 10 | 47 |
| Q11 | 索引 代际 | 0 | **0** | 10 | 10 | 23 |

测试里另有独立的 3 行小库断言：`MATCH '"记忆"'` → 0 行、`MATCH '"记"'` → 0 行、
`MATCH '"记忆"'*` → 0 行、`MATCH '"数据库"'` → 1 行、`MATCH '"数据库"'*` → 1 行、
`LIKE '%记忆%'` → 命中；且 MATCH 不抛错。

**workaround（就是 M1 要落地的规则）**：**按查询词长度在构造阶段分流，而不是靠结果为空再兜底**
（空结果无法区分「没有匹配」和「tokenizer 不支持」）：

```text
terms = tokenize(query)                       // 现状 search.py 的 tokenize_search_query
if terms 非空 && 每个 term 的字符数 >= 3:  → FTS5 MATCH（引号包裹、AND 连接）
else:                                      → LIKE '%term%'（AND 连接，跑在 chunks 原表上）
```

- 阈值是 **3 个字符（Unicode 标量值，不是字节）**；中英混排按同一规则：`SQLite 数据库` 两个词都 ≥3 → 走 MATCH
  （实测 recall@10 = 1.00），`索引 代际` 两个词都 <3 → 走 LIKE（实测 0.43，等于其天花板）。
- 不要用「MATCH 查不到就改 LIKE」的二次兜底：那会把「真的没有这条知识」也变成一次全表扫描，
  并且让 hybrid 的 `degraded` 语义变脏（§9 第 6 条）。
- 不要对 2 字查询加 `*` 前缀补救：`"记忆"*` 在 trigram 上同样是 0 行（已实测、已断言）。
- 1–2 字符的英文查询（`AI`、`UI`）同样落到 LIKE，规则一致。

---

## 4. `EXPLAIN QUERY PLAN` 与选项实证

| 形状 | `EXPLAIN QUERY PLAN` | 含义 |
| --- | --- | --- |
| `fts_tri MATCH ?` | `SCAN fts_tri VIRTUAL TABLE INDEX 0:M1` | MATCH 用倒排 |
| `fts_uni MATCH ?` | `SCAN fts_uni VIRTUAL TABLE INDEX 0:M1` | 同上 |
| `fts_tri.body LIKE ?` | `SCAN fts_tri VIRTUAL TABLE INDEX 0:L0` | **LIKE 优化生效**（`L0` = LIKE 约束） |
| `fts_tri.body LIKE ? ESCAPE '\'` | `SCAN fts_tri VIRTUAL TABLE INDEX 0:` | **加 ESCAPE 后退化为全扫** |
| `fts_uni.body LIKE ?` | `SCAN fts_uni VIRTUAL TABLE INDEX 0:` | unicode61 无 LIKE 加速 |
| `docs.body LIKE ?` | `SCAN docs` | 原表全扫（现状） |

两个必须记住的边界：

1. **LIKE 加速只对 ≥3 字符的模式有效**。计划串对 2 字和 3 字模式是同一个 `0:L0`，但 2 字模式
   没有可用的 3-gram 前缀，执行时退化为整表扫描 —— 用 20k 行实测（§5）：`%索引代际%` 2.8 ms，
   `%数据库%` 6.2 ms，而 `%记忆%`（2 字）22.1 ms ≈ 原表全扫 18.8 ms。
2. **`ESCAPE` 子句会关闭该优化**。现状 Python 的 LIKE 一律带 `ESCAPE '\'`；如果 M1 把 LIKE 指向
   FTS 表，这一条会让加速完全失效（§5：23.8 ms vs 2.8 ms）。只有查询词真的含有 `%`/`_`/`\` 时才需要 ESCAPE。

选项实证（`tests/s6_fts5.rs` 里逐条断言）：

- `trigram`、`trigram case_sensitive 0`、`trigram case_sensitive 1`、`trigram remove_diacritics 1`
  都能建表；`trigram bogus_option 1`、`trigram case_sensitive`（缺值）、`trigram detail=full`
  会在建表时报错 —— 说明参数名 `case_sensitive` 正确，且 `detail` 是表级选项、不能写进 `tokenize`。
- `trigram case_sensitive 1` 实测生效：小写查询 `sqlite` 在默认表命中 **29** 段，
  在 `case_sensitive 1` 表只命中 **4** 段（大写 `SQLite` 在语料里出现 25 次、小写 4 次）。
- `case_sensitive 0` 是默认值：显式写法与默认 `trigram` 在 12 条查询上逐条完全一致（测试断言）。
- 现状 DDL 的 `unicode61 remove_diacritics 2` 与本 spike 的 `unicode61` 在 12 条查询上命中集合完全一致
  —— 中文检索不受影响，可以放心沿用现状写法。
- `snippet(fts, 0, '[', ']', '…', 8)` 在 trigram 表上可用且高亮正确（`[数据库]迁移器把 FT…`），
  M1 现成的 snippet 构造不需要改。

`fts5vocab` 词表实证（同一句「记忆系统采用事件溯源，索引代际用于回滚。」）：

```text
unicode61 : "记忆系统采用事件溯源"  "索引代际用于回滚"          ← 整段一个 token，2 字查询永远匹配不到
trigram   : "记忆系" "忆系统" "索引代" "引代际" "，索引" …      ← 3 字窗口，按 3-gram 交叠匹配
```

---

## 5. LIKE 加速验证（真实段落复制到 20,000 行，只测延迟、不参与召回）

| LIKE 模式 | 命中行 | trigram 表 `LIKE ?` µs | trigram 表 `LIKE ? ESCAPE` µs | 原表 `LIKE ?` µs |
| --- | ---: | ---: | ---: | ---: |
| `%索引代际%`（4 字，选择性 3.6%） | 721 | **2,846** | 23,756 | 20,482 |
| `%数据库%`（3 字） | 2,076 | **6,167** | 22,880 | 19,815 |
| `%记忆%`（2 字） | 2,151 | 22,131 | 22,564 | 18,849 |
| `%量子纠缠%`（0 命中） | 0 | **57** | 23,809 | 20,654 |

结论：**trigram 的 LIKE 优化确实走索引**（0 命中时 57 µs vs 全扫 20.7 ms，约 362×；选择性 3.6% 时约 7×），
但有两个前提：模式 ≥3 字符、查询里没有 `ESCAPE`；2 字模式拿不到任何好处，反而因虚拟表开销更慢（1.15×）。

---

## 6. 对 `iw-storage` M1 的实现建议

### 6.1 DDL（沿用现有表形，只换 tokenizer）

```sql
-- chunks_fts：投影列 UNINDEXED，正文列用 trigram
CREATE VIRTUAL TABLE chunks_fts USING fts5(
    chunk_id UNINDEXED,
    item_id UNINDEXED,
    generation UNINDEXED,
    title,
    body,
    tokenize = 'trigram'          -- 不要写 case_sensitive 0：那是默认值，加了也无害但无意义
);
CREATE VIRTUAL TABLE documents_fts USING fts5(
    document_id UNINDEXED,
    item_id UNINDEXED,
    title,
    body,
    tokenize = 'trigram'
);
```

- 保持 `detail=full`（默认）：BM25、`snippet()`、短语查询都依赖它；`detail` 是表级选项，写进
  `tokenize` 会直接报 parse error（已实测）。
- 写入侧沿用「先写 `chunks` 再写 `chunks_fts`，同一事务」，并把 `generation` 作为 UNINDEXED 列冗余存储，
  查询时仍以 `chunks.generation = ?active` 过滤（§9 第 4 条：只读 active 代际，保留一代回滚）。
- 索引体积预算：本语料上 trigram 是原文的 **3.9×**（1244 KiB / 320 KiB），是 unicode61 的 **2.4×**；
  建索引耗时约为 unicode61 的 **4.3×**（35.6 ms vs 8.3 ms，472 段）。M1 的 `index_generations` 记 chunk 数时
  顺手把 FTS 页数也记进 `app_metadata`，方便后续体检。

### 6.2 查询构造（照搬现状结构，只改 tokenizer 判定）

```rust
// 1) 分词：沿用 build_fts_match 的「引号包裹 + AND」规则，用户输入永远不拼进 SQL
// 2) 分流（唯一新增逻辑）
let use_match = !terms.is_empty() && terms.iter().all(|t| t.chars().count() >= 3);

let sql = if use_match {
    // MATCH 路径：排序用 bm25，深度按 headroom 取
    "SELECT c.id, snippet(chunks_fts, 4, '[', ']', '…', 24), bm25(chunks_fts)
       FROM chunks_fts
       JOIN chunks c ON c.id = chunks_fts.chunk_id
       JOIN documents d ON d.id = c.document_id
       JOIN items i ON i.id = c.item_id
      WHERE chunks_fts MATCH ?1 AND c.generation = ?2
            AND d.revision = i.current_revision AND i.deleted_at IS NULL
      ORDER BY bm25(chunks_fts) ASC, i.updated_at DESC, c.id ASC
      LIMIT ?3"
} else {
    // LIKE 路径：跑在 chunks 原表上（不要跑在 FTS 表上）
    // 词里没有 % _ \ 时不要加 ESCAPE，为将来把 LIKE 指向 FTS 表留出加速空间
    "SELECT c.id, substr(c.content, 1, 180)
       FROM chunks c
       JOIN documents d ON d.id = c.document_id
       JOIN items i ON i.id = c.item_id
      WHERE c.generation = ?1
            AND (c.content LIKE ?2 AND c.content LIKE ?3 /* … 每个词一个 */)
      ORDER BY i.updated_at DESC, c.ordinal ASC, c.id ASC
      LIMIT ?n"
};
```

要点：

1. **阈值 = 3 个字符**，用 `chars().count()` 而不是 `len()`（后者是字节数，中文会算成 3 字节/字）。
2. MATCH 表达式用**引号包裹每个词再 AND**（现状 `build_fts_match` 的做法）；trigram 下引号短语语义就是
   子串包含，实测与 LIKE 的命中集合一致（覆盖 1.000）。不要给每个词自动加 `*`。
3. LIKE 兜底**必须带 `c.generation = ?`**，否则会把旧代际的 chunk 也扫进来（§9 第 4 条）。
4. LIKE 词里含 `%`/`_`/`\` 时才拼 `ESCAPE '\'`；否则省掉它（真实用户输入里几乎没有这三个字符）。
   注意配对关系：**加了 ESCAPE 就必须用转义过的模式，不加 ESCAPE 就绝不能预先转义**（`\%` 在没有
   ESCAPE 时匹配的是字面反斜杠）。本 spike 用 `like_pattern` / `like_pattern_escaped` 两个函数把这两条路
   分开，并在测试里断言 12 条查询的词都不含这三个字符，避免静默错配。
5. `<3 字` 走 LIKE **不算降级**：hybrid 的 `degraded` 只表达「向量通道不可用/索引不完整」（§9 第 6 条），
   短词兜底是正常路径，不要写 `degraded_reason`。
6. 排序：MATCH 用 `bm25`；LIKE 无相关性排序，沿用现状的 `updated_at DESC`。若后续要提升短词排序，
   可在应用层按命中词数/出现次数做轻量打分，不要为此引入第二套索引。

### 6.3 需要同步调整的现状代码

- `src/infoworld/storage/database.py` 的 `_create_fts` 已经是「先试 trigram，失败退 unicode61」，
  Rust 侧不需要退化逻辑（bundled SQLite 3.54.1 一定支持 trigram），M1 的 `user_version=1` 迁移里
  直接写死 `tokenize='trigram'`，不要留下运行时探测分支。
- `src/infoworld/storage/search.py::should_use_fts` 的规则已经是 `all(len(token) >= 3)`，
  与本文结论一致 —— 迁移时把它翻成 Rust 的 `terms.iter().all(|t| t.chars().count() >= 3)` 即可，
  同时把「`unicode61` 就永不走 FTS」的 CJK 分支删掉。
- `src/infoworld/rag/hybrid.py` 的 RRF 融合、`degraded` 语义不受 tokenizer 影响，照搬即可。

### 6.4 可选后续（不在 S6 结论内）

若 2 字查询的 LIKE 全扫在万级 chunk 上成为瓶颈（20k 行实测 22.6 ms），可以给 `chunks_fts` 增加一列
「预分词文本」（CJK 单字 + 二元组以空格分隔）用 `unicode61` 建索引，把 2 字查询也变成 MATCH；
代价是写入侧预处理和约 1 份额外索引体积。S6 没有验证这条路，不建议在 M1 一次性做完。

---

## 7. 风险与未验证项

| 风险 | 说明 / 缓解 |
| --- | --- |
| 语料规模小 | 472 段 / 125 K 字，延迟只有量级参考；5 万 chunk 必须重测（LIKE 全扫是 O(n)）。复制到 20k 行的实验只测了 LIKE 加速，不是生产规模。 |
| 索引体积 3.9× | trigram 索引是原文的 3.9 倍；大库需把 FTS 体积纳入磁盘预算与备份成本。 |
| BM25 语义 | bm25 建立在 3-gram 词频上，长文档与重复短语会被高估；本 spike 的 GT 是「子串全集」，所有命中都相关，所以 MRR 恒为 1.0，**没有测出相关性排序质量**。M1 之后需要一组带相关性标注的评测集。 |
| 2 字查询永远是 LIKE | 中文最常见的查询长度落在无索引路径上；万级 chunk 时是主要延迟来源（§6.4 备选方案）。 |
| 依赖 SQLite ≥ 3.34 | bundled 3.54.1 满足；若哪天改成链接系统 SQLite，需要在启动时断言 `sqlite_version()` 与 `trigram` 可用（`CREATE VIRTUAL TABLE … tokenize='trigram'` 失败即报错）。 |
| ESCAPE / 短模式静默退化 | LIKE 加速的三个前提（detail=full、无 ESCAPE、模式 ≥3 字）任一不满足都**静默**变全扫；建议 M1 在测试里固化 `EXPLAIN QUERY PLAN` 含 `0:L0` 的断言。 |
| 未验证 | 短语/NEAR 查询；`bm25` 列权重；`detail=none`/`columnsize=0` 的体积权衡；WAL + 并发读下的构建耗时；真实 chunk 文本（含标题、JSON 元数据、代码块）的召回；DPAPI/ACL 等与 S6 无关的项。 |

---

## 8. 复现

```powershell
$env:CARGO_HOME="E:\Project\InfoWorld-toolchain\cargo"
$env:RUSTUP_HOME="E:\Project\InfoWorld-toolchain\rustup"
$env:PATH="E:\Project\InfoWorld-toolchain\cargo\bin;$env:PATH"

cd spikes\s6-fts5
cargo test                                  # 13 个验收测试 + 7 个单测（加 -- --nocapture 看完整输出）
cargo clippy --all-targets -- -D warnings
cargo run --release                         # 打印本文件里的全部表格
```

- 语料现场抽取，**不提交**；SQLite 临时库写在 `spikes/s6-fts5/target/scratch/`（已 gitignore）。
- `cargo test` 会把完整 Markdown 报告写到 `target/s6-report.md`，并打印段落数、来源文件清单。
- 确定性：段落集合、id、ground truth、语料指纹、建表体积、召回/覆盖全部可复现；只有「建索引 ms / 查询 µs」
  会随机器负载波动（本文件是 `cargo run --release` 的一次输出；复核时同一台机器上建索引耗时漂移约 2×
  —— 8.3→18.6 ms、35.6→56.9 ms —— 查询耗时漂移约 25%）。索引体积在一个只含 `docs` + 单个 FTS 表的
  独立库里用 `dbstat` 统计，避免页复用带来的 ±8 KiB 抖动；召回/覆盖/体积三列在同一语料指纹下逐位一致。
- 语料是活文档：`docs/**/*.md` 在开发期间会被其他工作流修改，因此报告与 README 都记录语料指纹
  （本文件对应 `4d760ab1638b55dc`，472 段）。指纹变了他就是新语料，召回/覆盖应重新生成，不要沿用旧数字。
- 环境说明：本机 MSVC 14.44 在 `-Z7` 下编译 sqlite3 amalgamation 会报
  `D8050: cannot execute c1.dll`，因此 `Cargo.toml` 给 `libsqlite3-sys` 单独关掉 debug 信息并对 C 代码开 `-O3`
  （见该文件注释）。这只影响构建，不影响任何测量语义；spike 不在根 workspace 内，改动不外溢。
- 依赖版本显式固定（`rusqlite 0.43` + `bundled`、`tempfile 3`），没有用 `workspace = true`。

## 9. 文件清单

| 文件 | 作用 |
| --- | --- |
| `Cargo.toml` | 独立 crate（空 `[workspace]`），显式依赖版本 |
| `src/lib.rs` | 仓库根/临时目录定位 |
| `src/corpus.rs` | 文档→中文段落的确定性抽取 + 语料指纹（含 4 个单测） |
| `src/queries.rs` | 12 条查询、GT 定义、形态覆盖（含 3 个单测） |
| `src/bench.rs` | 建表、5 条检索路径、指标、计划证据、20k 行 LIKE 加速实验 |
| `src/report.rs` | Markdown 表格渲染 |
| `src/main.rs` | `cargo run` 打印完整报告 |
| `tests/s6_fts5.rs` | 13 个验收断言（版本/建表/选项校验/词表/GT 复核/2 字/计划/负样本/召回/语料/大小写/snippet/加速） |
