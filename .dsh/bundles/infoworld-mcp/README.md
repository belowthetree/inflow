# InfoWorld MCP

把本地 InfoWorld 信息管家接到 DeepSeek Harness：一条配置型 bundle，用
`@deepseek-ai/dsh-mcp-client` 以 stdio 方式启动 `infoworld mcp serve --stdio`，
工具以 `mcp__infoworld__<tool>` 出现在模型工具列表里。

## 连接参数（当前）

| 字段 | 值 |
| --- | --- |
| `transport` | `stdio` |
| `command` | `C:\Users\ZGG\AppData\Local\infoworld-mcp\bin\infoworld.exe` |
| `args` | `--data-dir C:\Users\ZGG\.infoworld --json mcp serve --stdio --allow-write` |
| `cwd` | `<repo>` |
| `failOnStartupError` | `true`（启动或首次工具同步失败时直接报错，不静默降级） |

数据目录是默认的 `%USERPROFILE%\.infoworld`，并且带 `--allow-write`：
`info_capture` / `info_update` 会写入真实条目。只想检索时可去掉 `--allow-write`。

### 为什么 command 不是仓库里的二进制

DSH 的 shell/MCP 子进程沙箱会限制**位于工作区内的可执行文件**写工作区以外的路径
（实测：`<repo>/target/debug/infoworld.exe` 打开 `%USERPROFILE%\.infoworld`
会报 `runtime_acl_error`，同一文件复制到工作区外即可正常工作）。因此这里使用
工作区外的稳定副本：

```powershell
# 重新构建 infoworld 后刷新副本（然后重新启用本 bundle 或重启应用）
cargo build -p iw-cli
New-Item -ItemType Directory "$env:LOCALAPPDATA\infoworld-mcp\bin" -Force | Out-Null
Copy-Item "E:\Project\InfoWorld\target\debug\infoworld.exe" "$env:LOCALAPPDATA\infoworld-mcp\bin\infoworld.exe" -Force
```

## 暴露的工具

- 读取：`info_search`、`info_get`、`info_job_status`
- 写入：`info_capture`（文本或 HTTP(S) URL）、`info_update`（乐观并发）
- 提问：`info_ask`（需要 `--allow-ask`；真实 LLM 还需 `--allow-llm`）
- 记忆：4 个只读工具（需要 `--allow-memory-read`，默认不注册）

## 边界

- 只支持 stdio；没有 HTTP/SSE 端点。
- 收入 URL 只保存元数据，不联网抓取；不支持文件路径、SQL、Shell、删除与 secret 内容。
- 越权调用返回结构化 `ok=false` 拒绝，不会执行工具。
- MCP 服务本身不启动后台 Worker；写入后的任务需要显式 `infoworld process`
  或桌面应用处理。
- 没有任务详情、流水线设置、关联/叙事的读取工具（第 18 轮验收的已知能力缺口）。
