---
name: dev
description: 信息流功能开发流程。开发、修复或调整本仓库功能时使用：先按模块文档与开发指引（.agents/skills/）阅读 docs/，再规划任务、委派子代理实现，主代理审查、跑测试，收工时更新对应模块文档。
whenToUse: 需要在本仓库新增功能、修复缺陷、修改架构，或改动 Rust 核心 crate、桌面契约、RAG/Agent、桌面 React 界面、Tauri/Rust 桥接层时。
user-invocable: true
---

# 信息流开发流程（dev）

固定流程：**读文档 → 规划 → 委派子代理 → 主代理审查 → 跑测试 → 更新模块文档**。任何一步没做完，都不得宣称功能已完成。

项目速览：核心为 Cargo workspace（`crates/inflow-*`，SQLite/FTS5/向量/解析/RAG/Agent/记忆 + `inflow-cli`），`desktop/` 为 Tauri 2 + React + TypeScript，桌面进程内直接使用 `inflow-core`；**仓库已无 Python 运行时、sidecar 或命名管道**。所有写入必须走 `inflow-core` facade，CLI/MCP/桌面都复用同一核心。

文档约定：**当前状态按模块一个文件**（`docs/modules/*.md`），跨端契约与视觉规范分别保留在 `docs/desktop-contract.md` 与 `docs/ui-design-spec.md`。历史审查记录、Python 归档文档、已废弃契约与临时设计方案文档已清理。每次收工都要改对应模块文档，不要只在对话里说明。

按改动类型优先加载 `.agents/skills/` 下的专项技能：
- 界面开发：`ui-dev`（`.agents/skills/ui-dev/SKILL.md`）
- 功能开发：`feature-dev`（`.agents/skills/feature-dev/SKILL.md`）
- 架构开发：`arch-dev`（`.agents/skills/arch-dev/SKILL.md`）

## 1. 读文档（开工前必做）

读取顺序：先 `docs/README.md`（总索引与更新规则）→ 再本模块的 `docs/modules/<模块>.md`（当前真实状态、不变量、已知限制）→ 最后按需读契约/规范文档中的相关小节。路径相对仓库根目录；文档较长时先按标题 `grep` 定位，再用 `read` 的 `offset/limit` 读相关小节，不要整篇塞进上下文。

模块文档索引（改哪个模块就读哪份，跨模块改动读多份）：

| 模块 | 模块文档 | 覆盖代码 |
| --- | --- | --- |
| Rust 工作区与门禁 | `docs/modules/rust-workspace.md` | `Cargo.toml`、`run.bat`、`scripts/check.*`、`crates/inflow-domain/`、`crates/inflow-testkit/` |
| 存储与领域 | `docs/modules/rust-storage.md` | `crates/inflow-storage/`、`crates/inflow-domain/src/{models,retrieval}.rs` |
| 用例核心 | `docs/modules/rust-core.md` | `crates/inflow-core/`、`desktop/src/bridge/generated/` |
| 后台任务 | `docs/modules/rust-jobs.md` | `crates/inflow-jobs/` |
| 任务流水线、关联与叙事 | `docs/modules/rust-pipeline.md` | `crates/inflow-pipeline/` |
| 解析与分类 | `docs/modules/rust-parsing.md` | `crates/inflow-parsing/` |
| RAG 与模型接入 | `docs/modules/rust-rag.md` | `crates/inflow-rag/` |
| Agent 编排 | `docs/modules/rust-agent.md` | `crates/inflow-agent/` |
| 持久记忆 | `docs/modules/rust-memory.md` | `crates/inflow-memory/` |
| CLI 与 MCP | `docs/modules/rust-cli.md` | `crates/inflow-cli/` |
| 桌面界面 | `docs/modules/desktop-ui.md` | `desktop/src/` |
| 桌面桥接（Rust） | `docs/modules/desktop-tauri.md` | `desktop/src-tauri/src/` |

