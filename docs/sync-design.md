# 信息流 · inflow 个人多机端到端加密同步与自建中枢设计方案

> 状态：**设计定稿（2026-12-21，待分阶段实施）**
> 已确认定位：个人多设备（Windows / macOS）、端到端加密（E2EE 零知识）、自建 Rust 同步中枢（密文存储 + SSE 实时中转通知）、高敏数据默认不同步
> 约束前提：本地 SQLite 计划升至 `SCHEMA_VERSION = 18`（当前为 `17`；`schema::TABLES` 50 → 61，含 3 张常驻本地因果元数据表 + 8 张空间会话状态表，另原地重建 `item_relations` 增加非空列 `source_item_id`）、桌面端零常驻 sidecar、客户端零新增第三方 Rust/npm 运行时依赖（复用仓内 `ring` / `sha2` / `reqwest` / `rustls` / `uuid` / `chrono` / `base64` / `tokio`）、严格遵守 `private ⇒ local_only`、`vault.key` 不可跨机覆盖与 [`no_legacy_core.rs`](../desktop/src-tauri/tests/no_legacy_core.rs) / [`commandContract.test.ts`](../desktop/src/bridge/commandContract.test.ts) / [`check-i18n.mjs`](../scripts/check-i18n.mjs) 门禁

---

## 1. 目标、已确认决策与仓库基线

### 1.1 目标与已确认产品决策

为**信息流（inflow）**提供跨 Windows / macOS 个人设备的数据共享与同步能力：用户自建一个轻量 Rust 同步中枢服务（单二进制或 Docker 容器），各设备在不向服务器暴露任何明文内容的前提下，经端到端加密（E2EE）完成数据备份、离线增量同步与秒级变更通知中转。

实施前已与用户确认以下四项核心决策：

1. **个人多设备场景**：面向单用户的多台 Windows / macOS 设备同步，不引入多租户 RBAC、协作权限或团队管理 UI；协议层保留 `space_id` 字段以便未来平滑扩展。
2. **端到端加密（E2EE 零知识）**：假设自建服务器主机磁盘、数据库与反向代理均不可信；服务端仅存储经认证的密文、盲化 `blob_id` 与最小必要的定序/路由元数据，服务端鉴权凭据（`device_token`）与数据加密根密钥（`RSK`）彻底分离。
3. **自建 Rust 同步中枢**：交付独立部署的 `inflow-sync-server`（持久化密文 OpLog + 密文对象存储 + HTTPS SSE 实时变更唤醒中转）；默认单机 SQLite WAL + 本地磁盘卷即可开箱即用，Phase 2+ 支持经**全流覆盖的已校验快照**保护的安全压缩/TTL 裁剪，Phase 4 支持 S3/MinIO 预签名直传卸载。
4. **高敏数据默认不同步**：`secrets.json`、密码保险箱条目（**含 `secrets` 密文行及其关联的 `items` 描述行**）、`security_level = 'private'` 条目与历史 legacy `secret` 默认绝不出本机；本机 `StorageMode::Reference` 文件与 `SourceKind::Folder` 目录仅同步已解析的 `documents.canonical_text`、目录树快照、3D 视觉快照与来源设备元数据（绝不同步本机 `watch_targets`，且核心层 fail-closed 禁止操作异机路径）；大体积托管资产（`managed_asset`）默认采用按需懒下载。

> 本方案遵循**先文档定稿、再分 Phase 实施**约定；设计阶段不改动任何 Rust/TypeScript 源码、`Cargo.toml`、SQLite `SCHEMA_VERSION` 或 [`desktop-contract.md`](./desktop-contract.md) 中的 command 计数。

### 1.2 为什么不能直接用网盘 / Syncthing / SMB 同步 `~/.inflow`

结合当前存储实现，直接进行文件级同步会踩中以下五类结构性故障：

1. **SQLite WAL 并发损坏与 ACL 门禁拒绝**：多机同时打开 `infoworld.db`（含 `-wal` / `-shm`）会产生不可合并的二进制冲突甚至毁库；同时 [`paths.rs`](../crates/inflow-storage/src/paths.rs) 的 `prepare_data_dir` 强制校验本机 NTFS SDDL（当前用户 + `SYSTEM`）或 POSIX `0700` 权限，网络挂载盘会直接触发 `runtime_acl_error` fail-closed 拒绝启动。
2. **本机保护密钥跨机不可解**：[`vault.rs`](../crates/inflow-storage/src/vault.rs) 的 `vault.key`、[`secrets.rs`](../crates/inflow-storage/src/secrets.rs) 的 `secrets.json` 与 [`suppression.rs`](../crates/inflow-memory/src/suppression.rs) 的本地 HMAC 抑制密钥均绑定本机环境（Windows DPAPI / macOS 登录钥匙串或本机密钥文件），直接复制到另一台机器后永久不可解密或触发 fail-closed 校验失败。
3. **派生索引冗余且代际冲突**：`documents_fts`、`chunks` / `chunks_fts`、`chunk_embeddings`、`item_vectors` 与 `entity_embeddings` 体积庞大且绑定本机嵌入模型及自增代际号（`index_generations` / `embedding_generations`），直传既浪费带宽又会破坏代际约束。
4. **整数修订号离线冲突**：`ItemId` 为 UUIDv7（跨机天然唯一），但 `items.current_revision` 与 `documents(item_id, revision)` 为从 `1` 递增的整数，双机离线编辑同一条目会同时产生相同的 `revision + 1` 并触发唯一约束冲突；且元数据更新也会产生同 `content_hash` 的新修订（见 [`agent.rs`](../crates/inflow-core/src/agent.rs)）。
5. **本机文件系统路径强绑定**：`StorageMode::Reference` 文件、`SourceKind::Folder` 根路径及 `watch_targets` 绑定单机路径（如 Windows 盘符与 macOS 路径），跨操作系统直接失效，若另一台机器恰好存在同名路径还会误读无关文件。

### 1.3 仓库现状与复用基线

| 编号 | 现状事实 / 可复用能力 | 仓库位置 | 对本方案的约束与利用方式 |
| --- | --- | --- | --- |
| 1 | 已有加密、哈希、HTTP/TLS、编码与异步依赖 | [`Cargo.toml`](../Cargo.toml) | 仓内已锁定 `ring`（0.17）、`sha2`（0.10）、`reqwest`（0.13 + `rustls-no-provider`）、`rustls`（0.23 + `ring`）、`rusqlite`（0.43 bundled）、`uuid`（仅启用 `v7` / `serde`）、`chrono`（0.4）、`base64`（0.22）、`tokio`（1）。**客户端工作区零新增第三方依赖与新 Cargo feature**。 |
| 2 | 本地数据库 `SCHEMA_VERSION = 17`，共 50 张表（48 普通表 + 2 FTS5 虚表） | [`schema.rs`](../crates/inflow-storage/src/schema.rs) | 在 `schema v18` 新增 **11 张**表（3 张常驻本地因果元数据表 `sync_field_clocks`、`sync_entity_versions`、`sync_tombstones` + 8 张空间同步会话表 `sync_config`、`sync_outbox`、`sync_entity_state`、`sync_item_revisions`、`sync_relation_sources`、`sync_blobs`、`sync_deferred_ops`、`sync_reconcile_seen`），`schema::TABLES` 由 50 扩至 **61**；另原地重建 `item_relations` 增加非空列 `source_item_id` 并消除未证历史行。 |
| 3 | SHA-256 内容寻址对象库与流式原子写 | [`objects.rs`](../crates/inflow-storage/src/objects.rs) | 维持 1 MiB 分块流式读写、`<root>/tmp/*.tmp` + `sync_all` + 原子 `rename` 语义；远端对象仅追加一层盲化 `blob_id` 映射与 `IFB1` 流式加解密。 |
| 4 | 平台绑定密钥与保险箱硬不变量 | [`vault.rs`](../crates/inflow-storage/src/vault.rs)、[`secrets.rs`](../crates/inflow-storage/src/secrets.rs) | 根同步密钥（`RSK`）与 `device_token` 复用 `SecretFile` 加密落盘；`vault.key` 的硬链接不覆盖原则严禁被同步打破，绝不跨机迁移 `vault.key`。 |
| 5 | 核心运行时电源监听、唤醒与析构顺序 | [`core.rs`](../crates/inflow-core/src/core.rs)、[`watch/platform.rs`](../crates/inflow-core/src/watch/platform.rs) | `SyncService` 复用 `PowerMonitor`、`EcoQosGuard`、`WorkerWakeup` 与 `library_mutated_hook`；字段声明在 `worker` 之前，确保优雅关闭与安全 `Drop`。 |
| 6 | 桌面契约 144 command、212 生成文件、10 个设置分区 | [`desktop-contract.md`](./desktop-contract.md)、[`SettingsDialog.tsx`](../desktop/src/components/SettingsDialog.tsx) | 实施 Phase 1 时按契约规范新增同步 command 与第 11 设置分区「多机同步 / Multi-Device Sync」，同步四清单与 `ts-rs` 导出。 |

### 1.4 端到端数据与控制流拓扑

```mermaid
flowchart LR
  subgraph DevA["机器 A (Windows / macOS)"]
    CoreA["IwCore (本地 SQLite WAL + Objects)"]
    SyncA["SyncService (Outbox + HLC + E2EE)"]
    CoreA <--> SyncA
  end

  subgraph Server["自建服务器 (inflow-sync-server)"]
    API["HTTPS API (Auth / Push / Pull / Blobs / Snapshots)"]
    Relay["SSE 实时通知中转 (text/event-stream)"]
    Meta["服务端元数据 (SQLite WAL: IFO1 OpLog + server_seq + chain_hash)"]
    Blob["密文对象库 (本地卷 / Phase 4 S3 预签名)"]
    API --> Meta
    API --> Blob
    API -. "新 server_seq 广播" .-> Relay
  end

  subgraph DevB["机器 B (Windows / macOS)"]
    SyncB["SyncService (Outbox + HLC + E2EE)"]
    CoreB["IwCore (本地 SQLite WAL + Objects)"]
    SyncB <--> CoreB
  end

  SyncA -- "Push/Pull IFO1 密文 OpLog + IFB1 Blobs" --> API
  SyncB -- "Push/Pull IFO1 密文 OpLog + IFB1 Blobs" --> API
  Relay -. "唤醒信号 latest_seq" .-> SyncA
  Relay -. "唤醒信号 latest_seq" .-> SyncB
```

---

## 2. 总体架构与代码边界

### 2.1 单向依赖与独立服务端包

```text
客户端工作区（零新增第三方运行时依赖）：
  inflow-domain ← inflow-storage ← inflow-sync ← inflow-core

独立部署服务端包（不进入根目录 workspace 与桌面 desktop/src-tauri 依赖树）：
  server/inflow-sync-server/  ──►  crates/inflow-sync/（仅复用协议校验与数据结构）
```

- `crates/inflow-domain/`：计划新增同步域稳定 `ErrorCode` 与限幅常量（仅增不改既有码）。
- `crates/inflow-storage/`：承载 `SCHEMA_VERSION = 18` 迁移（11 张新增表 + `item_relations.source_item_id NOT NULL` 溯源重建迁移）、全量可同步表写入路径同事务推进常驻因果元数据（[`repositories.rs`](../crates/inflow-storage/src/repositories.rs) / [`subscriptions.rs`](../crates/inflow-storage/src/subscriptions.rs) 字段时钟 `sync_field_clocks`，[`vault.rs`](../crates/inflow-storage/src/vault.rs) / [`search_history.rs`](../crates/inflow-storage/src/search_history.rs) / [`folders.rs`](../crates/inflow-storage/src/folders.rs) / [`snapshots.rs`](../crates/inflow-storage/src/snapshots.rs) 等整行实体版本时钟 `sync_entity_versions`，以及硬删除墓碑 `sync_tombstones`），与 `SecretFile` 的 `sync_secret:*` 槽位。
- `crates/inflow-sync/`（新建库 crate）：承载协议帧、无钳制 Kulkarni HLC 状态机、`IFO1` / `IFB1` / `IFD1` / `IFS1` E2EE 加解密引擎、Kahn 最小堆因果拓扑修订物化器、状态差分引擎、`SyncEligibilityGate` 与 `SyncTransport` Trait。**采用依赖倒置**：不直接依赖 `reqwest` 或数据库连接池生命周期，便于在纯内存多设备模拟器中完整测试离线并发、断网续传、篡改拒绝与冲突合并。
- `crates/inflow-core/`：新增 `crates/inflow-core/src/sync/`（`service.rs`、`engine.rs`、`backfill.rs`、`reconcile.rs`、`transport.rs`、`facade.rs`），基于 `reqwest` + `rustls` 实现 `SyncTransport` 并注入，协调本地 `Db::write`、`ObjectStore`、`PowerMonitor` 与 `WorkerWakeup`，扩展 `dto.rs` 与 `ts-rs` 导出。
- `server/inflow-sync-server/`（独立构建包）：与仓库既有 [`desktop/src-tauri/Cargo.toml`](../desktop/src-tauri/Cargo.toml) 保持一致，实施时必须同时完成两项 Cargo 配置，否则 Cargo 会报 workspace 归属错误：
  1. 在根目录 [`Cargo.toml`](../Cargo.toml) 的 `[workspace].exclude` 中追加 `"server/inflow-sync-server"`（变为 `["desktop/src-tauri", "server/inflow-sync-server"]`）；
  2. 在 `server/inflow-sync-server/Cargo.toml` 中声明独立的 `[workspace]` 表并维护独立 `Cargo.lock`（通过 `inflow-sync = { path = "../../crates/inflow-sync" }` 复用协议与校验代码）。
  - 引入极简 `axum` + `tokio` + `rusqlite`（bundled WAL），确保桌面安装包绝不拉入服务端依赖且根 workspace 客户端门禁保持零新增第三方运行时依赖。

### 2.2 `SyncTransport` 依赖倒置契约

```rust
pub struct BlobUploadSession {
    pub upload_id: String,
    pub blob_id: String,
    pub offset: u64,
    pub max_part_bytes: u64, // 固定 8 MiB
    pub expires_at: i64,
}

pub trait SyncTransport: Send + Sync {
    fn health(&self) -> Result<ServerHealth>;
    fn register_space(&self, req: &RegisterSpaceRequest) -> Result<RegisterDeviceResponse>;
    fn register_device(&self, req: &RegisterDeviceRequest) -> Result<RegisterDeviceResponse>;
    fn update_device_profile(&self, device_id: &str, req: &DeviceProfileUpdate) -> Result<()>;

    fn push_ops(&self, req: &PushOpsRequest) -> Result<PushOpsResponse>;
    fn pull_ops(&self, req: &PullOpsRequest) -> Result<PullOpsResponse>;
    fn ack_pulled_seq(&self, seq: i64, chain_hash: &str) -> Result<()>;

    fn check_blobs(&self, blob_ids: &[String]) -> Result<Vec<String>>; // 返回服务端缺失的 blob_id
    fn put_blob(&self, blob_id: &str, source: &mut dyn std::io::Read, len: u64) -> Result<()>; // <= 8 MiB 单次上传
    fn create_or_resume_blob_upload(&self, blob_id: &str, total_cipher_size: u64) -> Result<BlobUploadSession>;
    fn query_blob_upload_offset(&self, upload_id: &str) -> Result<u64>;
    fn upload_blob_part(&self, upload_id: &str, offset: u64, part: &[u8]) -> Result<u64>;
    fn complete_blob_upload(&self, upload_id: &str) -> Result<()>;
    fn get_blob(&self, blob_id: &str, range_start: u64, sink: &mut dyn std::io::Write) -> Result<u64>;

    fn publish_snapshot(&self, meta: &SnapshotPublishMeta, source: &mut dyn std::io::Read) -> Result<SnapshotRecord>;
    fn fetch_snapshot(&self, sink: &mut dyn std::io::Write) -> Result<Option<SnapshotRecord>>;
    fn verify_snapshot(&self, snapshot_id: &str, req: &VerifySnapshotRequest) -> Result<()>;
    fn reject_snapshot(&self, snapshot_id: &str, reason: &str) -> Result<()>;

    fn subscribe_events(&self, last_event_id: Option<i64>, on_event: &mut dyn FnMut(SyncWakeEvent) -> bool) -> Result<()>;
}
```

### 2.3 为何选择 HTTPS REST + SSE 而非 WebSocket

| 维度 | HTTPS REST + SSE（`text/event-stream`） | WebSocket |
| --- | --- | --- |
| 通信语义匹配 | 变更唤醒严格单向（服务端仅推 `{space_generation, latest_seq, sender_device_id}`），数据拉取与上传天然走幂等 REST | 双向长连接属于过度设计 |
| 反向代理与穿透 | 原生兼容 Caddy / Nginx / Cloudflare Tunnel / Tailscale，无 Upgrade 劫持或超时坑 | 部分免费代理/内网网关需额外配置 Upgrade 与心跳保活 |
| 断线续传 | 原生支持 `Last-Event-ID`，重连即对齐 `after_seq` | 需自建帧序与重连状态机 |
| 依赖开销 | 直接复用仓内 `reqwest` + `rustls`（零新增 WebSocket crate） | 需额外引入 `tokio-tungstenite` 等依赖 |

### 2.4 服务端运行模式与全流覆盖快照裁剪协议

为彻底避免长期离线设备、高敏层（L3）或延迟依赖 Op 在裁剪后永久丢失，服务端运行模式严格按阶段开放：

- **Phase 1 — 严格只追加持久模式（Append-Only Persistent Mode）**：
  - 服务端**禁用一切 OpLog / Blob TTL 裁剪**（`INFLOW_SYNC_RETENTION_DAYS` 在 Phase 1 保留但强制禁用/忽略，非 0 启动时打印告警并拒绝裁剪），确保任意离线时长的新旧设备都能通过 `ops:pull` 无损追平全部历史。
- **Phase 2+ — 仅基于「全流覆盖 + 已校验」快照的安全压缩 / TTL 裁剪模式**：
  - 仅在 `IFS1` 两阶段校验协议（见 §5.4(4)）与设备确认水位 `devices.acked_seq` 就绪后开放；
  - **6 位独立同步流掩码（`SyncStreamMask`）与硬裁剪不变量（彻底防任意独立开关子流误删）**：
    - 协议按实际独立同步开关将可同步数据精确划分为 **6 个独立位**（`0x01..=0x3F`，与 `sync_settings` 一一对应，绝不混用）：
      - `0x01`（`CORE_L1`）：必选 L1 普通核心业务流（`space_policy`、普通非保险箱 `items`、`sources`、`assets`、`documents`、`revisions`、`item_links`、`item_snapshots`、`folder_snapshots` / `folder_entries`）；
      - `0x02`（`SEMANTIC_L2`，对应 `syncSemanticLayer`）：L2 AI 语义流（`item_relations`、`narratives` / `narrative_items`、`memory_entries`、`memory_entry_revisions`、非 `message` 类 `memory_evidence`）；
      - `0x04`（`HISTORY_L2`，对应 `syncHistory`）：L2 搜索与会话历史流（`search_history`、`agent_sessions`、`agent_messages`；引用会话消息的 `message` 类 `memory_evidence` 同时依赖语义与历史，打复合位 `0x02 | 0x04 = 0x06`）；
      - `0x08`（`SUBSCRIPTIONS_L2`，对应 `syncSubscriptions`）：L2 外部订阅流（`subscriptions`、`subscription_items`、`subscription_digests`）；
      - `0x10`（`PRIVATE_L3`，对应 `syncPrivateItems`）：L3 私密非保险箱条目流（`security_level = 'private'` 且无 `secrets` 行的条目及子记录；若同时产生语义关系/证据则打复合位 `0x10 | 0x02`）；
      - `0x20`（`VAULT_L3`，对应 `syncVaultSecrets`）：L3 密码保险箱流（`secrets` 密文行及关联 `items` 描述行与子记录，`vault_bundle`）。
    - 每条 `IFO1` Op 在经 AEAD 认证的 `IFO1Header.flags` 低 6 位携带非零 `op_streams` 掩码（`1..=0x3F`），服务端在 `ops.cumulative_streams` 中维护 `1..=server_seq` 出现过的全部流位按位或；
    - 每份 `IFS1` 快照按流拆分为显式物理分节（`core_l1`、`semantic_l2`、`history_l2`、`subscriptions_l2`、`private_l3`、`vault_l3`），仅在对应流已启用、自 `seq = 1` 起连续完整物化（`synced_streams_mask` 置位）且实际导出对应分节时才可在 AAD 认证的 `covered_streams`（`1..=0x3F`）中置位；
    - 服务端在 `POST /snapshots` 接收与推进 `prune_cutoff` 时均强制要求快照 `at_server_seq = S` 同时满足以下**全部条件**：
      1. `snapshot.verification_state = 'verified'`（`pending_verification` / `rejected` 无权授权任何裁剪或 GC）；
      2. **`(snapshot.covered_streams & ops(space_id, S).cumulative_streams) == ops(space_id, S).cumulative_streams`**（例如设备 A 曾推送订阅 Op `0x08`，而设备 B 仅开启 `syncHistory=true, syncSubscriptions=false` 只能声明 `covered_streams` 不含 `0x08`，则服务端直接拒绝该不完整快照且绝不裁剪订阅 Op；`private` `0x10` 与 `vault` `0x20`、`core` `0x01` 与 `semantic` `0x02` 同理）；
      3. 快照完整包含 `deferred_ops_section`（涵盖 `server_seq <= S` 的全部待回放延迟 Op）、`tombstones_section`（涵盖已覆盖流的全部删除/撤回墓碑）与精确 Op 覆盖水位 `device_op_watermarks`。
    - 若不存在满足上述全部条件的快照，裁剪直接成为安全 no-op。
  - 默认压缩模式（`INFLOW_SYNC_RETENTION_DAYS = 0`）还额外要求 `prune_cutoff <= min(active_devices.acked_seq)`；显式开启 TTL 裁剪（`INFLOW_SYNC_RETENTION_DAYS > 0`）时，允许按过期时间裁剪至多满足上述条件的最新 `S`，离线过久（`after_seq < min_available_seq`）的设备自动先拉取该 `verified` `IFS1` 快照（同时恢复业务分节、`tombstones_section`、`deferred_ops_section` 与 `device_op_watermarks`），再追平 `after_seq = S`。
  - **Blob GC 保护**：服务端仅可回收既不被任何保留期 `ops`（`blob_refs`）、也不被任何 `verification_state IN ('pending_verification', 'verified')` 快照的 `referenced_blob_ids_json`（经客户端回读校验确认）、也不被任何未过期 `blob_upload_sessions` 引用的孤儿对象。

