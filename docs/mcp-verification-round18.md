# 第 18 轮 MCP 验证任务清单

> 基线提交：`129af18 feat: 添加任务流水线、动态关联与叙事`  
> 编写日期：2026-11-30  
> 用途：逐项领取并记录验证结果。2026-11-30 的第 18 轮验证会话已执行 V01–V12（8 项通过 / 4 项受限），证据与记录见 §7。

## 1. 验证口径

1. 必须通过真实 MCP 握手、`tools/list` 和 `tools/call` 验证 InfoWorld 行为；直接调用 Rust 函数、普通 CLI 查询或读 SQLite 不能冒充 MCP 验证。
2. InfoWorld 当前服务入口：`infoworld --data-dir <隔离目录> --json mcp serve --stdio`。使用换行分隔 JSON-RPC 2.0；先 `initialize`，再 `notifications/initialized`，响应按 id 关联。
3. 默认策略列出 6 个 info 工具，但其中写入、`info_ask` 等调用仍按权限拒绝；需要写入时显式添加 `--allow-write`。`info_ask` 还需 `--allow-ask`，真实 LLM 还需 `--allow-llm` 和隔离的模型配置。4 个 memory 工具只在显式 `--allow-memory-read` 后列出。
4. 每个任务使用独立临时数据目录，禁止默认 `%USERPROFILE%\.infoworld`、真实用户文档和真实秘密。夹具正文只能使用本文的虚构样例。
5. 当前 MCP 没有“执行任务”工具。需要消化任务时，可以按现有产品契约另开 `infoworld --data-dir <同一隔离目录> process` 作为**外部 Worker 触发**；它不是验证中的读取/写入证据，结果仍须通过 MCP 查询。
6. 每个结果记录：任务 id、实际命令/服务参数、MCP 方法/工具名、关键响应字段、证据文件路径、执行时间和通过/失败/受限。不得删除失败证据。
7. 真实 provider、用户目录、模型密钥、完整正文和本机路径不得写入结果文档；路径统一写成 `<case-root>` 等占位符。

### 建议的结果存放

```text
target/mcp-round18/<task-id>/
  requests.jsonl       # 脱敏后的方法与参数
  responses.jsonl      # 脱敏后的响应
  notes.md             # 断言、失败、环境和限制
```

状态只能使用：`待执行`、`通过`、`失败`、`受限`。不能把“未执行”或“工具不存在”记成通过。

## 2. 当前 MCP 能力与边界

当前 `iw-cli` 提供 10 个工具：

- info：`info_search`、`info_ask`、`info_job_status`、`info_get`、`info_update`、`info_capture`
- memory：`memory_status`、`memory_overview`、`memory_find`、`memory_read`（需显式 `--allow-memory-read`）

当前**没有**流水线设置、任务详情、关联或叙事读取工具，MCP stdio 服务本身也不启动后台 Worker。因此 V09–V12 是能力/集成边界验证，不应通过直接读库来补洞。

## 3. 通用 MCP 调用形状

```json
{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"round18-verifier","version":"1"}}}
{"jsonrpc":"2.0","method":"notifications/initialized"}
{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}
{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"info_search","arguments":{"query":"SQLite","limit":10}}}
```

工具业务结果在 `result.structuredContent`；正常结果 `ok=true`，权限/领域失败通常是 `ok=false` + 稳定错误，而不是传输层异常。stdout 每一行必须是 JSON-RPC 对象，不允许业务打印或 `Content-Length` 帧。

## 4. 可独立领取的任务

### V01：MCP 握手、工具发现与 stdout 纯度

- 前置：构建当前基线的 `infoworld`；创建独立 case 目录。
- 操作：以默认策略启动 stdio；执行 initialize、initialized、tools/list；发送一个未知方法；正常关闭 stdin。
- 预期：协议版本与 serverInfo 合法；默认列出 6 个 info 工具；4 个 memory 工具在未授权时隐藏、授权后出现；写/提问权限在 V02 等任务单独验证；未知方法有标准错误；stdout 无业务文本；EOF 后进程正常退出。
- 证据：握手响应、工具名集合、未知方法响应、退出码。
- 状态：通过（2026-11-30 21:07–21:21，本会话执行；记录见 §7）。