历史 Python 模块文档、历轮审查记录、旧 IPC 契约及临时/迭代设计方案文档已删除；需要历史背景时看模块文档的「变更记录」与 Git 历史，不要引用已不存在的文件。

保留的跨层契约与规范文档：

| 文档 | 内容 | 什么时候读 |
| --- | --- | --- |
| `docs/desktop-contract.md` | **当前桌面契约**：Tauri 90 个 command（82 数据 + 8 纯窗口）、`inflow-asset://` 协议、145 个 ts-rs 生成类型、`IwError` 映射与安全边界 | 改 Tauri command、DTO、桌面桥接时 |
| `docs/ui-design-spec.md` | **已实施（2026-12-06）**：界面「晨雾 / 石墨」设计规范（配色变量、字体、圆角、阴影、动效、主页组件规范） | 改桌面界面样式、主题变量、图标配色时 |

规则：模块文档与代码冲突时以代码和测试为准，并当场修正模块文档；本轮新增的契约、实现说明和已知限制写进模块文档，跨层契约变化同步更新 `docs/desktop-contract.md`。

## 2. 规划

规划清楚再开工，规划阶段不修改业务文件。

1. 用 `todo_write` 建任务清单，每项写清：编号、目标与验收、文件边界、依赖、需要读的模块文档与设计小节。
2. 先定公共契约再分派：桌面 command、DTO 字段、schema 迁移、`rag_settings` 版本这类跨层接口，由主代理自己定稿并写进任务说明，子代理不得各自发明。
3. 按文件所有权拆分，保证并行任务不碰同一个文件；`storage/`、schema 迁移、公共模型这类高风险区域尽量单线程。
4. 若会话处于 plan mode，用 `exit_plan_mode` 提交计划并等待批准，不要边规划边改文件。

## 3. 委派子代理执行

> 拆成多个子代理任务时，按 `subagent-dispatch` 技能执行：**先列任务卡方案 → 用 `dsh-opencode-go`/`deepseek-v4.1-flash` 分任务派发 → 每个（批）完成后主代理对照方案审查 → 通过才派下一批**。本节与它冲突时以 `subagent-dispatch` 为准。

- 用 `subagent` 派发独立任务；任务需要延续当前对话上下文（审查本次改动、接着做后续步骤）时用 `subagent_fork`（注意：`subagent_fork` 不接受 `provider`/`model`，要指定 flash 模型只能用 `subagent`）。
- 每个 prompt 必须自包含，缺一不可：
  - 仓库路径 `E:\Project\InfoWorld`，以及「先读哪几份模块文档/设计文档的哪些小节」；
  - 目标行为与验收标准（可运行的测试或明确断言）；
  - 允许修改的文件边界，明确禁止改动其他文件与公共契约；
  - 约束：不执行 `git commit`/`push`/任何 Git 变更；不写真实用户数据目录（用临时目录）；不绕过应用服务直接写库；不做与任务无关的格式化；
  - 完成时要交付：改动文件清单、关键决策、已跑的命令与结果、未完成或未验证的部分，以及需要更新的模块文档条目草稿。
- 相互独立的任务并行派发；有依赖的串行，不要假设并行结果可用；默认**一批一关**——当前批次审查通过后再派下一批。
- 子代理完成后由主代理审查，不要重复它已经做完的工作；需要返工时用 `send_message` 让它改，或自己在审查阶段直接修。

## 4. 审查

看实际改动，不要只看子代理的自述：先 `git status` / `git diff` 读真实 diff，再对照计划逐项检查。

审查清单：

