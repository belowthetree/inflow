# 多提供商模型设置与界面重做

> **实现现状（M8，2026-11-29）：本文写于 Python 核心时期，是与当时实现对齐的设计/契约；Python 实现已删除，当前为 Rust 实现。** 对应现状见 modules/rust-rag.md、modules/desktop-ui.md。

> 参考 `E:/Project/deepseek-harness` 的 `ui-settings-models`：模型设置是“提供商卡片列表 + 提供编辑器 + 模型行”的结构，而不是单个表单。
> 本文冻结跨层契约，Python、Rust、React 按同一份字段实现。

## 1. 目标与范围

- 允许同时保存多个模型提供商配置；每个提供商有独立的 Base URL、API Key、模型、启用模型列表和一个当前模型。
- 同一时间只有一个**活动提供商**；Agent / 回答使用活动提供商的当前模型。
- API Key 仍然只写：独立 `secrets.json` 中按提供商保存，读取 DTO 只返回 `api_key_configured` / `api_key_source`。
- 界面参考 deepseek-harness：
  - 提供商卡片列表（名称、类型标签、密钥状态圆点、当前标记、编辑/设为当前/删除）；
  - “添加提供商”区块（预设 / 自定义）；
  - 提供编辑器：显示名称、Base URL、API Key 环境变量、API Key 显示/隐藏与状态；
  - 模型列表行（勾选启用、单选当前、删除、手动添加）、获取模型（候选列表 + 搜索）、测试连接；
  - 编辑器底部保存/取消；未保存修改不写盘。

不在本轮：每模型 context window、reasoning effort、输入模态、拖拽排序（后续可加）；多活动提供商并行调用。

## 2. 设置数据模型（`rag_settings` v2）

`RagSettings` 新增：

```python
providers: tuple[LlmProvider, ...] = ()
active_provider: str = ""
```

`LlmProvider`（frozen dataclass，全部非秘密字段）：

| 字段 | 类型 | 规则 |
| --- | --- | --- |
| `id` | `str` | `^[a-z][a-z0-9_-]{0,63}$`，列表内唯一；内置预设迁移时用 kind |
| `label` | `str` | 1–64 字符，默认取 kind 的展示名 |
| `kind` | `str` | `opencode_go \| openai_compatible \| ollama` |
| `model` | `str` | 必填，≤260 |
| `enabled_models` | `tuple[str, ...]` | 有序去重，≤64；非空时 `model` 必须属于它 |
| `base_url` | `str` | `openai_compatible` 必填；`opencode_go` 缺省为 Go 端点；`ollama` 缺省 `http://127.0.0.1:11434` |
| `api_key_env` | `str` | 可选环境变量名 |
| `temperature` / `max_tokens` / `timeout_seconds` | | 沿用 `LlmSettings` 的默认与范围 |

规则：

- `providers` 为空是合法的“离线模式”；此时 `active_provider == ""`。
- `providers` 非空时 `active_provider` 必须指向其中一个 id（不允许“有提供商但全部不活动”）。
- 每个提供商都必须完整可构建（`model`、必要的 `base_url`），从而活动提供商始终有确定语义。
- `RagSettings.llm` 变成**派生属性**：返回活动提供商的 `LlmSettings`；没有活动提供商时返回 `LlmSettings()`。现有 Agent/回答/CLI 代码继续使用它。
- `RagSettings.to_dict()` 写 `providers`、`active_provider`，并额外写一份派生的 `llm` 供旧读取方与 CLI 显示；`from_dict` 只把 `llm` 当迁移来源（存在 `providers` 时忽略 `llm`）。
- `_SETTINGS_VERSION` 升到 `2`。加载 v1（只有 `llm`）时迁移：`provider != "none"` 生成一个 id=kind 的提供商并设为活动；`provider == "none"` 得到空列表。版本 2 但缺字段按空/默认解码；未知版本仍回退默认。
- `merge_rag_settings` 继续接受 `llm` 补丁：转换为对活动提供商的修改（无活动提供商时创建一个 id=kind 的提供商并设为活动）。UI 新接口使用 `providers` / `active_provider`。

迁移示例（v1 → v2）：