### V02：权限拒绝必须零副作用

- 前置：默认策略服务，不添加 `--allow-write`。
- 操作：调用 `info_capture` 写一段虚构文本；调用 `info_update`；用 `info_search` 查询该文本唯一关键词；随后以 `--allow-write` 启动同目录并再读一次。
- 预期：两个写调用均返回 `scope_not_allowed` 或当前稳定权限码；搜索为零；重开后仍无条目；没有任务被创建。
- 证据：拒绝 envelope、搜索总数、重开后的相同结果。
- 状态：通过（2026-11-30 21:07–21:21，本会话执行；记录见 §7）。

### V03：文本收入 → 搜索 → 详情 → 重开

- 前置：服务带 `--allow-write`。
- 操作：用 `info_capture` 收入标题“SQLite 查询计划”和虚构正文；以 `info_search` 搜索唯一关键词；用 `info_get` 读取 item；关闭并重开服务后再次搜索/读取。
- 预期：返回稳定 item id 与任务信息；搜索命中同一 item；详情标题/分类/标签/正文符合输入；重开后一致。
- 证据：item id、搜索命中数、详情字段、重开后响应。
- 状态：通过（2026-11-30 21:07–21:21，本会话执行；记录见 §7）。

### V04：URL 元数据、条目修订和过期修订冲突

- 前置：服务带 `--allow-write`。
- 操作：收入一个虚构但合法的 HTTP(S) URL；读取 item；以当前 revision 修改标题/标签；重放旧 revision 的更新。
- 预期：URL 收入不联网；更新产生新 revision；旧 revision 返回 `revision_conflict` 且不覆盖新值；每个新 revision 至多一个 process_pipeline 任务。
- 证据：更新前后 revision/category/tags、冲突 details、按 item 查询的任务类型/修订集合。
- 状态：通过（2026-11-30 21:07–21:21，本会话执行；记录见 §7）。

### V05：真实 Worker 消化 MCP 收入的流水线任务

- 前置：服务带 `--allow-write`；另备同目录的 `infoworld process` 仅作为 Worker 触发。
- 操作：收入一个文本和一个 URL；通过 `info_job_status` 确认 process_pipeline 排队；执行一次外部 Worker；再用 MCP 轮询任务与读取 item。
- 预期：process_pipeline 最终 succeeded；无模型时分类与叙事工序的跳过不影响任务收敛；规则分类仍可读；重复 Worker pass 不新增同 revision 任务。
- 证据：任务类型/状态/修订、Worker 退出码、MCP 详情与重复执行后的任务集合。
- 注意：现有 `info_job_status` 不暴露工序日志，不能用本任务断言日志内容；那属于 V09。
- 状态：通过（2026-11-30 21:07–21:21，本会话执行；记录见 §7）。

### V06：错误输入与 secret 拒绝

- 前置：服务带 `--allow-write`。
- 操作：分别提交空文本、非法 URL、`security_level=secret` 的文本；再读任务列表和搜索夹具关键词。
- 预期：分别返回稳定 validation/invalid_url/secret_not_supported 等当前契约码；没有原文、任务或索引残留；错误不泄露路径/秘密。
- 证据：错误 code/details、搜索结果、任务集合。
- 状态：通过（2026-11-30 21:07–21:21，本会话执行；记录见 §7）。

### V07：MCP 与桌面/其他核心的数据共存边界

- 前置：仅在独立目录启动桌面默认 Worker 和 MCP 服务；不得操作日常库。
- 操作：通过 MCP 收入条目，让桌面 Worker 处理；MCP 轮询至收敛；正常关闭桌面与 MCP 后再开 MCP 读取。
- 预期：单数据库/WAL 下无损坏或重复任务；数据重开可读；桌面进程锁只由一个 Worker 持有；没有第二个常驻 Worker 抢任务。
- 证据：进程启动/退出、任务状态、重开读取、完整性错误（若出现）。
- 状态：通过（2026-11-30 21:07–21:21，本会话执行；记录见 §7）。

