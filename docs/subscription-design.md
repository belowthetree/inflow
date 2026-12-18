# 信息流 · inflow 订阅自动收入设计方案

> 状态：Phase 1（Feed/OPML）、Phase 2（IMAP 只读邮件）、Phase 3（AI 定期订阅简报）与 Phase 4（网页变化监控 / 本机 Maildir）已实现并验收；OAuth2 现代邮箱与 JMAP 仍按产品决策继续延后（2026-12-19）
> 覆盖能力：新闻/博客/Newsletter 订阅（RSS 2.0 / Atom 1.0 / RSS 1.0 / JSON Feed 1.1 / OPML 2.0）、邮件只读订阅（IMAP4rev1 + 应用专用密码/授权码，继续延后 OAuth2 登录）、AI 定期订阅简报（每日/每周定时汇总、`untrusted_data` 隔离、严格隐私/云策略门控、`[k]` / `inflow://item/<uuid>` clickable provenance 与本地抽取降级）、无 RSS 网页变更监控（CSS 选择器范围与行级 Diff）及本机 Maildir / `.eml` 目录只读订阅（`SCHEMA_VERSION = 17`）；后续扩展（OAuth2 PKCE、JMAP）
> 实施顺序：Phase 1 底座与 Feed/OPML 闭环 → Phase 2 邮件 IMAP 只读订阅 → Phase 3 AI 定期订阅简报 → Phase 4 网页监控与本地 Maildir 连接器
> 约束前提：SQLite 升至 `SCHEMA_VERSION = 17`（包含 `subscriptions` / `subscription_items` / `subscription_runs` 及 Phase 3 `subscription_digests` / `subscription_digest_runs` 5 张表，v17 扩展 `subscriptions.kind` CHECK 加入 `'local_maildir'` 而不改动 `jobs` 表约束）、零常驻 sidecar、零新增第三方 Rust/npm 运行时依赖、所有订阅及简报严格遵守 `private ⇒ local_only` 与 `secret` 隔离、凭证仅加密存盘于 `SecretFile`、遵守 [`no_legacy_core.rs`](../desktop/src-tauri/tests/no_legacy_core.rs) / [`commandContract.test.ts`](../desktop/src/bridge/commandContract.test.ts) / [`check-i18n.mjs`](../scripts/check-i18n.mjs) 门禁

---

## 1. 目标、已确认决策与仓库基线

### 1.1 目标与已确认产品决策

为**信息流（inflow）**增加统一的外部信息订阅机制：用户只需添加**新闻/博客/Newsletter 订阅源**或配置**只读邮箱接收规则**，桌面端便在后台按计划、低功耗地增量拉取更新，自动去重并转化为本地标准 `Item` 收入信息库，直接进入既有的 FTS5 全文索引、向量嵌入、五阶段 AI 语义分类/关联/叙事流水线与 Agent 问答。

实施前已与用户确认以下四项核心决策：

1. **按分阶段路线图实施（Phase 1–4）**：先交付通用订阅底座 + 新闻/RSS/Atom/JSON Feed/OPML 全链路闭环（Phase 1），紧接着交付基于 IMAP 的邮件只读订阅（Phase 2），再按需扩展 OAuth2 与智能简报（Phase 3）以及网页区域监控/JMAP/Maildir 等连接器（Phase 4）。
2. **先不做 OAuth2 浏览器登录**：Phase 1–2 不引入第三方 OAuth2 桌面授权流与 Client ID 申请；Phase 2 邮件订阅采用 **IMAP + 账号/应用专用密码（授权码）** 与主流邮箱预设，覆盖 QQ 邮箱、163/126、iCloud、Fastmail、自建 Dovecot/Postfix、企业邮箱与开启两步验证的 Gmail；Gmail/Outlook 无应用密码场景留待 Phase 3 以 OAuth2 PKCE 补齐。
3. **新订阅默认允许云端处理（`Normal + CloudAllowed`）**：无论是新闻源还是邮件订阅，新建时的缺省安全与云端策略均为 **`security_level = normal`、`cloud_policy = cloud_allowed`**，使自动收入的新闻与邮件直接享受 AI 分类、摘要、关键词提取、关系图谱与叙事串联；同时每个订阅均支持单独切换为 **`normal + local_only`**（仅本地解析/本地检索）或 **`private + local_only`**（严格遵守既有红线 `private ⇒ local_only`）。
4. **先文档落盘再实施**：本方案在 [`docs/subscription-design.md`](./subscription-design.md) 定稿并在 [`docs/README.md`](./README.md) 登记后，再按 Phase 逐阶段编码与验收，跨层契约变更将在实施阶段同步更新 [`desktop-contract.md`](./desktop-contract.md) 与对应模块文档。

### 1.2 必须尊重的仓库现状与复用基线

