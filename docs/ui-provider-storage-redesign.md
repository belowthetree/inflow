# InfoWorld 界面、模型提供商与数据目录重设计

> **实现现状（M8，2026-11-29）：本文写于 Python 核心时期，是与当时实现对齐的设计/契约；Python 实现已删除，当前为 Rust 实现。** 对应现状见 modules/desktop-ui.md、modules/desktop-tauri.md。

> 后续迭代已将模型设置改为多提供商（提供商卡片、独立密钥与模型行、`save_model_providers` / `update_model_provider_key`）。本文描述的 `update_model_settings` 与单提供商 DTO 属于历史契约，现由 [`ui-multi-provider-design.md`](ui-multi-provider-design.md) 取代；数据目录与秘密边界部分仍然有效。

## 目标

本轮把桌面主窗口改为左侧导航的双页签结构，补齐 Agent 对话和模型设置，并把所有应用数据的默认位置统一为 `~/.infoworld`。继续复用 `ApplicationAPI`、现有 Agent 工具编排和混合检索，不在 React 或 Rust 中另写业务逻辑。

## 1. 界面结构

### 左侧导航

- 品牌区：InfoWorld 与本地优先说明。
- 两个主导航页签：`Agent 对话`、`文件检索`。
- 底部：任务中心、设置、运行模式。
- 页签使用真正的 `button` / `tab` 语义，支持键盘焦点和明确的选中态。

### Agent 对话

- 顶部显示当前运行模式，提供“新对话”。
- 消息列表包含用户消息、Agent 消息、等待状态与错误状态。
- Agent 消息可展示核心返回的引用；点击引用可切到文件检索并打开对应条目。
- 底部输入区支持 Enter 发送、Shift+Enter 换行，发送期间避免重复提交。
- 一个会话复用同一 `session_id`；新对话生成新的 ID。
- 本轮消息列表保存在 React 状态，不声称已持久化聊天历史；核心原有工具审计仍持久化。
- 本轮不做流式输出或云端聊天同步；在线模型列表发现已在后续迭代补齐，见 [`ui-model-discovery.md`](ui-model-discovery.md)。

### 文件检索

- 保留快速文本收入、原生文件选择、拖放收入、搜索、任务中心和条目详情。
- 主区域为结果列表 + 详情双栏；收入控件收纳在结果栏顶部。
- 保留原有空、加载、错误、无结果状态。

### 设置

设置对话框分三组：