### V08：实际外部 MCP 客户端互操作

- 前置：V01 已通过；选择一个真实外部客户端或当前 DSH 的 MCP 配置通道。
- 操作：把隔离的 stdio 服务注册为 MCP server；由客户端完成发现与 V03 的调用；检查客户端日志和 stdout。
- 预期：真实客户端能初始化、列工具、调用并重开；无协议帧/编码/Windows 路径问题。
- 证据：客户端名称、工具列表、调用结果和脱敏日志。
- 状态：通过（2026-11-30 21:07–21:21，本会话执行；记录见 §7）。

### V09：任务详情的阶段结果、错误与日志

- 目标：验证 `JobDetails` 中三阶段、逐 attempt 结果、失败错误和最新日志；同时覆盖非流水线 `pipeline=null`。
- 当前阻塞：现有 MCP 没有 `get_job_details` 或等价工具；不能用 `info_job_status` 代替，也不能直接读库后宣称 MCP 验证通过。
- 可执行部分：通过 `tools/list` 记录能力缺口；将任务标“受限”，附所需只读 MCP 工具建议。若后续版本已增加该工具，则按实际 schema 执行完整验证。
- 状态：受限（2026-11-30 21:07–21:21，本会话执行；记录见 §7）。

### V10：流水线设置的读取、保存与非法值

- 目标：读取 definitions/三工序；修改启停和选项；重开确认；未知 stage/option、错误类型、越界、空/非法数字均不写旧设置。
- 当前阻塞：现有 MCP 没有 `get_pipeline_settings` / `update_pipeline_settings` 工具；不能通过桌面 command 代替 MCP 结果。
- 可执行部分：记录 `tools/list` 缺口并标受限。若后续已暴露工具，补做完整 round-trip 和失败零写入。
- 状态：受限（2026-11-30 21:07–21:21，本会话执行；记录见 §7）。

### V11：动态关联与叙事的 MCP 可见性

- 目标：验证同仓库文件形成项目叙事；城市地点+机票+天气形成旅行/出差叙事；同一 item 属于两个叙事；增长/缩边/拆分后成员正确。
- 当前阻塞：现有 MCP 没有 list/get narratives 或 relations 工具；`info_get` 不包含这些投影。不能用 SQLite 结果冒充 MCP 验证。
- 可执行部分：记录能力缺口并标受限；如后续增加只读工具，再按 `docs/pipeline-narrative-design.md` 的样例执行。
- 状态：受限（2026-11-30 21:07–21:21，本会话执行；记录见 §7）。

### V12：真实模型质量与桌面 UI

- 目标：在隔离环境验证真实 Agent 分类/叙事，以及设置页和任务卡片的真实 WebView 交互、视觉与错误状态。
- 前置：可牺牲/隔离的模型配置、可用桌面控制或浏览器 MCP；禁止复用用户日常配置与秘密。
- 操作：真实模型单独验证分类、tags、两个叙事示例和提示注入；UI 逐项检查四页签、工序启停/选项、非法输入、任务详情、错误/日志和深浅主题。
- 预期：结果满足设计，无秘密/路径泄漏；失败和跳过不会伪装成功。
- 状态：受限（2026-11-30 21:07–21:21，本会话执行；记录见 §7）。

## 5. 领取与回填格式

新会话可以领取单个任务，例如：

```text
请在 E:\Project\InfoWorld 按 docs/mcp-verification-round18.md 执行 V05。
只使用隔离目录，通过真实 MCP initialize/tools/list/tools/call 验证；
外部 infoworld process 仅可作为文档允许的 Worker 触发。
把实际请求/响应保存在 target/mcp-round18/V05/，并回填本文状态、证据和限制。
不要修改产品代码，不要执行 Git 提交。
```

回填模板：

