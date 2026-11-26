# 第四轮编码与审查记录

> 日期：2026-11-26  
> 基线提交：`3bec7ea chore: add Windows one-click launcher`  
> 范围：迭代 2 首批——HTML/PDF/Office 解析器、桌面文件拖放收入  
> 子代理模型：`opencode-go/deepseek-v4.1-flash`

## 1. 审查结论

迭代 2 的第一批能力已落地：

1. **内置文档解析器**：HTML、PDF、DOCX、XLSX、PPTX，与原有文本/Markdown/JSON 解析器共享同一契约、注册表、输入输出限制和任务失败语义。
2. **桌面文件收入**：主窗口接收 Tauri 原生文件拖放，Rust 校验绝对路径和普通文件后调用核心 `capture_file`，文件进入对象库并由后台 Worker 解析。
3. **失败隔离**：损坏文件、加密 PDF、无文本层扫描件、压缩包膨胀都会产生稳定错误码，条目和原始资产保留。

仍未完成：任务中心、结构分块/分类/索引代际、OCR/ASR、文件选择器按钮、悬浮球拖放、生产 sidecar 打包。

## 2. 解析器

| 格式 | parser id | 依赖 | 主要限制与行为 |
| --- | --- | --- | --- |
| HTML | `builtin.html` | 标准库 | 跳过 script/style/template/svg；支持 `<title>`、块级换行、`meta charset`（UTF-8/GB18030 回退） |
| PDF | `builtin.pdf` | `pypdf` | 仅抽取文本层；最多 500 页；加密 PDF 报 `pdf_encrypted`；扫描件报 `pdf_no_text`，等待 OCR |
| DOCX | `builtin.docx` | `python-docx` | 段落与表格按文档顺序；图片只计数并警告，不 OCR |
| XLSX | `builtin.xlsx` | `openpyxl` | 只读、缓存值；最多 50 表 × 5000 行 × 100 列；单元格最长 2000 字符 |
| PPTX | `builtin.pptx` | `python-pptx` | 文本框、表格、演讲者备注；最多 300 页；图片/图表只计数并警告 |

共同规则：

- 输入字节上限 5 MiB、规范文本上限 1,000,000 字符；超长文本截断并写入警告。
- Office Open XML 在交给文档库前检查 zip 成员数量（≤4096）和解压总量（≤128 MiB），防止小包解压炸弹。
- 解析器异常被注册表隔离为 `ParserExecutionError`，任务层记录失败但绝不删除原文。
- 新增 `ParserDependencyError`（`parser_dependency_missing`，不可重试），缺少可选依赖时任务不会无限重试。

## 3. 桌面文件拖放收入

数据路径：

```text
资源管理器拖入主窗口
→ Tauri 原生 tauri://drag-drop 事件（webview 监听）
→ captureDroppedPaths（去重、最多 20 个）
→ invoke("capture_file", { path })
→ Rust validate_capture_path（绝对路径 + 已存在普通文件）
→ IPC capture_file { storage_mode: "managed" }
→ 核心对象库 + item/source/asset/parse job 同一事务
→ Worker 后台解析 → Document + FTS
```

界面与安全：

- `useFileDrop` 只在真实 Tauri 模式注册监听；浏览器 Mock 的 `captureFile` 明确拒绝。
- 拖入时显示投放提示层；收入中/成功/失败均有状态文本；成功约 2.5 秒后刷新列表与详情，展示解析正文。
- 单次最多 20 个文件，单个失败不影响其余文件，显示首个错误。
- `capabilities/main.json` 仅新增拖放事件所需的 `core:event:allow-listen` 和 `allow-unlisten`，未引入文件系统、Shell、HTTP 或对话框插件。
- Rust 重新映射 `capture_file` 的 DTO：解析完成前 `content=""`、`saveMode=managed`、`jobId` 为真实任务 ID。
- 详情页来源展示同步收紧：文本不再显示内部 `inline:<uuid>` 地址；本机文件路径默认折叠在“显示本机路径”下，避免截图或共享界面时泄露目录结构。

## 4. 验证

| 检查 | 结果 |
| --- | --- |
| `python -m compileall -q src` | 通过 |
| `pytest -q` | **323 passed**（新增 14 项文档解析测试） |
| `git diff --check` | 通过 |
| `npm test`（desktop） | 7 文件 / **33 项**通过 |
| `npm run build`（desktop） | `tsc --noEmit` 与 Vite 构建通过 |
| `cargo check --all-targets` | 通过，无警告 |
| `cargo test` | **8 passed** |
| 原生 sidecar 往返（ignored） | **1 passed**，新增 HTML 文件收入 → job succeeded → 正文可读校验 |
| `cargo build` | 通过 |

解析器测试覆盖：HTML 标题/脚本剔除/charset、PDF 文本与空白扫描件、DOCX 段落/表格/损坏包、XLSX 多表/空表、PPTX 幻灯片/表格/备注、扩展名回退选择、zip 膨胀预算，以及“HTML 文件收入 → 后台解析 → 可搜索”和“损坏 PDF 保留原文并记录失败”两条跨层用例。桌面测试新增拖放纯函数和 hook 用例（悬停投放层、成功/失败状态、去重与数量上限），以及详情来源展示用例（隐藏 inline 地址、折叠/展开本机路径），不依赖真实 OS 拖放。

## 5. 迭代 2 剩余事项

| 事项 | 状态 |
| --- | --- |
| 主窗口“选择文件”按钮（原生文件选择器） | 未开始，目前仅拖放 |
| 悬浮球接受文件拖放 | 未开始 |
| 任务中心：进度、暂停、重试、失败详情 | 未开始 |
| 规范文本结构分块、自动分类、索引代际与增量失效 | 未开始 |
| OCR 适配器（扫描 PDF/图片） | 未开始 |
| ASR/音视频转写与资源限制 | 未开始 |
| 大文件流式解析与独立低权限 Worker | 未开始 |
| 真实 GUI 拖放与文件解析的人工验收 | 待完成 |

## 6. 本轮新增/修改文件

- 解析器：`src/infoworld/parsing/{archive,limits,html_parser,pdf_parser,docx_parser,xlsx_parser,pptx_parser}.py`（新增），`parsing/{builtin,errors,__init__}.py`、`pyproject.toml`。
- 解析测试：`tests/test_parsing_documents.py`（新增）。
- 桌面 Rust：`src-tauri/src/core/{api,dto,manager}.rs`、`bridge.rs`、`lib.rs`、`capabilities/main.json`。
- 桌面前端：`src/lib/fileDrop.ts`、`src/hooks/useFileDrop.ts`（新增），`src/app/App.tsx`、`src/hooks/useLibrary.ts`、`src/bridge/{DesktopBridge,MockDesktopBridge,TauriDesktopBridge,types}.ts`、`src/styles.css` 及相关测试。
- 文档：`README.md`、`desktop/README.md`、`docs/ipc-contract.md`、`docs/implementation-plan.md`、本文件。
