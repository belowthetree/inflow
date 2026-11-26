# 第一轮编码与审查记录

> 日期：2026-11-26  
> 范围：IW-1～IW-4 及主代理集成审查  
> 子代理模型：`opencode-go/deepseek-v4.1-flash`

## 1. 审查结论

四个编码子代理均完成了各自任务。主代理逐个检查实现、重新运行测试，并补齐了核心服务、任务队列、ApplicationAPI 与 CLI 之间缺失的集成。

当前状态是一个**可运行、可测试的本地核心切片**，不是完整的信息管家产品。文本/文件持久化、全文搜索、解析任务、CLI 和 MCP 已有真实实现；桌面端仍是 Mock/IPC 占位，不能宣称已完成真实桌面持久化。

## 2. 子代理审查

### IW-1：核心存储与服务

审查文件：`domain/`、`storage/`、`services/info_service.py` 及核心测试。

确认事项：

- SQLite 外键、WAL、忙等待、显式事务和嵌套保存点实现合理。
- 所有 SQL 值参数化；FTS 查询逐项引用，短中文使用绑定参数 LIKE 回退。
- managed 文件流式复制、哈希、临时文件和原子移动；相同内容物理去重。
- reference 文件不复制、不修改源文件；URL 不联网且拒绝凭据和非 HTTP(S) 协议。
- 文本收入的事务包含条目、来源、规范文本、FTS 和修订。
- `secret` 不进入当前主库，搜索默认排除秘密。
- 服务关闭、重开持久化、异常和特殊字符均有测试。

主代理独立复测：**133 passed**。

保留问题：

- 数据库失败可能留下无引用对象，需后续 GC。
- 无更新、删除/回收站和引用文件变更检测。
- 文件只有在解析后才具有可全文搜索的规范文本。

### IW-2：桌面基础工程

审查文件：`desktop/src/`、桥接层、Tauri 配置、capabilities 和 Rust 占位命令。

确认事项：

- 主窗口覆盖收入、列表、搜索、详情和加载/错误状态。
- 列表与详情请求有竞态保护；桥接接口可替换，Mock 不伪装持久化。
- 悬浮球具有基础拖动、展开和主窗口唤起逻辑。
- Tauri 未申请文件系统、Shell、HTTP 或剪贴板权限；数据命令明确返回核心未接入错误。
- 前端没有直接访问 SQLite 或 Python 内部对象。

主代理独立复测：**17 passed**，TypeScript 检查及 production build 通过。

未验证：当前机器无 Cargo/Rust，原生编译、窗口行为、capabilities 实际生效和安装包均未验证。

### IW-3：任务队列与解析器

审查文件：`jobs/`、`parsing/` 及定向测试。

确认事项：

- 任务持久化、幂等键、优先级、重试、取消和过期租约恢复完整。
- `BEGIN IMMEDIATE` 中领取任务，避免单写者下重复领取。
- 文档提交与任务完成分离导致的崩溃窗口可通过“当前修订已有文档则成功跳过”恢复。
- 文档插入前再次检查 Item 修订和现有 Document，FTS 与文档同事务维护。
- managed/reference 只读取数据库登记来源；对象键经过校验；解析有输入和输出限制。
- 解析失败不删除原始资产，未知格式和错误均可诊断。

主代理独立复测：**65 passed**。

保留问题：当前为单 Worker 显式处理，没有长任务自动心跳和常驻调度；多资产、URL 抓取和更多格式留待后续。

### IW-4：API、CLI 与 MCP

审查文件：`api/`、`cli.py`、`mcp_server.py` 和 stdio 测试。

确认事项：

- ApplicationAPI 统一 JSON 序列化与稳定错误 envelope，未预期异常不暴露路径、SQL 或堆栈。
- CLI 不直接操作 SQL，支持稳定退出码、stderr 错误和 JSON 输出。
- MCP 使用官方 SDK，真实 stdio 客户端测试覆盖初始化、工具列表和工具调用。
- MCP 默认只读；写入需显式开启；不开放文件路径、SQL、Shell、删除和秘密。
- 工具输出有限制和裁剪策略，`info_get` 不返回不必要的历史修订正文。