---

## 3. 端到端加密（E2EE）体系与密钥生命周期

### 3.1 威胁模型与服务端可见元数据完整清单

假设自建服务器的操作系统、磁盘备份、数据库快照及反向代理 TLS 终结层均可能被读取。因此严格执行**认证与加密彻底分离**。服务端持久化与内存可见的全部字段严格限于下表（与 §6.1 表结构逐列一致）：

- **服务端持有（仅最小路由、鉴权、6 位同步流掩码与定序元数据）**：
  - 空间级：`spaces.id`（UUIDv7）、`space_generation`（UUIDv7）、`key_epoch`（`u32`）、`present_streams`（6-bit 掩码 `0..=63`）、`next_seq`、`head_chain_hash`、`created_at`；
  - 设备级：`devices.id`（UUIDv7）、`space_id`、`token_hash`（`SHA-256(device_token)`）、`profile_key_epoch`（`u32`）、`encrypted_profile`（`IFD1` 密文，**不含明文设备名/系统名/主机名**）、`acked_seq`、`created_at`、`last_seen_at`、`revoked_at`；
  - 操作日志级：`ops.server_seq`、`op_id`（严格 UUIDv7）、`device_id`、`key_epoch`、`op_streams`（6-bit 掩码 `1..=63`）、`cumulative_streams`（6-bit 掩码 `1..=63`）、`hlc_wall_us`、`hlc_counter`、`chain_hash`、`envelope_bytes`（`IFO1` 密文二进制）、`created_at`（服务端由 `envelope_bytes` 二进制头解析并索引 `blob_refs` 仅用于依赖校验与 GC，全为盲化 `blob_id`）；
  - 对象与会话级：`blobs`（盲化 `blob_id`、`cipher_size`、`storage_key`、时间戳）、`blob_upload_sessions`（上传会话 ID、偏移、临时路径、过期时间）与 `snapshots`（快照 ID、`at_server_seq`、`at_chain_hash`、`key_epoch`、`covered_streams`、`cipher_size`、`cipher_sha256`、`referenced_blob_ids_json`、`referenced_blob_ids_sha256`、`producer_device_id`、`verification_state`、`verified_by_device_id`、`verified_at`）。
- **服务端永远不持有**：`RSK`、任何派生的 HKDF 子密钥、`blob_dek`、明文设备名/主机名/OS、明文 `sha256`、条目标题/正文/标签、文件名、MIME 类型、引用路径、`vault.key`、`secrets.json` 或明文 `device_token`。

### 3.2 `RSK`、HKDF-SHA256 派生层次与 `key_epoch` 定义

全部密码学原语均复用仓内已有 `ring`（AES-256-GCM、HKDF-SHA256、HMAC-SHA256、SystemRandom；Phase 2 配对额外使用 `ring::agreement::X25519`）：

1. **Root Sync Key（`RSK_epoch`，256-bit 独立根密钥）**：
   - 每个 `key_epoch` 均对应一把**独立随机生成**的 32 字节 `RSK_epoch`（**严禁**从 `RSK_{epoch-1}` 派生下一代根密钥，以防止旧密钥泄露推导出未来密钥）。
   - 编码为带校验和（SHA-256 前 4 字节截断）的人类可读恢复码：`inflow-sync-v1-<base32/grouped>`；
   - 本机写入 [`SecretFile`](../crates/inflow-storage/src/secrets.rs)（新增独立槽位 `sync_secret:rsk:<epoch>`、`sync_secret:device_token`，受 Windows DPAPI / macOS Keychain / POSIX `0600` 保护），**绝不写入 SQLite、日志、`IwError.details` 或发送到服务端**。
2. **四个域分离派生子密钥**（`HKDF-SHA256(salt = "inflow-sync-kdf-v1:" || space_id || ":" || key_epoch_be, ikm = RSK_epoch, info = <label>)`）：

| 子密钥 | HKDF `info` 标签 | 用途 |
| --- | --- | --- |
| `K_oplog` | `oplog-aead-v1` | 加密/认证 `IFO1` 同步操作日志与 `IFD1` 设备档案（AES-256-GCM） |
| `K_blob_mac` | `blob-id-hmac-v1` | 计算盲化对象标识 `blob_id = hex(HMAC-SHA256(K_blob_mac, "inflow-sync-blob-id-v1:" || plaintext_sha256))`；保留跨机内容寻址秒传去重并阻断服务端明文哈希确认攻击 |
| `K_blob_enc` | `blob-dek-wrap-v1` | 仅用于封装每个 `IFB1` 加密对象与 `IFS1` 快照头部的随机 256-bit `blob_dek` |
| `K_vault` | `vault-reencrypt-v1` | 专用于 Phase 3 用户显式开启后的密码保险箱重封存信封与 `IFS1` `vault_l3` 节（默认禁用） |

### 3.3 `IFO1` 操作日志信封与完整二进制头认证

所有未加密路由元数据全部序列化为规范二进制头部 `IFO1Header`，且**整段原始 `header_bytes` 作为 AEAD AAD**，杜绝恶意服务端在无密钥情况下篡改 `version`、`flags`/`op_streams`、`hlc` 或 `blob_refs`：

```text
IFO1Header (变长规范二进制，大端序):
  magic           : 4B  = "IFO1"
  version         : 2B  = u16_be (固定 1)
  flags           : 2B  = u16_be (低 6 位为 op_streams 同步流掩码，取值 0x0001..=0x003F:
                          0x0001 = CORE_L1, 0x0002 = SEMANTIC_L2, 0x0004 = HISTORY_L2,
                          0x0008 = SUBSCRIPTIONS_L2, 0x0010 = PRIVATE_L3, 0x0020 = VAULT_L3;
                          跨流依赖 Op 如 message 级证据置复合位 0x0002|0x0004，其余高位固定 0，未知位或零值必须拒绝)
  space_id        : 16B = UUID bytes
  op_id           : 16B = 严格 UUIDv7 bytes（客户端一律使用 Uuid::now_v7() 生成）
  device_id       : 16B = UUID bytes
  key_epoch       : 4B  = u32_be（对应独立 RSK_epoch）
  hlc_wall_us     : 8B  = i64_be（经认证的原始发送时钟，接收端绝不改写）
  hlc_counter     : 4B  = u32_be
  blob_refs_count : 2B  = u16_be (N)
  blob_refs       : N * 32B = 严格升序去重的盲化 blob_id 原始字节

envelope_bytes = header_bytes || nonce(12B 随机) || ciphertext || tag(16B)
AEAD           = AES-256-GCM(K_oplog, nonce, canonical_wire_payload_json, aad = header_bytes)

// 双层载荷契约：发送端由 sync_outbox 各列统一组装外层公共元数据，sync_outbox.payload_json 仅对应内层 body
IFO1WirePayload (canonical_wire_payload_json 明文 JSON 结构，包含 noop 在内的所有 op_kind 均强制采用同一外层结构):
{
  "opId": "<UUIDv7>",
  "spaceId": "<UUID>",
  "deviceId": "<UUID>",
  "deviceOpSeq": 7,
  "opStreams": 1,
  "hlc": { "wallUs": 1766318400000000, "counter": 0 },
  "blobRefs": [],
  "entityKind": "noop | item | secret | ...",
  "entityId": "<entity_id>",
  "opKind": "upsert | delete | revoke | promote_managed | vault_bundle | noop",
  "body": { ... } // 对应本地 sync_outbox.payload_json；当 opKind == "noop" 时 body 固定为 {}
}
```

- **单条上限、双层载荷契约与 ID 校验**：`envelope_bytes` 硬上限 **256 KiB**；本地 `sync_outbox.payload_json` 仅存储实体级操作体 `body`（对 `noop` 与已压缩存根 `compacted` 恒为 `'{}'`），发送端在构造 `IFO1` 信封时统一由 `sync_outbox` 元数据列自动包装成完整 `IFO1WirePayload`（含经认证的连续序号 **`deviceOpSeq: u64`**、`opStreams`、`hlc`、`blobRefs` 与 `body`）；客户端与服务端均强制校验 `op_id` 为标准 **UUIDv7**（`get_version_num() == 7`），与 [`Cargo.toml`](../Cargo.toml) 既有的 `uuid = { features = ["v7", "serde"] }` 零改动一致。
- **服务端校验**：服务端直接从 `envelope_bytes` 解析 `IFO1Header`（不接受请求体中重复传入的未认证 JSON 元数据副本），验证 `space_id`、`device_id`、`op_id` 为 UUIDv7、`magic/version/flags`（合法非零 6-bit `op_streams`）、大小上限、**单向未来时钟门禁**（`MIN_VALID_SYNC_EPOCH_US <= hlc_wall_us <= server_utc_us + 300s`，绝不拒绝离线/备份历史时间）及全部 `blob_refs` 已存在于 `blobs` 表后落库。
- **客户端验签不变量**：客户端收到后**先执行 AEAD 验签与解密得到 `IFO1WirePayload`**，再统一断言其外层公共字段 `opId`、`spaceId`、`deviceId`、`opStreams`、`hlc`、`blobRefs` 与 `header_bytes` 逐字节完全一致且 `deviceOpSeq >= 1`（`opKind == "noop"` 同样包含完整外层字段并通过完全相同的校验，随后要求 `entityKind == "noop" && opStreams == 1 && blobRefs.is_empty() && body == {}`）。篡改 `envelope_bytes` 中**任意 1 个比特**均立即失败并返回 `SyncCryptoError`。

### 3.4 `IFD1` 设备档案密文格式（无循环注册依赖 + 支持多 epoch）

设备名称、操作系统与应用版本绝不以明文存放在服务端；且为消除建空间/注册设备的 ID 循环前置依赖，**客户端在发请求前预先生成 UUIDv7 的 `space_id`（仅建空间时）与 `device_id`**，据此派生 `K_oplog`（使用 `profile_key_epoch` 对应的 `RSK`）完成加密后一并提交：

```text
encrypted_profile = nonce(12B 随机) || AES-256-GCM(K_oplog_epoch, nonce, profile_json, aad) || tag(16B)
  aad          = "ifd1:" || space_id(16B) || device_id(16B) || profile_key_epoch_be(4B)
  profile_json = {"name":"<用户设备名>","os":"windows|macos","appVersion":"0.1.x"}
```

- 服务端 `devices` 表同步持久化 `profile_key_epoch`，`GET /v1/spaces/{id}/devices` 随 `encrypted_profile` 一并返回，确保未来多 epoch 共存时任意设备均能准确选用对应 `RSK_{profile_key_epoch}` 解密。
- 设备改名或根密钥轮换后，可通过 `PUT /v1/spaces/{id}/devices/{device_id}/profile` 重新提交新密文与新 `profile_key_epoch`。

### 3.5 `IFB1` 大对象流式分块加密格式

为适配仓内 `MAX_MEDIA_INPUT_BYTES = 200 MiB` 与 `MAX_MODEL_INPUT_BYTES = 200 MiB` 的音视频及 3D 模型，避免整文件载入内存，定义流式分块容器格式 `IFB1`（固定 **72 字节**头部）：

```text
Header (72 bytes = 4 + 1 + 3 + 4 + 12 + 48):
  [0..4]   magic        : 4B  = "IFB1"
  [4..5]   version      : 1B  = 1
  [5..8]   reserved     : 3B  = 0x00 0x00 0x00
  [8..12]  chunk_size   : 4B  = u32_be (默认 4 MiB = 4_194_304)
  [12..24] header_nonce : 12B = 随机 nonce
  [24..72] wrapped_dek  : 48B = AES-256-GCM(K_blob_enc, header_nonce, random_blob_dek(32B),
                                AAD = "ifb1-hdr:" || space_id(16B) || blob_id(32B)) + tag(16B)

Chunk Record (依次排列，chunk_index = 0, 1, 2, ...):
  chunk_flags : 1B = 0x00 (非末块) | 0x01 (末块；其他取值一律拒绝)
  chunk_len   : 4B = u32_be (含 16B tag，必须满足 16 <= chunk_len <= chunk_size + 16)
  ciphertext  : chunk_len B = AES-256-GCM(blob_dek, nonce, plaintext_chunk, aad)
    其中：
      nonce = chunk_index_u64_be(8B) || (chunk_flags as u32_be)(4B)   (12 bytes，严格唯一)
      aad   = "ifb1-chunk:" || space_id(16B) || blob_id(32B) || chunk_index_u64_be(8B) || chunk_flags(1B)
```

- **空对象（0 字节明文）编码**：必须包含**恰 1 个**分块：`chunk_index = 0`、`chunk_flags = 0x01`、`chunk_len = 16`（0 字节明文 + 16 字节认证标签）。
- **严格 EOF 与防篡改校验**：
  - 读到 `chunk_flags = 0x01` 后若仍有任意尾随字节，必须拒绝（`SyncCryptoError`）；
  - 在尚未读到 `chunk_flags = 0x01` 前遇到 EOF，必须拒绝（`SyncCryptoError`，防截断）；
  - 客户端流式解密写入 [`ObjectStore`](../crates/inflow-storage/src/objects.rs) 的临时目录 `<objects>/tmp/*.tmp`，边解密边计算明文 SHA-256，仅当末块校验通过且 `computed_sha256 == expected_plaintext_sha256` 时，才 `sync_all` 并原子 `rename` 到 `ab/cd/<sha256>`。

### 3.6 大文本与大目录树外部化（`BlobClass` 明确分流）

由于单个 `Document.canonical_text` 上限为 100 万字符（UTF-8 最坏可达 3–4 MiB），且 `folder_entries` 最多包含 5,000 行记录，凡超过 **64 KiB** 的结构化负载均外部化为 `IFB1` 密文对象，并在 `IFO1` 负载中显式标注 `BlobClass`：

| `BlobClass` | 包含对象 | 是否允许懒下载 | 应用顺序约束 |
| --- | --- | --- | --- |
| **`structural`** | 外部化的 `Document.canonical_text`（> 64 KiB）、外部化的 `folder_entries`（> 64 KiB）、`IFS1` 快照、`item_snapshots`（小型 3D 渲染预览图） | **严禁懒下载** | 客户端**必须先下载、解密并校验 `content_hash`**，然后才可将引用该对象的 Op 提交进本地业务表并推进 `last_pulled_seq`（若下载失败则重试，不留下缺失正文/目录树的半成品条目）。 |
| **`managed_asset`** | `assets` 表中 `storage_mode = 'managed'` 的原始二进制文件（PDF、音视频、3D 模型等） | **按阈值懒下载**（默认 `20 MiB`） | 唯一受 `autoDownloadMaxBytes` 约束的对象类别；超出阈值时登记 `local_state = 'remote_only'`，不阻塞 `Item` / `Document` / FTS 入库与检索。 |

### 3.7 设备注册、吊销与真实前向隔离边界

- **首次建空间门禁**：服务端启动必须通过环境变量配置 `INFLOW_SYNC_BOOTSTRAP_TOKEN`（强随机串，至少 32 字符），`POST /v1/spaces` 须常量时间校验该 Token。
- **独立设备 Token**：服务端仅持久化 `SHA-256(device_token)`（不存明文 Token）；校验采用 `ring::constant_time::verify_slices_are_equal`。
- **新设备加入**：
  - **Phase 1**：客户端预生成 `device_id`（UUIDv7），输入「服务器地址 + 现有设备生成的一次性加入码（或 Bootstrap Token）+ 离线备份的 `RSK_epoch` 恢复码」，加密 `IFD1` 档案后调用 `POST /v1/spaces/{id}/devices` 完成注册；
  - **Phase 2**：增加「5 分钟一次性配对会话 + X25519 ECDH + 6 位短认证码（SAS）人工比对」免抄写恢复码。
- **吊销 vs 密码学前向隔离（明确诚实边界）**：
  - `DELETE /v1/spaces/{id}/devices/{device_id}` 会立即作废目标设备的 `device_token` 并断开其活跃 SSE 连接，阻断其继续访问服务端；
  - **仅递增 `key_epoch` 并不能带来前向隔离**：如果丢失设备已持有 `RSK_1` 且攻击者同时拿到服务器磁盘，任何从 `RSK_1` 派生的密钥都无法隔离；
  - **真正的前向隔离要求独立新根密钥**：
    - **Phase 1 规程**：确认设备失窃且可能泄露本地钥匙串/DPAPI 时，用户在可信设备上**新建一个独立 `RSK` 的新同步空间**，其余可信设备重新加入并全量回填，随后废弃并删除旧空间；
    - **后续可选原地轮换**：生成与 `RSK_{epoch}` 完全独立的随机 `RSK_{epoch+1}`，分别经各可信设备 X25519 公钥封存分发，上传基于 `RSK_{epoch+1}` 的全流覆盖新 `IFS1` 快照、经 `:verify` 确认并重加密 `IFD1` 设备档案后，清理服务端旧 epoch 密文。

---

## 4. 数据分层同步矩阵与高敏隔离红线

### 4.1 全 50 张既有表与 `~/.inflow/` 目录精确映射

对照 [`schema.rs`](../crates/inflow-storage/src/schema.rs) 当前 `SCHEMA_VERSION = 17` 的全部 50 张表（48 张普通表 + 2 张 FTS5 虚表），精确划分为四层：