1. **模型提供商**
   - 离线模式、OpenCode Go、OpenAI 兼容、Ollama。
   - OpenCode Go 是首个内置预设：
     - provider：`opencode_go`
     - base URL：`https://opencode.ai/inference/go/openai/v1`
     - 默认环境变量：`OPENCODE_API_KEY`
     - 默认展示模型：`deepseek-v4.1-flash`（可编辑）
   - 提供商配置参考 [OpenCode 官方提供商文档](https://opencode.ai/v1/docs/zh-tw/providers/)；OpenAI 兼容端点参考 [OpenCode Go 端点说明](https://github.com/enterpilot/gomodel/blob/687c370cb5e3aba9d5fae154fe8c1d763fb4d3a9/docs/providers/opencode-go.mdx)。
   - 未保存/启用提供商前保持离线模式，不因存在同名环境变量而自动启用云端模型。
   - API Key 使用密码输入框；留空表示不修改，只有显式清除才删除。
   - 读取只返回 `api_key_configured` 与 `api_key_source`，不返回密钥。
2. **数据存储**
   - 显示当前目录、默认目录与配置来源。
   - 可输入新目录；保存后提示重启生效。
   - 环境变量或显式 CLI 目录覆盖时，界面解释原因并禁止误以为已切换。
3. **解析引擎**
   - 保留现有 OCR/ASR 设置和可用性检测。

## 2. 数据目录与启动解析

默认根目录：

```text
~/.infoworld/
  bootstrap.json       # 仅保存活动数据目录定位信息
  infoworld.db         # 默认活动目录下的主数据库；设置仍在 app_metadata
  objects/             # 内容寻址对象库
  secrets.json         # 独立密钥存储，不在主库中
  runtime/             # core.json、锁与运行状态
```

解析优先级：

1. 调用方显式传入 `--data-dir`；
2. `INFOWORLD_DATA_DIR`；
3. 默认根目录下 `bootstrap.json` 的 `data_dir`；
4. `~/.infoworld`。

`INFOWORLD_HOME` 可覆盖“默认根目录”本身，供测试和便携场景使用。Rust 与 Python 必须实现同样的环境变量、bootstrap 文件名和 JSON 契约：

```json
{"version": 1, "data_dir": "C:\\Users\\me\\InfoWorldData"}
```

修改数据目录只更新定位文件并验证目标可创建，不自动迁移旧数据、不删除旧目录、不覆盖目标数据库。正在运行的核心继续使用旧目录，重启后由新目录启动/发现核心。`run.bat` 不再默认注入 `INFOWORLD_DATA_DIR`，否则设置页修改永远无法生效。

### Storage RPC

`get_storage_settings {}` 返回：

```json
{
  "data_dir": "当前规范化目录",
  "default_data_dir": "默认根目录",
  "configured_data_dir": "bootstrap 中配置的目录或默认根目录",
  "source": "explicit | environment | settings | default",
  "can_update": true,
  "restart_required": false
}
```

`update_storage_settings {"settings": {"data_dir": "..."}}` 返回同一结构，成功后 `restart_required=true`。

## 3. 模型配置与秘密边界

现有 `RagSettings` 继续只保存非秘密配置。新增面向桌面的精简 RPC，避免把检索预算等无关字段暴露给设置页。

`get_model_settings {}` 返回：

```json
{
  "provider": "none | opencode_go | openai_compatible | ollama",
  "model": "deepseek-v4.1-flash",
  "base_url": "https://opencode.ai/inference/go/openai/v1",
  "api_key_env": "OPENCODE_API_KEY",
  "api_key_configured": true,
  "api_key_source": "store | environment | none",
  "available": true
}
```

`update_model_settings {"settings": {...}}` 接受 `provider`、`model`、`base_url`、`api_key_env`，以及只写字段：

- `api_key`：非空时保存/替换；缺省或空字符串且不指定清除时不改变已有密钥；
- `clear_api_key`：为 `true` 时删除独立存储中的密钥。

返回值与 `get_model_settings` 相同，不包含 `api_key`。OpenCode Go 使用现有 OpenAI 兼容 `/chat/completions` 通道，并以独立 provider ID 反映状态；`answer.py` 的远端内容策略也必须把它视为远程提供商。

### 密钥存储

- 文件位于活动数据目录的 `secrets.json`，与主数据库分离。
- Windows 使用 DPAPI CurrentUser 加密值；文件权限限制为当前用户与 SYSTEM。
- 非 Windows 开发/测试实现使用用户独占权限（0600），并在代码/文档中保持诚实，不声称 DPAPI。
- 原子写入，限制密钥长度，不把秘密写入异常、日志、DTO、`rag_settings`、CLI 输出或审计。
- 独立存储优先于环境变量；环境变量作为兼容回退。
- 切换目录后使用新目录自己的密钥存储。

## 4. Agent 与桥接契约

复用已有 `agent_ask` RPC。桌面 DTO：

```text
AgentAskInput { question, sessionId? }
AgentAskResult {
  sessionId, mode, status, answer, steps,
  citations: [{ index, itemId, documentId, chunkId, title, sourceLocator, snippet }]
}
```

TypeScript `DesktopBridge` 新增：

```text
agentAsk(input)
getModelSettings()
updateModelSettings(patch)
getStorageSettings()
updateStorageSettings(dataDir)
```

Tauri 命令与上述方法一一对应；Rust 负责 snake_case/camelCase 映射。包含 `api_key` 的 Rust 输入类型不得实现 Debug/Serialize，不得记录日志。

Mock 桥接提供明确标识的内存实现：Agent 基于内存条目生成演示回答，设置只修改内存，不伪装写入磁盘。

## 5. 实施边界与验收

- Python 子代理：`src/infoworld/**`、相关 `tests/**`。
- Rust 子代理：`desktop/src-tauri/**`。
- React 子代理：`desktop/src/**`。
- 主代理：本设计、`run.bat`、README、最终集成和审核。

验收重点：

1. 两个页签切换、Agent 发送/错误/新对话、引用打开详情、设置三组功能。
2. OpenCode Go 映射、API Key 保存/替换/清除/环境回退、秘密不出现在任何读取响应和主库。
3. Python/Rust 默认目录一致，bootstrap 往返、环境覆盖、重启提示，不自动迁移。
4. Python 全量 pytest、桌面 Vitest、TypeScript/Vite build、Rust fmt/check/test。
5. 主代理审核完整 diff，并修复跨层契约或回归问题。