1. 是否只改了授权范围内的文件，是否遵循对应模块文档与设计契约。
2. 数据库迁移、外键、事务、路径处理、对象去重与索引代际是否正确；失败时原文是否会丢。
3. 任务是否幂等、可重试、可恢复；错误是否以稳定错误码暴露而不是吞掉。
4. CLI / MCP / 桌面是否绕过权限或应用服务，是否泄露本地绝对路径与秘密；`secrets.json` 只写不读。
5. 桌面桥接是否可替换，是否把 Mock 数据当成真实持久化；Rust 错误是否如实映射。
6. 测试是否真实覆盖新增行为（收入、重启后查询、恢复、越权拒绝、降级路径）。
7. 文档是否同步：模块文档的「当前实现 / 不变量 / 已知限制 / 变更记录」是否与代码一致。

审查发现的问题优先直接修掉；涉及大范围或契约变更时回到规划与分派。修完再进入测试。

## 5. 跑测试

审查与修改完成后，先跑改动面对应的局部测试，再跑全量。全量通过才算完成。

```powershell
# 环境自检（Node / Rust 工具链；不再有 Python 步骤）
.\run.bat help

# Rust workspace（crates/inflow-*）：fmt + clippy(-D warnings) + test 一把跑
.\scripts\check.cmd

# 桌面：Vitest + 类型检查（必要时再 npm run build）
cd desktop
npm test
npm run typecheck

# 桌面 Rust（工具链按 run.bat 的方式解析）
cd desktop\src-tauri
cargo test

# 一键门禁：Rust workspace + 前端 test/typecheck
.\run.bat check
```

- `.ps1` 会被 Windows 默认执行策略拦下，Rust 门禁一律用 `scripts\check.cmd`；`check.ps1` 只在已放宽执行策略的环境或 CI 里直接调用。

- 只改文档或技能文件时，至少跑一次与改动相关的检查，并在回复中说明跑过什么。
- 失败先判断是否由本次改动引入；因环境缺失（未装 Tesseract/whisper、无 Rust 工具链、无网络）无法执行的用例，必须明确列为「未验证」，不许用「应该没问题」代替。
- 报告真实数字（通过/失败/跳过项数），不要把没有跑过的测试写成通过。

## 6. 更新模块文档（每次收工必做）

**任何一次工作结束前都必须更新文档**，代码改了而模块文档没改，视为任务未完成。

1. 定位受影响模块：改了哪些目录就更新哪些 `docs/modules/*.md`；跨层改动更新多个文件。
2. 更新内容按实际情况改：
   - 「当前实现」：新增/改动的类、函数、方法、字段、默认值、流程；
   - 「不变量与安全约束」：新增或变化的约束；
   - 「已知限制」：新出现的限制，或已解决项（删除并注明在变更记录中）；
   - 「测试」：新增测试文件或覆盖点变化。
3. 「变更记录」追加一条，**最新在最上**，格式：

   ```markdown
   - 2026-11-27：<一句话说明做了什么>；涉及 `<文件/目录>`；验证：`<命令>` → <通过数/失败数/未验证项>
   ```

4. 同步外围文档：
   - 公共契约（Tauri command、DTO、schema 迁移、设置版本）变更：更新 `docs/desktop-contract.md`；
   - 能力变化：更新 `README.md` 的「当前可用能力」与相关示例命令；
   - 大轮次或跨模块交付：把关键决策、契约变化与已知限制写进对应模块文档与 `docs/desktop-contract.md`，并在 `docs/README.md` 的「当前状态」更新能力与门禁数字；不再另写审查记录。
5. 新增模块时：按既有结构新建 `docs/modules/<slug>.md`（职责与边界、关键文件、当前实现、不变量与安全约束、已知限制、测试、变更记录），更新 `docs/README.md` 的模块索引，并同步更新 `.agents/skills/feature-dev/SKILL.md` 与本技能第 1 节的模块文档索引。
6. 模块文档只描述当前真实状态，历史过程放「变更记录」一行带过。

## 收尾

- 勾完 `todo_write`，确认第 6 步的文档更新已完成并出现在 `git status` 的改动列表里。
- 未经用户明确要求，不执行 Git 提交、推送或其他 Git 变更。