```markdown
#### Vxx 执行记录（YYYY-MM-DD HH:mm，Asia/Shanghai）
- 状态：通过 / 失败 / 受限
- 执行环境：<提交号、OS、客户端、隔离目录占位符>
- 实际调用：<MCP 方法与工具顺序>
- 关键断言：<实际值与预期>
- 证据：<target/mcp-round18/...>
- 失败/限制：<真实原因；没有则写“无”>
```


## 6. 当前汇总

| 范围 | 数量 |
| --- | ---: |
| 通过 | V01–V08，共 8 项 |
| 受限（能力/环境缺口，已复查） | V09–V12，共 4 项 |
| 失败 | 0 |
| 待执行 | 0 |
| 本会话已执行 | 12 项（2026-11-30 21:07–21:21；证据见 §7） |

## 7. 第 18 轮执行记录（本会话，2026-11-30）

> 执行会话：DSH 桌面会话（root agent `lead`），基线 `129af18`，二进制 `<repo>/target/debug/infoworld.exe`。
> 每项使用独立隔离目录 `<case-root>/data`；除 V05 的文档允许 Worker 触发、V07 的桌面 Worker、V08 的 DSH MCP 客户端外，全部经真实 MCP stdio `initialize` + `tools/list` + `tools/call`。
> 证据统一保存在 `target/mcp-round18/<task-id>/`；本文所有路径均为占位符。

#### V01 执行记录（2026-11-30 21:07，Asia/Shanghai）
- 状态：通过
- 执行环境：commit 129af18；Windows 11 10.0.22631；客户端 round18-verifier（Python stdlib，换行分隔 JSON-RPC 2.0）；隔离目录 `<case-root>/data`
- 实际调用：`initialize` → `notifications/initialized` → `tools/list` → `tools/call(memory_status)` → 自定义方法 `round18/unknown_method` → 关闭 stdin；第二会话以 `--allow-memory-read` 重复 `initialize`/`tools/list`/`memory_status`
- 关键断言：`protocolVersion=2025-11-25`、`serverInfo={name:infoworld, version:0.1.0}`；默认恰好 6 个 info 工具且 4 个 memory 工具隐藏；按名直调 `memory_status` 返回 `memory_scope_not_allowed`；未知方法返回 `-32601`；4 行 stdout 全为 `jsonrpc=2.0` 对象、无 `Content-Length`；EOF 退出码 0；`--allow-memory-read` 后 10 个工具且 `memory_status.ok=true`
- 证据：`target/mcp-round18/V01/`（`requests.jsonl`、`responses.jsonl`、`result.json`、`stderr-*.log`）
- 失败/限制：无

#### V02 执行记录（2026-11-30 21:08，Asia/Shanghai）
- 状态：通过
- 执行环境：同上；默认策略服务，不添加 `--allow-write`；同目录随后以 `--allow-write` 重开
- 实际调用：`info_capture`（虚构文本，关键词 `round18-deny-9c1e`）→ `info_update`（虚构 UUID）→ `info_search` → `info_job_status`；重开后重复最后两项
- 关键断言：两个写调用均 `ok=false`、`error.code=write_not_allowed`、`details.scope=write` 且 operation 指向对应工具；搜索 `count=0`；任务 `count=0`；重开后仍 0/0，没有条目或任务被创建
- 证据：`target/mcp-round18/V02/`
- 失败/限制：无

#### V03 执行记录（2026-11-30 21:08，Asia/Shanghai）
- 状态：通过
- 执行环境：同上；服务参数加 `--allow-write`
- 实际调用：`info_capture`（标题“SQLite 查询计划”，虚构正文含 `round18-sqlite-plan-7f3a`）→ `info_job_status(item_id)` → `info_search` → `info_get` → 关闭重开重复 `info_search`/`info_get`
- 关键断言：`item_id=01a22c92-1e8c-71a7-84ae-f2934325909b`（UUID）、`captured=text`；`process_pipeline`/`embed_document` 各 1 个且 queued、`item_revision=1`；搜索 `count=1` 命中同一 item；详情标题/正文含关键词、`category=笔记`、`tags=[]`、`security_level=normal`、`revision=1`、`sources=1`；重开后结果一致
- 证据：`target/mcp-round18/V03/`
- 失败/限制：无（`info_capture` 响应不返回任务 id，任务信息经 `info_job_status` 读取，属契约而非缺陷）