```json
{
  "version": 2,
  "providers": [{
    "id": "opencode_go",
    "label": "OpenCode Go",
    "kind": "opencode_go",
    "model": "deepseek-v4.1-flash",
    "enabled_models": ["deepseek-v4.1-flash"],
    "base_url": "https://opencode.ai/inference/go/openai/v1",
    "api_key_env": "OPENCODE_API_KEY",
    "temperature": 0.0,
    "max_tokens": 1024,
    "timeout_seconds": 60.0
  }],
  "active_provider": "opencode_go"
}
```

## 3. 密钥存储

- `secrets.json` 的 `secrets` 中原有 `llm_api_key` 保留为旧版入口；新键按提供商存为 `llm_api_key:<provider_id>`（id 已限制字符集）。
- `SecretStore` 新增：
  - `read_provider_api_key(provider_id)`、`write_provider_api_key(provider_id, value)`、`clear_provider_api_key(provider_id)`；
  - `migrate_legacy_api_key(provider_id)`：旧 `llm_api_key` 存在且该提供商还没有独立键时复制一份（保留旧键，不删除）。
- `InfoService` 初始化加载设置后，对迁移得到的提供商调用一次 `migrate_legacy_api_key`；之后所有读取优先独立键，其次环境变量。
- 删除提供商时清除其独立键（旧 `llm_api_key` 不动）。
- 读取 DTO 仍只返回 `api_key_configured`、`api_key_source`（`store | environment | none`）。

## 4. RPC 契约

所有字段保持核心的 snake_case；Rust 转 camelCase。

### 4.1 `get_model_settings {}`

```json
{
  "active_provider": "opencode_go",
  "available": true,
  "providers": [{
    "id": "opencode_go",
    "label": "OpenCode Go",
    "kind": "opencode_go",
    "model": "deepseek-v4.1-flash",
    "enabled_models": ["deepseek-v4.1-flash"],
    "base_url": "https://opencode.ai/inference/go/openai/v1",
    "api_key_env": "OPENCODE_API_KEY",
    "api_key_configured": true,
    "api_key_source": "store",
    "available": true
  }]
}
```

- `available`（提供商级）= 配置可构建且（无 `api_key_env` 或存在密钥/环境变量）。
- 顶层 `available` = 活动提供商可用；无提供商时为 `false`。

### 4.2 `save_model_providers {"settings": {"providers": [...], "active_provider": "..."}}`

- `providers` 为完整列表（非秘密字段，允许带 `id`；新提供商由界面生成 id）。
- 校验整表后原子持久化；返回与 `get_model_settings` 相同结构。
- 被移除的提供商清除其独立密钥。
- 活动提供商变化或任一提供商变化时重建 `_chat_provider`、清空 Agent 缓存。

### 4.3 `update_model_provider_key {"settings": {"provider_id": "...", "api_key": "...", "clear_api_key": false}}`

- `api_key` 非空时保存/替换；缺省或空字符串不修改；`clear_api_key: true` 删除。
- 两者不能同时使用。返回完整模型设置 DTO；错误消息不含密钥。

### 4.4 `list_models` / `test_model`

在原草稿字段之外增加可选 `provider_id`：

```json
{"settings": {"provider_id": "opencode_go", "provider": "opencode_go", "model": "deepseek-v4.1-flash", "base_url": "...", "api_key_env": "...", "api_key": "..."}}
```

- `list_models` 不需要 `model`；`test_model` 需要。
- 密钥回退顺序：请求中的 `api_key` → `provider_id` 对应的独立密钥 → 环境变量。
- `provider_id` 不存在时忽略（用于尚未保存的新提供商）；不持久化任何内容。

## 5. 分层实现

### Python

- `rag/settings.py`：`LlmProvider`、`RagSettings.providers/active_provider/llm`、v1→v2 迁移、`merge_rag_settings` 兼容 `llm`、校验。
- `storage/secrets.py`：按提供商的读写/清除/迁移方法；旧 API 保留。
- `services/info_service.py`：`model_settings()` 新结构；`save_model_providers()`、`update_model_provider_key()`；`list_models`/`test_model` 支持 `provider_id`；活动提供商密钥构建。
- `api/application.py`、`ipc/application.py`、`ipc/protocol.py`：新方法白名单。
- `cli.py`：`rag configure` 继续通过 `update_rag_settings` 修改活动提供商；`rag status` 不必改。
- 测试：`test_rag_settings.py`（迁移/校验/合并）、`test_model_settings.py`（多提供商、密钥、RPC）、`test_secret_store.py`（按提供商）、`test_ipc_pipe.py`（新 RPC 往返）。