| 层级 | `op_streams` 独立流位 / 默认行为 | 包含的数据库表 / 文件目录 | 同步与外键约束说明 |
| --- | --- | --- | --- |
| **L1 核心业务真源** | `0x0001` (`CORE_L1`) / **默认开启**（Phase 1） | `items`、`sources`、`assets`（托管文件本体 `objects/`）、`documents`、`revisions`、`item_links`、`item_snapshots`（含 3D 快照对象）；另含 Phase 2 接入的 `folder_snapshots`、`folder_entries` | 共 **9 张**。经 `IFO1` + `IFB1` 同步；受 `SyncEligibilityGate` 过滤（剔除 `private`、legacy `secret` 及密码箱描述行）。大于 64 KiB 的正文/目录树外部化为 `BlobClass::Structural`。 |
| **L2 AI 语义与可选历史/订阅** | 语义流 `0x0002` (`SEMANTIC_L2`，**默认开**，`syncSemanticLayer`)；历史流 `0x0004` (`HISTORY_L2`，**默认关**，`syncHistory`)；订阅流 `0x0008` (`SUBSCRIPTIONS_L2`，**默认关**，`syncSubscriptions`) | **语义流（6 张，`0x0002`）**：`item_relations`（v18 原地重建增加 `source_item_id NOT NULL`，见 [`relation.rs`](../crates/inflow-pipeline/src/relation.rs)）、`narratives`、`narrative_items`、`memory_entries`、`memory_entry_revisions`、`memory_evidence`（其中 `message` 类证据置复合位 `0x0002 \| 0x0004`）<br>**历史流（3 张，`0x0004`）**：`search_history`、`agent_sessions`、`agent_messages`<br>**订阅流（3 张，`0x0008`）**：`subscriptions`、`subscription_items`、`subscription_digests` | 共 **12 张**。三项可选能力各自拥有独立流位，互不混用；记忆同步仅限**非派生、非私密持久条目**（`is_derived = 0 AND security_level = 'normal' AND kind <> 'demand'`）；`memory_evidence` 严格按外键安全过滤并走纯因果无本地 TTL 延迟队列（§4.2）；`subscriptions` 凭证永不同步。 |
| **L3 高敏隐私边界** | 私密条目流 `0x0010` (`PRIVATE_L3`，**默认关**，`syncPrivateItems`)；保险箱流 `0x0020` (`VAULT_L3`，**默认关**，`syncVaultSecrets`) | **保险箱流（`0x0020`）**：`secrets`（**连同其关联的 `items` 描述行及附属子记录**）<br>**私密条目流（`0x0010`）**：`security_level = 'private'` 且无 `secrets` 行的全部条目及子记录 | 共 **1 张**专有表 + 过滤出的高敏条目。默认绝不入 `sync_outbox`；两项高敏开关各自独立对应 `0x0010` 与 `0x0020` 流位及 `IFS1` 独立加密分节（`private_l3` / `vault_l3`），任一流出现后服务端 `cumulative_streams` 强制要求快照完整覆盖该流位方可接收与裁剪。 |
| **L4 严禁同步（严格本机）** | **永久禁止** | **派生索引与代际（8 张）**：`documents_fts`、`chunks`、`chunks_fts`、`index_generations`、`embedding_generations`、`chunk_embeddings`、`item_vectors`、`entity_embeddings`<br>**队列与锁（2 张）**：`jobs`、`locks`<br>**流水线日志（3 张）**：`pipeline_runs`、`pipeline_stage_runs`、`pipeline_logs`<br>**本机监控与订阅运行态（3 张）**：`watch_targets`、`subscription_runs`、`subscription_digest_runs`<br>**审计、抑制密钥与记忆运行态（11 张）**：`agent_audit`、`memory_events`、`memory_demands`、`memory_snapshots`、`memory_outbox`、`memory_checkpoints`、`memory_cursors`、`memory_confirmations`、`memory_audit`、`memory_integrity_checks`、`memory_suppressions`（HMAC 绑定本机密钥）<br>**本机配置（1 张）**：`app_metadata`<br>**本机文件**：`secrets.json`、`vault.key`、`bootstrap.json`、`models/`、`cache/thumbs/`、`tmp/`、`infoworld.db-wal`、`infoworld.db-shm` | 共 **28 张**。由各设备本地独立创建、重建与维护，彻底隔离不同 OS / GPU / 模型 / 本机 HMAC 与 DPAPI/Keychain 密钥环境。 |

> **表数量核对**：L1（9）+ L2（12）+ L3（1）+ L4（28）= **50 张既有表完整覆盖**；升至 `SCHEMA_VERSION = 18` 后新增 **11 张**表（3 张常驻本地因果元数据表 + 8 张空间同步会话状态表，见 §5.1），总计 **61 张表**。

### 4.2 高敏、`memory_evidence` 外键安全与纯因果延迟回放规则

1. **密码保险箱描述行陷阱（Fail-Closed `SyncEligibilityGate`）**：
   - 现有实现中密码条目的描述 `items` 行默认是 `security_level = 'normal'`、`cloud_policy = 'cloud_allowed'`，密文存在 `secrets` 表。
   - **铁律**：`SyncEligibilityGate` 判定条目是否可入 `sync_outbox` 时，必须在同一事务内核验：
     ```sql
     item.security_level = 'normal'
     AND NOT EXISTS (SELECT 1 FROM secrets WHERE item_id = item.id)
     ```
   - 默认 `sync_vault_secrets = false` 时，整条密码条目（描述 `items` 行 + `sources` + `documents` + `secrets` 行 + 指向它的 `item_relations` / `narrative_items`）**全部禁止出本机**。
   - Phase 3 显式开启 `sync_vault_secrets = true` 后，由内存 `Vault::open` 取出明文 → 连同 `sync_entity_versions` 中该 `secrets.id` 的随机版本令牌 `secret_version_id` 与因果时钟 `(hlc_wall_us, hlc_counter, actor_id)` 用 `K_vault` 加密并与描述打包为原子 `vault_bundle` Op（`op_streams = 0x0020`）→ 对端解密并校验版本因果胜出后调用**本机** `Vault::seal` 用对端自己的 `vault.key` 重封存，同步更新对端 `sync_entity_versions`，**绝不覆盖或迁移任何设备的 `vault.key`**。

2. **`private` 条目与权限收窄撤回（`RevokeEntity`）**：
   - `security_level = 'private'` 默认强制禁止（显式开启 `syncPrivateItems = true` 后走独立 `op_streams = 0x0010` 流）；legacy `secret` 级别条目**永久禁止同步**（无论任何开关）。
   - 若已同步条目（`sync_entity_state.synced = 1`）在当前同步策略下变为不可同步（例如被改为 `private` 且未开启 `syncPrivateItems`，或挂载了 `secrets` 行且未开启 `syncVaultSecrets`），事务内自动写入本地 `sync_tombstones`（`op_kind = 'revoke'`）并发出 `revoke` Op 清理远端与对端副本（源设备本机保留）。

3. **`memory_evidence` 外键安全、纯因果延迟回放（废除本地墙钟过期）与一致 `evidence_state`**：
   - 对照 [`schema.rs`](../crates/inflow-storage/src/schema.rs) 外键约束，按 `evidence_type` 严格分流：
     - `user_confirmation`（无外部表 FK）：允许随所属 `memory_entry` 同步（`op_streams = 0x0002`）；
     - `item`（引用 `items(id)`，线协议携带稳定 **`source_revision_id`**）：仅当对应 `item_id` 通过 `SyncEligibilityGate` 时同步（普通条目 `op_streams = 0x0002`，显式开启私密同步时引用私密条目的证据打复合位 `0x0002 | 0x0010`）；若对端本地暂未收到目标 `item_id` 或 `source_revision_id`，**在同一 `Db::write` 事务内将该 Op 持久化写入 `sync_deferred_ops` 并正常推进 `last_pulled_seq`**（见 §5.1）；
     - `message`（引用 `agent_messages(session_id, sequence)`）：**仅当 `syncSemanticLayer = true` 且 `syncHistory = true` 且所属会话已同步**时允许同步（`op_streams = 0x0002 | 0x0004`，缺失会话时同样走 `sync_deferred_ops`）；
     - `event`（引用永久 L4 的 `memory_events(id)`）：**永久禁止同步**。
   - **纯因果确定性延迟队列生命周期（严禁任何本机墙钟 TTL 静默丢弃！）**：
     - 各设备绝不设置本地过期计时器，彻底避免「A 先收目标立即落库、B 先收证据满 7 天本地过期、第 8 天目标到达导致 A/B 永久分歧」的缺陷；
     - `sync_deferred_ops` 中的延迟行**仅在同步化的确定性因果事件发生时**流转：
       1. 缺失依赖 `(missing_dep_kind, missing_dep_id)` 经后续 Op 或 `IFS1` 快照到达 → 同事务唤醒回放并删除该延迟行；
       2. 收到缺失依赖的同步 `revoke` Op，或收到所属父实体（如 `memory_entry`）的同步 `delete` Op → 确定性清理并删除该延迟行；
       3. 随 `IFS1` 快照的 `deferred_ops_section` 一并快照传递（确保新设备冷启动后若目标在 `S+1` 到达也能无损回放）；仅在异常超限（如 `> 10_000` 条）时向状态栏发诊断告警，绝不静默丢弃有效 Op。
   - **跨机一致的 `evidence_state` 准入规则**：当 `syncHistory = false`（默认）时，`SyncEligibilityGate` 仅同步 `is_derived = 0 AND security_level = 'normal' AND kind <> 'demand'` 且**至少满足下列之一**的记忆条目：(a) `origin = 'user'`（信任用户原件，不依赖 `message` 证据）或 `user_confirmed_at IS NOT NULL`（携带 `user_confirmation` 证据）；(b) 具备至少一条当前策略下可同步的 `item` 证据。仅靠 `message` 证据支撑且未确认的条目在 `syncHistory = false` 时不入 L2 Outbox。所有落库条目均基于相同的可同步证据集合调用 `inflow-memory` 的 `recompute_evidence`，保证各设备 `evidence_state` 完全一致。
   - `memory_suppressions` 因依赖本机 HMAC 抑制密钥（[`suppression.rs`](../crates/inflow-memory/src/suppression.rs) 对 `key_id` 异机不匹配直接 fail-closed），归入 L4 严格本机表。

### 4.3 异机 `reference` 文件与 `folder` 的核心层 fail-closed 防护

同步 `StorageMode::Reference` 文件与 `SourceKind::Folder` 条目时，在 `sources.metadata_json` 附加 `originDeviceId` 与 `originDeviceName`。**绝不能只靠前端提示**——若设备 B 恰好存在同名路径但内容不同的本机文件，预览/打开/重扫会误读或覆盖无关文件。因此提供核心层统一守卫：

```rust
// 判断来源是否属于当前设备；无 originDeviceId 视为历史本机数据
fn is_local_origin_source(sync_config: Option<&SyncConfig>, source: &Source) -> bool
```

以下全部核心路径在**执行任何 `std::fs` 调用之前**强制校验 `is_local_origin_source`，命中异机来源时立即返回 `ErrorCode::SyncRemoteReferenceUnavailable`（`details["origin_device_name"]`），绝不触碰本机磁盘：

| 核心文件 | 必须接入 fail-closed 守卫的路径 |
| --- | --- |
| [`asset_preview.rs`](../crates/inflow-core/src/asset_preview.rs) | `resolve_local_asset`（`StorageMode::Reference` 分支）、`resolve_folder_entry_asset`、`vision_preview`（`FolderEntry` 与 `Reference` 资产分支；已同步在 `objects/` 中的 `ItemSnapshot` 3D 预览仍正常放行） |
| [`folder.rs`](../crates/inflow-core/src/folder.rs) | `resolve_item_location`（统一覆盖 `open_item_location`、`open_item_with_default_app`、`reveal_item_in_file_manager` 的异机 `Folder`/`File` 分支）、`rescan_folder`、`promote_folder_file`、`get_folder_snapshot`（跳过 `fs::metadata`，返回远端来源健康态）、`relocate_folder`（默认拒绝异机目录重绑，除非用户显式确认 `claimOwnership = true` 后将 `originDeviceId` 改为本机 `device_id`） |
| [`core.rs`](../crates/inflow-core/src/core.rs) | `reanalyze_item`（异机 `Reference`/`Folder` 禁止触发本地磁盘 `ParseDocument`/`AnalyzeFolder`）、`capture_file` / `capture_folder` 路径去重反查（`find_active_item_by_file_path` / `find_active_folder_item_by_path` 必须跳过异机条目，避免将本机同名文件折叠进异机条目） |
| `WatchService` | 永不注册、永不 `stat` 任何异机来源条目 |

- 源设备侧提供可选操作「转为托管存储（Promote to Managed）」（复制入 `objects/` 并转为 `managed` 后自动经 `IFB1` 同步至全设备）。

### 4.4 大托管资产按需懒下载（Lazy Blob Download）

- 全局设置 `autoDownloadMaxBytes` 默认 **`20 MiB`**（范围 `0` ~ `200 MiB`，`0` 表示全部托管资产按需下载）。
- **仅作用于 `BlobClass::ManagedAsset`**（`BlobClass::Structural` 永不懒下载，见 §3.6）：
  - 若 `plaintext_size <= autoDownloadMaxBytes` 且电源档位允许：后台自动流式下载解密落盘；
  - 若超出阈值：在 `sync_blobs` 登记 `local_state = 'remote_only'`，条目摘要、已解析正文与 3D 快照仍立即可检索预览；用户点击预览/下载时调用 `download_sync_blob` 流式拉取并原子转为 `local_state = 'present'`。

### 4.5 对端防回环与防重复 AI 计费（No Echo Loop）

- `apply_remote_ops` 写入本地数据库时显式传递 `SyncWriteOrigin::RemoteApply`：**严禁向 `sync_outbox` 回写任何 Op**。
- 远端条目落地时若已携带已解析 `Document` 与分类结果，在同一 `Db::write` 事务内写入 `documents_fts` 与活动代际 `chunks` / `chunks_fts`，仅按需入队轻量本地 `JobType::EmbedDocument`，**绝不重复入队** `fetch_webpage`、`parse_document`、`analyze_folder` 或远端 `process_pipeline`。

---

## 5. 本地 SQLite Schema v18、确定性冲突收敛与空间生命周期

### 5.1 本地 Schema v18 DDL（新增 11 张表 + `item_relations` 非空溯源原地重建）

计划将 [`schema.rs`](../crates/inflow-storage/src/schema.rs) 的 `SCHEMA_VERSION` 从 `17` 升至 `18`，沿用 [`db.rs`](../crates/inflow-storage/src/db.rs) 既有 `version < 18` 事务外临时关闭 `PRAGMA foreign_keys` 的原地重建范式，在单事务幂等分支 `v17 → v18` 中执行三项变更：

1. **原地重建既有 `item_relations` 表增加非空归属列 `source_item_id TEXT NOT NULL`（彻底消除 v17 存量 `NULL` 与重编号陈旧/错指风险）**：
   - 根因：[`relation.rs`](../crates/inflow-pipeline/src/relation.rs)（及目录子文件提升 [`folders.rs`](../crates/inflow-storage/src/folders.rs) 的 `link_promoted_entry_and_relation`）归一化存储 `from_item_id < to_item_id`，`source_revision` 实际属于触发该关系写入的主体条目；若让 v17 存量行保持 `source_item_id IS NULL` 且重编号时跳过，一旦对应主体条目发生修订重编号，其 `source_revision` 就会沦为陈旧值或错指另一版修订。
   - **三步确定性迁移与重算（零 `NULL`、零猜测）**：
     1. **精确溯源回填**：对每条 v17 `item_relations` 行 `r`，优先匹配 `pipeline_stage_runs sr JOIN pipeline_runs pr ON pr.job_id = sr.job_id`（`sr.stage_id = 'relation_build' AND sr.status = 'succeeded' AND pr.input_revision = r.source_revision AND pr.item_id IN (r.from_item_id, r.to_item_id)` 且 `sr.result_json` 的 `$.relations[*].relation_id` 命中 `r.id`、且 `revisions(pr.item_id, r.source_revision)` 存在），直接确证 `source_item_id = pr.item_id`；若历史任务日志已清理，当且仅当 `{r.from_item_id, r.to_item_id}` 中**恰有一端**存在 `revisions(endpoint, r.source_revision)` 时确证该端点为 `source_item_id`；
     2. **淘汰歧义残余并登记受影响端点**：凡无法由上一步唯一确证（例如日志缺失且双端均存在修订 `1`）或对应修订已不存在的存量行，**绝不保留 `NULL`、绝不猜测**——迁移直接淘汰该未证行，并将其存活的非 `secret` 双端点去重记入同事务 `app_metadata["relation_provenance_rebuild_v18_items"]`；
     3. **零模型调用本地确定性重生成**：由于 [`relation.rs`](../crates/inflow-pipeline/src/relation.rs) 纯基于本地 `items(category, tags_json)` 与已存 `item_vectors` 计算（`this stage never calls a model`），`IwCore::open` 检测到 `relation_provenance_rebuild_v18_items` 非空时（且作为 `init_sync_space` / `join_sync_space` / `materialize_item_revisions` 的硬前置条件），按当前 `items.current_revision` 同步重算受影响条目的关系边并填入确证 `source_item_id = item.id`，随后原子清除该标记。
   ```sql
   -- ITEM_RELATIONS_REBUILD_V18_DDL（新库直接采用含 source_item_id NOT NULL 的表定义）
   CREATE TABLE item_relations_v18 (
       id TEXT PRIMARY KEY NOT NULL,
       from_item_id TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE,
       to_item_id TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE,
       source_item_id TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE,
       kind TEXT NOT NULL DEFAULT 'related_to',
       origin TEXT NOT NULL DEFAULT 'pipeline',
       score REAL NOT NULL,
       evidence_json TEXT NOT NULL DEFAULT '{}',
       source_revision INTEGER NOT NULL,
       created_at INTEGER NOT NULL,
       updated_at INTEGER NOT NULL,
       CHECK (length(id) = 36),
       CHECK (from_item_id < to_item_id),
       CHECK (length(source_item_id) = 36),
       CHECK (source_item_id = from_item_id OR source_item_id = to_item_id),
       CHECK (kind = 'related_to'),
       CHECK (origin = 'pipeline'),
       CHECK (score >= 0.0 AND score <= 1.0),
       CHECK (json_valid(evidence_json)),
       CHECK (source_revision > 0),
       UNIQUE(from_item_id, to_item_id, kind)
   );
   -- 仅迁入经步骤 1 唯一确证 source_item_id 的存量行，其余淘汰并记入 relation_provenance_rebuild_v18_items
   DROP TABLE item_relations;
   ALTER TABLE item_relations_v18 RENAME TO item_relations;
   CREATE INDEX IF NOT EXISTS idx_item_relations_to ON item_relations(to_item_id, kind);
   CREATE INDEX IF NOT EXISTS idx_item_relations_from ON item_relations(from_item_id, kind);
   CREATE INDEX IF NOT EXISTS idx_item_relations_source_item
       ON item_relations(source_item_id, source_revision);
   ```
2. **全量回填常驻本地字段时钟、整行实体版本时钟与单调 HLC 水位（100% 覆盖 L1/L2/L3 全部 22 张可同步表）**：
   - 多字段标量聚合（5 类：`item`、`narrative` 含 `narrative_items` 成员集 `members_json`、`memory_entry`、`subscription`、`subscription_digest`）按既有行时间戳初始化 `sync_field_clocks`；
   - **「同 ID / 同唯一键、无新 revision」可变实体与子记录**（12 类：`source`、`asset`、`item_link` 以 `parent_item_id` 为整组有序链接聚合键、`item_snapshot`、`folder_snapshot` 含 `analysis_json` 及排序 `folder_entries`、`relation`、`memory_evidence`、`search_history`、`agent_session`、`agent_message`、`subscription_item`、`secret`）全量初始化 `sync_entity_versions`（前 11 类计算规范化可同步载荷的 `SHA-256` 作为 `payload_digest`；`secret` 生成随机 UUIDv7 `secret_version_id` 作为 `payload_digest`，既跨机与本机 `vault.key` 随机 `nonce` 解耦，又杜绝在 SQLite 存放可被离线字典攻击的明文密码哈希）；
   - 在 `app_metadata["local_hlc_watermark"]` 记录初始本地最高 HLC 水位。
3. **新增 11 张本地表**（`schema::TABLES` 由 **50 张扩至 61 张**：其中表 1–3 为**常驻本地因果元数据表**，不含任何远端凭据/`space_id`/`server_url`，解绑时保留以支撑一切离线字段修改、密码/置顶等原地内容更新及硬删除后的重加入因果合并；表 4–11 为 **8 张空间会话同步状态表**，解绑时全量清空）：