| 编号 | 现状事实 / 可复用能力 | 仓库位置 | 对本方案的约束与利用方式 |
| --- | --- | --- | --- |
| 1 | 已有 XML/HTML/HTTP/TLS/编码/哈希核心依赖 | [`Cargo.toml`](../Cargo.toml#L22-L64) | 仓内已固定 `quick-xml`（0.42）、`scraper`（0.25）、`reqwest`（0.13 + `rustls-no-provider`）、`rustls`（`ring`，零 OpenSSL）、`encoding_rs`（0.8）、`sha2`、`chrono`、`uuid`。**Phase 1 可完全基于既有依赖落地，零新增第三方 Rust/npm crate**。 |
| 2 | 数据库当前 `SCHEMA_VERSION = 14`，`jobs.subject_type` 仅允许 `'item' \| 'memory_global'` | [`schema.rs`](../crates/inflow-storage/src/schema.rs#L27)、[`schema.rs#L1293`](../crates/inflow-storage/src/schema.rs#L1293) | 不把周期拉取调度强行塞入一次性 `jobs` 表；在 `schema v15` 新增 `subscriptions` / `subscription_items` / `subscription_runs` 三张表承载配置、游标、去重台账与同步历史，拉取出的每条新内容仍入队标准 `fetch_webpage` / `parse_document` / `embed_document` / `process_pipeline` 任务。 |
| 3 | 已有跨平台加密凭据文件 `secrets.json` | [`secrets.rs`](../crates/inflow-storage/src/secrets.rs) | 订阅凭证（IMAP 密码/应用密码、可选 HTTP Bearer Token/Cookie 等）与大模型密钥一样存入 `SecretFile`（Windows DPAPI / macOS Keychain / POSIX `0600`），**绝不写入 SQLite**。 |
| 4 | 已有抗 SSRF & 防 DNS 重绑定网页抓取引擎 | [`webpage.rs`](../crates/inflow-core/src/webpage.rs#L149-L250) | `webpage.rs` 集成 `resolve_and_validate_fetch_target` + 每跳 `resolve_to_addrs` 绑定。通过**依赖倒置**：在 `inflow-subscriptions` 定义 `SubscriptionHttpTransport` Trait 与 `FetchNetworkPolicy`，在 `inflow-core` 基于统一的 SSRF/DNS 固定核心实现并注入（避免循环依赖，详见 §2.1、§4.1 与 §4.2）；`full_article` 模式下通过显式强制抓取键前缀入队既有 `FetchWebpageHandler`。 |
| 5 | 已有电源监听与 `WorkerWakeup` 事件唤醒 | [`watch/platform.rs`](../crates/inflow-core/src/watch/platform.rs)、[`watch/service.rs`](../crates/inflow-core/src/watch/service.rs) | `SubscriptionService` 与 `WatchService` 共用 `PowerMonitor`（AC/电池/省电档位与休眠唤醒监听）、`EcoQosGuard` 与 `WorkerWakeup`，实现低电量自动延长间隔/EcoSaver 暂停与前台交互让路。 |
| 6 | 契约冻结 124 command + 静态守卫 + i18n 守卫 | [`no_legacy_core.rs`](../desktop/src-tauri/tests/no_legacy_core.rs)、[`commandContract.test.ts`](../desktop/src/bridge/commandContract.test.ts)、[`check-i18n.mjs`](../scripts/check-i18n.mjs) | 新增桌面命令必须同步四清单（`lib.rs`、`commands/**`、`TauriDesktopBridge.ts`、`desktop-contract.md` §3）与 `no_legacy_core.rs` 阻塞池规则；所有桌面文案须走 `zh-CN`/`en` 词库且零未豁免中文硬编码。 |

### 1.3 订阅系统端到端数据流

```mermaid
flowchart LR
  UI["桌面 UI / CLI"] --> Core["IwCore (inflow-core)"]
  Core --> Svc["SubscriptionService (最小堆调度 + PowerMonitor)"]
  Svc --> Conn["SubscriptionConnector Trait"]
  Conn --> Feed["FeedConnector (RSS/Atom/JSON + 自动发现)"]
  Conn --> Mail["EmailImapConnector (Phase 2: IMAPS 只读 + MIME)"]
  Feed --> NetPort["SubscriptionHttpTransport Trait (注入自 inflow-core)"]
  NetPort --> TransportCore["统一 SSRF / DNS 固定 / FetchNetworkPolicy"]
  Mail --> Sec["SecretFile (DPAPI / Keychain)"]
  Svc --> Ingest["统一入库事务 (三层去重 + items/sources/documents + jobs)"]
  Ingest --> DB["SQLite v15 (subscriptions / items / jobs)"]
  Ingest --> Wake["WorkerWakeup -> WorkerPool (强制抓全文/解析/嵌入/五阶段流水线)"]
  Ingest --> Ev["library:mutated + 静默摘要提示"]
```

---

## 2. 总体架构与 Crate 边界

### 2.1 新增独立 Crate：`crates/inflow-subscriptions/`

根目录 [`Cargo.toml`](../Cargo.toml#L12) 通过 `members = ["crates/*"]` 自动纳管新 crate，严格维持单向依赖：

```text
inflow-domain ← inflow-storage ← inflow-subscriptions ← inflow-core
```

- `inflow-domain`：仅承载共享枚举（如 `ItemType::Email`）、订阅领域限幅（`limits.rs`）与稳定 `ErrorCode`。
- `inflow-storage`：承载 schema v15 表定义与迁移（`subscriptions` / `subscription_items` / `subscription_runs`）、纯 SQL 仓储原语与 `SecretFile` 订阅密钥槽位。
- `inflow-subscriptions`：**协议与连接器实现层**，不持有数据库连接池生命周期，也不直接引用 `inflow-core` 或 `reqwest`，仅提供：
  - `SubscriptionHttpTransport` Trait、`FetchNetworkPolicy`（`PublicOnly` / `AllowPrivateNoMetadata`）、`HttpFetchRequest` 与 `HttpFetchOutcome`（定义在 `src/transport.rs`，采用**依赖倒置**由 `inflow-core` 注入，彻底杜绝双向依赖并支持纯内存 HTTP 桩单测）；
  - `SubscriptionConnector` 抽象与 `FetchedEntry` / `SyncCursor` / `DiscoveredFeed` / `FilterRules` 值对象；
  - `FeedConnector`（RSS 2.0 / Atom 1.0 / RSS 1.0 / JSON Feed 1.1 / OPML 2.0 / 网站自动发现，持有 `Arc<dyn SubscriptionHttpTransport>`）；
  - `EmailImapConnector`（Phase 2：IMAP4rev1 只读同步、MIME 解码、邮件过滤与安全清洗）；
  - `html_sanitize` / `dedup` / `scheduler_policy` 等纯业务逻辑（便于离线单元测试与独立 fuzz/集成测试）。
- `inflow-core`：**唯一编排与门面层**，基于 [`webpage.rs`](../crates/inflow-core/src/webpage.rs) 统一的 SSRF + 每跳 DNS 固定核心实现 `SubscriptionHttpTransport` 并注入 `FeedConnector`；新增 `crates/inflow-core/src/subscriptions/`（含 `service.rs` 后台调度运行时、`ingest.rs` 统一入库事务与 `facade.rs` 公开用例）、扩展 `dto.rs` 与 `ts-rs` 导出，并与 `WatchService` 共用 `PowerMonitor` / `WorkerWakeup`。
- **绝不依赖 `inflow-jobs` 到 `inflow-subscriptions`**：调度线程完全位于 `inflow-core`，入库事务只通过 `JobQueue::enqueue_in` 入队既有的条目任务。

### 2.2 为什么独立于 `watch_targets` 与 `jobs` 表

| 组件 | 现有职责 | 订阅为何不直接复用其表结构 | 复用方式 |
| --- | --- | --- | --- |
| [`watch_targets`](../crates/inflow-storage/src/schema.rs#L520) | 一对一绑定**单个本地已存在文件/文件夹条目**的路径监控（`item_id PRIMARY KEY`） | 订阅是“一对多生成器”——1 个 RSS/IMAP 源会持续产出成百上千条独立 `Item` | **复用运行期机制**（`PowerMonitor`、`EcoQosGuard`、`WorkerWakeup`），不复用表 |
| [`jobs`](../crates/inflow-storage/src/schema.rs#L1267) | 一次性工作队列，受 `subject_type IN ('item', 'memory_global')` 约束，靠幂等键去重 | 订阅需要**永久周期唤醒、持久化协议游标（ETag/UIDVALIDITY）及退避熔断状态**，且用户可能同时存在多个周期源 | **下游复用**：拉取到的每条有效内容照常入队 `fetch_webpage` / `parse_document` / `embed_document` / `process_pipeline` |

---

## 3. 数据模型、SQLite Schema v15 与去重台账

### 3.1 领域枚举与限幅扩展

1. **枚举扩展**（[`crates/inflow-domain/src/enums.rs`](../crates/inflow-domain/src/enums.rs)）：
   - `ItemType`（Phase 2 随邮件连接器启用，或 Phase 1 同步注册映射）：新增 **`Email => "email"`**；新闻/Newsletter 条目使用既有的 **`Webpage => "webpage"`**（含明确原文 URL）或 **`Note => "note"`**（无外部 URL 的纯 Feed 正文）。
   - `SourceKind` **保持现有 4 枚举不变**（`Text` / `File` / `Folder` / `Url`）：
     - 新闻/文章条目的 `sources.kind = 'url'`，存储规范化原文 URL（无原文 URL 时退化为 `Text`）；
     - 邮件条目的 `sources.kind = 'text'`，在 `sources.uri_or_path` 写入内部唯一标识 `email:<subscription_id>/<message_key>`（`core.rs::item_source` 过滤掉该前缀，不把内部合成串暴露给 `ItemSource.location`，与现有 `inline-image:` 处理方式完全一致，详见 [`core.rs#L3624-L3625`](../crates/inflow-core/src/core.rs#L3624-L3625)）。
   - `ItemSource.labelKind`（[`core.rs#L3644-L3656`](../crates/inflow-core/src/core.rs#L3644-L3656) 与 [`catalogText.ts#L301`](../desktop/src/i18n/catalogText.ts#L301)）：新增 `"subscription_feed"` 与 `"subscription_email"` 识别分支；当有具体订阅源名称（如 `"Hacker News"`、`"个人邮箱 / Newsletters"`）时优先显示源名称并设置 `source_app = "subscription_feed"` / `"subscription_email"`。
2. **领域限幅**（[`crates/inflow-domain/src/limits.rs`](../crates/inflow-domain/src/limits.rs)）：
   - `MIN_SUBSCRIPTION_POLL_SEC: u32 = 300`（5 分钟硬下限，防滥用）；
   - `DEFAULT_FEED_POLL_SEC: u32 = 1800`（Feed 默认 30 分钟）；
   - `DEFAULT_EMAIL_POLL_SEC: u32 = 600`（邮件默认 10 分钟）；
   - `MAX_FEED_BYTES: usize = 5 * 1024 * 1024`（单次 Feed XML/JSON 响应上限 5 MiB）；
   - `MAX_EMAIL_MESSAGE_BYTES: usize = 25 * 1024 * 1024`（单封 RFC 5322 原始邮件最大下载字节）；
   - `MAX_EMAIL_ATTACHMENTS_PER_MESSAGE: usize = 10`（每封邮件最多保存附件数，单附件复用 `MAX_IMAGE_INPUT_BYTES` / 文档解析限幅）；
   - `MAX_SUBSCRIPTION_INITIAL_ITEMS: u32 = 50` / `DEFAULT_SUBSCRIPTION_INITIAL_ITEMS: u32 = 20`（Feed）/ `DEFAULT_EMAIL_INITIAL_ITEMS: u32 = 30`（Email）；
   - `DEFAULT_EMAIL_LOOKBACK_DAYS: u32 = 7`（邮件首次拉取最大回溯 7 天，避免把用户 10 年前几万封旧邮件一次性灌入本地库）；
   - `MAX_SUBSCRIPTION_RUN_HISTORY: usize = 50`（每订阅最多保留最近 50 条运行记录，自动裁剪）。
3. **稳定错误码**（[`crates/inflow-domain/src/error.rs`](../crates/inflow-domain/src/error.rs)）：
   - 新增领域码（只增不改既有码）：`SubscriptionNotFound => "subscription_not_found"`、`SubscriptionAuthError => "subscription_auth_error"`、`SubscriptionSyncError => "subscription_sync_error"`；参数/格式校验沿用 `ValidationError`，网络 SSRF/HTTP 错误沿用 `ModelHttpError` / `Timeout`。

### 3.2 SQLite Schema v15 DDL 与迁移

在 [`crates/inflow-storage/src/schema.rs`](../crates/inflow-storage/src/schema.rs) 将 `SCHEMA_VERSION` 从 `14` 升至 `15`，在 `db.rs` 新增单事务幂等分支 `v14 -> v15`（及低版本顺次迁移），创建以下三张表并更新 `schema::TABLES`（从 45 张扩至 48 张）：

```sql
CREATE TABLE IF NOT EXISTS subscriptions (
    id TEXT PRIMARY KEY NOT NULL,
    kind TEXT NOT NULL,                  -- 'rss_atom' | 'json_feed' | 'email_imap' | 'web_page' | 'local_maildir' (v17)
    name TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1,
    status TEXT NOT NULL DEFAULT 'active', -- 'active' | 'paused' | 'error' | 'auth_required' | 'gone'
    config_json TEXT NOT NULL DEFAULT '{}',
    cursor_json TEXT NOT NULL DEFAULT '{}',
    poll_interval_sec INTEGER NOT NULL DEFAULT 1800,
    security_level TEXT NOT NULL DEFAULT 'normal',
    cloud_policy TEXT NOT NULL DEFAULT 'cloud_allowed',
    default_category TEXT,
    default_tags_json TEXT NOT NULL DEFAULT '[]',
    auto_pipeline_mode TEXT NOT NULL DEFAULT 'follow_global',
    max_items_per_sync INTEGER NOT NULL DEFAULT 20,
    last_synced_at INTEGER,
    next_sync_at INTEGER,
    consecutive_failures INTEGER NOT NULL DEFAULT 0,
    backoff_until INTEGER,
    last_error_code TEXT,
    last_error_message TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    CHECK (length(id) = 36),
    CHECK (kind IN ('rss_atom', 'json_feed', 'email_imap', 'web_page', 'local_maildir')),
    CHECK (length(trim(name)) BETWEEN 1 AND 200),
    CHECK (enabled IN (0, 1)),
    CHECK (status IN ('active', 'paused', 'error', 'auth_required', 'gone')),
    CHECK (json_valid(config_json)),
    CHECK (json_valid(cursor_json)),
    CHECK (poll_interval_sec >= 300),
    CHECK (security_level IN ('normal', 'private')),
    CHECK (cloud_policy IN ('local_only', 'cloud_allowed')),
    CHECK (NOT (security_level = 'private' AND cloud_policy = 'cloud_allowed')),
    CHECK (json_valid(default_tags_json)),
    CHECK (auto_pipeline_mode IN ('follow_global', 'local_only', 'always')),
    CHECK (max_items_per_sync BETWEEN 1 AND 200),
    CHECK (consecutive_failures >= 0)
);
CREATE INDEX IF NOT EXISTS idx_subscriptions_schedule
    ON subscriptions(enabled, status, next_sync_at);

CREATE TABLE IF NOT EXISTS subscription_items (
    id TEXT PRIMARY KEY NOT NULL,
    subscription_id TEXT NOT NULL REFERENCES subscriptions(id) ON DELETE CASCADE,
    external_key TEXT NOT NULL,
    content_hash TEXT NOT NULL,
    item_id TEXT REFERENCES items(id) ON DELETE SET NULL,
    ownership TEXT NOT NULL DEFAULT 'created', -- 'created' | 'linked_existing'
    published_at INTEGER,
    first_seen_at INTEGER NOT NULL,
    last_seen_at INTEGER NOT NULL,
    status TEXT NOT NULL DEFAULT 'ingested', -- 'ingested' | 'filtered' | 'deleted_by_user' | 'skipped_initial'
    UNIQUE (subscription_id, external_key),
    CHECK (length(id) = 36),
    CHECK (length(subscription_id) = 36),
    CHECK (length(external_key) BETWEEN 1 AND 512),
    CHECK (length(content_hash) = 64),
    CHECK (item_id IS NULL OR length(item_id) = 36),
    CHECK (ownership IN ('created', 'linked_existing')),
    CHECK (status IN ('ingested', 'filtered', 'deleted_by_user', 'skipped_initial'))
);
CREATE INDEX IF NOT EXISTS idx_subscription_items_item
    ON subscription_items(item_id) WHERE item_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_subscription_items_seen
    ON subscription_items(subscription_id, last_seen_at DESC);

CREATE TABLE IF NOT EXISTS subscription_runs (
    id TEXT PRIMARY KEY NOT NULL,
    subscription_id TEXT NOT NULL REFERENCES subscriptions(id) ON DELETE CASCADE,
    trigger TEXT NOT NULL,               -- 'schedule' | 'manual' | 'wake'
    status TEXT NOT NULL,                -- 'running' | 'succeeded' | 'partial' | 'failed' | 'skipped_power'
    fetched_count INTEGER NOT NULL DEFAULT 0,
    ingested_count INTEGER NOT NULL DEFAULT 0,
    deduped_count INTEGER NOT NULL DEFAULT 0,
    filtered_count INTEGER NOT NULL DEFAULT 0,
    error_code TEXT,
    error_message TEXT,
    started_at INTEGER NOT NULL,
    finished_at INTEGER,
    duration_ms INTEGER,
    CHECK (length(id) = 36),
    CHECK (length(subscription_id) = 36),
    CHECK (trigger IN ('schedule', 'manual', 'wake')),
    CHECK (status IN ('running', 'succeeded', 'partial', 'failed', 'skipped_power')),
    CHECK (fetched_count >= 0 AND ingested_count >= 0 AND deduped_count >= 0 AND filtered_count >= 0),
    CHECK (duration_ms IS NULL OR duration_ms >= 0)
);
CREATE INDEX IF NOT EXISTS idx_subscription_runs_sub
    ON subscription_runs(subscription_id, started_at DESC);
```

- **全局订阅配置**：存储在现有 `app_metadata["subscription_settings"]`（JSON v1，对齐 `watch_settings` / `language_settings` 模式）：

```json
{
  "version": 1,
  "enabled": true,
  "maxConcurrentSyncs": 3,
  "powerMode": "auto",
  "batteryPauseThresholdPercent": 20,
  "deferHeavyOnBattery": true,
  "silentBackgroundToast": true
}
```

### 3.3 凭证隔离边界

- 在 [`crates/inflow-storage/src/secrets.rs`](../crates/inflow-storage/src/secrets.rs) 新增前缀常量 `SUBSCRIPTION_SECRET_PREFIX = "subscription_secret:"`，每条需要认证的订阅拥有独立槽位 `subscription_secret:<subscription_uuid>`，以 JSON 序列化加密负载存入 `secrets.json`：
  - Phase 1（可选 HTTP 认证，如私有源 Bearer Token / Basic Auth）：`{"kind":"http_auth","headerName":...,"token":...}`；
  - Phase 2（IMAP 应用密码/授权码）：`{"kind":"imap_password","password":...}`；
  - Phase 3（预留 OAuth2）：`{"kind":"oauth2_token","accessToken":...,"refreshToken":...,"expiresAt":...}`。
- **不变量**：
  1. 凭证输入 DTO（如 `SubscriptionCredentialInput`）**严禁** derive `Debug` 或 `Serialize`，避免日志/审计/错误详情回显明文；
  2. 读路径与前端 DTO 仅暴露 `credentialConfigured: bool`；
  3. 删除订阅时同步清理对应的 `subscription_secret:<id>` 槽位。

### 3.4 三层幂等去重与所有权删除语义

| 层级 | 键与判定逻辑 | 目标行为 |
| --- | --- | --- |
| **L1：单订阅外部 ID 去重** | 查询 `subscription_items WHERE subscription_id = ? AND external_key = ?` | 1. 若 `status = 'deleted_by_user'` 或 `'skipped_initial'`：只刷新 `last_seen_at`，**绝不重新收入**用户已删或首次回溯窗口外已明确跳过的旧条目；<br>2. 若 `status = 'filtered'` 且 `content_hash` 未变：跳过；<br>3. 若 `status = 'ingested'`：`item_id` 仍存在且 `content_hash` 未变 → 跳过；若上游原文更新导致 `content_hash` 变化 → 按需写入一条新修订（`actor = 'system'`，`revision + 1`）或仅当用户配置「跟踪原文更新」时更新；若 `item_id` 被软删除（`items.deleted_at IS NOT NULL`）→ 同步更新台账状态为 `deleted_by_user` 并跳过。 |
| **L2：跨订阅规范 URL 去重** | 仅新闻/网页（带 `canonical_url`）：规范化 URL（去 `utm_*` / `fbclid` / fragment、统一小写 host、去尾斜杠）并查既有未删除同 URL 条目 | 多家 RSS 聚合源推送同一篇文章或命中用户手工收藏过的同 URL 网页时，不创建重复 `Item`，而是在本订阅 `subscription_items` 写入 `item_id = existing_item_id`、**`ownership = 'linked_existing'`** 并统计为 `deduped_count += 1`；新建条目则记 **`ownership = 'created'`**。 |
| **L3：跨文件夹邮件去重** | `external_key` 优先取标准化 RFC 5322 `Message-ID`（`sha256` 定长化防超 512 字节）；无 `Message-ID` 时取 `sha256("fallback:" + from + date + subject + body_prefix)` | 即使用户在邮箱客户端把邮件从 `INBOX` 移入 `Newsletters`、`UIDVALIDITY` 重建、或同时订阅了多个包含交叉邮件的文件夹，均能识别为同一封邮件而不重复收入。 |

- **软删不复活不变量**：`core.rs::desktop_delete_item(item_id)` 执行软删除时，同步在单事务内将 `subscription_items` 中关联 `item_id` 的行置为 `status = 'deleted_by_user'`；即使后续物理清理或外键置 `NULL`，该台账行依然阻止下游重复采集。
- **删订阅所有权不变量（`delete_subscription(id, delete_ingested_items)`）**：
  - 当 `delete_ingested_items = false`（默认）：仅删订阅记录及其密钥槽位，级联清理 `subscription_items` / `subscription_runs`，`items` 表中已收入条目全部保留（`items.deleted_at` 不变）；
  - 当 `delete_ingested_items = true`：**仅软删除同时满足以下全部条件的条目**：(a) 当前订阅台账记为 `ownership = 'created'`；(b) 不存在其他订阅的 `subscription_items` 行仍指向该 `item_id`（无论对方 `ownership` 为何）；(c) 条目尚未软删除（`items.deleted_at IS NULL`）。对于 `ownership = 'linked_existing'`（例如命中用户手工采集的网页，或引用其他订阅先创建的条目）以及仍被其他订阅引用的共享条目，**只删除本订阅的 `subscription_items` 关联并保留 `Item` 本体**。

### 3.5 统一入库事务与元数据契约（含 `full_article` 强制抓取机制）

每条通过筛选的新内容在一个 `Db::write` 事务内原子完成以下全部动作（失败整条回滚，不留半成品）：
1. 构造 `Item`（写入订阅指定的 `security_level` / `cloud_policy`，缺省为 **`Normal + CloudAllowed`**；若设置了 `default_category` 且非空则写入初始分类、写入 `default_tags_json`），以及 `revision = 1` 的初始 `Source` / `Document`（`documents_fts`） / 活动代际 `chunks`（`chunks_fts`） / 首 `Revision`（`actor = ActorKind::System`）。
2. 在 `sources.metadata_json` 写入结构化订阅来源元数据：
   - 通用：`subscriptionId`、`subscriptionName`、`subscriptionKind`、`externalId`、`publishedAt`、`author`；
   - 邮件额外字段：`from`、`to`、`cc`、`subject`、`mailbox`、`messageId`、`attachments: [{ name, mimeType, sizeBytes, linkedItemId? }]`。
3. 写入或更新 `subscription_items` 台账（`item_id = Some(new_item_id)`, `ownership = 'created'`, `status = 'ingested'`）。
4. 入队后台任务（复用 `JobQueue::enqueue_in`）：
   - **当模式为 `FeedContentMode::FullArticle` 且有 HTTP(S) `canonical_url`**：由于步骤 1 已写入 `revision = 1` 的摘要 `Document`，既有 [`FetchWebpageHandler`](../crates/inflow-core/src/webpage.rs#L764-L781) 在发现 `has_doc_for_current && !force_refetch` 时会跳过抓网页；因此本方案在 `webpage.rs` 定义独立前缀 **`SUBSCRIPTION_FULL_FETCH_KEY_PREFIX = "fetch_webpage:subscription:"`**，令 `force_refetch = starts_with(REANALYZE_WEBPAGE_KEY_PREFIX) || starts_with(SUBSCRIPTION_FULL_FETCH_KEY_PREFIX)`，同事务按 `fetch_webpage:subscription:<item_id>:r1` 入队 `JobType::FetchWebpage`（暂不先入队 `r1` 的 `embed`/`pipeline`，避免浪费模型额度）：
     - **抓取成功**：`FetchWebpageHandler` 提交 `revision = 2`（完整 Markdown + 最多 12 张受管图）并同事务入队 `r2` 的 `embed_document` + `process_pipeline`；
     - **终态抓取失败**（不可重试或重试耗尽）：`FetchWebpageHandler` 不覆盖、不删除 `revision = 1` 的 Feed 摘要正文，并在终态分支调用 `ensure_derived_jobs(job, item_id, 1)` 为 `revision = 1` 补排 `embed_document` + `process_pipeline`，确保摘要条目仍可正常检索与分类；
     - **安全策略继承**：即使订阅源本身开启了 `allowPrivateNetwork` 拉取内网 RSS，文章的 `FetchWebpage` 仍默认按 `FetchNetworkPolicy::PublicOnly` 执行，防止 Feed 内嵌恶意私网链接探测局域网。
   - **当模式为 `FeedContentMode::FeedContent` 或邮件条目**：直接同事务入队 `JobType::EmbedDocument` 与 `JobType::ProcessPipeline`（当 `cloud_policy = local_only` 时，流水线自动遵循既有本地门禁，不向外发请求）。
5. 若该封邮件含保存的白名单附件（Phase 2 `save_documents`）：沿用 `capture_image_bytes` / 托管文件对象存储，并通过 [`item_links`](../crates/inflow-storage/src/schema.rs#L554) 与主邮件条目建立关联，入队对应解析任务。

---

## 4. 连接器协议与内容清洗设计

### 4.1 统一 HTTP 传输契约、连接器 Trait 与积压安全限幅

1. **订阅专用 HTTP 传输契约（`inflow-subscriptions/src/transport.rs`）**：
   既有 [`WebpageTransport::fetch`](../crates/inflow-core/src/webpage.rs#L127-L134) 仅传 `Accept`、返回体无响应头且会将 `304`/`410`/`429` 提前转为错误；因此定义独立的 `SubscriptionHttpTransport` Trait，与 `webpage.rs` 共用底层安全请求核，但完整保留协议状态与头信息：

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FetchNetworkPolicy {
    /// 默认严格模式：拦截 localhost/私网/链路本地/保留段，逐跳 DNS 解析与地址固定。
    PublicOnly,
    /// 仅单订阅显式允许自建内网源：允许 Loopback / RFC 1918 / ULA，
    /// 但每一跳仍做 DNS 解析与地址固定，并恒拒绝链路本地、云元数据与保留地址。
    AllowPrivateNoMetadata,
}

pub struct HttpFetchRequest {
    pub url: String,
    pub accept: String,
    pub if_none_match: Option<String>,
    pub if_modified_since: Option<String>,
    pub auth_header: Option<(String, String)>, // 跨源重定向时自动剥离，绝不透传至第三方域
    pub network_policy: FetchNetworkPolicy,
    pub max_bytes: usize,
    pub timeout: Duration,
}

pub enum HttpFetchOutcome {
    Ok {
        final_url: String,
        permanent_redirect_url: Option<String>, // 遇到 HTTP 301/308 时记录规范化最终地址
        content_type: String,
        etag: Option<String>,
        last_modified: Option<String>,
        body: Vec<u8>,
    },
    NotModified,                              // HTTP 304
    Gone,                                     // HTTP 410
    RateLimited { retry_after_sec: Option<u64> }, // HTTP 429
    AuthFailed { status: u16 },               // HTTP 401 / 403
}

pub trait SubscriptionHttpTransport: Send + Sync {
    fn fetch(&self, req: HttpFetchRequest) -> Result<HttpFetchOutcome>;
}
```

2. **连接器 Trait**：

```rust
pub trait SubscriptionConnector: Send + Sync {
    fn kind(&self) -> SubscriptionKind;

    /// 测试连通性与凭据有效性，返回规范化预览/文件夹信息（绝不返回明文密钥）。
    fn test_connection(
        &self,
        config_json: &serde_json::Value,
        credential: Option<&SubscriptionCredential>,
    ) -> Result<ConnectionProbeResult>;

    /// 拉取上游当前增量/待处理条目及候选游标（游标仅在本批无积压后提交，详见下）。
    fn fetch_incremental(
        &self,
        ctx: &SyncContext<'_>,
        config_json: &serde_json::Value,
        cursor: &SyncCursor,
        credential: Option<&SubscriptionCredential>,
    ) -> Result<FetchBatchResult>;
}
```

3. **过滤与积压安全的每轮限幅 / 游标推进规则**：
   - **过滤顺序**：先对照 `subscription_items` 排除已处理条目（含 `ingested`、`filtered`、`deleted_by_user`、`skipped_initial`），得到严格意义上的**未处理集合 `pending`**，再应用关键词 / 发件人 `FilterRules`；
   - **首次同步 vs 增量同步**：
     - **首次同步**（`last_synced_at IS NULL`）：为防历史洪峰，按 `published_at` 倒序取最新 `initial_max_items` 条消化（Feed 默认 20、Email 默认 30）；超出该窗口的更早期历史条目统一写入 `subscription_items(status = 'skipped_initial')` 后推进游标；
     - **增量同步**（`last_synced_at IS NOT NULL`）：对 `pending` 按时间（`published_at`）或 IMAP UID **升序**排列，取**最旧未处理的 `max_items_per_sync` 条**入库/过滤；**严禁把未处理的剩余积压静默记为已见或用最新 N 条挤死旧积压**；
   - **游标推进约束**：
     - **Feed**：仅当 `pending` 全部消化完毕（剩余积压为 0）时，才将本次响应的 `ETag` / `Last-Modified` 写入 `cursor_json` 并恢复常规 `poll_interval_sec`；若本轮仅消化部分积压，**保留旧的条件缓存游标**，将本次运行记录标为 `status = 'partial'` 并以短退避（如 60 秒）调度下一轮续拉，直至积压清零；
     - **IMAP**：按 mailbox 独立推进，每个邮箱文件夹只把 `lastUid` 更新到本轮实际已处理（入库或过滤）的最大 UID，未处理到的高 UID 下轮自然从 `lastUid + 1` 续接。

### 4.2 Phase 1：新闻与 Feed 连接器（`FeedConnector`）

- **协议支持**：
  - **RSS 2.0**：`<rss><channel><item>`（兼容 `content:encoded`、`dc:creator`、`guid`（支持 `isPermaLink`）、`pubDate` RFC 2822 / ISO 8601、`<enclosure>`）。
  - **Atom 1.0**：`<feed><entry>`（兼容 `<link rel="alternate">`、`<content type="html|xhtml|text">`、`<summary>`、`<id>`、`<published>`/`<updated>`）。
  - **RSS 1.0 (RDF)**：`<rdf:RDF><item>` 兼容支持。
  - **JSON Feed 1.0 / 1.1**：解析 `items[]`（`id` / `url` / `content_markdown` / `content_html` / `summary` / `date_published` / `authors` / `tags`）。
  - **OPML 2.0 导入/导出**：支持一键导入既有 RSS 阅读器的 `.opml` / `.xml`（保留分级标题为默认标签候选，跳过重复 URL），以及导出当前所有 Feed 订阅。
- **网页自动发现（`discover_subscription`）**：
  - 用户输入普通网站 URL（如 `https://example.com` 或 `https://blog.rust-lang.org/`）时，通过注入的 `SubscriptionHttpTransport`（默认 `FetchNetworkPolicy::PublicOnly`）拉取页面：
    1. 若 `Content-Type` 或根节点本身就是 RSS/Atom/JSON Feed，直接预览并填充名称与最近 3 条样例；
    2. 若为 HTML，通过 `scraper` 查找全部 `<link rel="alternate">`（匹配 `application/rss+xml`、`application/atom+xml`、`application/feed+json`、`application/json`）并返回候选源；
    3. 若仍未找到，有界探测常见候选路径（`/feed`、`/feed.xml`、`/rss.xml`、`/atom.xml`、`/index.xml`、`/feed.json`，并发 ≤ 2，超时 5s）。
- **条件缓存与错误降级**：
  - 持久化 `ETag` 与 `Last-Modified` 到 `subscriptions.cursor_json`（仅在无待消化积压后更新），下次请求带上 `If-None-Match` / `If-Modified-Since`；收到 `HttpFetchOutcome::NotModified`（304）直接记录本次运行 `succeeded（fetched=0）`。
  - 处理 HTTP `301/308` 永久重定向（仍逐跳走 SSRF 校验并读取 `permanent_redirect_url` 更新订阅规范 URL）、`429`（`RateLimited`，读取 `Retry-After` 计算 `backoff_until`）、`401/403`（`AuthFailed` → `auth_required`）、`410 Gone`（`Gone` → 置为 `gone` 停止自动拉取并提示用户）。
- **受限私网自建源策略（`FetchNetworkPolicy::AllowPrivateNoMetadata`）**：
  - 默认使用 `FetchNetworkPolicy::PublicOnly`（严格拦截 localhost / 私网 / 链路本地 / 保留 IP）；
  - 当用户针对自建 RSSHub / FreshRSS / Miniflux 显式开启单订阅 `allowPrivateNetwork = true` 时，使用 **`FetchNetworkPolicy::AllowPrivateNoMetadata`**——**严禁**直接映射到测试专用 [`ReqwestWebpageTransport::allowing_private_ips()`](../crates/inflow-core/src/webpage.rs#L172-L176)（后者在 [`webpage.rs#L541-L543`](../crates/inflow-core/src/webpage.rs#L541-L543) 与 [`webpage.rs#L576-L579`](../crates/inflow-core/src/webpage.rs#L576-L579) 会跳过全部 IP 校验及 DNS 解析/固定）；
  - `AllowPrivateNoMetadata` 对**起始 URL 与每一跳重定向目标**都必须继续执行系统 DNS 解析并通过 `resolve_to_addrs` 固定连接地址（关闭 DNS 重绑定窗口），允许 Loopback / RFC 1918 私网 / IPv6 ULA，同时**无条件拒绝**链路本地段（`169.254.0.0/16`、`fe80::/10`、`::ffff:169.254.0.0/112`）、常见云元数据地址与域名（`169.254.169.254`、`fd00:ec2::254`、`100.100.100.200`、`metadata.google.internal`）、`0.0.0.0/8`、广播、组播及保留 IP，且仅由订阅 HTTP 拉取器在单订阅开关开启时使用（普通网页/Agent/全站抓取一律保持 `PublicOnly`）。
- **正文抓取模式**：
  - `feed_content`（默认）：直接使用 Feed 自带全文或摘要 HTML 净化转为可读 Markdown（速度极快，无额外 HTTP 请求）。
  - `full_article`：在统一入库事务写出 `revision = 1` 摘要条目后，同事务按 `fetch_webpage:subscription:<item_id>:r1` 强制入队 `FetchWebpage`（由 §3.5 `SUBSCRIPTION_FULL_FETCH_KEY_PREFIX` 确保抓回 `r2` 全文；若站点拒绝或超时，`r1` 摘要完整保留并补排 `embed`/`pipeline`）。

### 4.3 Phase 2：只读邮件连接器（`EmailImapConnector`）

- **认证范围（已确认先不做 OAuth2）**：
  - 仅支持 **IMAP4rev1 + 账号 + 应用专用密码 / 授权码**；
  - 内置开箱即用邮箱预设（自动填充 IMAP Server、端口、加密方式与帮助文案提示）：

| 预设 | IMAP 服务器 | 端口 / 安全模式 | 用户指引要点 |
| --- | --- | --- | --- |
| QQ 邮箱 / 腾讯企业邮 | `imap.qq.com` / `imap.exmail.qq.com` | `993` (`IMAPS`) | 设置 → 账号 → 开启 IMAP 并生成 16 位授权码 |
| 网易 163 / 126 | `imap.163.com` / `imap.126.com` | `993` (`IMAPS`) | 开启 IMAP 并生成授权密码（含 IMAP ID 命令兼容支持） |
| iCloud Mail | `imap.mail.me.com` | `993` (`IMAPS`) | 使用 Apple 账户 App 专用密码 |
| Gmail（开启两步验证） | `imap.gmail.com` | `993` (`IMAPS`) | 生成 16 位 Google App Password |
| Fastmail | `imap.fastmail.com` | `993` (`IMAPS`) | 生成专用只读或 IMAP App Password |
| 自建 / 通用 IMAP / 本机桥接 | 自定义 host | `993` (`IMAPS`) / `143` (`STARTTLS`) | 默认强制 TLS 校验证书（仅 `127.0.0.1` 本机桥接可显式开启不安全明文） |

  - **加密传输选型约束**：基于 `rustls` + `ring`（零 OpenSSL 系统库依赖），禁止使用明文口令在不加密外网连接上传输。
- **严格只读与按文件夹独立游标**：
  - `cursor_json` 按邮箱文件夹名分键独立持久化，禁止跨文件夹共用单一 `uidValidity`/`lastUid`：
    ```json
    {
      "mailboxes": {
        "INBOX": { "uidValidity": 170000100, "lastUid": 10482, "initializedAt": 1734480000000000 },
        "Newsletters": { "uidValidity": 920014, "lastUid": 27, "initializedAt": 1734480000000000 }
      }
    }
    ```
  1. 对勾选的每个 `<mailbox>` **分别**执行只读 **`EXAMINE <mailbox>`**（严禁使用 `SELECT`，从协议层保证绝不修改 `\Seen` / `\Flagged` 标志或触发邮箱写回）；
  2. 分别核对各自文件夹的 `UIDVALIDITY`：
     - 该 `<mailbox>` 首次同步或未记录 `lastUid`（包含用户后续向已有订阅新增勾选新文件夹）：仅对该文件夹结合 `lookbackDays`（默认 7 天）构造 `UID SEARCH SINCE <date>`，截取最新窗口并写入该 `<mailbox>` 自己的 `lastUid`；
     - 若该 `<mailbox>` 的 `UIDVALIDITY` 未变：执行 `UID SEARCH UID <lastUid + 1>:*`，按 UID 升序依次拉取最多本轮配额，并**只将 `lastUid` 推进到本轮实际已处理（入库/过滤）的最大 UID**（若本轮某文件夹仍有积压，标 `partial` 并下轮续拉）；
     - 若某 `<mailbox>` 的 `UIDVALIDITY` 重建：仅重置该文件夹游标，依赖全局 L3 `Message-ID` 台账去重而不影响同订阅下的其余文件夹；用户取消勾选某个文件夹时也不污染其余文件夹游标；
  3. 拉取正文统一使用 **`UID FETCH <uid> (UID ENVELOPE BODYSTRUCTURE BODY.PEEK[])`**，`BODY.PEEK[]` 保证服务端不把邮件标记为“已读”。
- **MIME 解析与邮件正文净化**：
  - 主题与发件人/收件人支持 RFC 2047 (`=?UTF-8?B?...?=` / `Q` 编码) 与 RFC 2231 附件文件名编码，正文使用 `encoding_rs`（UTF-8 / GBK / GB18030 / Big5 / Shift-JIS / ISO-8859 等）安全转码。
  - 正文提取优先取 `text/html` 转净化的 Markdown；没有 HTML 时回退 `text/plain`。
  - **邮件追踪像素与 XSS 防护**：
    - 解析 HTML 邮件时彻底剥离 `<script>`、`<style>`、`<iframe>`、`<form>`、事件属性及外链资源，**默认禁止下载邮件内任何远程图片 URL**（阻断发件人通过 1×1 追踪像素获知打开时间与本机 IP）；
    - 对纯内联静态安全栅格图（`cid:` 内嵌小图，且非 1×1/2×2 追踪像素、通过既有 `inspect_raster_image` 魔数校验）按订阅设置可选落盘为托管资产，否则以链接/纯文本描述保留；
    - 折叠/标注长引用回复链（`>` / `On ... wrote:` / `-----Original Message-----`），保留核心正文，显著提升摘要、RAG 召回与 AI 分类质量。
  - **附件策略（按邮件订阅配置）**：
    - `ignore`（默认）：只在 `sources.metadata_json` 与正文底部展示附件清单（文件名、MIME、大小），节省空间；
    - `save_documents`：仅保留白名单安全扩展名/MIME（PDF、Office 文档、Markdown/TXT、常规栅格图片）且单附件 `≤ 20 MiB`、每封 `≤ 10` 个，写入受管 `assets` / 关联子条目（`item_links`），由既有解析器提取正文。
- **反噪音与精细过滤**：
  - 强烈建议在 UI 引导用户订阅**特定邮箱文件夹**（例如用户在邮箱里设了过滤规则把 Newsletter 自动归档到 `Newsletters` 或 `Inflow` 文件夹）或配置**发件人白名单**，避免把验证码、广告、系统通知全部吸进知识库；
  - 默认跳过邮件头包含 `Auto-Submitted: auto-replied` / `auto-generated` 或明显退信（`Return-Path: <>`）的消息（可开关覆盖）。

### 4.4 Phase 3 & Phase 4 扩展状态

- **Phase 3（AI 定期订阅简报已交付，OAuth2 PKCE 现代邮箱继续延后）**：
  - 按订阅或分组生成「每日 / 每周订阅简报」（调用既有 AI 输出语言与 LLM 能力，引用已入库 `Item` ID 生成可点击溯源的摘要条目；离线/隐私拒绝上云时降级本地抽取）；
  - OAuth2 PKCE + 本机动态回环回调 + `XOAUTH2` 认证按产品决策继续延后，仍保持零内置浏览器授权流。
- **Phase 4（网页变更监控 & 本地 Maildir 已交付，JMAP 延后）**：
  - `WebPage` 连接器：为无 RSS 的文档站、公告栏、Changelog 页面提供 URL + CSS 选择器 / 排除选择器，经 LCS 行级 Diff 与最小变化阈值筛选后生成原地修订或按次快照条目；
  - `LocalMaildir` 连接器：严格只读扫描本机 Maildir（`new/`/`cur/`，跳过 `tmp/` 与符号链接，剥离 `:2,` 与 Windows `;2,` 状态后缀保持去重身份）与 `.eml` 目录；
  - `JMAP`（RFC 8620/8621）与 OAuth2 PKCE 留待后续按需演进。

---

## 5. 后台调度、电源感知与安全隐私红线

### 5.1 调度引擎（`SubscriptionService`）

- 随 [`IwCore::start_worker()`](../crates/inflow-core/src/core.rs#L1484) 生命周期一同启动与优雅关闭，采用与 [`WatchService`](../crates/inflow-core/src/watch/service.rs) 对称的后台线程 + 命令通道（`SyncNow` / `SyncAllNow` / `ApplySettings` / `Power(PowerEvent)` / `RefreshSchedules` / `Shutdown`）设计：
  - 基于最小堆按 `next_sync_at` 等待，底层用 `Mutex + Condvar::wait_timeout`，空闲 CPU 占用为 0；
  - **并发与礼貌性控制**：工作线程池默认并发 `maxConcurrentSyncs = 3`；同一域名（或同一 IMAP 账号）强制**串行**执行且同次同步相邻请求加 ±15% 随机抖动；
  - **错误指数退避**：网络瞬态失败按 `base * 2^(consecutive_failures - 1)` 退避（30s → 1m → 2m … 上限 6h）；认证失败（`subscription_auth_error`）将订阅置为 `auth_required` 停止重试直至用户更新密码；`410 Gone` 置为 `gone` 停止轮询。

### 5.2 `PowerMonitor` 电源与休眠联动

直接共享 [`crates/inflow-core/src/watch/platform.rs`](../crates/inflow-core/src/watch/platform.rs#L22-L146) 的 `PowerProfile` 与平台事件监听：

| 当前电源档位 | 触发条件（遵循 `subscription_settings.powerMode`） | 调度行为 |
| --- | --- | --- |
| **`PowerProfile::Ac`** | 插电运行（或 `Performance` 模式） | 按各订阅 `poll_interval_sec` 准时拉取，并发最多 3 |
| **`PowerProfile::Battery`** | 电池供电且电量高于暂停阈值 | 轮询间隔自动乘以 2（至少 ≥ 600s），后台工作启用 `EcoQosGuard`，并发降至 1 |
| **`PowerProfile::EcoSaver`** | 操作系统开启节电模式、或电池电量低于 `batteryPauseThresholdPercent`（默认 20%）、或仅插电模式 | 暂停所有定时拉取（同步历史记为 `skipped_power` 或仅跳过调度，用户手动点「立即同步」仍放行） |
| **休眠唤醒 (`PowerEvent::Resume`)** | 笔记本开盖唤醒 | 延迟 15 秒等待网卡恢复与系统平稳后，触发一次错峰追赶检查（优先处理已逾期订阅） |

### 5.3 安全与隐私不变量清单

1. **云端处理显式可控 + `private ⇒ local_only` 不可突破**：新建订阅默认 `normal + cloud_allowed`；可在订阅创建/编辑页一键切换为 `local_only` 或 `private`（切换 `private` 时自动联动并锁定 `local_only`，拒绝任何 `private + cloud_allowed` 写入）。
2. **凭证零泄露**：凭证仅存 encrypted `secrets.json`；任何 SQLite 表、调试日志、`Debug` impl、前端 DTO、`IwError.details` 及 MCP 工具输出均严禁包含密码、Token 或 Cookie。
3. **SSRF、DNS 重绑定与受限私网防御**：公开订阅 100% 走 `FetchNetworkPolicy::PublicOnly` 5 跳 SSRF 校验 + 每跳 IP 固定（`resolve_to_addrs`）；内网自建源仅在用户针对特定订阅勾选 `allowPrivateNetwork` 时启用 `FetchNetworkPolicy::AllowPrivateNoMetadata`，每跳仍必须执行 DNS 解析、地址固定与跨源重定向剥离认证头，同时**恒拒绝链路本地段、云元数据地址与保留 IP**；`full_article` 抓文章一律保持 `PublicOnly`。
4. **邮件防追踪像素与 XSS**：邮件 HTML 默认阻断任何远程图片加载，严禁在 WebView 中渲染未净化的邮件原始 HTML（复用前端 `SafeMarkdown` 安全渲染模型，正文统一转为净化后的 Markdown）。
5. **不可信内容隔离（Prompt Injection 防护）**：所有订阅拉取的新闻正文与邮件内容均经既有的 `untrusted_data` JSON 边界包裹送入流水线与 Agent（[`mcp_server.rs`](../crates/inflow-cli/src/mcp_server.rs#L371) 与流水线提示词协议），仅提供只读展示与检索，不触发自动写入记忆或修改设置。
6. **防配额轰炸**：单个订阅默认每轮上限 20（Feed）/ 30（Email），邮件首次默认回溯 7 天，避免首次绑定邮箱时把上万封历史邮件一次性送入远程 LLM 队列造成异常 API 费用。

---

## 6. 跨层接口、桌面 UI、CLI/MCP 与多语言

### 6.1 `IwCore` 用例与 Tauri 契约规划

遵守 [`commandContract.test.ts`](../desktop/src/bridge/commandContract.test.ts) 与 [`no_legacy_core.rs`](../desktop/src-tauri/tests/no_legacy_core.rs) 规范，实施 Phase 1 时同步扩充以下 Rust DTO（`ts-rs` 自动生成至 `desktop/src/bridge/generated/`）与数据 command（全部包含 1 次 `State<'_, Arc<IwCore>>` + 1 次 `run_core_blocking(`）：

| 分组 | 计划新增 command | 输入 / 返回摘要 |
| --- | --- | --- |
| 订阅 CRUD | `list_subscriptions`、`create_subscription`、`update_subscription`、`delete_subscription` | `SubscriptionView`（不含凭证、含 `credentialConfigured`、`nextSyncAt`、`itemCount`、`lastRun`）；删除支持 `deleteIngestedItems: boolean`（默认 `false`），按 §3.4 所有权规则仅删独占 `created` 条目、保留共享与 `linked_existing` 条目，并返回 `{ deletedSubscriptionId, deletedItemCount, retainedSharedItemCount }` |
| 发现与测试 | `discover_subscription`、`test_subscription_connection` | 输入网站或 Feed URL / 邮箱 IMAP 配置 → 返回发现的候选 Feed（含标题与样例条目）或可用文件夹列表与延时 |
| 同步与日志 | `sync_subscription`、`sync_all_subscriptions`、`list_subscription_runs` | 手动触发单源/全量同步（返回最新 `SubscriptionRun` 摘要），分页读取最近同步审计日志 |
| OPML 与设置 | `import_subscriptions_opml`、`export_subscriptions_opml`、`get_subscription_settings`、`update_subscription_settings` | OPML XML 文本/文件导入导出（含重复跳过数）及全局电源/并发设置 |

> 注：以上预计新增 13 个数据 command，实施 Phase 1 时按契约规则同步更新 `lib.rs`、`commands/subscriptions.rs`、`TauriDesktopBridge.ts`、`MockDesktopBridge.ts`、`commandContract.test.ts` 与 [`docs/desktop-contract.md`](./desktop-contract.md) §3；设计落盘阶段不提前修改代码与契约计数（当前仍为 `124`）。

### 6.2 桌面端 UI 设计

1. **设置第 10 分区「订阅源 / Subscriptions」**（[`SettingsDialog.tsx`](../desktop/src/components/SettingsDialog.tsx#L123-L132)）：
   - 保持现有 Search-First 主工作台简洁，不污染首页空白状态；
   - 顶部工具栏：总开关（启用后台自动订阅）、电源档位状态胶囊（「交流电正常运行 / 电池降频 / 省电已暂停」）、**「全部立即同步」**、**「导入 OPML」/「导出 OPML」** 与**「＋ 添加订阅」**主按钮；
   - **订阅列表卡片**：展示图标/类型标签（RSS / JSON Feed / 邮件）、名称、状态徽标（`正常` / `暂停` / `认证失效` / `源已失效` / `待同步`）、云策略徽标（默认 `允许云端处理` / `仅本地处理`）、上次同步时间与已收入条目数，操作包括「立即同步」「暂停/恢复」「编辑」「同步日志」「删除」；
   - **两步极简添加/编辑向导**：
     - Tab 1（Phase 1）**新闻 / 博客 / RSS**：粘贴任意网站首页或 Feed URL → 点击「识别源」展示发现的候选 Feed 标题与最近 3 篇文章预览 → 展开「同步与处理选项」（默认名称、频率默认 30 分钟、正文模式 `仅 Feed 内容` / `自动抓取全文`、默认分类/标签、云策略开关默认 `允许云端处理`）→ 保存并立即执行首次拉取；
     - Tab 2（Phase 2）**邮件（IMAP）**：选常见邮箱预设（QQ / 163 / 126 / iCloud / Gmail / Fastmail / 自定义）→ 填账号与应用密码（附行内生成指引，不接 OAuth2 登录）→ 点击「测试连接」拉取邮箱文件夹复选列表（默认不强选全部，优先推荐自定义文件夹）→ 设置发件人/关键词过滤、初始回溯天数（默认 7 天）与附件策略（默认仅列清单）→ 云策略默认 `允许云端处理` → 保存。
2. **检索、浏览与详情页联动**（[`FormatContentViewer.tsx`](../desktop/src/components/presenters/FormatContentViewer.tsx)）：
   - 检索筛选面板与本地信息库支持按**类型「邮件」**（Phase 2）及**来源「订阅」**过滤；
   - 卡片与详情来源区域清晰展示订阅源名称（`ItemSource`）与原文直达跳转链接；
   - Phase 2 对 `primaryType === "email"` 的条目在详情正文顶部渲染结构化**邮件元信息头**（发件人、收件人、日期、邮箱文件夹、附件卡片），正文走安全 Markdown 渲染且默认不请求任何远端追踪图片。
3. **后台通知防打扰与 Mock 边界**：
   - 后台自动同步新收入条目后发出 `library:mutated` 刷新结果列表与分类计数，但不逐条弹出干扰型 Toast；按 `silentBackgroundToast` 策略最多合并为单条轻提示（或静默更新）；
   - [`MockDesktopBridge.ts`](../desktop/src/bridge/MockDesktopBridge.ts) 提供内存态订阅增删改查、模拟发现与即时演示同步，保持顶部 dev 横幅提示。

### 6.3 `inflow` CLI 与 MCP 只读边界

- **CLI**（[`crates/inflow-cli/`](../crates/inflow-cli/src/cli/mod.rs)）：新增 `inflow subscription` 子命令组，沿用 `--lang` 与 `--json` 双语输出契约：
  - `inflow subscription list` / `add-feed <url>` / `add-email`（从环境变量或标准输入安全读取密码，**禁止命令行参数明文传密码**防止进程命令行泄露）/ `sync [<id>|--all]` / `pause <id>` / `resume <id>` / `remove <id>` / `import-opml <path>` / `export-opml <path>`。
- **MCP**：仅将「列出已有订阅名称与同步状态（不含任何凭证与隐私规则细节）」纳入 `info:read` 只读视野（如 `info_subscriptions_list`），**绝不开放 MCP 添加/修改订阅或读取凭据工具**，防止不受信任模型在服务端发起外连 SSRF 或修改监听规则。

### 6.4 全端 i18n 术语规划

所有新增界面、错误与 CLI 输出在实施时同步落盘 `zh-CN` / `en` 两套词库并受 `check-i18n.mjs` 静态守卫检查：

| 简体中文（`zh-CN`） | 英文（`en`） | 适用位置 |
| --- | --- | --- |
| 订阅源 | `Subscriptions` | 设置分组标题与侧栏快捷入口 |
| 添加订阅 | `Add subscription` | 添加向导主按钮 |
| 立即同步 / 全部同步 | `Sync now` / `Sync all` | 订阅卡片与全局工具栏 |
| 新闻与 Feed / 邮件 (IMAP) / 网页变更监控 / 本地 Maildir / .eml | `Feeds & News` / `Email (IMAP)` / `Web Watch` / `Local Maildir/.eml` | 添加向导页签与类型标签 |
| 网页监控订阅 | `Web watch subscription` | `ItemSource.labelKind` 来源徽标 |
| 允许云端处理 / 仅本地处理 | `Cloud allowed` / `Local only` | 沿用既有 `CloudPolicy` 术语 |
| 仅 Feed 内容 / 自动抓取全文 | `Feed content only` / `Fetch full article` | Feed 正文获取策略 |
| 认证失败，请更新应用密码 | `Authentication failed. Update your app password.` | `SubscriptionAuthError` 映射 |
| 邮件 | `Email` | `ItemType::Email` 类型徽标与筛选 |

---

## 7. 分阶段实施路线与测试验收矩阵

### Phase 1：订阅底座 + 新闻/RSS/Atom/JSON Feed/OPML 闭环（零新增 crate）
- **改动范围**：
  - `inflow-domain`：订阅限幅常量、3 个新 `ErrorCode`、预留 `ItemSource.labelKind` 订阅取值；
  - `inflow-storage`：`SCHEMA_VERSION = 15`（`subscriptions` / `subscription_items` / `subscription_runs`）+ v14→v15 迁移、CRUD 仓储、`SecretFile` 订阅槽位；
  - `crates/inflow-subscriptions`：新建 crate，实现 `SubscriptionConnector`、RSS 2.0 / Atom 1.0 / RSS 1.0 / JSON Feed 1.1 解析、HTML 安全转 Markdown、`discover_subscription` 自动发现、OPML 导入导出与关键词/上限过滤；
  - `inflow-core`：`SubscriptionService` 最小堆 + `PowerMonitor` + `WorkerWakeup` 调度、统一入库 + 三层去重、`IwCore` 用例与 DTO/`ts-rs` 导出；
  - `desktop/src-tauri` + `desktop/src` + `inflow-cli`：新增桌面命令与四清单契约测试、设置第 10 分区「订阅源」、多语言词库、`inflow subscription` CLI 子命令与全部文档更新。
- **关键验收**：
  - 存储 v14→v15 升级迁移与回读全绿（含 `subscription_items.ownership` 与 `skipped_initial` 约束）；
  - 本地 `TcpListener` HTTP 桩集成测试：
    - RSS/Atom/JSON Feed 解析、`ETag`/`Last-Modified` 304 短路、`301/308` 规范化更新、`429 Retry-After` 退避、`410 Gone` 停轮询、HTTP 认证跨源重定向剥离头；
    - `FetchNetworkPolicy::PublicOnly` 私网 SSRF 拦截；`AllowPrivateNoMetadata` 放行自建 Loopback 源的同时仍执行每跳 DNS 解析与地址固定，且**拦截重定向跳至 `169.254.169.254` / 链路本地 / 元数据主机**；
    - `full_article` 双路径验证：强制抓取 `fetch_webpage:subscription:` 成功生成 `revision = 2` 全文，以及站点终态失败后保留 `revision = 1` Feed 摘要并仍完成嵌入与流水线；
    - **积压多轮消化验证**：一次产出超过 `2 × max_items_per_sync` 条增量内容，分多轮按升序全部入库（零丢弃、零重复）且**仅在最后一轮积压清零后才推进 `ETag`/`Last-Modified`**；
    - **删除与共享所有权验证**：软删除本地 `Item` 后再次同步不复活；`delete_subscription(deleteIngestedItems=true)` 仅删除该订阅独占的 `ownership = 'created'` 条目，跨订阅共享条目与命中手工收藏的 `linked_existing` 条目均只解除关联而保留本体；
  - 电源切换单测（Battery 降频 / EcoSaver 停定时 / Resume 延后同步）；
  - 全仓 `scripts/check.*`、前端 `typecheck` / Vitest / `check:i18n` 与真实 WebView2 验收。

### Phase 2：邮件只读订阅（IMAP + 应用密码，无 OAuth2，已实现）
- **零新增外部依赖**：未引入新第三方 crate，仅在工作区内部暴露已锁定的 `rustls` / `ring` / `rustls-pki-types` / `rustls-native-certs` / `webpki-root-certs` / `encoding_rs` / `base64` / `scraper` / `chrono` 实现纯 Rust IMAP4rev1 客户端与 MIME 解析；零 OpenSSL。
- **已交付范围**：
  - `inflow-domain` & `inflow-parsing`：启用 `ItemType::Email`（`"email"`）与确定性分类 `CATEGORY_EMAIL`（`"邮件"`）；
  - `inflow-subscriptions`：新增纯 Rust `ImapSession`（Modified UTF-7 文件夹编解码、`EXAMINE` 只读打开、`BODY.PEEK[]`、`ID`）与 `EmailImapConnector`（7 大邮箱预设 `qq`/`exmail`/`163`/`126`/`icloud`/`gmail`/`fastmail`、按 mailbox 独立 `UIDVALIDITY`/`lastUid` 游标与积压分页、RFC 2047/2231/`encoding_rs`、HTML  stripped 远程/`cid:`/`data:` 图片与追踪像素、`Auto-Submitted` 过滤、发件人白黑名单、`List-Unsubscribe` 与白名单附件解析）；
  - `inflow-storage` & `inflow-core`：新增 `RustlsImapTransport`（IMAPS、`STARTTLS` 无缓冲行读取升级、仅回环地址+私网开关放行的明文测试通道，强制 DNS 解析与固定及保留/元数据地址拦截）、邮件连接探测与邮箱列表返回、`EmailImap` 事务入库、对象库附件落盘（独立生命周期清理，不污染 `item_links` 与 `ingestedCount`）、`LibraryItem.emailMeta`；
  - `desktop/src`：`FormatContentViewer` + `LibraryPage` 新增结构化邮件信封头、禁外链 Markdown 正文与可跳转附件清单，搜索栏筛选加入「邮件」，设置页「订阅中心」新增「新闻与 Feed / 邮件（IMAP）」双页签向导与行内授权码指引；
  - `inflow-cli`：新增 `inflow subscription add-email`（仅 `--password-env` / `--password-stdin`，禁止明文 `--password`）及 MCP `info_subscriptions_list` 邮件脱敏测试。
- **已验证集成测试**：
  - `inflow-subscriptions::tests::email`（6 项）与 `inflow-core::tests::subscriptions`（13 项，含本地 Mock IMAP 服务）：覆盖 `EXAMINE`/`BODY.PEEK[]` 只读校验、多文件夹异构 UID 区间与超过两轮上限的积压分批、`UIDVALIDITY` 变更依靠 `Message-ID` 去重、跨订阅去重、附件保存与独占邮件联动清除、`Auto-Submitted` 跳过、私网/元地址/非回环明文拒绝；
  - 真机主流公共邮箱（QQ/163/Gmail App Password）人工冒烟验证待上线前按需补跑。

### Phase 3：AI 定期订阅简报（已实现；OAuth2 现代邮箱继续延后）
- **决策与范围**：继续延后个人 Gmail/Outlook 浏览器 OAuth2 PKCE 登录，专注落地定期订阅汇总简报；零新增外部 Rust 或 npm 依赖。
- **数据层（SQLite `SCHEMA_VERSION = 16`）**：
  - `inflow-domain`：新增 `SubscriptionDigestScopeKind`（`all` | `subscriptions` | `category` | `tag`）、`SubscriptionDigestCadence`（`daily` | `weekly`）、`SubscriptionDigestRunStatus`（`running` | `skipped_empty` | `succeeded` | `failed` | `skipped_power`）、`SubscriptionDigestGenerationMode`（`llm` | `local_extractive`）、`AiPromptTarget::SubscriptionDigest` 与简报限幅常量。
  - `inflow-storage`：v15→v16 幂等迁移新增 `subscription_digests`（含计划时间、`tz_offset_minutes`、`last_window_end_at`、`next_run_at`、`last_digest_item_id` 与隐私/输出配置）与 `subscription_digest_runs`（`ON DELETE CASCADE`），并实现共享条目去重归属排序（`ownership = 'created'` 优先）的窗口候选查询 `list_digest_candidate_items` 与生成简报条目反查 `list_digest_generated_item_ids`。
- **引擎、隐私门控与调度**：
  - `inflow-subscriptions::digest`：本地时区偏移感知周期调度计算（`compute_next_digest_run_at`）、带补齐上限的增量窗口（`compute_digest_window`：Daily 24h/72h cap、Weekly 168h/336h cap）、`untrusted_data` JSON 边界封装与总字符预算（`MAX_DIGEST_TOTAL_PROMPT_CHARS = 24_000`）、代码块/反引号外 `[k]` 与 `inflow://item/<uuid>` 引用核验净化（幻觉引用剥离 + 零引用时按 `AiOutputLanguage` 补来源清单），以及无模型/拒绝上云/空回复时确定性本地抽取简报生成 `build_local_extractive_digest`。
  - `inflow-core::subscriptions::digest` & `service.rs`：遵循「远端 LLM + 简报策略非 `CloudAllowed` / `Private` → 降级本地抽取；远端 LLM + `CloudAllowed` → 过滤跳过 `private`/`local_only` 来源条目并在 `excludedPrivateCount` 如实记录，全被过滤时同样降级本地抽取；仅本地 LLM 可检查全部候选条目」严格门控矩阵；生成 `ItemType::Note` + `ItemFormat::Markdown` 简报并继承入选条目的严格安全与云策略；**仅入队 `JobType::EmbedDocument`（跳过 `ProcessPipeline` 防递归摘要）**；接入 `SubscriptionService` `next_overall_due_at` 与 `PowerMonitor` 省电调度，生成后发出 `library:mutated`。
- **跨层呈现、设置 UI 与 CLI**：
  - 桌面契约新增 6 条数据命令（总 **144 = 114 数据 + 30 纯窗口/桌面壳**，生成 **209 文件**）：`list_subscription_digests`、`create_subscription_digest`、`update_subscription_digest`、`delete_subscription_digest`、`run_subscription_digest_now`、`list_subscription_digest_runs`；`LibraryItem.digestMeta` 水合 `SubscriptionDigestMetaDto` 与引用列表。
  - `SafeMarkdown` 支持 `[1..999]` 引用胶囊与受控 `inflow://item/<uuid>` 内部跳转按钮（绝不输出 `href="inflow://..."`）；`FormatContentViewer` + `LibraryPage` 渲染简报元信息头、隐私保护条与可点击来源溯源清单；设置页「订阅中心」新增「AI 定期订阅简报」卡片区、创建/编辑表单（`private => local_only` 强制锁定）、历史抽屉与安全删除（可选仅删简报条目并保留所有原始文章/邮件）。
  - `inflow-cli` 新增 `inflow subscription digest {list,add,run,enable,disable,remove,runs}`（支持 `--lang` 与 `--json`）；MCP 仍保持只读 20 工具不变。
  - 删除说明：`delete_subscription_digest(deleteGeneratedItems=true)` 仅软删除该简报生成的笔记条目，所有原始订阅文章与邮件均保留。
- **已验证集成测试**：
  - `inflow-storage`（`schema` 25 项含 `v15_to_v16` 迁移 + `subscriptions` 4 项）、`inflow-jobs`（79 项含 `LockToken::verify_in_tx` 16 项）、`inflow-subscriptions`（`digest` 5 项 + `email` 10 项 + `feeds` 9 项）、`inflow-core`（`--lib` 98 项含 45s 心跳续租 + `tests::subscriptions` 25 项，含本地与远端 LLM 隐私门控、失锁提交拦截、失败元信息留存、`run_immediately` 失败保留计划、Unicode 范围匹配与安全删除）、`inflow-cli`（89 项含 `subscriptions` 5 项），以及桌面端 `DigestPresenter.test.tsx` / `SubscriptionsSettingsSection.test.tsx` / `TauriDesktopBridge.test.ts` / `commandContract.test.ts`（`vitest` 68 文件 / 683 passed、`check:i18n` 0 违规、`desktop/src-tauri` 118 passed）。

### Phase 4：网页变化监控与本地 Maildir / `.eml` 只读订阅（已实现；OAuth2 与 JMAP 继续延后）
- **决策与零新增外部依赖**：完成无 RSS 网页 CSS 选择器变更监控（`web_page`）与本机 Maildir / `.eml` 只读目录订阅（`local_maildir`）；零新增外部 Rust 或 npm 依赖（直接复用工作区 `scraper`、`encoding_rs`、`sha2`、`chrono`）；OAuth2 PKCE 与 JMAP 继续延后。
- **数据层（SQLite `SCHEMA_VERSION = 17`）**：
  - `inflow-domain`：新增 `SubscriptionKind::LocalMaildir`（`"local_maildir"`）及网页监控（`DEFAULT_WEBPAGE_POLL_SEC = 3600`、`MAX_WEBPAGE_MONITOR_BYTES`、`MAX_WEBPAGE_SELECTOR_LENGTH`、`MAX_WEBPAGE_EXCLUDE_SELECTORS`、`MAX_WEBPAGE_SNAPSHOT_CHARS`、`MAX_WEBPAGE_DIFF_LINES`、`DEFAULT/MAX_WEBPAGE_MIN_CHANGE_CHARS`）与本地 Maildir（`MAX_MAILDIR_PATH_LENGTH`、`DEFAULT/MAX_MAILDIR_LOOKBACK_DAYS`、`MAX_MAILDIR_SCAN_FILES`、`MAX_MAILDIR_CURSOR_SEEN_KEYS`）常量。
  - `inflow-storage`：v16→v17 幂等重建迁移 `SUBSCRIPTIONS_REBUILD_V17_DDL` 将 `subscriptions.kind` CHECK 放宽至含 `'local_maildir'`，重建期间在事务外关闭外键约束以避免 `ON DELETE CASCADE` 误伤既有 `subscription_items`/`subscription_runs`，并做 `PRAGMA foreign_key_check` 校验。
- **连接器与入库引擎**：
  - `inflow-subscriptions::webpage`：实现 `WebPageConnector`、`WebPageChangeMode`（`update_in_place` / `snapshot_per_change`）、多编码解码（BOM / HTTP charset / `<meta>` / UTF-8 / GB18030）、二进制 MIME 拒绝、CSS 主选择器与排除选择器作用域提取（含祖先根去重）、`main`/`article`/`[role=main]`/`body` 回退、LCS 行级 Diff 与行对字符净变化度量（防止标点微调越过阈值导致基线漂移），以及复用共享 SSRF/私网元数据拦截与认证头剥离传输层。
  - `inflow-subscriptions::maildir`：实现严格只读 `LocalMaildirConnector`（零写删改/零标已读，跳过 `tmp/`、符号链接与非 Maildir 隐藏目录，兼容 POSIX `:2,` 与 Windows `;2,` 状态后缀去重身份，支持独立 `.eml` 文件、`lookback_days`、流式字节限额与游标裁剪）。
  - `inflow-core::subscriptions`：接入 `web_page`（默认 3600s 轮询、复用网页提取解析器标识、按 `change_mode` 原地更新修订或新增快照而不被 L2 折叠、同源 301/308 更新与跨域重定向拦截、`url`/`css_selector`/`exclude_selectors` 变更自动重置游标、来源标签 `subscription_webpage`）与 `local_maildir`（拒绝任何凭据、默认 600s 轮询、`root_path` 变更重置游标、复用 `Email` 入库及受管附件随独占条目删除清理）。
- **桌面契约、UI 与 CLI/MCP**：
  - 桌面契约维持 **144 = 114 数据 + 30 纯窗口/桌面壳**，生成 TypeScript 类型增至 **212 文件**（新增 `SubscriptionWebPageChangeMode`、`SubscriptionWebPageConfigDto`、`SubscriptionLocalMaildirConfigDto` 及 `SubscriptionDto`/输入可选项）；设置页「订阅中心」新增「网页变更监控」与「本地 Maildir / .eml」双页签、`bridge.pickFolder()` 目录选择及零凭据输入设计；`check:i18n` 保持 **0 违规**。
  - `inflow-cli` 新增 `inflow subscription add-webpage` 与 `add-maildir` 并扩展 `subscription test --kind {rss_atom,json_feed,web_page,local_maildir} [--selector ...]`；MCP `info_subscriptions_list` 补充校验绝不泄露网页 CSS 选择器及本机 Maildir 目录路径。