### Rust（`desktop/src-tauri`）

DTO：

```text
ModelSettings { active_provider, available, providers: Vec<ModelProviderSettings> }
ModelProviderSettings { id, label, kind, model, enabled_models, base_url,
                        api_key_env, api_key_configured, api_key_source, available }
ModelProviderInput { id, label, kind, model, enabled_models, base_url, api_key_env }
ModelProvidersPatch { providers: Vec<ModelProviderInput>, active_provider }
ModelProviderKeyInput { provider_id, api_key: Option<String>, clear_api_key: Option<bool> } // 无 Debug/Serialize
ModelListInput / ModelProbeInput 增加 provider_id: Option<String>
```

命令：`get_model_settings`、`save_model_providers`、`update_model_provider_key`、`list_models`、`test_model`。
映射函数：`map_model_settings`（嵌套 providers）、`model_providers_patch_to_core`、`model_provider_key_to_core`、`model_list_params`/`model_probe_params` 增加 `provider_id`。
超时：`save_model_providers`/密钥用默认；`list_models` 60s；`test_model` 90s。

### React（`desktop/src`）

类型与方法（替换现有多提供商字段）：

```text
ModelSettings { activeProvider, available, providers: ModelProviderSettings[] }
ModelProviderSettings 同上（camelCase）
ModelProviderInput { id, label, kind, model, enabledModels, baseUrl, apiKeyEnv }
saveModelProviders(providers, activeProvider): Promise<ModelSettings>
updateModelProviderKey(providerId, patch: { apiKey?, clearApiKey? }): Promise<ModelSettings>
listModels({ providerId?, provider?, baseUrl?, apiKeyEnv?, apiKey? })
testModel({ providerId?, provider?, model?, baseUrl?, apiKeyEnv?, apiKey? })
```

界面组件：`SettingsDialog` 的模型分组改为 `ModelProvidersPanel`：

- 顶部标题 + 说明。
- 提供商卡片：`label` + kind 标签 + 密钥状态圆点（已配置/缺失）+（活动时）“当前”标记 + 操作（编辑、设为当前、删除）。删除需确认。
- “添加提供商”：预设（OpenCode Go / OpenAI 兼容 / Ollama）或自定义；添加后进入编辑。
- 编辑器（内联卡片）：
  - 显示名称、Base URL、API Key 环境变量、API Key（password + 显示/隐藏 + 状态/来源 + 显式清除）；
  - 模型行：每行模型 id（文本）、当前模型单选、删除；在列表内即视为启用；底部“添加模型”；
  - 操作：获取模型（展开候选：搜索框 + 复选列表 + 全选/清空/添加所选）、测试连接（结果/错误）；
  - OpenCode Go 端点不匹配提示 + “改用 Go 端点”。
- 面板底部统一提供“重新读取 / 撤销修改 / 取消 / 保存设置”；未保存草稿只存在 React 状态。
- 保存 = `saveModelProviders`（先）→ 有草稿密钥或清除标记的提供商逐个 `updateModelProviderKey` → 用最后一次响应刷新草稿。
- 空状态（无提供商）：“尚未添加提供商”，添加区块可见。

样式参考 deepseek-harness 的卡片/行结构，但沿用 InfoWorld 既有色彩变量与浅色主题：卡片描边、圆角、12px/14px 字号、密钥状态圆点、操作右对齐、模型行网格。

## 6. 验收

- 迁移：v1 设置（单提供商）加载后得到一个提供商、活动提供商正确；旧密钥迁移可用。
- 多提供商：新增/编辑/删除/切换活动提供商后，`get_model_settings` 往返一致；活动提供商的当前模型用于 Agent。
- 密钥：每提供商独立保存/清除；读取响应与错误中无明文；删除提供商清除其密钥。
- 界面：提供商卡片、添加、编辑、模型行、获取模型、测试连接、保存/取消、删除确认在 Mock 与 Tauri 实现中行为一致。
- 全量：Python pytest、桌面 Vitest、tsc、Vite build、Rust fmt/check/test。