```sql
-- 1. 常驻本地多字段标量因果 HLC 时钟表（解绑保留；仅在实际变更列上推进，彻底替代条目级 updated_at）
CREATE TABLE IF NOT EXISTS sync_field_clocks (
    entity_kind TEXT NOT NULL,
    entity_id TEXT NOT NULL,
    field_name TEXT NOT NULL,
    hlc_wall_us INTEGER NOT NULL,
    hlc_counter INTEGER NOT NULL,
    actor_id TEXT NOT NULL DEFAULT 'local', -- 已绑定时写 device_id，未绑定/解绑离线写入记 'local'（加入空间时绑定为新 device_id）
    PRIMARY KEY (entity_kind, entity_id, field_name),
    CHECK (entity_kind IN ('item', 'narrative', 'memory_entry', 'subscription', 'subscription_digest')),
    CHECK (length(entity_id) BETWEEN 1 AND 128),
    CHECK (length(field_name) BETWEEN 1 AND 64),
    CHECK (hlc_wall_us >= 0 AND hlc_counter >= 0),
    CHECK (actor_id = 'local' OR length(actor_id) = 36)
);

-- 2. 常驻本地整行实体内容版本与因果时钟表（解绑保留；覆盖全部“同 ID / 同唯一键、无新 revision”的原地更新实体与子记录）
CREATE TABLE IF NOT EXISTS sync_entity_versions (
    entity_kind TEXT NOT NULL,
    entity_id TEXT NOT NULL,
    payload_digest TEXT NOT NULL,           -- 非 secret 为规范化可同步字段 64 位 SHA-256；secret 为随机 UUIDv7 secret_version_id
    hlc_wall_us INTEGER NOT NULL,
    hlc_counter INTEGER NOT NULL,
    actor_id TEXT NOT NULL DEFAULT 'local',
    PRIMARY KEY (entity_kind, entity_id),
    CHECK (entity_kind IN (
        'source', 'asset', 'item_link', 'item_snapshot', 'folder_snapshot',
        'relation', 'memory_evidence', 'search_history', 'agent_session',
        'agent_message', 'subscription_item', 'secret'
    )),
    CHECK (length(entity_id) BETWEEN 1 AND 128),
    CHECK (
        (entity_kind = 'secret' AND length(payload_digest) = 36)
        OR (entity_kind <> 'secret' AND length(payload_digest) = 64)
    ),
    CHECK (hlc_wall_us >= 0 AND hlc_counter >= 0),
    CHECK (actor_id = 'local' OR length(actor_id) = 36)
);

-- 3. 常驻本地硬删除/撤回因果墓碑表（解绑保留；随 IFS1 tombstones_section 同步，防止旧 upsert 或旧快照复活已删子记录）
CREATE TABLE IF NOT EXISTS sync_tombstones (
    entity_kind TEXT NOT NULL,
    entity_id TEXT NOT NULL,
    stream_mask INTEGER NOT NULL,
    op_kind TEXT NOT NULL,                  -- 'delete' | 'revoke'
    hlc_wall_us INTEGER NOT NULL,
    hlc_counter INTEGER NOT NULL,
    actor_id TEXT NOT NULL DEFAULT 'local',
    dirty INTEGER NOT NULL DEFAULT 0,       -- 1 表示本地墓碑在对账/重加入差分中胜出，待补推 delete/revoke Op
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (entity_kind, entity_id),
    CHECK (length(entity_id) BETWEEN 1 AND 128),
    CHECK (stream_mask BETWEEN 1 AND 63),
    CHECK (op_kind IN ('delete', 'revoke')),
    CHECK (hlc_wall_us >= 0 AND hlc_counter >= 0),
    CHECK (actor_id = 'local' OR length(actor_id) = 36),
    CHECK (dirty IN (0, 1))
);
CREATE INDEX IF NOT EXISTS idx_sync_tombstones_dirty
    ON sync_tombstones(dirty) WHERE dirty = 1;

-- 4. 当前设备的同步空间绑定、连续已同步流掩码、每设备 Op 水位与回填进度（最多 1 行）
CREATE TABLE IF NOT EXISTS sync_config (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    space_id TEXT NOT NULL,
    space_generation TEXT NOT NULL,
    device_id TEXT NOT NULL,
    device_name TEXT NOT NULL,
    server_url TEXT NOT NULL,
    key_epoch INTEGER NOT NULL DEFAULT 1,
    lifecycle_state TEXT NOT NULL DEFAULT 'active',
    synced_streams_mask INTEGER NOT NULL DEFAULT 1, -- 自 seq=1 起连续完整物化的 6-bit 流掩码
    last_device_op_seq INTEGER NOT NULL DEFAULT 0,  -- 本机分配的连续单调递增 device_op_seq
    applied_device_watermarks_json TEXT NOT NULL DEFAULT '{}', -- 截至 last_pulled_seq 各设备连续 Op 覆盖水位与锚点 op_id
    last_pulled_seq INTEGER NOT NULL DEFAULT 0,
    last_pulled_chain_hash TEXT NOT NULL DEFAULT '',
    last_acked_seq INTEGER NOT NULL DEFAULT 0,
    last_pushed_seq INTEGER NOT NULL DEFAULT 0,
    last_snapshot_seq INTEGER NOT NULL DEFAULT 0,
    last_hlc_wall_us INTEGER NOT NULL DEFAULT 0,
    last_hlc_counter INTEGER NOT NULL DEFAULT 0,
    backfill_state TEXT NOT NULL DEFAULT 'idle',
    backfill_cursor TEXT,
    needs_reconcile INTEGER NOT NULL DEFAULT 0,
    allow_insecure_http INTEGER NOT NULL DEFAULT 0,
    custom_ca_path TEXT,
    last_sync_at INTEGER,
    last_error_code TEXT,
    last_error_message TEXT,
    updated_at INTEGER NOT NULL,
    CHECK (length(space_id) = 36),
    CHECK (length(space_generation) = 36),
    CHECK (length(device_id) = 36),
    CHECK (length(trim(device_name)) BETWEEN 1 AND 100),
    CHECK (length(server_url) BETWEEN 1 AND 2048),
    CHECK (key_epoch >= 1),
    CHECK (lifecycle_state IN ('active', 'disconnecting')),
    CHECK (synced_streams_mask BETWEEN 1 AND 63),
    CHECK (last_device_op_seq >= 0),
    CHECK (json_valid(applied_device_watermarks_json)),
    CHECK (last_pulled_seq >= 0 AND last_acked_seq >= 0 AND last_pushed_seq >= 0 AND last_snapshot_seq >= 0),
    CHECK (length(last_pulled_chain_hash) IN (0, 64)),
    CHECK (last_hlc_wall_us >= 0 AND last_hlc_counter >= 0),
    CHECK (backfill_state IN ('idle', 'scanning', 'completed')),
    CHECK (needs_reconcile IN (0, 1)),
    CHECK (allow_insecure_http IN (0, 1))
);

-- 5. 与业务写入同事务原子提交的待推送变更队列与永久连续序号台账（op_id 恒为 UUIDv7，按 device_op_seq 严格 FIFO 推送；前缀 GC 仅压缩载荷为 compacted 存根，永不物理删行）
CREATE TABLE IF NOT EXISTS sync_outbox (
    op_id TEXT PRIMARY KEY NOT NULL,
    space_id TEXT NOT NULL,
    device_op_seq INTEGER NOT NULL,
    op_streams INTEGER NOT NULL DEFAULT 1,
    entity_kind TEXT NOT NULL,
    entity_id TEXT NOT NULL,
    op_kind TEXT NOT NULL,
    hlc_wall_us INTEGER NOT NULL,
    hlc_counter INTEGER NOT NULL,
    device_id TEXT NOT NULL,
    payload_json TEXT NOT NULL,             -- 仅存 IFO1WirePayload.body 实体操作体；noop 与 compacted 存根固定为 '{}'
    blob_refs_json TEXT NOT NULL DEFAULT '[]',
    state TEXT NOT NULL DEFAULT 'pending',
    attempts INTEGER NOT NULL DEFAULT 0,
    next_retry_at INTEGER,
    server_seq INTEGER,
    last_error_code TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    UNIQUE (space_id, device_id, device_op_seq),
    CHECK (length(op_id) = 36),
    CHECK (length(space_id) = 36),
    CHECK (device_op_seq >= 1),
    CHECK (op_streams BETWEEN 1 AND 63),
    CHECK (length(entity_id) BETWEEN 1 AND 128),
    CHECK (entity_kind IN (
        'space_policy', 'noop', 'item', 'source', 'asset', 'document', 'revision',
        'item_link', 'item_snapshot', 'folder_snapshot', 'relation', 'narrative',
        'memory_entry', 'memory_entry_revision', 'memory_evidence',
        'search_history', 'agent_session', 'agent_message',
        'subscription', 'subscription_item', 'subscription_digest', 'secret'
    )),
    CHECK (op_kind IN ('upsert', 'delete', 'revoke', 'promote_managed', 'vault_bundle', 'noop')),
    CHECK (state IN ('pending', 'uploading_blobs', 'pushed', 'compacted', 'failed')),
    CHECK (json_valid(payload_json)),
    CHECK (json_valid(blob_refs_json)),
    CHECK (attempts >= 0),
    CHECK (server_seq IS NULL OR server_seq >= 1)
);
CREATE INDEX IF NOT EXISTS idx_sync_outbox_pending
    ON sync_outbox(space_id, state, device_op_seq);
CREATE INDEX IF NOT EXISTS idx_sync_outbox_entity
    ON sync_outbox(space_id, entity_kind, entity_id);

-- 6. 已同步实体的空间归属、字段级/整行版本差分待推标记（dirty_fields_json / dirty_version）与未决冲突记录
CREATE TABLE IF NOT EXISTS sync_entity_state (
    space_id TEXT NOT NULL,
    entity_kind TEXT NOT NULL,
    entity_id TEXT NOT NULL,
    synced INTEGER NOT NULL DEFAULT 1,
    dirty_fields_json TEXT NOT NULL DEFAULT '[]',
    dirty_version INTEGER NOT NULL DEFAULT 0, -- 1 表示 sync_entity_versions 本地版本胜出（如离线改密码、置顶搜索历史等），待补推
    conflict_json TEXT,
    last_server_seq INTEGER NOT NULL DEFAULT 0,
    last_content_hash TEXT,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (space_id, entity_kind, entity_id),
    CHECK (length(space_id) = 36),
    CHECK (length(entity_id) BETWEEN 1 AND 128),
    CHECK (synced IN (0, 1)),
    CHECK (json_valid(dirty_fields_json)),
    CHECK (dirty_version IN (0, 1)),
    CHECK (conflict_json IS NULL OR json_valid(conflict_json)),
    CHECK (last_server_seq >= 0)
);
CREATE INDEX IF NOT EXISTS idx_sync_entity_state_seq
    ON sync_entity_state(space_id, last_server_seq);

-- 7. 全局不可变修订日志映射表：保存原始认证 HLC、父修订因果边与远端覆盖标记
CREATE TABLE IF NOT EXISTS sync_item_revisions (
    space_id TEXT NOT NULL,
    item_id TEXT NOT NULL,
    revision_id TEXT NOT NULL,
    document_id TEXT,
    parent_revision_id TEXT,
    hlc_wall_us INTEGER NOT NULL,
    hlc_counter INTEGER NOT NULL,
    device_id TEXT NOT NULL,
    content_hash TEXT,
    local_revision INTEGER,
    remote_present INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (space_id, revision_id),
    CHECK (length(space_id) = 36),
    CHECK (length(item_id) = 36),
    CHECK (length(revision_id) = 36),
    CHECK (document_id IS NULL OR length(document_id) = 36),
    CHECK (parent_revision_id IS NULL OR length(parent_revision_id) = 36),
    CHECK (content_hash IS NULL OR length(content_hash) = 64),
    CHECK (local_revision IS NULL OR local_revision >= 1),
    CHECK (remote_present IN (0, 1))
);
CREATE INDEX IF NOT EXISTS idx_sync_item_revisions_order
    ON sync_item_revisions(space_id, item_id, hlc_wall_us, hlc_counter, device_id, revision_id);

-- 8. 关系边精确修订归属映射表（解耦 from_item_id 字典序，精准重映射 source_revision）
CREATE TABLE IF NOT EXISTS sync_relation_sources (
    space_id TEXT NOT NULL,
    relation_id TEXT NOT NULL,
    source_item_id TEXT NOT NULL,
    source_revision_id TEXT NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (space_id, relation_id),
    CHECK (length(space_id) = 36),
    CHECK (length(relation_id) = 36),
    CHECK (length(source_item_id) = 36),
    CHECK (length(source_revision_id) = 36)
);
CREATE INDEX IF NOT EXISTS idx_sync_relation_sources_item
    ON sync_relation_sources(space_id, source_item_id);

-- 9. 远端盲化 blob_id 与本地明文 SHA-256 的映射、类别及上传/下载状态
CREATE TABLE IF NOT EXISTS sync_blobs (
    space_id TEXT NOT NULL,
    blob_id TEXT NOT NULL,
    blob_class TEXT NOT NULL,
    plaintext_sha256 TEXT NOT NULL,
    plaintext_size INTEGER NOT NULL,
    cipher_size INTEGER,
    local_state TEXT NOT NULL,
    remote_state TEXT NOT NULL,
    upload_id TEXT,
    upload_offset INTEGER NOT NULL DEFAULT 0,
    last_error_code TEXT,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (space_id, blob_id),
    CHECK (length(space_id) = 36),
    CHECK (length(blob_id) = 64),
    CHECK (blob_class IN ('structural', 'managed_asset')),
    CHECK (length(plaintext_sha256) = 64),
    CHECK (plaintext_size >= 0),
    CHECK (cipher_size IS NULL OR cipher_size >= 0),
    CHECK (upload_offset >= 0),
    CHECK (local_state IN ('present', 'remote_only', 'downloading', 'error')),
    CHECK (remote_state IN ('missing', 'uploading', 'present', 'evicted'))
);
CREATE INDEX IF NOT EXISTS idx_sync_blobs_sha256
    ON sync_blobs(space_id, plaintext_sha256);
CREATE INDEX IF NOT EXISTS idx_sync_blobs_state
    ON sync_blobs(space_id, blob_class, local_state, remote_state);

-- 10. 依赖暂缺的持久化延迟回放队列（无本地墙钟过期，纯因果唤醒或随同步 revoke/delete 清理）
CREATE TABLE IF NOT EXISTS sync_deferred_ops (
    space_id TEXT NOT NULL,
    op_id TEXT NOT NULL,
    server_seq INTEGER NOT NULL,
    op_streams INTEGER NOT NULL DEFAULT 1,
    entity_kind TEXT NOT NULL,
    entity_id TEXT NOT NULL,
    missing_dep_kind TEXT NOT NULL,
    missing_dep_id TEXT NOT NULL,
    hlc_wall_us INTEGER NOT NULL,
    hlc_counter INTEGER NOT NULL,
    device_id TEXT NOT NULL,
    payload_json TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (space_id, op_id),
    CHECK (length(space_id) = 36),
    CHECK (length(op_id) = 36),
    CHECK (server_seq >= 1),
    CHECK (op_streams BETWEEN 1 AND 63),
    CHECK (json_valid(payload_json))
);
CREATE INDEX IF NOT EXISTS idx_sync_deferred_dep
    ON sync_deferred_ops(space_id, missing_dep_kind, missing_dep_id);

-- 11. 备份恢复全量对账期间记录服务端增量 op_id 的临时持久集合
CREATE TABLE IF NOT EXISTS sync_reconcile_seen (
    space_id TEXT NOT NULL,
    op_id TEXT NOT NULL,
    server_seq INTEGER NOT NULL,
    PRIMARY KEY (space_id, op_id),
    CHECK (length(space_id) = 36),
    CHECK (length(op_id) = 36),
    CHECK (server_seq >= 1)
);
```

### 5.2 全局同步设置（`app_metadata["sync_settings"]` v1）

```json
{
  "version": 1,
  "enabled": false,
  "autoDownloadMaxBytes": 20971520,
  "powerMode": "auto",
  "batteryPauseThresholdPercent": 20,
  "syncSemanticLayer": true,
  "syncHistory": false,
  "syncSubscriptions": false,
  "syncPrivateItems": false,
  "syncVaultSecrets": false,
  "snapshotIntervalOps": 2000,
  "allowProducerReadbackVerify": false
}
```

### 5.3 本地常驻因果元数据（字段时钟 / 整行实体版本 / 墓碑）推进与事务原子 Outbox 捕获

1. **三类常驻本地因果元数据（与是否启用同步空间解耦，解绑保留，全覆盖 L1/L2/L3 全部 22 张可同步表）**：
   - **多字段标量时钟（`sync_field_clocks`）**：覆盖 `item`、`narrative`（含 `narrative_items` 成员集 `members_json`）、`memory_entry`、`subscription`、`subscription_digest`。在 [`repositories.rs`](../crates/inflow-storage/src/repositories.rs) 等**全部**写入路径内（含不改 `updated_at`/`current_revision` 的 `update_item_classification*`、`update_item_cloud_policy` 及批量写多列的 `update_item`），同事务对比 `OLD` 与 `NEW`：**仅对值实际发生改变的列**调用 `next_local_hlc()`（水位持久化于 `app_metadata["local_hlc_watermark"]`，解绑绝不回退清零）更新 `sync_field_clocks`（已绑定空间写 `sync_config.device_id`，未绑定/离线写 `'local'`）；未变列绝不触碰。
   - **「同 ID / 同唯一键、无新 revision」整行实体版本时钟（`sync_entity_versions`）**：覆盖其余全部 12 类可变或可原地 `ON CONFLICT DO UPDATE` / `UPDATE` 的实体与子记录：
     - **`secret`**（[`core.rs`](../crates/inflow-core/src/core.rs) `update_secret` 仅改密码不改描述时不增 `items.current_revision`，[`vault.rs`](../crates/inflow-storage/src/vault.rs) `upsert_secret` 在 `ON CONFLICT(item_id) DO UPDATE` 下保留原 `secrets.id` 原地替换 `nonce`/`ciphertext`）：本地明文变更时通过 `RETURNING id` 取实际持久化 `secrets.id`，生成全新 `Uuid::now_v7()` 作为 `payload_digest`（`secret_version_id`）并调用 `next_local_hlc()` 更新 `sync_entity_versions('secret', persisted_id)`（本机 `vault.key` 轮换不改该令牌；远端 `RemoteApply` 重封存时直接写入 `vault_bundle` 解密出的远端 `(secret_version_id, hlc, actor_id)`）；
     - **`search_history`**（[`search_history.rs`](../crates/inflow-storage/src/search_history.rs) 的 `set_pinned` 不改 `updated_at`、`record_instant_click` 10 分钟窗口原地合并、`touch_agent_history`、`adopt_instant_history`）、**`folder_snapshot`**（[`folders.rs`](../crates/inflow-storage/src/folders.rs) 的 `update_snapshot_analysis` 写入 AI 目录分析、`set_entry_linked_item` 标记目录子文件提升、`touch_snapshot_scanned_at`，摘要统一覆盖 `folder_snapshots` + 排序 `folder_entries`）、**`item_snapshot`**（[`snapshots.rs`](../crates/inflow-storage/src/snapshots.rs) `ON CONFLICT(item_id, revision, role) DO UPDATE`）、**`subscription_item`**（[`subscriptions.rs`](../crates/inflow-storage/src/subscriptions.rs) `ON CONFLICT(subscription_id, external_key) DO UPDATE` 及删条目原地改 `status = 'deleted_by_user'`）、**`memory_evidence`**（[`evidence.rs`](../crates/inflow-memory/src/evidence.rs) 权限收紧与 `confirmation_revision` 原地更新）、**`source`** / **`asset`**（目录重定位、`Promote to Managed`）、**`item_link`**（以 `entity_id = parent_item_id` 聚合父条目的完整有序链接表，对齐 [`repositories::replace_item_links`](../crates/inflow-storage/src/repositories.rs)，彻底消除 `(parent_item_id, url)` 与 `(parent_item_id, ordinal)` 双唯一索引局部交叉冲突）、**`relation`**、**`agent_session`**、**`agent_message`**：每次本地写入计算规范化可同步字段的 `SHA-256`，**当且仅当新行插入或 `new_digest != old_digest` 时**推进 `next_local_hlc()` 更新 `sync_entity_versions`。
   - **硬删除与撤回墓碑（`sync_tombstones`）**：任意可同步实体的本地物理硬删除同事务清理其 `sync_field_clocks` / `sync_entity_versions` 并推进 `next_local_hlc()` 写入 `sync_tombstones`（`op_kind = 'delete'`）；权限收窄 `revoke`（源机本机保留数据但撤回远端副本）则**保留源机本地 `sync_field_clocks` / `sync_entity_versions`**、将 `sync_entity_state.synced` 置 `0` 并写入 `sync_tombstones`（`op_kind = 'revoke'`）；后续本地以严格更高三元组重建或恢复可同步态时（`new_3tuple > tombstone_3tuple`）清除对应墓碑。