#### V04 执行记录（2026-11-30 21:09，Asia/Shanghai）
- 状态：通过
- 执行环境：同上；服务参数加 `--allow-write`
- 实际调用：`info_capture(url=https://example.invalid/round18/sqlite-plan?case=v04)` → `info_get` → `info_update(expected_revision=1, title/tags/category)` → `info_get` → `info_update(expected_revision=1)`（重放旧修订）→ `info_job_status(item_id)`
- 关键断言：`captured=url`、`primary_type=webpage`、`document=null`（只保存元数据、不联网抓取）；更新后 revision 1→2，标题/标签/分类为新值；旧 revision 返回 `ok=false`、`error.code=revision_conflict`（`details.actual_revision=2`、`expected_revision=1`）且不覆盖新值；`process_pipeline` 修订集合 `{1,2}`，共 2 个，冲突调用未新增任务
- 证据：`target/mcp-round18/V04/`
- 失败/限制：无

#### V05 执行记录（2026-11-30 21:09，Asia/Shanghai）
- 状态：通过
- 执行环境：同上；另用同一隔离目录的 `infoworld --data-dir <case-root>/data --json process` 仅作 Worker 触发
- 实际调用：MCP `info_capture`（文本 + URL）→ `info_job_status` 确认排队 → 关闭会话 → 外部 `process` 第一趟 → MCP 重开轮询 `info_job_status` → 外部 `process` 第二趟 → 再查询
- 关键断言：第一趟 3 个任务全部 succeeded（`embed_document` + 两个 `process_pipeline`，attempts=1、无 error）；文本/URL 的 `process_pipeline` 均 succeeded 且 revision=1；无模型时规则分类仍可读（`笔记`/`网页`）；第二趟领取 0 个任务；任务 id 集合不变、每个 item 的同一 revision 至多一个 `process_pipeline`
- 证据：`target/mcp-round18/V05/`（含 `worker-pass-1.json`、`worker-pass-2.json`）
- 失败/限制：`info_job_status` 不暴露工序日志与逐 attempt 结果（该缺口由 V09 记录）

#### V06 执行记录（2026-11-30 21:08，Asia/Shanghai）
- 状态：通过
- 执行环境：同上；服务参数加 `--allow-write`
- 实际调用：`info_capture(text="")` → `info_capture(url=round18-not-a-valid-url)` → `info_capture(text=虚构秘密, security_level=secret)` → `info_search(秘密关键词)` → `info_job_status` → 重开后重复最后两项
- 关键断言：分别返回 `validation_error`（`details.field=text`）、`invalid_url`（`field=url`）、`secret_not_supported`（`field=security_level`）；错误信封不含盘符路径、原文或秘密；秘密关键词搜索 0 条；任务集合为空；重开后仍为 0/0
- 证据：`target/mcp-round18/V06/`
- 失败/限制：无

#### V07 执行记录（2026-11-30 21:18，Asia/Shanghai）
- 状态：通过
- 执行环境：commit 129af18；Windows 11 10.0.22631；桌面 debug 二进制 `<repo>/desktop/src-tauri/target/debug/infoworld-desktop.exe`（加载 `127.0.0.1:1420` 开发前端），`INFOWORLD_DATA_DIR=<case-root>/data`；MCP 服务同目录 `--allow-write`
- 实际调用：启动桌面默认 Worker → MCP `info_capture`（文本 + URL）→ 轮询 `info_job_status` → 启动第二个同目录桌面实例 → 向 Tauri 窗口发送 `WM_CLOSE` 正常关闭 → MCP 重开读取
- 关键断言：隔离目录创建 `infoworld.db`；桌面进程保持运行且 MCP 同时初始化成功；两个 `process_pipeline` 在约 2 秒内 succeeded；第二实例退出码 101，stderr 为 `job_state_error: process lock is already held by another owner`（仅一个 Worker 持有进程锁）；`WM_CLOSE` 后退出码 0；重开后条目可读、每 item 恰有一个 `process_pipeline`、无重复；只读观察日常库目录 mtime 前后不变
- 证据：`target/mcp-round18/V07/`（`poll-observations.json`、`second-instance.json`、`desktop-close.json`、`desktop-*.log`）
- 失败/限制：桌面为 debug 构建（界面走开发服务器），本项只验证真实 WorkerPool 与数据共存边界，不验证界面视觉