主代理复核时，IW-3 与 IW-4 合并全量为 **240 passed**。

## 3. 主代理集成修复

子代理边界互不冲突，但最初存在“模块各自正确、跨层尚未连接”的问题，已完成以下修复：

1. **文件收入与任务同事务**
   - `InfoService.capture_file(..., enqueue_parse=True)` 在条目事务内调用幂等入队。
   - 默认 `False` 保留低层核心调用兼容性；`ApplicationAPI.capture_file` 始终传 `True`，因此所有正式入口自动获得 Outbox 语义。
   - 新增故障注入测试，验证入队失败时 Item、Source、Asset、Revision 和 Job 元数据一起回滚。

2. **应用服务任务边界**
   - 新增 `enqueue_item`、`get_job`、`list_jobs`、`retry_job`、`process_jobs`。
   - 不向 CLI/API 暴露 Database、ObjectStore 或队列私有属性。
   - `process_jobs` 明确是调用方 Worker 上下文，不伪装已有常驻后台线程。

3. **ApplicationAPI 与 CLI**
   - 文件收入响应增加真实 `job_id`。
   - API 增加任务查询、重试和处理。
   - CLI 新增 `jobs`、`retry`、`process`，Job 未找到返回退出码 3，非法状态迁移返回退出码 4。

4. **MCP 引用定位**
   - `info_search` 现在按 `document_id` 返回对应 `source_locator`，不再只在描述中声称具有定位信息。

5. **新增跨层测试**
   - `tests/test_integration_jobs.py` 覆盖收入/任务持久化、事务回滚、API 处理到搜索、CLI 任务流程及 MCP 来源定位。

## 4. 最终验证

在项目根目录执行：

```powershell
.\.venv\Scripts\python.exe -m compileall -q src
.\.venv\Scripts\python.exe -m pytest -q
```

结果：

```text
245 passed in 8.86s
```

在 `desktop/` 执行：

```powershell
npm test
npm run build
```

结果：**3 个测试文件、17 项测试通过；TypeScript 与 Vite production build 通过**。

另外实际执行 `.venv\Scripts\infoworld.exe --help`，确认 console entry point 以及新增任务命令已生效。

## 5. 迭代验收状态

| 验收项 | 状态 | 说明 |
| --- | --- | --- |
| 文本和文件重启后可查询 | 通过 | 核心与跨进程 CLI 测试覆盖 |
| 同一内容对象物理去重 | 通过 | 对象库测试覆盖 |
| CLI 不直接修改数据库 | 通过 | CLI 仅调用 ApplicationAPI |
| 文件收入与任务原子提交 | 通过 | 正式 ApplicationAPI 路径及故障注入测试覆盖 |
| 解析失败保留原文 | 通过 | 二进制、编码、超限、缺失来源测试覆盖 |
| 任务崩溃恢复且不重复建文档 | 通过 | 租约及提交后崩溃场景测试覆盖 |
| MCP 默认只读、显式写入 | 通过 | 工具层及真实 stdio 测试覆盖 |
| 桌面真实连接本地核心 | 未完成 | 当前为 Mock 和显式 IPC 占位 |
| 常驻后台静默调度 | 未完成 | 当前只有显式 Worker pass |
| Windows 原生编译与右键菜单 | 未完成 | 缺少 Rust 验证，Shell 扩展未开始 |

因此，第一轮模块编码完成，但实施计划中的“迭代 1”尚不能整体标记完成。

## 6. 下一步优先级

1. **IW-5：常驻本地核心**：单实例锁、命名单实例管理、命名管道 JSON-RPC、Worker 调度、关闭与恢复。
2. **IW-6：桌面真实桥接**：复用 ApplicationAPI payload，实现 Rust IPC 转发和桌面条目 DTO，移除持久化占位。
3. **IW-7：Windows 集成验证**：安装 Rust 后编译 Tauri，验证悬浮球；随后进行 MSIX/`IExplorerCommand` PoC。
4. **IW-8：进入迭代 2**：PDF/Office/HTML、索引代际、分类和更多解析器，继续保持原文优先与任务幂等。
5. 同步安排对象 GC、长任务心跳、引用文件变更检测和诊断日志，不提前引入重型 Agent 框架。