2. **空间会话 Outbox 原子入队、暂停期持久脏标记、严格 FIFO 推送与保序号前缀载荷压缩（Compaction）**：
   - 在 `inflow-core` 的所有可同步写入路径末尾、同一 `BEGIN IMMEDIATE` 事务内调用 `sync_store::enqueue_change_in(tx, origin, ...)`：
     - 当 `origin == SyncWriteOrigin::RemoteApply`、`sync_config` 不存在或 `lifecycle_state = 'disconnecting'` 时，不写 `sync_outbox` 直接返回（未绑定空间时常驻 `sync_field_clocks` / `sync_entity_versions` / `sync_tombstones` 已记录本地因果状态）；
     - **已绑定空间但未立即入队时的持久脏标记铁律**（修复「仅关闭全局 `enabled=false` / `inflow sync pause` 或临时关闭某子流开关、但不解绑空间时，本地修改因 `sync_entity_state` 已有 `synced=1` 而永久漏推」）：注意 `PowerProfile::EcoSaver`、断网、`needs_reconcile = 1` 与 `CredentialMissing` **仅暂停网络传输，绝不抑制 `sync_outbox` 入队**；而当 `sync_config` 处于 `active`、但因全局 `sync_settings.enabled = false` 或目标所属可选流开关当前为 `false` 导致本次本地修改未写入 `sync_outbox` 时，**必须在同一写事务内原子落盘持久脏标记**并置 `sync_config.backfill_state = 'idle'`：
       1. 多字段标量变更（`sync_field_clocks` 有列推进）：在 `sync_entity_state` 中将实际变更列名并入 **`dirty_fields_json`**（若尚无行则保持无行或以 `synced = 0` 插入）；
       2. 整行版本化实体变更（`sync_entity_versions` 推进，如暂停同步期间修改密码或置顶 `search_history`）：在 `sync_entity_state` 中置 **`dirty_version = 1`**（若尚无行则保持无行或以 `synced = 0, dirty_version = 1` 插入）；
       3. 新建本地修订：在 `sync_item_revisions` 中登记 **`remote_present = 0`**；
       4. 本地硬删除或权限收窄撤回：在 `sync_tombstones` 中置 **`dirty = 1`**（曾 `synced = 1` 的条目转为不可同步态时记 `op_kind = 'revoke'`，物理硬删除记 `op_kind = 'delete'`）。
     - 当总开关与所属流均已启用且通过 `SyncEligibilityGate` 时：递增 `sync_config.last_device_op_seq` 分配连续 `device_op_seq = 1, 2, ...`，生成 `op_id = Uuid::now_v7()` 并打上精确 6-bit `op_streams`（`1..=63`）入队 `sync_outbox`，同事务清零该实体已入队部分的 `dirty_fields_json` / `dirty_version` / `tombstone.dirty` 并置 `synced = 1`；
   - **`1 ..= last_device_op_seq` 全生命周期严禁删行不变量、原位 `noop` 擦除与前缀载荷压缩台账**：
     - **铁律（永不物理删行）**：除 `disconnect_sync` Phase 3 解绑整表清空外，**在空间绑定全生命周期内绝对禁止对 `sync_outbox` 执行任何物理 `DELETE`（包括前缀 GC！），也绝对禁止回退 `last_device_op_seq`**，保证 `1 ..= last_device_op_seq` 的每一个 `(device_op_seq, op_id, hlc_wall_us, hlc_counter)` 槽位在 `sync_outbox` 中永久连续存在、零空洞。
     - **未推作废行的原位 `noop` 擦除（In-Place `noop` Scrub）**：当某条**尚未推送**（`server_seq IS NULL` 且 `state IN ('pending', 'uploading_blobs', 'failed')`）的 Outbox 行在推出前被取代或作废时——包括：① 自然键/同主键远端更高版本胜出（如 §5.4(1) 远端 `id_R` 淘汰本地未推败者 `id_L`）；② 条目在首次成功推出前即在本地被收窄为不可同步的高敏态（避免旧明文/附件出机）或被物理硬删除——必须在同一事务内对该行执行原位 `noop` 擦除：**保留原 `op_id`、`device_op_seq`、`space_id`、`device_id` 与原 `(hlc_wall_us, hlc_counter)` 不变**，改写为 `op_streams = 1`（`CORE_L1`，绝不污染可选流 `cumulative_streams`）、`entity_kind = 'noop'`、`entity_id = op_id`、`op_kind = 'noop'`、`payload_json = '{}'`（对应 `IFO1WirePayload.body = {}`，发送端加密时按 §3.3 自动补齐完整 `IFO1WirePayload` 外层公共字段，100% 通过接收端一致性验签）、`blob_refs_json = '[]'`、`state = 'pending'`、`attempts = 0`、`next_retry_at = NULL`（立即中止任何已作废的大文件分片上传）。
     - **已确认快照前缀载荷压缩（Prefix Payload Compaction，取代物理删除 GC）**：`SyncService` **严格按 `device_op_seq ASC` 顺序**上传关联 Blob 并推送 `ops:push`；对已被活动链上最新 `verified` 全流快照 `S` 的 `device_op_watermarks[self]` 确证覆盖的连续前缀 `1 ..= max_contig_seq` 且 `state = 'pushed'` 的行，本地清理**仅原地压缩其大体积载荷**：置 `state = 'compacted', payload_json = '{}', blob_refs_json = '[]', last_error_code = NULL`（释放 >99% 载荷体积，仅保留约 110 字节的 `(op_id, device_op_seq, hlc)` 永久序号台账）。如此一来，即便日后服务端灾难回滚到比 `S` 更早的远古快照 `S_0`（仅覆盖 `1..=6`，而本地 `7..=8` 已压缩为 `compacted`），本地仍能精确核验 `op_id_at(6)` 锚点并将未被 `S_0` 覆盖的 `compacted` 槽位 `7..=8` 原位恢复为待推 `noop`，彻底杜绝 `6 → 9` 序号断层！

### 5.4 HLC 形式化状态机、全序破平与自然键身份归并、因果拓扑物化及全流快照协议

#### (1) HLC 三条独立规则、全序破平与自然键规范身份归并（无未定义分支）

1. **Op 不可变原始排序键、确定性全序破平与自然键规范身份归并（Total-Order Semilattice & Canonical ID Convergence）**：
   - 经 `IFO1` AEAD 认证的 `(op.hlc_wall_us, op.hlc_counter, op.device_id)` **绝不被本机改写、绝不按本机时钟钳制、绝不因本机时钟偏差而拒绝**；`sync_item_revisions`、`sync_field_clocks`、`sync_entity_versions` 与 `sync_tombstones` 始终保存该原始认证值。
   - **三类合并算子的严格全序破平规则（彻底消除克隆库/同三元组场景下的未定义分支与到达顺序依赖）**：
     - **墓碑优先全序**：比较键为 `(hlc_wall_us, hlc_counter, actor_id)` 三元组；当墓碑与 `upsert` 的三元组**完全相等**时，`delete` / `revoke` 严格胜过 `upsert`（且 `'revoke' > 'delete'`），即凡 `upsert_3tuple <= tombstone_3tuple` 的写入恒为陈旧 no-op，凡 `tombstone_3tuple >= live_3tuple` 的墓碑恒执行删除并更新 `sync_tombstones`；
     - **多字段标量全序（`sync_field_clocks`）**：当 `local_value != remote_value` 时，按四元组 **`FieldOrderKey = (hlc_wall_us, hlc_counter, actor_id, SHA-256(canonical_json(field_value)))`** 全序裁决（`security_level` / `cloud_policy` 若三元组相等则按 fail-closed 安全优先 `private > normal`、`local_only > cloud_allowed`，合并后恒校验 `private ⇒ local_only`）；
     - **整行版本化实体全序（`sync_entity_versions`）**：定义严格全序五元组 **`EntityVersionKey = (hlc_wall_us, hlc_counter, actor_id, payload_digest, entity_id)`**（均为规范小写 ASCII 字典序；`secret` 若在极端合成场景下五元组仍相同但明文不同，在内存解密态以 `SHA-256(plaintext_secret)` 破平并在关联 `items` 的 `conflict_json` 记录冲突提示）：
       - `remote_key == local_key`：幂等 no-op（在 Pre-Join / 对账中清零 `dirty_version = 0`、置 `synced = 1`）；
       - `remote_key > local_key`：远端严格胜出，覆写本地业务行与 `sync_entity_versions`，清零 `dirty_version = 0`；
       - `remote_key < local_key`：本地严格胜出，常规 `ops:pull` 直接丢弃远端陈旧 Op，Pre-Join / 暂停恢复 / 远古快照对账时保留本地数据并置 **`sync_entity_state.dirty_version = 1`**（即便 `(wall, counter, actor)` 完全相等而 `payload_digest` 不同，全网所有设备也必然与到达顺序无关地收敛到 `payload_digest` 字典序较大的同一版本）。
   - **「同一二级 `UNIQUE` 自然键、不同主键 `id`」规范身份归并协议（Canonical ID Selection & Loser Retirement）**：
     - 适用范围：6 类具备二级 `UNIQUE` 自然键的单行实体——`secret`（`UNIQUE(item_id)`）、`subscription_item`（`UNIQUE(subscription_id, external_key)`）、`relation`（`UNIQUE(from_item_id, to_item_id, kind)`）、`item_snapshot`（`UNIQUE(item_id, revision, role)`）、`folder_snapshot`（`UNIQUE(item_id, revision)`）、`agent_message`（`UNIQUE(session_id, sequence)`）（注：`item_link` 已按 `entity_id = parent_item_id` 整组聚合，无跨 ID 自然键冲突）。
     - **身份不变量**：任何时刻必满足 `业务表主键 id == sync_entity_versions.entity_id == sync_entity_state.entity_id == 后续 sync_outbox.entity_id`。
     - **归并规则**：当远端记录 `(id_R, nat_key, key_R)` 与本地记录 `(id_L, nat_key, key_L)` 命中同一自然键但 `id_R != id_L` 时，按上述全序 **`EntityVersionKey`** 选出唯一胜者 `id_win` 作为**全网规范身份（Canonical ID）**：
       1. **若远端胜出（`key_R > key_L`）**：**严禁**调用保留旧 `id_L` 的本地 `vault::upsert_secret` / `subscriptions::upsert_subscription_item`！必须通过远端规范覆写原语在同一事务内**将业务行主键 `id` 由 `id_L` 原地替换为 `id_R`**（`ON CONFLICT(<nat_key>) DO UPDATE SET id = excluded.id, ...`；其中 `agent_messages` 必须使用 `UPDATE agent_messages SET id = ?id_R, ... WHERE session_id = ? AND sequence = ?` 原地改键，严禁 `DELETE` 以免误触 `memory_evidence(message_session_id, message_sequence)` 的 `ON DELETE CASCADE`；`folder_snapshots` 整树替换 `id_R` 及子 `folder_entries`；`item_relations` 同步将 `sync_relation_sources.relation_id` 由 `id_L` 更新为 `id_R`）；同时删除败者 `sync_entity_versions(kind, id_L)` 与 `sync_entity_state(space_id, kind, id_L)`，**对 `sync_outbox` 中所有尚未推送（`server_seq IS NULL`、`state != 'pushed'`）的 `id_L` 旧行按 §5.3 执行原位 `noop` 擦除（保留原 `op_id` 与 `device_op_seq` 严禁物理删除，确保后续 `seq` 无空洞连续推送与水位推进）**，写入败者封堵墓碑 `sync_tombstones(kind, id_L, hlc = key_R.hlc, actor = key_R.actor, op_kind = 'delete', dirty = 0)`，并写入胜者 `sync_entity_versions(kind, id_R) = key_R` 与 `sync_entity_state(space_id, kind, id_R) = (synced = 1, dirty_version = 0)`；
       2. **若本地胜出（`key_L > key_R`）**：业务表保留本地规范主键 `id_L`，删除可能残留的 `id_R` 版本/状态行，写入败者封堵墓碑 `sync_tombstones(kind, id_R, hlc = key_L.hlc, actor = key_L.actor, op_kind = 'delete')`；若在 Pre-Join / 暂停恢复 / 远古快照对账中发现远端仍持有败者 `id_R`，同时置 `sync_tombstones(kind, id_R).dirty = 1`（补推 `delete(id_R)` 清理对端/快照孤儿状态）与 `sync_entity_state(space_id, kind, id_L).dirty_version = 1`（补推胜者 `id_L`）。由于 `delete` Op 严格按主键 `WHERE id = ?target_id` 删除，`{upsert(id_win), delete(id_lose)}` 以任意顺序到达均严格交换收敛。
2. **服务端入站单向未来门禁（Push-Time Future-Only Sanity Gate）**：
   - 在 `POST /ops:push` 分配 `server_seq` 前，服务端仅校验：
     `MIN_VALID_SYNC_EPOCH_US <= header.hlc_wall_us <= server_utc_us + MAX_SYNC_FUTURE_SKEW_US`
     其中 `MIN_VALID_SYNC_EPOCH_US = 2020-01-01T00:00:00Z`，`MAX_SYNC_FUTURE_SKEW_US = 300s`（+5 分钟，可配置）。
   - **绝不拒绝历史/过去时间戳**：离线数小时/数天产生的 Op 与备份恢复重推数天前的原 HLC Op 均满足 `<= server_utc_us + 300s` 并正常通过！
   - 仅当某台本机系统时钟被误调至未来导致**从未成功推送**（`server_seq IS NULL`、对端未见过）的本地 `pending/failed` Op 收到 `422 sync_clock_skew` 时，UI 提示用户校正系统时钟，并提供显式操作仅对未推送的 `pending/failed` Outbox 行**保持原 `op_id` 与 `device_op_seq` 不变**、按 `device_op_seq ASC` 以校正后的当前单调时钟原地更新 HLC 并重签 `IFO1`（已推送 Op 绝不改写）。
3. **无钳制的标准 Kulkarni 本地 HLC 状态机（严格因果单调）**：
   - **数学不变量**：因为服务端入站门禁已保证每一条获得 `server_seq` 的远端 Op 均满足 `r_wall <= server_received_at + 300s <= current_server_utc + 300s`（绝不会出现 2099 年毒化时钟），因此接收端无需也不得对已入库远端 Op 的观测做向下钳制！
   - `next_local_hlc(pt_us)`：`new_wall = max(l_wall, pt_us)`；若 `new_wall == l_wall` 则 `l_cnt = l_cnt.checked_add(1)?`，否则 `l_cnt = 0`；更新 `(l_wall, l_cnt) = (new_wall, l_cnt)`。
   - `observe_remote_hlc(pt_us, r_wall, r_cnt)`：若 `r_wall > pt_us + 300s`（说明本机时钟落后服务端），仅记录非阻塞 `clock_skew_warning` 提醒用户校时，**不钳制 `l_wall`**，按标准 4 分支精确推进：
     - `new_wall = max(l_wall, r_wall, pt_us)`
     - `new_wall == l_wall && new_wall == r_wall` ⇒ `l_cnt = max(l_cnt, r_cnt) + 1`
     - 仅 `new_wall == l_wall` ⇒ `l_cnt += 1`
     - 仅 `new_wall == r_wall` ⇒ `l_cnt = r_cnt + 1`
     - 其余（严格 `== pt_us`）⇒ `l_cnt = 0`。
   - **推论**：对任意拉取了父事件并随后创建子事件的设备，必然恒满足 **`child_hlc > parent_hlc`**（同时保障修订与标量字段 LWW 因果单调，且 `l_wall` 永不超过真实服务端时间 `+5 分钟`）。

#### (2) 全局不可变修订身份（严禁按 `content_hash` 去重）

- 每条 `Revision` 与对应 `Document` 由不可变 UUIDv7 **`revision_id`**（以及可选 `document_id`、`parent_revision_id`）唯一标识，绝不使用本机自增整数 `revision` 作为跨机主键；同理，`memory_entry_revisions` 线协议携带不可变 UUIDv7 `entry_revision_id`，按 `(hlc_wall_us, hlc_counter, device_id, entry_revision_id)` 确定性线性化本地 `revision = 1..=m` 并同步重映射 `confirmed_revision` / `confirmation_revision`。
- **绝不按 `content_hash` 丢弃修订**：如 [`agent.rs`](../crates/inflow-core/src/agent.rs) 所示，纯元数据修改同样会写入与上一版 `content_hash` 相同但 `patch_json` 不同的新修订。

#### (3) Kahn 最小堆因果拓扑物化（`materialize_item_revisions` + 动态偏移 + 全量引用重映射）

每次收到某条目的新修订 Op（无论双端先 push 后 pull 还是各自离线连续提交 `N`, `N+1`, `N+2`），在同一 `Db::write`（`SyncWriteOrigin::RemoteApply`）事务内执行：

1. 将新修订写入 `sync_item_revisions`（按 `(space_id, revision_id)` 幂等去重）；
2. **因果拓扑优先排序（Kahn Min-Heap Topological Sort）**：
   - 将该 `item_id` 的全部 `sync_item_revisions` 视为有向图（对每条满足 `parent_revision_id` 存在于当前集合的节点建立有向边 `parent_revision_id → revision_id`）；
   - 将全部 `in_degree == 0` 的节点放入最小堆，堆排序键为 **`(hlc_wall_us ASC, hlc_counter ASC, device_id ASC, revision_id ASC)`**；
   - 循环弹出最小堆顶节点编入线性序列 `1..=k`，递减其直接子节点的 `in_degree` 并将归零者入堆（若因极端异常脏数据残留环节点，则按最小堆键确定性弹出破环）；
   - **双重保障**：任意父子修订恒满足 **`local_revision(parent) < local_revision(child)`**，HLC 仅对并发分支确定性破平，且所有收到相同集合的设备输出**逐位一致**的序号映射 `old_rev → new_rev`。
3. 计算**动态防碰撞偏移**：
   `temp_offset = max(相关表当前最大 revision 值, k) + 1`（`i64`）；
4. 执行两阶段偏移重编号（先全加 `+ temp_offset` 避开 `UNIQUE` 冲突，再按 `1..=k` 精确回写），**在同一事务内完整重映射所有依赖整数 `revision` 的表**：
   - `revisions(item_id, revision)`
   - `documents(item_id, revision)`（并刷新 `documents_fts` 与活动代际 `chunks` / `chunks_fts` 的 `chunks.revision`）
   - `item_snapshots(item_id, revision, role)`
   - `folder_snapshots(item_id, revision)`
   - `item_relations.source_revision`：**仅重映射 `source_item_id = item_id` 的关系行**（经 §5.1 `v17 → v18` 溯源重建迁移与 §5.5 拉取前基线预登记保证 **100% 关系行均具备非空 `source_item_id` 与 `sync_relation_sources.source_revision_id`**，通过 `source_revision_id → local_revision` 全量精确重映射，绝不因 `from_item_id = min(a, b)` 误改对端，也绝无遗留 `NULL` 陈旧行）
   - `memory_evidence.source_revision`（见 [`evidence.rs`](../crates/inflow-memory/src/evidence.rs)，线协议同步携带稳定 `source_revision_id`，确保重编号后 `source_revision == items.current_revision` 与 `documents.content_hash == source_hash` 校验绝不误报 `source_changed`）
   - `item_vectors.source_revision`（若最新修订仍是同一 `revision_id` 则同步更新为 `k`，否则删旧向量并入队本地 `EmbedDocument`）
   - `items.current_revision = k` 以及本机未完成队列 `jobs.item_revision`（`status IN ('queued', 'retry_wait')`）；
5. **零补偿 Op**：重编号纯属本地确定性投影，绝不向 `sync_outbox` 生成任何补偿 Op。
6. 若存在 `parent_revision_id` 相同且 `content_hash` 不同的分叉兄弟修订，双版本均完整保留并在 `sync_entity_state.conflict_json` 写入本地冲突提示供 UI 对比/恢复；标量 `items` 字段按字段级原始 HLC LWW 收敛并强制校验 `private ⇒ local_only`。

#### (4) 全流覆盖、含删除墓碑与精确 Op 覆盖水位的两阶段已校验快照协议（`IFS1`）