#### V08 执行记录（2026-11-30 21:11，Asia/Shanghai）
- 状态：通过
- 执行环境：DSH desktop 0.2.3-alpha.2 的 `@deepseek-ai/dsh-mcp-client`（stdio）；配置来自 `<repo>/.dsh/bundles/infoworld-mcp/cordis.patch.yml`；服务 `--data-dir <case-root>/data --json mcp serve --stdio --allow-write`；隔离目录
- 实际调用：DSH 会话内 `mcp__infoworld__info_capture` → `info_search` → `info_get` → `info_job_status`；修改 bundle 配置后 `plugin_manager set_plugin(include:infoworld-mcp, enabled=true)` 触发重连，再 `info_search`/`info_get`；补充用真实 stdio 客户端在带空格的数据目录跑 `initialize`/`tools/list`/`capture`/`search`/`get`
- 关键断言：6 个 `mcp__infoworld__*` 工具注册可调用；中文标题/正文/关键词往返无乱码；搜索 `count=1` 命中同一 item；详情正文/标题一致；`process_pipeline` 与 `embed_document` 各 1 个、revision=1、queued；重连服务 PID 223128→267204 后同 item 仍可读；带空格路径 6/6 项通过
- 证据：`target/mcp-round18/V08/`（`result.json`、`dsh-calls.json`、`space-path-result.json`、`requests.jsonl`、`responses.jsonl`）
- 失败/限制：DSH 宿主不向模型暴露客户端原始 JSON-RPC 帧与宿主日志，证据为实际工具结果、工具注册表、服务进程 PID 变化与重连后读取；未连接真实日常数据目录

#### V09 执行记录（2026-11-30 21:09，Asia/Shanghai）
- 状态：受限
- 执行环境：同上；隔离目录；先经 MCP 收入一个虚构条目并用外部 Worker 收敛出 succeeded 的 `process_pipeline` 作为探测对象
- 实际调用：`tools/list` → `info_job_status(item_id)` → `info_get(item_id)`
- 关键断言：`tools/list` 无 `get_job_details` 或等价只读工具（6 个 info 工具）；已 succeeded 的 `process_pipeline` 行字段只有 `id/type/status/attempts/progress/...`，无 `pipeline/stages/logs/stage_results`；`info_get` 键为 `assets/document/item/item_id/ok/revision/sources`，无流水线投影
- 证据：`target/mcp-round18/V09/`
- 失败/限制：当前能力缺口，不能读 SQLite 冒充；建议新增只读 `info_job_details(job_id)`（返回 run/stages/逐 attempt 结果/错误/最新日志，并覆盖 `pipeline=null` 的非流水线任务）

#### V10 执行记录（2026-11-30 21:09，Asia/Shanghai）
- 状态：受限
- 执行环境：同上；隔离目录
- 实际调用：`tools/list` → `info_job_status`
- 关键断言：无 `get_pipeline_settings` / `update_pipeline_settings` 或等价工具；`info_job_status` 响应只有 `ok/count/jobs`，不含 definitions/stages 设置
- 证据：`target/mcp-round18/V10/`
- 失败/限制：当前能力缺口；建议新增只读 `info_pipeline_settings_get` 与受限写入 `info_pipeline_settings_update`（严格校验 stage/option/类型/范围、失败零写入）后补完整 round-trip

