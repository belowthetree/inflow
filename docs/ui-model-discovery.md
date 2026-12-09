# 模型提供商在线模型发现、启用列表与连接测试

> **实现现状（M8，2026-11-29）：本文写于 Python 核心时期，是与当时实现对齐的设计/契约；Python 实现已删除，当前为 Rust 实现。** 对应现状见 modules/rust-rag.md、modules/desktop-ui.md。

> 更新：设置页已改为多提供商（见 [`ui-multi-provider-design.md`](ui-multi-provider-design.md)）。本文保留“获取模型 / 测试连接”的提供商协议、OpenCode 端点与传输细节；`provider_id` 用于回退到对应提供商的独立密钥，其余草稿字段语义不变。
>
> 范围：设置 → 单个提供商的“获取模型”“测试连接”按钮、模型行与密钥。
> 复用现有 OpenAI 兼容 / Ollama 通道，不在 React 或 Rust 中另写业务逻辑。

## 1. 交互

设置 → 模型提供商新增“可用模型”区块：

1. 用户填写提供商、Base URL、API Key 环境变量或新 API Key（可以是尚未保存的草稿）。
2. 点击“获取模型”，核心向提供商查询模型列表：
   - OpenAI 兼容 / OpenCode Go：`GET {base_url}/models`；
   - Ollama：`GET {base_url}/api/tags`。
3. 界面以复选框展示返回的模型；已启用模型和当前模型预勾选。
4. 用户勾选/取消勾选后点击“保存设置”，启用列表随补丁写入核心。
5. 启用列表非空时，“模型”字段变为仅包含已启用模型的下拉选择；取消勾选当前模型会自动切换到剩余的第一个模型。取消全部勾选后恢复手动输入模型名称。
6. 点击“测试连接”会用当前草稿发送一次极小的聊天请求，验证密钥、套餐和模型是否真正可用；成功显示模型回复（可能为空），失败直接显示提供商返回的真实错误（401/402/403/404 等）。该请求同样不持久化设置。

边界行为：

- 离线模式、缺少 Base URL、缺少模型、模型配置尚未读取完成时，相应按钮禁用。
- 修改 Base URL 会清空上一次获取结果（旧端点结果不可信），但保留已启用草稿。
- 切换提供商清空启用列表与获取结果；与真实核心“模型池属于具体提供商”的语义一致。
- 获取失败显示核心返回的错误，不清空用户已有的启用选择；获取成功但列表为空时明确提示“该提供商没有返回任何模型”。
- 浏览器 Mock 返回固定演示目录，并在界面上保留“内存 Mock”提示，不伪装成真实联网结果。

## 2. OpenCode Go 端点与 HTTP 传输

OpenCode Console 的 Go 订阅与按量付费使用不同 Base URL：

| 计划 | Base URL |
| --- | --- |
| Go | `https://opencode.ai/inference/go/openai/v1` |
| 按量付费 | `https://opencode.ai/inference/openai/v1` |

- 内置 OpenCode Go 预设使用 Go 端点、`OPENCODE_API_KEY` 和 `deepseek-v4.1-flash`；Go 密钥调用按量付费端点会返回 HTTP 402（余额不足）。
- 当提供商标记为 OpenCode Go 而 Base URL 不是 Go 端点时，界面显示黄色提示，并提供“改用 Go 端点”一键切换。
- 传输层固定发送 `User-Agent: InfoWorld/0.1 (desktop agent)`；OpenCode 的 Cloudflare 网关会拒绝 `Python-urllib` 默认签名（HTTP 403 error 1010）。
- 对 `opencode_go` 以及 `*.opencode.ai` 端点，聊天与模型发现都会携带稳定会话头 `x-opencode-session: ses_…`；Go 的聊天接口缺少该头会返回 400 `MissingSessionID`。

## 3. 数据模型与契约

设置采用多提供商结构（`providers: LlmProvider[]` + `active_provider`），每个提供商独立保存 `model`、`enabled_models` 与 `reasoning_effort`。字段、迁移与校验见 [`ui-multi-provider-design.md`](ui-multi-provider-design.md)。

模型行约束（单提供商内）：

- 当前 `model` 必须属于该提供商的模型列表（列表为空时不能保存）；
- 模型列表有序去重，最多 64 个；每个模型 id ≤260 字符；
- 保存提供商使用 `save_model_providers`，密钥使用 `update_model_provider_key`；旧 `update_model_settings` 已移除。

### RPC

发现与连接测试保持只读，并增加可选的 `provider_id`，用于回退到该已保存提供商的独立密钥：

```text
list_models {"settings": {
  "provider_id": "opencode_go",        // 可选；已保存提供商，用于密钥回退
  "provider": "opencode_go | openai_compatible | ollama",
  "base_url": "https://...",           // 可选，缺省用已保存值
  "api_key_env": "OPENCODE_API_KEY",  // 可选
  "api_key": "<只写草稿密钥>"            // 可选；空值回退到独立密钥存储/环境变量
}}
```

返回：

```json
{"provider": "opencode_go", "models": ["deepseek-v4.1-flash", "kimi-k3"]}
```

`test_model` 接受同样的草稿字段并额外要求 `model`；可选 `reasoning_effort`（`auto/low/medium/high/max`）使用当前草稿的思考强度，缺省沿用所选/活动 provider。OpenAI 兼容/OpenCode Go 非 `auto` 时发送顶层 `reasoning_effort`，Ollama 发送顶层 `think`，`auto` 不发送；`list_models` 不接收该字段。

```text
test_model {"settings": {..., "model": "deepseek-v4.1-flash", "reasoning_effort": "high"}}
```

成功返回 `{"provider", "model", "reply"}`（`reply` 可能为空字符串）；提供商失败抛出已脱敏的结构化错误，界面直接展示错误消息。两个 RPC 都不持久化设置或凭据；`api_key` 只进入请求头，错误消息中的凭据会被替换为 `[redacted]`。

## 4. 分层实现

- Python：`rag/http.py` 增加只读 `get_json` 与固定 User-Agent；`rag/chat.py` 增加模型发现、稳定 OpenCode 会话头与 `probe_chat`；`rag/settings.py` 增加 `enabled_models` 校验与合并语义并更新 Go 预设；`InfoService.list_models` / `test_model` 负责草稿配置/密钥回退；`ApplicationAPI`、IPC 白名单与协议方法同步新增。
- Rust：`ModelListInput` / `ModelProbeInput`（只写、无 `Debug`/`Serialize`）、`ModelList` / `ModelProbe`、`ModelSettings.enabled_models`、`list_models` / `test_model` Tauri 命令与 DTO 映射。
- React：`DesktopBridge.listModels` / `testModel`、Mock 实现、设置对话框的获取/勾选/连接测试/端点提示与样式；`useProviderStorageSettings` 暴露两个方法。

## 5. 验证与已知限制

- 单元测试使用可替换的 `http.get_json` / `http.post_json`，不打开真实网络：覆盖 OpenAI 兼容与 Ollama 响应、User-Agent、OpenCode 会话头、草稿配置、环境变量回退、凭据脱敏、离线/缺少 Base URL/非法响应、启用列表的持久化与一致性校验，以及思考强度五档、非法值和 OpenAI/Ollama 请求方言。
- 真实 OpenCode Go 端点已手工验证：Go 端点探测成功；同一密钥调用按量付费端点返回 HTTP 402，并由“测试连接”和设置页提示展示。真实远端模型列表仍未纳入自动化联网测试。
- 获取结果不做缓存与服务端过滤；超大列表按 500 个模型截断。