1. **生成前置条件（5 项必须同时满足）**：
   - `last_pulled_seq == S`、`backfill_state == 'completed'`、`needs_reconcile == 0`，且 `relation_provenance_rebuild_v18_items` 已清空；
   - **本地零在途 Outbox 且零未入队持久脏标记**：不仅 `sync_outbox` 中 `state IN ('pending', 'uploading_blobs', 'failed')` 计数必须为 **0**，还必须同时断言 `sync_entity_state` 中不存在任何 `dirty_fields_json <> '[]' OR dirty_version = 1` 的行、`sync_tombstones` 中属于 `covered_streams` 的 `dirty = 1` 计数为 **0**、且 `covered_streams` 内可同步条目的 `sync_item_revisions.remote_present = 0` 计数为 **0**（防止全局/子流暂停期产生的本地未入队修改被打入声称代表纯远端 `server_seq = S` 的快照）；
   - **6 位同步流精确覆盖门禁**：流位 `b ∈ {0x01, 0x02, 0x04, 0x08, 0x10, 0x20}` 仅在**当前 `sync_settings` 已开启、`sync_config.synced_streams_mask` 已置位（证明自 `seq = 1` 起该流从未被跳过，刚开启开关尚未完成历史流追平前严禁置位）、且快照实际导出对应物理分节**时才可置入 `covered_streams`；生成前核对空间截至 `S` 的 `cumulative_streams`，若 `(covered_streams & cumulative_streams) != cumulative_streams`，本机**直接跳过快照生成**（若某流开关刚由 `false → true` 打开，设备须先从覆盖该流的最新 `verified` 快照或 `after_seq = 0` 完成幂等历史追平与本地回填，方可将该位置入 `synced_streams_mask`）；
   - 全部引用盲化 `blob_id` 经 `blobs:check` 确认已在服务端存在；
   - 除按流物理隔离导出的 6 个业务分节（`core_l1`、`semantic_l2`、`history_l2`、`subscriptions_l2`、`private_l3`、以及使用 `K_vault` 独立加密的 `vault_l3`）及每节内实体对应的 **`sync_field_clocks` 与 `sync_entity_versions`（含 `vault_l3` 内的 `(secret_version_id, hlc, actor_id)`）**外，同步打包三项一致性载荷：
     - **`tombstones_section`**：导出 `sync_tombstones` 中属于 `covered_streams` 的全部删除/撤回墓碑，确保长离线设备或重加入设备不会复活快照前已删除的子记录；
     - **`deferred_ops_section`**：导出当前 `sync_deferred_ops` 中所有 `server_seq <= S` 的延迟回放行，确保冷启动新机在 `S+1` 依赖到达时无损回放；
     - **`device_op_watermarks` 精确 Op 覆盖证明表**：来自 `sync_config.applied_device_watermarks_json`，记录截至 `S` 每台设备已被折叠入本快照的精确连续 Op 前缀 `{ max_contig_seq, last_contig_op_id, extra_op_ids }`（彻底取代依赖当前实体存在性的 `device_max_hlc` 推断，即使子记录先创建后删除不在当前存活表中，也能 100% 证明创建与删除两条 Op 均已被快照覆盖）。
2. **`IFS1Manifest` AEAD 认证头**：封装 `snapshot_id`、`space_id`、`space_generation`、`key_epoch`、`at_server_seq`、`at_chain_hash`、**`covered_streams`**、各导出分节的 **`sections_meta`（含 `stream_bit`、`entity_counts_by_kind`、`section_sha256`）**、`tombstones_count`、`deferred_ops_count`、**`device_op_watermarks`**、`manifest_sha256` 及排序去重的 **`referenced_blob_ids_sha256`**；密文容器复用 `IFB1` 72B 头 + `chunk_flags` 流式分块格式。
3. **上传完整流门禁与初始状态 `pending_verification`**：服务端在 `POST /snapshots` 时同时核验 `at_server_seq <= next_seq - 1`、`at_chain_hash == ops(space_id, at_server_seq).chain_hash`、**`(covered_streams & ops(space_id, at_server_seq).cumulative_streams) == ops(space_id, at_server_seq).cumulative_streams`** 且服务端实算 `SHA-256(referenced_blob_ids_json) == referenced_blob_ids_sha256`（任一不符立即拒绝 `409 Conflict`）；入库后置 `verification_state = 'pending_verification'`，**绝不授权任何裁剪或 GC**。
4. **回读解密、分节实体集与状态等价校验（`:verify` / `:reject`）**：
   - 多设备空间（≥ 2 台未吊销活跃设备）默认要求由**另一台 `synced_streams_mask` 完整覆盖 `covered_streams` 的对端设备**确认；单设备空间或显式开启 `allowProducerReadbackVerify` 时允许生成端回读确认。
   - 校验端执行四重严格核验（**绝不只做 Schema 与外键检查**）：
     1. 完整下载密文核验 `cipher_sha256`，按 `IFB1` 严格 EOF 流式解密，验签 `IFS1Manifest` 并核对 `at_chain_hash`、`covered_streams` 与 `referenced_blob_ids_sha256`；
     2. **分节与流位双射校验**：断言 `covered_streams` 中每一个置位流均物理存在对应分节（未置位流无越权分节），实算每节 `SHA-256` 与每类 `entity_kind` 行数与 `sections_meta` 完全一致，且每节内实体严格满足该流的安全谓词（如 `core_l1` 零 `private`/密码箱行，`vault_l3` 经 `K_vault` 解密通过）；
     3. **实际实体/版本/修订/墓碑集合等价核对**：在隔离临时 SQLite 库导入该快照 `S`（业务分节 + `sync_field_clocks` + `sync_entity_versions` + `tombstones_section` + `deferred_ops_section` + `device_op_watermarks`），验证 Schema/外键完整性并经 `blobs:check` 核验所有引用对象存在；当校验端处于 `last_pulled_seq = S' >= S`（且本地无未推 pending Outbox）时，在临时库继续回放服务端 `(S, S']` 增量 Op，**断言临时库在 `S'` 处所有 `covered_streams` 的规范化实体集、`sync_field_clocks`、`sync_entity_versions`（含 `payload_digest` / `secret_version_id`）、修订集、`tombstones`、`deferred_ops` 及 `device_op_watermarks` 与校验端本机已物化状态逐项完全一致**（若生成端漏导任意实体，或导出了陈旧密码版本/陈旧 `search_history` 置顶态，此处必触发摘要或时钟不匹配并立即拒绝！）；
     4. 全部通过后调用 `POST .../snapshots/{snapshot_id}:verify`；任意一步失败立即调用 `:reject` 清理损坏快照。
   - 仅同时满足 `verification_state = 'verified'` **且 `(covered_streams & ops(space_id, S).cumulative_streams) == ops(space_id, S).cumulative_streams`** 的快照，才可授权 §2.4 的 `prune_cutoff` 推进与 Blob GC。

### 5.5 首次全量回填、非空设备全因果（字段时钟 + 实体版本 + 墓碑）差分合并与两阶段可恢复解绑

1. **非空设备加入已有空间（Pre-Join Full-Causal Diff + Pull-First）**：
   - UI 确认前向用户明示本机既有可同步条目数量，并确保 §5.1 的 `relation_provenance_rebuild_v18_items` 已收口完毕；
   - 严格执行 **4 步全因果合并**，同时解决「条目级 `items.updated_at` 错盖/吞掉字段修改」与「解绑后原地修改密码（`secrets` 同 ID 无新 revision）或置顶搜索历史（`search_history` 同 ID 原地更新）重加入时被远端旧版回灌或漏补推」的全部缺陷：
     1. **拉取前绑定本机因果身份与预登记修订/关系映射**：在写入任何远端数据之前，将 `sync_field_clocks`、`sync_entity_versions` 与 `sync_tombstones` 中 `actor_id = 'local'` 的本地记录统一绑定为本机新生成的 `device_id`；同时将本机全部既有 `(item_id, revision)` 预登记入 `sync_item_revisions`（`remote_present = 0`），并将全部既有 `item_relations`（均具备非空 `source_item_id`）及 `item` 级 `memory_evidence` 的整数 `source_revision` 预登记入 `sync_relation_sources`（绑定稳定 `source_revision_id`）；
     2. **Pull-First 三维度全序因果合并并标注差分**：拉取最新 `verified` `IFS1` 快照（如有，导入本机启用流分节、对应的 `sync_field_clocks` 与 `sync_entity_versions`、`tombstones_section`、`deferred_ops_section` 与 `device_op_watermarks`）+ `ops:pull` 至 `latest_seq`。远端新建实体若未被本机 `tombstone_3tuple >= remote_3tuple` 的 `sync_tombstones` 覆盖则直接落库（若本机墓碑胜出则保持删除并置 `sync_tombstones.dirty = 1`）；远端墓碑若 `remote_tombstone_3tuple >= local_live_3tuple` 则删除本机记录：
        - **多字段标量实体（`sync_field_clocks`：5 类）**：同 UUID 既有行逐字段读取 `local_field_clock` 与 `remote_field_clock`（绝不使用条目级 `updated_at`）：`local_value == remote_value` 时取 `max` 时钟；`local_value != remote_value` 时严格按 §5.4(1) 四元组 **`FieldOrderKey = (hlc_wall_us, hlc_counter, actor_id, value_sha256)`** 全序裁决，远端胜出则覆写该列并更新 `sync_field_clocks`（同时从 `dirty_fields_json` 移除该列），**本机胜出则保留本机值与时钟并将列名并入 `sync_entity_state.dirty_fields_json`**；
        - **「同 ID / 同唯一键、无新 revision」可变实体与子记录（`sync_entity_versions`：12 类，含 `secret`、`search_history`、`folder_snapshot`、`item_snapshot`、`subscription_item`、`memory_evidence`、`source`、`asset`、`item_link`、`relation`、`agent_session`、`agent_message`）**：当远端记录与本机既有记录命中**同一 `entity_id` 或同一二级 `UNIQUE` 自然键**时，严格按 §5.4(1) 五元组 **`EntityVersionKey = (hlc_wall_us, hlc_counter, actor_id, payload_digest, entity_id)`** 及**规范身份归并协议**裁决：
          - `local_digest == remote_digest` 且 `id_L == id_R`：更新时钟为 `max(local_hlc, remote_hlc)`，记 `synced = 1, dirty_version = 0`；
          - `remote_key > local_key`：远端胜出（若 `id_R != id_L`，原子将业务表主键 `id_L` 替换为规范 `id_R`、迁移/清理败者 `id_L` 元数据并落 `dirty = 0` 封堵墓碑；对 `secret` 解密远端 `vault_bundle` 并以本机 `Vault::seal` 重封存），更新 `sync_entity_versions(kind, id_R)`，记 `synced = 1, dirty_version = 0`；
          - **`local_key > remote_key`**（含 `local_hlc > remote_hlc` 以及三元组完全相等但本地 `(payload_digest, id_L) > (remote_digest, id_R)` 的破平分支）：**本机版本胜出**，严禁远端旧 `vault_bundle` / 旧 `upsert` 回灌覆盖本机数据！保留本机规范主键 `id_L` 与内容，在 `sync_entity_state(space_id, kind, id_L)` 置 **`dirty_version = 1`**；若 `id_R != id_L`，同时写入败者封堵墓碑 `sync_tombstones(kind, id_R, dirty = 1)` 以便补推清理远端败者 `id_R`；
        - **修订维度（`sync_item_revisions`）**：远端拉取到的 `revision_id` 记为 `remote_present = 1`，本机独有保持 `remote_present = 0`，执行 Kahn 拓扑物化；
     3. **基于实际差分的 `SyncBackfillTask`**：启动补推扫描（见第 2 条）；
     4. **推送收敛**：按 `device_op_seq ASC` 推送 `sync_outbox`，全设备收敛到双方修订并集、墓碑上界、胜出标量字段与胜出规范主键整行实体版本（托管对象经 `blobs:check` 自动秒传去重）。
2. **基于实际状态差分的 `SyncBackfillTask`（全覆盖初始化、加入、全局暂停恢复 `enabled: false → true` 与子流开启）**：
   - **完整触发清单**：`init_sync_space`、`join_sync_space`、**全局同步恢复（`sync_settings.enabled: false → true` 或 `inflow sync resume`）**、**任意独立子流开关开启（`false → true`）**，以及启动时检测到残留脏标记/`backfill_state != 'completed'`，均共用同一可中断续跑流程：**先执行一次 `ops:pull`（新开子流若未在 `synced_streams_mask` 中则先从覆盖该流的最新 `verified` 快照或 `after_seq = 0` 追平）按上述全序规则合并远端增量，再运行 `SyncBackfillTask` 扫描器**（每批 100 条，单次 `Db::write` 原子提交并推进 `backfill_cursor`）：
     - **多字段标量级（5 类）**：若符合当前启用流条件的实体在 `sync_entity_state` 中**无记录（或 `synced = 0`）或 `dirty_fields_json` 非空** → 携带 `sync_field_clocks` 生成**全新 `Uuid::now_v7()` `op_id`**（分配新 `device_op_seq`）的标量 Op 入队，同事务清空 `dirty_fields_json`、置 `synced = 1`；
     - **修订/文档级**：对每条 `sync_item_revisions.remote_present = 0` 的本机 `revision_id`（及未同步的 `memory_entry_revision`）生成全新 `Uuid::now_v7()` Op 入队；
     - **整行版本化实体与子记录级（12 类，覆盖解绑离线、暂停期与自然键胜出更新）**：对符合启用流条件且未被远端更高/相等三元组墓碑覆盖的 `source`、`asset`、`item_link`、`item_snapshot`、`folder_snapshot`、`relation`、`memory_evidence`、`search_history`、`agent_session`、`agent_message`、`subscription_item`、`secret`，只要在 `sync_entity_state` 中**无记录（或 `synced = 0`）或 `dirty_version = 1`** → 以当前业务行规范主键 `entity_id` 携带 `sync_entity_versions` 中的 `(payload_digest, hlc_wall_us, hlc_counter, actor_id)` 生成全新 `Uuid::now_v7()` 的 `upsert` / `promote_managed` / `vault_bundle` Op 入队，并同事务置 `dirty_version = 0, synced = 1`；
     - **墓碑级**：对启用流范围内 `sync_tombstones.dirty = 1`（含暂停期删除/权限收窄撤回、自然键归并淘汰远端败者 `id_R`、或远端仍存活但本机已转为未启用 `private`/密码箱不可同步态）的记录生成 `delete` / `revoke` Op 并置 `dirty = 0`；
   - 全部扫描完毕后将对应流位并入 `sync_config.synced_streams_mask` 并置 `backfill_state = 'completed'`。
3. **两阶段可恢复解绑（`disconnect_sync`，诚实跨存储边界）**：
   - SQLite 事务无法原子覆盖 `SecretFile` 文件重写，因此采用**持久化围栏 + 幂等清理 + 启动恢复**的三阶段协议：
     - **Phase 1（SQLite 持久围栏）**：停止 `SyncService`，若存在 `remote_only` 对象先提示用户确认；在 `Db::write` 内置 `sync_config.lifecycle_state = 'disconnecting'` 与 `sync_settings.enabled = false`；
     - **Phase 2（幂等外部清理）**：best-effort 调用远端吊销本设备 → 清理 `SecretFile` 中 `sync_secret:rsk:*` 与 `sync_secret:device_token`（若文件写入失败，保留 `disconnecting` 围栏并返回 `secret_store_error`，允许用户重试或下次启动自动续完）；
     - **Phase 3（最终 SQLite 会话清空）**：仅在 Phase 2 `SecretFile` 清理成功后，执行单次 `Db::write` 删除 `sync_config` 并清空其余 **7 张**空间会话状态表（共清空 **8 张**空间绑定表：`sync_config`、`sync_outbox`、`sync_entity_state`、`sync_item_revisions`、`sync_relation_sources`、`sync_blobs`、`sync_deferred_ops`、`sync_reconcile_seen`；**100% 保留业务数据以及不含任何远端凭据的 3 张常驻本地因果表 `sync_field_clocks`、`sync_entity_versions`、`sync_tombstones` 与 `app_metadata["local_hlc_watermark"]`**，保障解绑后一切离线字段编辑、原地改密/置顶与删改在重新加入时因果顺序丝毫不丢）。
   - **启动恢复与孤儿清理（`IwCore::open`）**：
     - 检测到 `lifecycle_state = 'disconnecting'` → 自动续跑 Phase 2 → Phase 3；
     - 无 `sync_config` 但存在残留 `sync_secret:*` 槽位 → 幂等清除孤儿密钥；
     - `lifecycle_state = 'active'` 但 `SecretFile` 缺少所需密钥 → fail-closed 进入 `CredentialMissing` 状态拒绝同步，引导重新导入恢复码或解绑。

### 5.6 服务端备份恢复、`server_seq` 回退检测与精确 Op 水位对账状态机

- 服务端在 `spaces` 维护 `space_generation`（UUIDv7）与 `head_chain_hash`；每条 `ops` 记录 `chain_hash = SHA-256(prev_chain_hash || server_seq_be || op_id_bytes)`（`server_seq = 1` 时 `prev_chain_hash` 为 32 字节 0）。
- `ops:pull` 携带 `(space_generation, after_seq, known_chain_hash)`；若 `space_generation` 不符、`after_seq > latest_seq` 或 `ops(after_seq).chain_hash != known_chain_hash`，服务端返回 **`409 Conflict`（`sync_server_rewound`）**。
- **可续跑 5 步快照感知安全对账状态机（基于精确 Op 覆盖水位、实体版本与墓碑，零重复重推、零旧版回灌、零已删复活、零漏补）**：
  1. 冻结常规推送，置 `sync_config.needs_reconcile = 1`，清空旧 `sync_reconcile_seen`；
  2. 重置 `last_pulled_seq = 0`、`last_pulled_chain_hash = ""` 并采纳服务端新 `space_generation`；若恢复后的服务端存在最新 `verified` 快照 `S`，先拉取并解析快照（读取 **`snapshot.device_op_watermarks`**、各流业务分节及随节导出的 **`sync_field_clocks` 与 `sync_entity_versions`**、`tombstones_section`、`deferred_ops_section` 及 `referenced_blob_ids_json`），再拉取 `after_seq = S`（无快照则为 `0`）之后的全部增量 `ops:pull` 持久化写入 `sync_reconcile_seen`，按 §5.5 三维度因果规则（`sync_field_clocks` + `sync_entity_versions` + `sync_tombstones`）差分合并到本地业务库（若恢复的是更早远古快照 `S_old`，其中同 ID 的密码/`search_history` 等处于旧版本，本机更高 HLC 的 `sync_entity_versions` 会拒绝旧值回灌并置 **`sync_entity_state.dirty_version = 1`**；已删除记录则由更高 HLC 的 `sync_tombstones` 拒绝复活并置 `dirty = 1`）；
  3. **`sync_outbox` 全量历史行（`pushed` 与已载荷压缩 `compacted`）三分支精确判定（单事务，零序号断层、绝不依赖当前存活实体存在性推断）**：
     - 预备收敛：若本地因上次崩溃残留 `state IN ('pending', 'uploading_blobs', 'failed')` 但其 `op_id IN sync_reconcile_seen` 的行，先直接校正为 `state = 'pushed', server_seq = seen.server_seq`；随后对全部 `state IN ('pushed', 'compacted')` 的历史行逐行判定：
     - **分支 A（`op_id IN sync_reconcile_seen`）**：仍在恢复后服务端的增量日志中 → 更新 `server_seq` 为恢复后新序号，保持原 `pushed` 或 `compacted` 状态不变；
     - **分支 B（存在恢复快照 `S`，且 `w = S.device_op_watermarks[outbox.device_id]` 满足：`outbox.device_op_seq <= w.max_contig_seq` 且本地永久序号台账核验 `op_id_at(w.max_contig_seq) == w.last_contig_op_id`，或 `(outbox.device_op_seq, outbox.op_id) IN w.extra_op_ids`）**：由于 `sync_outbox` 永不物理删行，即便 `w.max_contig_seq` 落在早已 `compacted` 的远古区间（如 `S_0` 的 `seq = 6`），本地仍能 100% 精确核验 `op_id_at(6)` 锚点，直接证明该 Op 已被折叠进当前链上的快照 `S`（**即使该 Op 操作的子记录随后已被另一条 `delete` Op 删除、不再存在于快照当前存活表中，创建与删除两条 Op 也均确定性命中分支 B**） → **保持原 `pushed` 或 `compacted` 状态（更新 `server_seq = S`，零重复重推、零复活风险！）**；
     - **分支 C（既不在 `sync_reconcile_seen`、也不被 `S.device_op_watermarks` 覆盖——确属服务端回滚丢失）**：
       - **子分支 C1（`state == 'pushed'`，原始实体载荷 `payload_json` 尚未压缩）**：**按 `device_op_seq ASC` 原样重置为 `state = 'pending', server_seq = NULL, attempts = 0, next_retry_at = NULL`**（保留原 `op_id`、原 `device_op_seq`、原 `hlc` 与原负载；经 §5.4(1) 单向未来门禁无阻重推，且对端接收侧 `sync_entity_versions` / `sync_tombstones` 额外提供幂等防回退、防复活兜底）；
       - **子分支 C2（`state == 'compacted'`，例如本地曾基于新快照 `S_1` 压缩了 `1..=8`，随后服务端回滚到仅覆盖 `1..=6` 的远古备份 `S_0`，导致 `seq = 7, 8` 既已被压缩又不在 `S_0` 中）**：**在同一事务内按 §5.3 将这些未覆盖的 `compacted` 槽位（`seq = 7, 8`）原位提升为待推 `noop`**：保留原 `op_id`、`device_op_seq` 与原 `(hlc_wall_us, hlc_counter)` 不变，置 `state = 'pending', server_seq = NULL, attempts = 0, next_retry_at = NULL, op_streams = 1, entity_kind = 'noop', entity_id = op_id, op_kind = 'noop', payload_json = '{}', blob_refs_json = '[]'`！即使其原有业务效果已被后续状态覆盖（使下一步状态差分无需生成新业务 Op），`seq = 7, 8` 也会立即作为合法 `IFO1WirePayload` `noop` 推出，使服务端与全网对端的 `max_contig_seq` 从 `6` 无缝推进至 `7 → 8`，**彻底杜绝 `6 → 9` 永久序号空洞**，且崩溃重跑完全幂等；
     - **`sync_blobs` 精准复核**：已在恢复后 `verified` 快照 `referenced_blob_ids_json` 或 `sync_reconcile_seen` 中确认存在的对象保持 `remote_state = 'present'`，仅对其余 `local_state = 'present'` 对象重置 `remote_state = 'missing'` 交由 `blobs:check` 核验补传；
  4. **已压缩槽位的业务状态差分补齐**：复用 §5.5 统一状态差分引擎，针对子分支 C2 已压缩区间内本机相比「恢复快照 `S` ∪ 增量 Op 合并态」仍处于因果领先的业务状态——**缺失的实体/修订（`remote_present = 0`）、胜出的标量字段（`dirty_fields_json` 非空）、胜出的同 ID 整行版本（`dirty_version = 1`，如已在 `S_1` 后被载荷压缩的改密码或置顶操作）以及胜出的删除/撤回墓碑（`sync_tombstones.dirty = 1`）**——在 `last_device_op_seq` 之后紧接 `7, 8` 连续分配新 `device_op_seq`（如 `seq = 9`）与全新 `Uuid::now_v7()` `op_id` 补推；
  5. 清空 `sync_reconcile_seen`、置 `needs_reconcile = 0`，恢复常规严格 FIFO 推拉（依次推出 `7, 8, 9...`）。