#### V11 执行记录（2026-11-30 21:09，Asia/Shanghai）
- 状态：受限
- 执行环境：同上；隔离目录；两个同关键词虚构条目已收入并由外部 Worker 处理
- 实际调用：MCP `info_capture` ×2 → 外部 `process` → `tools/list` → `info_get`
- 关键断言：无 `list_narratives`/`narratives_for_item`/`relations_for_item` 等只读工具；`info_get` 不含 `narratives/relations/narrative_ids/related_items`
- 证据：`target/mcp-round18/V11/`
- 失败/限制：当前能力缺口；建议新增只读 `info_narratives_list`、`info_narratives_for_item`、`info_relations_for_item` 后再按 `docs/pipeline-narrative-design.md` 的样例验证

#### V12 执行记录（2026-11-30 21:19，Asia/Shanghai）
- 状态：受限
- 执行环境：commit 129af18；Windows 11 10.0.22631；隔离目录 `<case-root>/data`；桌面 debug 二进制（加载 `127.0.0.1:1420` 开发前端）
- 实际调用：`infoworld --data-dir <case-root>/data --json rag status` 与 `models status`（确认隔离目录没有可用聊天模型）；启动桌面确认隔离目录建库并正常退出；尝试窗口截图但不作为证据
- 关键断言：隔离目录 `chat.available=false`、`llm.provider=none`、`providers=[]`；embedding 为本地 `local_hashing`；桌面进程与隔离库可创建、退出码 0；真实模型分类/叙事质量、提示注入、四页签与任务卡片交互、非法输入、错误/日志、深浅主题均未执行
- 证据：`target/mcp-round18/V12/`（`result.json`、`rag-status.json`、`models-status.json`、`notes.md`）
- 失败/限制：没有可牺牲/隔离的真实模型配置（不得复用用户日常 provider 与秘密），也没有桌面自动化/浏览器控制通道；窗口截图无法可靠捕获 WebView 内容，截图已删除，不能据此声称视觉验收通过

## 8. DSH 的 InfoWorld MCP 配置（本次会话交付）

- 配置型 bundle：`<repo>/.dsh/bundles/infoworld-mcp/`（`package.json`、`cordis.patch.yml`、`locale/{en,zh}.json`、`icon.svg`、`README.md`），经 `plugin_manager install_bundle` 安装到 `desktop` profile。
- patch 插入 `@deepseek-ai/dsh-mcp-client`：`serverName=infoworld`、`transport=stdio`、`failOnStartupError=true`、`startupTimeoutMs=61000`；验证阶段使用 `command=<repo>/target/debug/infoworld.exe` 与隔离目录，最终配置见下一条。
- 模型侧工具名：`mcp__infoworld__info_{search,ask,job_status,get,update,capture}`。
- 当前（验证结束、用户确认后）配置：`command=%LOCALAPPDATA%\infoworld-mcp\bin\infoworld.exe`（工作区外的稳定副本），`args=--data-dir %USERPROFILE%\.infoworld --json mcp serve --stdio --allow-write`，即读写真实日常库；V01–V12 的证据全部产生于更早的隔离配置，未使用真实数据。
- 为什么用工作区外副本：DSH 的子进程沙箱限制工作区内可执行文件写工作区外路径（实测工作区内的 `infoworld.exe` 打开 `%USERPROFILE%\.infoworld` 报 `runtime_acl_error`；复制到工作区外即正常）。重建 `iw-cli` 后需刷新该副本（见 bundle README 的 PowerShell 片段）并重新启用 bundle 或重启应用。
- bundle patch 中的 `command`/`args`/`cwd` 是 DSH 配置所需的本机绝对路径；换机器、移动仓库或清理 `target/` 后需同步修改这几行（并先重新构建 `infoworld`），否则 MCP 连接会启动失败。
- 权限边界：`info_capture`/`info_update` 需要 `--allow-write`；`info_ask` 需要 `--allow-ask`（真实 LLM 还需 `--allow-llm`）；4 个 memory 工具需要 `--allow-memory-read`；MCP 服务本身不启动后台 Worker。