## 7. 实现说明（与契约的补充）

- `save_model_providers` / `update_model_provider_key` 取代旧 `update_model_settings`；该旧 RPC 已从服务、API 白名单、IPC 与 Rust 命令中移除。
- 旧版单提供商密钥迁移只在“确实来自 v1 负载”（存在 `llm` 且没有 `providers`）时执行，避免新提供商继承旧密钥并误报 `api_key_source: store`。
- 每个提供商的采样参数（temperature/max_tokens/timeout_seconds）在保存时按 id 继承已有值；界面不暴露这些字段，避免保存无意重置 CLI 调优。
- 校验是严格的：有提供商时活动提供商必须存在且属于列表；id 缺失/非法/重复直接报错，不做静默修复。
- Ollama 的 `available` 沿用 `build_chat_provider(...).available()`（本地匿名端点可用），不因 `api_key_env` 存在但无密钥而判定不可用。

## 8. 2026-12-09 思考强度设置与执行口径

### 8.1 固定契约

- 每个 `LlmProvider` / 派生 `LlmSettings` 新增非秘密字段 `reasoning_effort`，稳定取值为 `auto | low | medium | high | max`，缺省与旧 payload 均为 `auto`；`rag_settings` 版本保持 2，序列化总是写出该字段，非法值报字段级校验错误。
- 桌面 DTO 使用 camelCase `reasoningEffort`：读取 DTO 总是返回字符串；保存 DTO 接收字符串并为旧客户端缺省补 `auto`。设置页每个提供商提供「跟随模型默认 / 低 / 中 / 高 / 最高」选择；`auto` 不往请求体添加思考参数，其余档位是否受理由具体模型决定，不在本地伪报支持能力。
- OpenAI 兼容与 OpenCode Go 的非流式/流式请求发送顶层 `reasoning_effort`；Ollama 发送顶层 `think`。连接测试使用当前草稿档位；模型发现不发送聊天请求，无需该字段。
- 既有按 provider id 继承隐藏采样参数的保存逻辑同样继承缺省的思考强度，避免旧客户端整表保存时重置新设置；流水线专用模型只覆盖模型名，继续沿用所属提供商的思考强度。

### 8.2 分批任务卡

- **T0（主代理）**：定稿上述字段、档位、请求方言与 DTO；阅读 `docs/modules/{rust-rag,rust-core,desktop-ui}.md` 及本文件。验收为本节契约完整，不改业务代码。
- **T1（后端，串行）**：实现持久化、继承、ChatConfig、OpenAI/Ollama 请求、连接测试与核心 DTO/export；边界为 `crates/iw-rag/**`、思考强度涉及的 `crates/iw-core/**` 与对应 `desktop/src/bridge/generated/ModelProvider*.ts` / `ModelProbeInput.ts`，不得改流水线工序或 React 组件。验收：`cargo test -p iw-rag --locked`、思考强度相关 core 测试与生成类型一致性检查。
  - 审查通过（2026-12-09）：主代理核对真实 diff，接受 `ModelProviderInput.reasoningEffort?: string` 以区分旧客户端缺省继承与显式 `auto`；复跑 `iw-rag` **252 passed**、core `--test rag` **19 passed**、`--lib export` **2 passed**、wire contract **6 passed**。core desktop **25 passed / 1 failed**，唯一失败是既有 `HybridSearchHit` 键集断言未包含此前新增字段，与本功能无关。
- **T3（前端，依赖 T1）**：在 `ProviderEditor` 增加选择控件，接通草稿、保存、Mock/测试夹具；验收：`cd desktop; npm test -- --run src/components/ModelProvidersPanel.test.tsx; npm run typecheck`。不得改 Rust 设置实现或既有用户未提交改动。
- **T4（主代理收工）**：审查真实 diff、跑全量门禁并更新 `rust-rag` / `rust-core` / `desktop-ui` / `desktop-contract` 当前实现与变更记录。
