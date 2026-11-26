# 第二轮编码与审查记录

> 日期：2026-11-26  
> 基线提交：`f54a8cc feat: bootstrap local-first information butler`  
> 范围：IW-5 常驻核心、IW-6 桌面真实桥接及主代理集成审查  
> 子代理模型：`opencode-go/deepseek-v4.1-flash`

## 1. 审查结论

IW-5 与 IW-6 已完成模块编码。Python 常驻核心、真实 Windows 命名管道、后台 Worker、Rust 客户端和桌面 DTO 均已落地；普通 CLI/MCP 在核心运行时也已在主代理审查阶段切换为 IPC 调用。

当前具备可测试的本地常驻核心，但**桌面原生端到端验收仍未完成**：环境没有 Rust/Cargo，不能将 TypeScript 测试和 Python 互通测试描述为 Rust 编译或 Tauri 运行通过。本轮改动尚未再次提交 Git。

## 2. IW-5：常驻核心审查

审查范围：`src/infoworld/ipc/`、`src/infoworld/runtime/`、核心 CLI 和新增测试。

确认事项：

- 帧格式为 4 字节大端长度 + UTF-8 JSON，限制 8 MiB，不使用 pickle 或私有握手。
- 服务端使用 Windows overlapped I/O，具备读写超时、停止事件、并发连接上限和慢连接处理。
- JSON-RPC 校验、方法白名单、恒定时间 token 比较和稳定错误码完整。
- `core.shutdown` 在响应写出后才触发停止，避免关闭自身响应通道。
- 单实例使用 OS 文件锁，进程被强制结束后锁可由 OS 释放。
- 连接文件原子写入，并仅按相符 token/PID 清理。
- Worker 使用独立线程和 `Event` 等待，文件收入及重试会唤醒 Worker；请求线程不执行同步解析。
- 测试包含真实管道、并发客户端、第二实例拒绝、后台自动解析、正常停止、强制 kill 后重启和不重复建文档。

子代理报告及主代理初次复测均为 **289 passed**。

保留限制：运行目录 ACL 尚未强化；状态计数每种状态最多读取 500 条；Worker 停止等待有上限；普通核心不开放 `process_jobs`。

## 3. IW-6：桌面真实桥接审查

审查范围：`desktop/src-tauri/src/core/`、Tauri 命令、TypeScript Bridge 和桌面说明。

确认事项：

- Rust 客户端读取并校验 `runtime/core.json`，实现请求 ID、8 MiB 帧限制和错误映射。
- 数据命令已改为真实 `capture_text/list/search/get` IPC，不再返回统一 `CORE_PENDING`。
- 空查询走 `list`，非空查询走 `search`，详情映射保留无文档条目，不虚构标签。
- sidecar 通过固定可执行文件和参数数组启动，不执行 Shell 字符串；退出时只清理自己启动的子进程。
- Tauri 未新增文件系统、Shell 或网络插件权限。
- 前端错误能保留 Rust 结构化错误码，失败不会伪装保存成功。

主代理复测：**23 项前端测试通过，TypeScript 检查和 production build 通过**。

未验证：Rust 编译、Tauri 生命周期、原生命名管道往返、sidecar 启动/退出、透明悬浮窗和安装包。

## 4. 主代理审查修复

### 4.1 源码被忽略问题

原 `.gitignore` 的 `runtime/` 会匹配任意层级，导致新的 `src/infoworld/runtime/` 源码包被 Git 忽略。已改为 `/runtime/`，同时将 `/data/`、`/logs/` 限定到项目根目录。`git status` 已确认运行时源码可被跟踪。

### 4.2 Token 意外泄露

Python `CoreConnectionInfo` 的默认 dataclass `repr` 原本会包含 token。已将 token 字段设为 `repr=False`，并增加测试，确保连接信息被打印时不泄露令牌。

### 4.3 Rust 风格同步客户端互通

新增 `test_synchronous_rust_style_client_interoperates`：

- 使用阻塞 `CreateFileW/ReadFile/WriteFile`，不请求 `FILE_FLAG_OVERLAPPED`，模拟 Rust `std::fs::File`。
- 与真实 overlapped Python 服务完成长度帧、JSON-RPC `ping` 和 ID 校验。
- 测试通过，证明当前服务端可兼容桌面采用的同步 I/O 形状；这不等同于 Rust 代码已编译。

### 4.4 Rust 进程与 DTO 边界

- sidecar 重启前清理已退出的旧 Child，避免旧句柄导致替代进程被误杀。
- 未知未来安全级别改为 fail-closed 映射为 `secret`，不再默认显示为普通信息。
- 保留阻塞 I/O 超时线程滞留、强制退出遗留子进程及 N+1 详情请求为后续原生优化项。

### 4.5 CLI/MCP 单写入者集成

审查发现普通 CLI 在核心运行时仍会创建本地 ApplicationAPI，形成第二数据库连接。已新增 `RemoteApplicationAPI` 和 CLI 选择逻辑：

- `runtime/core.json` 存在时，CLI/MCP 必须通过真实命名管道调用核心。
- 文件已发布但核心不可达时明确报错，不绕过核心回退写库。
- 只有连接文件不存在时才使用首轮的进程内 ApplicationAPI。
- 远程领域错误恢复为稳定 `InfoWorldError`，CLI 保留未找到/输入/策略退出码，MCP 不再把领域错误误报为 `internal_error`。
- 核心运行时 `infoworld process` 报告由常驻 Worker 管理，不要求开放内部方法。
- 新增测试禁止 CLI 创建本地 ApplicationAPI，并验证远程文本收入、文件后台解析、搜索、任务管理、错误码和 MCP 错误映射。

## 5. 最终验证

项目根目录：

```powershell
.\.venv\Scripts\python.exe -m compileall -q src
.\.venv\Scripts\python.exe -m pytest -q
git diff --check
```

结果：**291 passed**，`compileall` 和 `git diff --check` 通过。

`desktop/`：

```powershell
npm test
npm run build
```

结果：**4 个测试文件、23 项测试通过，TypeScript 检查和 production build 通过**。

## 6. 迭代状态与下一步

| 项目 | 状态 |
| --- | --- |
| 单实例 Python 常驻核心 | 已通过真实进程/管道测试 |
| 后台 Worker 自动处理 | 已通过测试，包括强制 kill 后恢复 |
| CLI/MCP 复用运行中核心 | 已通过禁止本地绕过的集成测试 |
| Rust 风格同步客户端与 Python 互通 | 已通过 C ABI 同步客户端测试 |
| Rust/Tauri 编译与桌面端到端 | 未验证，缺少 Rust 工具链 |
| 生产 sidecar 打包与签名 | 未完成 |
| Windows 右键菜单 | 未开始 |
| 运行目录 ACL 强化 | 未完成 |

下一步仍为 IW-7，但需要先准备隔离的 Rust/Cargo 与 Windows 构建环境。完成后优先执行 `cargo check`、真实桌面 IPC、sidecar 生命周期及悬浮球验证，再开始 MSIX/`IExplorerCommand` PoC。发布前还需处理 Rust 阻塞 I/O 的线程取消、核心聚合列表 DTO、优雅停止自有 sidecar 和运行目录 ACL。
