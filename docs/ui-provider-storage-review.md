# 界面、提供商与存储重设计：主代理审核记录

## 审核范围

主代理在三个子代理完成 Python、Rust/Tauri、React 各自任务后，审查了跨层契约和最终差异，并独立复跑测试。设计见 [`ui-provider-storage-redesign.md`](ui-provider-storage-redesign.md)。

## 审核发现与处理

1. **sidecar 目录来源误判**
   - 问题：CoreManager 会把自动解析的目录再次作为 `--data-dir` 传给核心，若核心一律视为显式参数，设置页会错误禁止目录修改。
   - 处理：`ApplicationAPI` 对“显式值与自动解析值相同”的启动保留原始 source；真正不同的显式目录仍为 `explicit`。新增真实 CoreService 回归测试。

2. **Rust / Python 相对路径不一致**
   - 问题：bootstrap 相对路径在 Python 中相对默认根，在 Rust 初版中相对进程工作目录。
   - 处理：Rust 对齐 root 解析，并统一展开 `~`、绝对化和 `.` / `..` 规范化；新增相对环境路径、相对 root 和 bootstrap 测试。

3. **Agent 请求超时过短**
   - 问题：普通 RPC 的 30 秒 I/O 超时小于模型默认 60 秒超时。
   - 处理：仅为 `agent_ask` 使用 300 秒专用 I/O 超时，其他 RPC 保持 30 秒。

4. **Ollama 地址与密钥注入**
   - 问题：UI 初版预设带 `/v1`，与核心原生 `/api/chat` 不匹配；只写 API Key 对 Ollama 未生效。
   - 处理：预设改为 `http://127.0.0.1:11434`；Ollama 支持独立密钥/环境变量 Authorization、匿名本地访问和异常脱敏，并补传输测试。

5. **引用跳转被列表重置**
   - 问题：目标不在当前 50 条结果中时，列表加载会把选中项改回第一项。
   - 处理：为明确引用目标增加 pinned selection；查询、手动选择或新收入时解除。新增跨页引用测试。

6. **设置状态覆盖与重启草稿**
   - 问题：设置未读取完成时可能提交默认离线配置；保存目录后草稿可能回到旧活动目录。
   - 处理：加载/错误状态禁止模型提交；离线时禁止秘密提交；可更新目录草稿使用 `configuredDataDir`，覆盖锁定时显示活动目录。

7. **密钥与远端策略**
   - 确认 API Key 不进入主 SQLite、模型读取 DTO、Rust Serialize/Debug 或 Agent 审计。
   - Windows 真实执行 DPAPI CurrentUser 往返与文件 ACL 测试；非 Windows 0600，不声称加密。
   - OpenCode Go 纳入远端 `cloud_policy` 检查；默认仍为离线 `none`，同名环境变量不会自动启用云端。
   - 已知边界：SQLite 与 secrets 文件不存在跨文件事务，极端底层 I/O 故障可能需要重试或重启恢复一致状态。

8. **格式与文档**
   - 主代理用项目独立 Rust 工具链重新执行 `cargo fmt`，消除子代理格式检查差异。
   - `run.bat` 不再默认注入 `INFOWORLD_DATA_DIR`，应用内目录设置可在下次启动生效。
   - README 与桌面文档已同步新界面、默认目录、密钥边界和验证结果。

## 独立验证

在 `E:\Project\InfoWorld` 实际执行：

| 验证 | 结果 |
| --- | --- |
| `.venv\Scripts\python.exe -m pytest -q` | **673 passed** |
| `desktop/npm test` | **11 files / 65 tests passed** |
| `desktop/npm run build` | TypeScript + Vite production build 通过 |
| `cargo fmt -- --check` | 通过 |
| `cargo check --all-targets` | 通过 |
| `cargo test` | **30 passed，1 ignored** |
| `cargo test -- --ignored sidecar_round_trip --nocapture` | **1 passed** |
| `git diff --check` | 通过 |

真实 sidecar 往返除既有收入、搜索、详情、HTML 解析与优雅停止外，还由主代理补充验证了确定性 Agent、模型设置读取和存储设置读取。OpenCode Go 的真实收费网络调用未执行；其 URL、Authorization、OpenAI 兼容通道使用 fake transport 验证。

## 视觉检查

通过项目 Vite 服务和 Windows Edge headless 对 `http://127.0.0.1:1420/` 截图检查。开发 Mock 标识、左侧双页签、Agent 空状态和输入区布局正常，未见明显溢出或遮挡。

![Agent 对话主界面预览](ui-agent-preview.png)

## 保留边界

- 聊天消息仅保存在 React 当前会话；无历史持久化、流式输出或在线模型列表发现。
- 数据目录修改重启生效，不自动迁移、删除或覆盖旧库。
- 非 Windows 密钥保护为 0600 文件权限，不是 DPAPI。
- Tauri 窗口交互与真实 GUI 生命周期仍按既有文档需要人工桌面验收；本轮完成的是浏览器视觉检查与真实 Rust ↔ Python IPC 往返。