---

## 6. 服务端 `inflow-sync-server` 协议、存储与自建部署方案

### 6.1 服务端 SQLite WAL Schema（独立库 `meta.db`）

```sql
CREATE TABLE IF NOT EXISTS spaces (
    id TEXT PRIMARY KEY NOT NULL,
    space_generation TEXT NOT NULL,           -- UUIDv7，检测备份恢复/重建
    key_epoch INTEGER NOT NULL DEFAULT 1,
    present_streams INTEGER NOT NULL DEFAULT 0,-- 6-bit 独立同步流按位或（0x01..=0x3F）
    next_seq INTEGER NOT NULL DEFAULT 1,
    head_chain_hash TEXT NOT NULL DEFAULT '',
    created_at INTEGER NOT NULL,
    CHECK (present_streams BETWEEN 0 AND 63)
);

CREATE TABLE IF NOT EXISTS devices (
    id TEXT PRIMARY KEY NOT NULL,
    space_id TEXT NOT NULL REFERENCES spaces(id) ON DELETE CASCADE,
    token_hash TEXT NOT NULL UNIQUE,          -- SHA-256(device_token)，不存明文
    profile_key_epoch INTEGER NOT NULL DEFAULT 1,
    encrypted_profile BLOB NOT NULL,          -- IFD1 密文档案（不含明文设备名/主机名）
    acked_seq INTEGER NOT NULL DEFAULT 0,     -- 客户端持久化提交后上报的确认水位
    created_at INTEGER NOT NULL,
    last_seen_at INTEGER,
    revoked_at INTEGER
);

CREATE TABLE IF NOT EXISTS ops (
    space_id TEXT NOT NULL REFERENCES spaces(id) ON DELETE CASCADE,
    server_seq INTEGER NOT NULL,              -- space 内严格单调递增
    op_id TEXT NOT NULL,                      -- 严格 UUIDv7（服务端校验 version == 7）
    device_id TEXT NOT NULL,
    key_epoch INTEGER NOT NULL,
    op_streams INTEGER NOT NULL,              -- 6-bit 流掩码 1..=63（解析自认证 IFO1Header.flags）
    cumulative_streams INTEGER NOT NULL,      -- prev_cumulative_streams | op_streams
    hlc_wall_us INTEGER NOT NULL,
    hlc_counter INTEGER NOT NULL,
    chain_hash TEXT NOT NULL,                 -- SHA-256(prev_chain_hash || server_seq_be || op_id)
    envelope_bytes BLOB NOT NULL,             -- IFO1 完整二进制头+密文（<= 256 KiB）
    created_at INTEGER NOT NULL,
    PRIMARY KEY (space_id, server_seq),
    UNIQUE (space_id, op_id),
    CHECK (op_streams BETWEEN 1 AND 63),
    CHECK (cumulative_streams BETWEEN 1 AND 63)
);
CREATE INDEX IF NOT EXISTS idx_ops_created ON ops(space_id, created_at);

CREATE TABLE IF NOT EXISTS blobs (
    space_id TEXT NOT NULL REFERENCES spaces(id) ON DELETE CASCADE,
    blob_id TEXT NOT NULL,                    -- 64 位小写 hex（盲化 HMAC-SHA256）
    cipher_size INTEGER NOT NULL,
    storage_key TEXT NOT NULL,                -- ab/cd/<blob_id>
    created_at INTEGER NOT NULL,
    last_referenced_at INTEGER NOT NULL,
    PRIMARY KEY (space_id, blob_id)
);

CREATE TABLE IF NOT EXISTS blob_upload_sessions (
    upload_id TEXT PRIMARY KEY NOT NULL,
    space_id TEXT NOT NULL REFERENCES spaces(id) ON DELETE CASCADE,
    device_id TEXT NOT NULL,
    blob_id TEXT NOT NULL,
    total_cipher_size INTEGER NOT NULL,
    received_bytes INTEGER NOT NULL DEFAULT 0,
    temp_path TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_blob_upload_active
    ON blob_upload_sessions(space_id, device_id, blob_id);

CREATE TABLE IF NOT EXISTS snapshots (
    id TEXT PRIMARY KEY NOT NULL,
    space_id TEXT NOT NULL REFERENCES spaces(id) ON DELETE CASCADE,
    at_server_seq INTEGER NOT NULL,
    at_chain_hash TEXT NOT NULL,
    key_epoch INTEGER NOT NULL,
    covered_streams INTEGER NOT NULL,         -- 快照覆盖的 6-bit 独立同步流掩码（与 IFS1Manifest AAD 绑定）
    cipher_size INTEGER NOT NULL,
    cipher_sha256 TEXT NOT NULL,
    storage_key TEXT NOT NULL,
    referenced_blob_ids_json TEXT NOT NULL,   -- 盲化 blob_id 列表，供 GC 保护
    referenced_blob_ids_sha256 TEXT NOT NULL,
    producer_device_id TEXT NOT NULL,
    verification_state TEXT NOT NULL DEFAULT 'pending_verification',
    verified_by_device_id TEXT,
    verified_at INTEGER,
    created_at INTEGER NOT NULL,
    CHECK (covered_streams BETWEEN 1 AND 63),
    CHECK (length(at_chain_hash) = 64),
    CHECK (length(cipher_sha256) = 64),
    CHECK (length(referenced_blob_ids_sha256) = 64),
    CHECK (verification_state IN ('pending_verification', 'verified', 'rejected'))
);
CREATE INDEX IF NOT EXISTS idx_snapshots_verified
    ON snapshots(space_id, verification_state, at_server_seq DESC);
```

### 6.2 HTTP REST + SSE 接口契约

| 接口 | 鉴权 | 说明 |
| --- | --- | --- |
| `GET /v1/health` | 无 | 返回服务版本、运行模式与最小健康状态（不暴露空间/设备数） |
| `POST /v1/spaces` | `Bearer <BOOTSTRAP_TOKEN>` | 接收客户端预生成的 `{ space_id, device_id, profile_key_epoch, encrypted_profile }`（校验 UUIDv7、冲突返回 `409`），创建空间并注册首台设备，返回 `space_generation` 与一次性 `device_token` |
| `POST /v1/spaces/{id}/devices` | 已授权 `device_token` 或 `BOOTSTRAP_TOKEN` | 接收客户端预生成的 `{ device_id, profile_key_epoch, encrypted_profile }`（冲突返回 `409`），返回一次性 `device_token` |
| `PUT /v1/spaces/{id}/devices/{device_id}/profile` | 已授权 `device_token`（限本人或同空间） | 更新 `{ profile_key_epoch, encrypted_profile }` |
| `GET /v1/spaces/{id}/devices` | 已授权 `device_token` | 列出设备 `id`、`profile_key_epoch`、`encrypted_profile`、`acked_seq`、创建时间、最后在线时间与吊销状态 |
| `DELETE /v1/spaces/{id}/devices/{device_id}` | 已授权 `device_token` | 标记设备 `revoked_at` 并立即断开其活跃 SSE 连接 |
| `POST /v1/spaces/{id}/devices/ack` | 已授权 `device_token` | 上报本机已持久化提交的 `(acked_seq, chain_hash)`（仅在单调前进且链哈希匹配时更新） |
| `POST /v1/spaces/{id}/ops:push` | 已授权 `device_token` | 批量提交 `IFO1` 二进制信封（单批 ≤ 4 MiB / 200 条）；校验 `op_id` 为 UUIDv7、`IFO1Header`（含合法 6-bit `op_streams`）、**单向未来时钟门禁** `MIN_VALID_SYNC_EPOCH_US <= hlc_wall_us <= server_utc_us + 300s`（超前返回 `422 sync_clock_skew`，**绝不拒绝历史离线/补推 Op**）、`blob_refs` 已就绪；幂等去重、分配单调 `server_seq` / `cumulative_streams` / `chain_hash` 并广播 SSE |
| `GET /v1/spaces/{id}/ops:pull?space_generation=G&after_seq=N&known_chain_hash=H&limit=200` | 已授权 `device_token` | 校验 `space_generation` / 链哈希（不符返回 `409 sync_server_rewound`）；按 `server_seq` 升序返回 `IFO1` 信封及 `latest_seq`、`min_available_seq`、`present_streams` |
| `POST /v1/spaces/{id}/blobs:check` | 已授权 `device_token` | 批量检查盲化 `blob_id` 是否已存在（秒传去重） |
| `PUT /v1/spaces/{id}/blobs/{blob_id}` | 已授权 `device_token` | 单次流式上传 ≤ 8 MiB 的 `IFB1` 密文对象 |
| `POST /v1/spaces/{id}/blobs:uploads` | 已授权 `device_token` | 幂等创建或恢复大对象分片上传会话，返回 `{ upload_id, blob_id, offset, max_part_bytes: 8388608, expires_at }` |
| `HEAD /v1/spaces/{id}/blobs:uploads/{upload_id}` | 已授权 `device_token` | 返回 `Upload-Offset` 与 `Upload-Length` 供客户端断点续传 |
| `PATCH /v1/spaces/{id}/blobs:uploads/{upload_id}` | 已授权 `device_token` | 携带 `Upload-Offset` 头追加上传 ≤ 8 MiB 分片（偏移不匹配返回 `409 Conflict`） |
| `POST /v1/spaces/{id}/blobs:uploads/{upload_id}:complete` | 已授权 `device_token` | 校验 `received_bytes == total_cipher_size` 与 72 字节 `IFB1` 头有效后，原子发布到 `blobs/ab/cd/<blob_id>` 并删除会话 |
| `GET /v1/spaces/{id}/blobs/{blob_id}` | 已授权 `device_token` | 流式下载 `IFB1` 密文对象，支持 HTTP `Range: bytes=<offset>-`（`206 Partial Content`）；客户端先落盘 `<tmp>/sync-dl-<blob_id>.part` 再解密入库 |
| `POST /v1/spaces/{id}/snapshots` | 已授权 `device_token` | 上传 `IFS1` 快照（强制核验 `at_chain_hash`、`(covered_streams & ops(at_server_seq).cumulative_streams) == ops(at_server_seq).cumulative_streams` 与 `referenced_blob_ids_sha256`，否则 `409`），初始状态必为 `pending_verification` |
| `GET /v1/spaces/{id}/snapshots/latest` | 已授权 `device_token` | 查询并流式下载最新 `verified` 快照（支持 `?include_pending=true` 供对端设备执行校验） |
| `POST /v1/spaces/{id}/snapshots/{snapshot_id}:verify` | 已授权 `device_token` | 对端设备（或单机显式开启时的生成端）完成全量回读解密、分节与流位双射、`tombstones_section` + `deferred_ops_section` + `device_op_watermarks`、回放至本机水位的实际实体集等价核对及引用对象校验后确认 `verified` |
| `POST /v1/spaces/{id}/snapshots/{snapshot_id}:reject` | 已授权 `device_token` | 报告校验失败，置 `rejected` 并清理损坏快照文件（不触发任何 Op/Blob 裁剪） |
| `GET /v1/spaces/{id}/events` | 已授权 `device_token` | SSE 实时通知中转（`text/event-stream`），支持 `Last-Event-ID`，仅推送 `{space_generation, latest_seq, sender_device_id}` 与 30s `: keepalive` 心跳 |

### 6.3 服务端与客户端传输安全加固

- **服务端安全**：
  - 严格校验 `blob_id`（64 位小写 hex）、`op_id`（UUIDv7）、`space_id`/`device_id`（UUID）与 `upload_id` 形状，对象目录仅接受 `^[0-9a-f]{2}/[0-9a-f]{2}/[0-9a-f]{64}$`；
  - 强制请求体上限（Op 批次 ≤ 4 MiB、单 Op ≤ 256 KiB、分片 ≤ 8 MiB、单 Blob ≤ 256 MiB）、单设备速率限制与总磁盘配额 `INFLOW_SYNC_MAX_STORAGE_BYTES`；
  - 所有鉴权使用 `SHA-256(token)` + 常量时间比较；访问日志绝不记录 `Authorization` 头或敏感字段。
- **客户端 `SyncNetworkPolicy`**：
  - 允许公网 **HTTPS**、局域网（RFC 1918）、Tailscale（`100.64.0.0/10`）与 `127.0.0.1`；
  - 非 loopback 明文 `http://` 必须显式勾选 `allowInsecureHttp` 并展示风险提示（明文 HTTP 会暴露 `device_token`）；支持自定义自签 CA 证书路径 `customCaPath`；
  - **恒拒绝**链路本地云元数据地址（`169.254.169.254`、`fd00:ec2::254`、`100.100.100.200`、`metadata.google.internal`），**禁止跨源重定向**并绝不透传 `Authorization` 头。

### 6.4 自建部署样板（Docker Compose + Caddy / 内网穿透）

**1. 公网域名极简部署（1 核 1G VPS 即可运行）**

```yaml
# docker-compose.yml（示例）
services:
  inflow-sync:
    image: ghcr.io/belowthetree/inflow-sync-server:latest
    restart: unless-stopped
    environment:
      INFLOW_SYNC_BIND: "0.0.0.0:8787"
      INFLOW_SYNC_DATA_DIR: "/data"
      INFLOW_SYNC_BOOTSTRAP_TOKEN: "${INFLOW_SYNC_BOOTSTRAP_TOKEN}" # 至少 32 字节强随机串
      INFLOW_SYNC_MAX_STORAGE_BYTES: "21474836480"                  # 20 GiB 磁盘上限保护
      # Phase 1 强制忽略/禁用裁剪；Phase 2+ 仅在有全流覆盖且 verified 的 IFS1 快照后生效
      INFLOW_SYNC_RETENTION_DAYS: "0"
    volumes:
      - ./sync-data:/data

  caddy:
    image: caddy:2-alpine
    restart: unless-stopped
    ports:
      - "80:80"
      - "443:443"
    volumes:
      - ./Caddyfile:/etc/caddy/Caddyfile:ro
      - ./caddy-data:/data
    depends_on:
      - inflow-sync
```

```text
# Caddyfile（SSE 禁用代理缓冲）
sync.example.com {
    reverse_proxy inflow-sync:8787 {
        flush_interval -1
    }
}
```

**2. 零公网暴露推荐方案（Tailscale / Cloudflare Tunnel）**

- 直接将 `inflow-sync-server` 仅监听 `127.0.0.1:8787`，通过 **Tailscale Serve**（自动提供 MagicDNS HTTPS 证书）或 **Cloudflare Tunnel** 接入，外网攻击面接近为零。

**3. 备份与灾难恢复**

- 定期对 `./sync-data`（使用 SQLite `.backup` API 热备 `meta.db` + 增量同步 `blobs/` 目录）做冷备；
- 恢复旧备份时，管理员启动参数可重置 `space_generation`，即便未手工重置，§5.6 的 `chain_hash` 与 `after_seq > latest_seq` 校验也会自动触发客户端 5 步快照感知安全对账，精准重推回滚丢失的 Op 且绝不重复重推快照已覆盖的历史记录；
- 备份介质失窃不泄露明文，但**用户必须离线妥善保管 `RSK` 恢复码**（丢失 `RSK` 且所有已登录设备同时损坏时，密文永久不可恢复）。

---

## 7. 后台调度、电源感知、跨层契约、桌面 UI、CLI/MCP 与 i18n

### 7.1 `SyncService` 生命周期与电源感知

- 随 `IwCore::start_worker()` 启动，字段在 `IwCore` 中声明于 `worker` 之前，退出时优雅取消在飞 HTTP/SSE 流并等待线程收口。
- 复用 [`watch/platform.rs`](../crates/inflow-core/src/watch/platform.rs) 的 `PowerMonitor` 与 `EcoQosGuard`：

| 电源档位 | 调度与中转行为 |
| --- | --- |
| **`PowerProfile::Ac`** | 保持 SSE 长连接实时唤醒；本地新变更防抖 2s 后立即 `push`，`structural` 对象立即拉取，`managed_asset` 按阈值自动后台同步 |
| **`PowerProfile::Battery`** | SSE 维持低开销心跳；批量上传防抖延至 30s，暂停 `managed_asset` 大对象自动下载（`structural` 与手动点击仍放行），启用 `EcoQosGuard` |
| **`PowerProfile::EcoSaver`** | 断开 SSE 并暂停后台自动推拉（用户点击「立即同步」仍强制放行） |
| **休眠唤醒 (`Resume`)** | 延迟 15 秒等待网络就绪后自动重连 SSE 并追平 `after_seq` 增量 |

### 7.2 领域错误码与限幅（计划新增）

- 在 [`error.rs`](../crates/inflow-domain/src/error.rs) 新增 9 个稳定 `ErrorCode`（只增不改既有码）：
  - `SyncAuthError => "sync_auth_error"`
  - `SyncConfigError => "sync_config_error"`
  - `SyncCryptoError => "sync_crypto_error"`
  - `SyncDeviceRevoked => "sync_device_revoked"`
  - `SyncNetworkError => "sync_network_error"`
  - `SyncBlobUnavailable => "sync_blob_unavailable"`
  - `SyncServerRewound => "sync_server_rewound"`
  - `SyncRemoteReferenceUnavailable => "sync_remote_reference_unavailable"`
  - `SyncClockSkew => "sync_clock_skew"`
- 在 [`limits.rs`](../crates/inflow-domain/src/limits.rs) 新增同步限幅常量：`MAX_SYNC_OP_CIPHER_BYTES = 256 KiB`、`MAX_SYNC_PUSH_BATCH_OPS = 200`、`MAX_SYNC_PUSH_BATCH_BYTES = 4 MiB`、`MAX_SYNC_UPLOAD_PART_BYTES = 8 MiB`、`SYNC_INLINE_CONTENT_MAX_BYTES = 64 KiB`、`SYNC_BLOB_CHUNK_BYTES = 4 MiB`、`DEFAULT_SYNC_AUTO_DOWNLOAD_MAX_BYTES = 20 MiB`、`MAX_SYNC_FUTURE_SKEW_SECS = 300`（单向未来门禁）、`MIN_VALID_SYNC_EPOCH_US = 1_577_836_800_000_000`（`2020-01-01T00:00:00Z`）、`MAX_SYNC_DEFERRED_OPS = 10_000`（仅诊断告警阈值，绝不静默丢弃）。

### 7.3 桌面契约规划（计划新增 12 条数据 command）

> 当前 [`desktop-contract.md`](./desktop-contract.md) 仍维持 **144 command（114 数据 + 30 纯窗口/桌面壳）** 不变；实施 Phase 1 时按契约规范同步更新四清单与 [`no_legacy_core.rs`](../desktop/src-tauri/tests/no_legacy_core.rs)。

| command | 说明 |
| --- | --- |
| `get_sync_settings` / `update_sync_settings` | 读取/更新 `app_metadata["sync_settings"]`（热生效至 `SyncService`；当全局 `enabled` 或任意子流开关由 `false → true` 时，自动先 `ops:pull` 追平再触发 `SyncBackfillTask` 排空暂停期持久脏标记） |
| `get_sync_status` | 返回连接态、生命周期态（`active` / `disconnecting` / `credential_missing`）、SSE 在线状态、电源暂停态、回填进度（`backfillState`）、`needsReconcile`、待推送 Op 数、待下载 Blob 数、延迟队列数、冲突计数、时钟告警与最近错误码 |
| `test_sync_server` | 探测 `/v1/health` 与 TLS / `SyncNetworkPolicy` 连通性（不落盘） |
| `init_sync_space` | 本地预生成 `space_id` / `device_id`（UUIDv7）与独立 `RSK`、提交 `IFD1` 档案建空间、启动 `SyncBackfillTask` 全量回填既有库，并返回一次性恢复码 |
| `join_sync_space` | 本地预生成 `device_id`（UUIDv7）、加密 `IFD1` 档案并携带 `RSK` 恢复码加入既有空间（确认前显示本机预存条目数），先绑定本地 `sync_field_clocks`/`sync_entity_versions`/`sync_tombstones` 与预登记本地修订/关系映射，再 Pull-First 按字段时钟与实体版本时钟 LWW 合并并按差分回填 |
| `disconnect_sync` | 执行三阶段可恢复解绑（SQLite `disconnecting` 围栏 → 幂等清理 `SecretFile` → 清空全部 **8 张**空间绑定同步状态表，100% 保留业务数据及 3 张常驻本地因果表 `sync_field_clocks`/`sync_entity_versions`/`sync_tombstones`；提示未下载 `remote_only` 数量） |
| `sync_now` | 立即触发一次双向推拉同步或安全全量对账（绕过省电暂停） |
| `list_sync_devices` / `revoke_sync_device` | 列出设备（按 `profile_key_epoch` 解密 `IFD1` 档案展示名称）及远程吊销指定设备 |
| `download_sync_blob` | 对 `remote_only` 的 `managed_asset` 按需断点续传下载解密并缓存至 `objects/` |
| `export_sync_recovery_key` | 经显式确认后一次性在本地展示恢复码（严禁进日志或错误详情） |

### 7.4 桌面 UI 规划

- 在 [`SettingsDialog.tsx`](../desktop/src/components/SettingsDialog.tsx) 新增第 11 设置分区 **「多机同步 / Multi-Device Sync」**：
  - 顶部状态卡：连接状态徽标（`已连接` / `同步中` / `回填中` / `离线` / `省电暂停` / `需要对账` / `解绑中` / `缺少密钥` / `设备已吊销`）、待上传/待下载/延迟依赖计数、时钟偏差提示（含校正本机时钟后重签未推送异常未来 Op 的快捷入口）、未决正文冲突入口与 **「立即同步」**；
  - 两步初始化/加入向导：**「创建新同步空间」**（展示恢复码并强制勾选「我已离线保存恢复码」）或 **「加入已有空间」**（展示本机既有条目数提示）；
  - 策略与边界开关：自动下载大文件阈值（默认 `20 MiB`）、AI 语义层同步（默认开）、历史/订阅同步（默认关）、明确标注「高敏数据默认不同步（密码保险箱、私密条目、API 密钥、本机抑制密钥与配置文件）」；
  - 设备管理表：解密后的设备名称、系统、最后在线时间、`ackedSeq` 水位与「吊销访问」。
- 条目详情与预览区：对 `remote_only` 的 `managed_asset` 提供大小显示与一键下载按钮；对异机 `reference` 文件/文件夹显示源设备徽标与只读提示；对 `conflict_json` 非空条目提供双修订对比与恢复入口。

### 7.5 CLI 与 MCP 边界

- **CLI**：新增 `inflow sync {status,init,join,disconnect,now,devices,revoke,pause,resume}` 子命令组（支持 `--lang` 与 `--json`）。**安全铁律**：严禁通过命令行参数明文传入恢复码或 Token，统一使用 `--recovery-key-stdin` / `--token-env` 或交互式无回显读取。
- **MCP**：最多在只读范围暴露同步健康状态摘要（不含服务器地址敏感凭据、设备清单细节或任何密钥），**绝不开放同步空间配置、恢复码导出或设备吊销等写工具**。

### 7.6 全端 i18n 术语表

| 简体中文（`zh-CN`） | 英文（`en`） | 适用位置 |
| --- | --- | --- |
| 多机同步 | `Multi-Device Sync` | 设置第 11 分区标题 |
| 创建同步空间 / 加入同步空间 | `Create sync space` / `Join sync space` | 初始化向导主操作 |
| 恢复码 | `Recovery key` | `RSK` 备份与导入 |
| 立即同步 | `Sync now` | 状态卡与工具栏 |
| 仅在云端（点击下载） | `Remote only (download)` | 超阈值 `managed_asset` 懒下载占位 |
| 原文件位于其他设备 | `Original file on another device` | 异机 `reference` 文件/文件夹核心拦截提示 |
| 服务端历史已变更，正在安全对账 | `Server history changed; reconciling safely` | `sync_server_rewound` 自愈状态 |
| 系统时钟超前过多，请校准系统时间 | `System clock too far ahead; check system time` | `sync_clock_skew` / 告警提示 |
| 吊销设备 | `Revoke device` | 设备管理操作 |
| 高敏数据默认不同步 | `Sensitive items excluded by default` | 隐私边界说明 |

---

## 8. 分阶段实施路线与验收测试矩阵

### 8.1 实施阶段

1. **Phase 1 — 核心同步 MVP 闭环（严格只追加持久模式，零数据丢失）**
   - 根 `Cargo.toml` 更新 `[workspace].exclude` 增加 `"server/inflow-sync-server"`；
   - `inflow-domain` 新增 9 个同步错误码与限幅常量；
   - `inflow-storage` 升至 `SCHEMA_VERSION = 18`（11 张新增表 + `item_relations` 原地重建非空 `source_item_id` 与未证行淘汰登记 + 全量可同步写入路径同事务推进 `sync_field_clocks`/`sync_entity_versions`/`sync_tombstones` + `SecretFile` `sync_secret:*` 槽位）；`inflow-pipeline` 的 [`relation.rs`](../crates/inflow-pipeline/src/relation.rs) 与 [`folders.rs`](../crates/inflow-storage/src/folders.rs) 同步写入非空 `source_item_id`，`IwCore::open` 落地未证关系零模型确定性重算；
   - 新建 `crates/inflow-sync`（`IFO1` 含 6-bit `op_streams` 与 `device_op_seq` 全头认证 / `IFD1` 预生成 ID + `profile_key_epoch` / `IFB1` 72B 头 + `chunk_flags` / HKDF / 无钳制 Kulkarni HLC 状态机 / Kahn 最小堆因果拓扑物化 + 动态偏移全量引用重映射 / 统一字段时钟 + 整行实体版本 + 墓碑三维度状态差分引擎 / `SyncEligibilityGate` / 含分片上传与快照确认契约的 `SyncTransport`）；
   - 新建独立包 `server/inflow-sync-server`（独立 `[workspace]`、SQLite WAL、本地对象卷、`/blobs:uploads` 分片会话、`space_generation`/`chain_hash`/`cumulative_streams`、单向未来时钟门禁、SSE 中转、严格禁用 TTL 裁剪、`Dockerfile` 与 `docker-compose.yml`）；
   - `inflow-core` 接入 `SyncService`（按 `device_op_seq` 严格 FIFO 推送与保序号前缀载荷压缩 `compacted`）、基于 `sync_field_clocks`/`sync_entity_versions`/`sync_tombstones` 的 `SyncBackfillTask`（纯 UUIDv7）、精确 Op 水位 5 步对账状态机（含远古回滚 `compacted → noop` 补洞）、核心层异机引用 fail-closed 守卫、L1 核心实体同事务 Outbox、两阶段可恢复 `disconnect_sync` 与启动恢复、以及远端应用防回环；
   - 桌面设置第 11 分区、12 条 Tauri command、CLI `inflow sync` 与全端 i18n。
2. **Phase 2 — 语义复用、大文件懒下载、全流已校验快照压缩与免抄配对**
   - 扩展 L2 语义流 `0x02`（`folder_snapshots` / `folder_entries` 归 `0x01` 并经 `sync_entity_versions` 追踪原地 AI 分析与子文件提升，`item_relations` 含 `sync_relation_sources`、`narratives`、`memory_entries`、`memory_entry_revisions`、外键安全且带纯因果无墙钟 TTL `sync_deferred_ops` 的 `memory_evidence`）；
   - 实现 `autoDownloadMaxBytes` 按需懒下载（仅 `managed_asset`）与 `Promote to Managed`；
   - 实现 `IFS1` 全流覆盖两阶段校验快照（含 6-bit `covered_streams` 分节双射、随节导出的 `sync_field_clocks` + `sync_entity_versions`、`tombstones_section`、`deferred_ops_section`、`device_op_watermarks`、回放等价核对与 `pending_verification → :verify → verified` / `:reject`）、设备 `acked_seq` 上报及安全压缩/TTL 裁剪；
   - 实现 X25519 ECDH + SAS 5 分钟一次性设备配对与 `PowerMonitor` 电源档位联动。
3. **Phase 3 — 可选高敏同步与历史/订阅协同**
   - 显式开关开启 `secrets` 密码保险箱 `K_vault` 重封存 E2EE 同步（`op_streams = 0x0020`，携带 `sync_entity_versions` 的 `secret_version_id` 与因果时钟，绝不迁移 `vault.key`）与 `IFS1` `vault_l3` 独立加密节；
   - 显式开关开启 `private` 条目 E2EE 同步（`op_streams = 0x0010`，保持 `private ⇒ local_only`）与 `IFS1` `private_l3` 独立加密节；
   - 可选同步 `search_history` / `agent_sessions` / `agent_messages`（`op_streams = 0x0004`，`search_history` 置顶与 10 分钟原地合并由 `sync_entity_versions` 完整追踪；同时开启 `0x0002` 时允许 `0x0006` `message` 级 `memory_evidence`）与 `subscriptions` / `subscription_items` / `subscription_digests`（`op_streams = 0x0008`，含主采集设备协调避免双机重复抓源），支持运行期新开流开关后的幂等历史追平。
4. **Phase 4 — 大容量对象与多后端扩展**
   - 服务端可选支持 S3 / MinIO / Cloudflare R2 预签名 URL 直传卸载与 PostgreSQL 元数据后端；
   - 评估实现直连 S3/WebDAV 的纯对象存储 `SyncTransport` 备选后端。

### 8.2 验收测试矩阵

| 类别 | 关键测试场景与断言 |
| --- | --- |
| **端到端加密零知识与全头认证** | 双 `IwCore` 对接本地 `127.0.0.1:0` 真实 `inflow-sync-server`：扫描 `meta.db` 与 `blobs/` 全部字节，断言**零明文标题/正文/设备名/文件名/明文 SHA-256/Token**；验证包含 `noop`（`body = {}`）在内的全部 `op_kind` 均由发送端自动包装为完整 `IFO1WirePayload` 并通过接收端外层字段与 `IFO1Header` 逐字节一致性校验；篡改 `IFO1` 任意 1 比特（含 `version`/`flags`/`op_streams`/`hlc`/`blob_refs` 或载荷 `deviceOpSeq`）、篡改 `IFD1`、无预生成 ID 或跨 `space_id` 重放均拒绝；多 `profile_key_epoch` 设备档案可各自正确解密。 |
| **单向未来门禁、因果拓扑与 v17 历史关系全量重映射** | ① 设备离线 11 分钟或数天前的原 HLC Op 推送成功（绝不触发 `422`）；未来 +10 分钟畸形时钟推送返回 `422 sync_clock_skew`，校准后未推送队列可显式重签发。② 设备 A 超前 +4 分钟创建父修订，设备 B 落后 -4 分钟拉取后立即创建子修订：断言无钳制 Kulkarni HLC 恒满足 `child_hlc > parent_hlc` 且 Kahn 最小堆因果拓扑排序恒保持 `local_revision(parent) < local_revision(child)`，绝不反转。③ 构造 v17 存量数据库（同时覆盖有 `pipeline_stage_runs` 记录、无运行日志但单端修订唯一、以及双端均为 rev 1 歧义三类历史 `item_relations` 行）升级至 v18 并加入同步空间触发重编号：断言迁移后 `item_relations` **零 `source_item_id IS NULL` 行**，歧义旧行已被确定性淘汰并由零模型 `relation_build` 重生，重编号 `A` 时仅 `source_item_id=A` 的历史与新增关系连同 `memory_evidence`/`item_vectors` 精确重映射，对端 `B` 归属关系绝不被误改，[`evidence.rs`](../crates/inflow-memory/src/evidence.rs) **零误报 `source_changed`**。 |
| **6 位独立流 `IFS1` 快照、实体集等价校验与跨快照延迟恢复** | ① 覆盖全部独立子流反例：A 上传订阅 Op（`0x08`），B 仅开启 `syncHistory=true`（`0x04`）而 `syncSubscriptions=false`；或 A 上传 `vault` Op（`0x20`），B 仅开启 `syncPrivateItems=true`（`0x10`）；或 A 开启 `syncSemanticLayer=true`（`0x02`），B 关闭语义层仅保留 `0x01`：断言 B 无法置位未启用/未同步流，服务端 `POST /snapshots` 与裁剪门禁均因 `(covered_streams & cumulative_streams) != cumulative_streams` **拒绝不完整快照且绝不裁剪未覆盖流 Op**。② 构造恶意/缺陷生成端声明 `covered_streams` 含 `0x08` 但导出空 `subscriptions_l2` 分节：断言对端 `:verify` 在临时库回放核对实际实体集时检出与本机已物化订阅集合不一致，立即调用 `:reject`。③ 证据 Op `E` 在 `S` 之前进入 `sync_deferred_ops`，快照 `S` 导出 `deferred_ops_section` 并裁剪旧 Op，目标条目在 `S+1` 到达：断言冷启动新机恢复 `S` + `S+1` 后无损回放 `E`。 |
| **`IFB1` 边界与续传** | 断言头部精确 **72 字节**；测试 0 字节空对象（单块 `flags=0x01, len=16`）、尾随垃圾字节、缺少末块标志、分块重排均被拒绝；模拟 > 8 MiB 对象上传中途断线并经 `POST/HEAD/PATCH/complete` `/blobs:uploads` 续传成功；下载经 `Range` 续传且 `SHA-256` 校验后原子落盘。 |
| **结构对象 vs 懒下载边界** | 模拟 > 64 KiB 大 `canonical_text`（`structural`）与 > 20 MiB 托管文件（`managed_asset`）：断言前者**必须下载解密校验完毕后才写入 `Document`/FTS 并推进 `last_pulled_seq`**，后者初始保持 `remote_only` 不阻塞检索。 |
| **字段时钟 + 整行版本合并、全局暂停恢复、自然键身份归并（无序号空洞）、同三元组破平与解绑恢复** | ① 字段时钟反例：(a) B 解绑后在 `t100` 仅改标题（`updated_at=t100`，分类仍 `t10`），A 在 `t90` 改分类：重加入保留 `t100` 标题并采纳 `t90` 分类；(b) B 解绑后调用不改 `updated_at` 的 `update_item_classification*` 改分类：重加入由 `sync_field_clocks` 胜出补推。② **同 ID 无新 revision 原地更新 + 全局暂停不解绑反例**：(a) B 解绑离线执行 `update_secret`（仅改密码）与 `search_history::set_pinned` 后重加入；(b) **B 不解绑空间，仅将 `sync_settings.enabled = false`（或临时关闭对应子流），修改密码、置顶搜索历史并修改分类，随后重新设 `enabled = true`（且远端无任何新 Op）**：断言暂停期写入同事务设置 `dirty_version = 1` / `dirty_fields_json`（且脏状态清零前拒绝生成 `IFS1` 快照），恢复 `enabled = true` 后立即触发 `SyncBackfillTask` 补推，A/B 完全收敛。③ **同一自然键不同 `id` 归并、未推 Outbox 原位 `noop` 保序与相等三元组破平**：(a) A、B 离线对同一 `(subscription_id, external_key)` 分别生成 `IDA@HLC10` 与 `IDB@HLC20`（以及同一 `item_id` 的 `secrets.id = SA@HLC10` 与 `SB@HLC20`），且令败者端本地 Outbox 已排队未推送的 `seq=7`（败者 `IDA` upsert）与 `seq=8`（另一实体有效 upsert），随后先 `ops:pull` 收到胜者 `IDB@HLC20`：断言双端业务表主键、`sync_entity_versions`、`sync_entity_state` 与后续 Outbox `entity_id` 统一收敛为 `IDB`/`SB`，**且败者端 `seq=7` 被原位擦除为保留原 `(op_id, device_op_seq=7)` 的 `noop`（绝不物理删除制造序号空洞）**，随后 `seq=7, 8` 连续推出、对端 `max_contig_seq` 无洞推进至 `8`（`extra_op_ids` 为空）、快照前缀载荷压缩（`compacted`）与备份恢复对账正常覆盖 `1..=8`，`agent_messages` 原地改 `id` 不误删 `memory_evidence`；(b) 构造克隆身份下 `(wall, counter, actor)` 完全相等但 `payload_digest` / `secret_version_id` 不同的两条并发更新并以相反顺序投递给双端：断言双端严格按 `EntityVersionKey` 全序收敛到同一版本，零到达顺序分歧。④ `disconnect_sync` 崩溃恢复：8 张空间会话表全空，业务数据与 3 张常驻本地因果表完好。 |
| **带快照备份恢复、远古回滚 `compacted` 序号补洞、删除墓碑防复活与零重复重推** | ① 子记录 `R` 先在 `HLC 10` 创建（`device_op_seq=k`）、再在 `HLC 20` 删除（`device_op_seq=k+1`），确认快照 `S` 后回滚至含 `S` 的备份：断言对账分支 B 依据 `device_op_watermarks` 将创建与删除两条已推 Outbox 行**全部保持 `pushed`/`compacted`（零重推、零复活）**。② **前缀载荷压缩后回滚至更早远古快照 `S_0` 反例**：令设备 D 的 `seq=7` 为原位擦除 `noop`、`seq=8` 为有效业务更新（如删除 `R`、修改密码或置顶 `search_history`），推送并经快照 `S_1` 确认后执行前缀压缩使 `1..=8` 变为 `state='compacted'`（载荷置 `{}`，保留 `(op_id, seq, hlc)` 存根），随后将服务端回滚至 D 仅覆盖到 `seq=6` 的远古备份 `S_0`（同时测试业务效果仍领先与已被覆盖两种子场景，以及对账中途崩溃重启）：断言分支 B 经 `seq=6` 存根核验锚点保持 `1..=6` 为 `compacted`，子分支 C2 将未覆盖存根 `seq=7, 8` 原位提升为待推 `noop`，步骤 4 阻止 `R` 复活与旧密码/旧置顶回灌并在需要时分配 `seq=9` 补推最新业务状态，步骤 5 连续推出 `7, 8[, 9]`，使全端 `max_contig_seq` 从 `6` **无空洞推进至 `8`/`9`（`extra_op_ids` 为空，后续前缀压缩正常推进）**。 |
| **高敏默认隔离与纯因果延迟回放** | 同时创建普通条目、`private`、legacy `secret`、**含 `normal` 描述行的密码保险箱条目**及带 `event`/`message`/`item` 证据的记忆条目：断言服务端与对端无 `private`/密码描述或密文；`vault.key`/`secrets.json` 哈希不变；`memory_suppressions` 不出本机；模拟 `memory_evidence` 先于目标 `item` 到达并经过 **8 天以上**重启后目标到达：断言无本机墙钟过期，A/B 均成功回放且证据集合完全一致；收到目标 `revoke` 时确定性清理。 |
| **异机引用核心层防护与独立包门禁** | 设备 A 的 `reference` 文件/文件夹同步至设备 B，并在设备 B 同路径放置内容不同的本地文件：断言设备 B 全部预览/打开/重扫/提升/重分析/去重路径 fail-closed 拦截且 `watch_targets` 无记录；吊销设备 Token 后 SSE 立即断开；`server/inflow-sync-server` 独立 `cargo test` 通过；`v17 → v18` 幂等迁移与根 workspace `scripts/check.*`、`desktop/src-tauri`、前端 `typecheck` / Vitest / `check:i18n` 全绿。 |
