"""Generate the inflow-domain stable error-code enum body and ERROR_CODES.md.

Input: the JSON produced by ``scan_codes.py`` (legacy Python literals with
``file:line`` provenance) plus the contract's exclusion list. Everything is
derived mechanically; the output is reviewed by hand afterwards.

Usage (from the repository root)::

    python crates/inflow-domain/tools/scan_codes.py . > codes.json
    python crates/inflow-domain/tools/gen_error_codes.py codes.json crates/inflow-domain

The first command prints the scan (redirect it with UTF-8 encoding on Windows),
the second rewrites ``crates/inflow-domain/ERROR_CODES.md`` and prints the Rust
``error_codes!`` body to stdout for review.
"""

from __future__ import annotations

import json
import sys
from pathlib import Path

GEN = Path(sys.argv[1])
OUT_DIR = Path(sys.argv[2])

EXCLUDED = {
    "ipc_error": "IPC 传输层基类",
    "pipe_closed": "命名管道",
    "pipe_timeout": "命名管道",
    "pipe_unavailable": "命名管道",
    "pipe_access_denied": "命名管道",
    "pipe_create_failed": "命名管道",
    "pipe_event_failed": "命名管道",
    "pipe_io_error": "命名管道",
    "pipe_stopped": "命名管道",
    "invalid_frame": "IPC 帧",
    "empty_frame": "IPC 帧",
    "frame_too_large": "IPC 帧",
    "invalid_pipe_name": "命名管道",
    "named_pipe_unsupported": "命名管道",
    "method_not_found": "JSON-RPC 分派（rmcp 接管）",
    "unsupported_protocol_version": "IPC 握手",
    "invalid_payload": "IPC 帧",
    "invalid_encoding": "IPC 帧",
    "invalid_response": "IPC 客户端",
    "core_already_running": "单实例锁 / 连接文件",
    "core_not_running": "单实例锁 / 连接文件",
    "connection_file_error": "连接文件",
    "connection_file_write_failed": "连接文件",
    "connection_file_remove_failed": "连接文件",
    "invalid_connection_file": "连接文件",
    "instance_lock_error": "单实例锁 / 连接文件",
}

#: Required by the M0 contract (`IwError::invalid_params`), but the legacy code
#: base only ever spelled it positionally
#: (`_RequestError(id, INVALID_PARAMS, "invalid_params")`), so the literal scan
#: cannot see it. Carried over because the stable code set is normative.
CONTRACT_ONLY = {
    "invalid_params": ("src/infoworld/ipc/protocol.py:504", "契约明列的域码；Python 只在位置参数中出现"),
}

#: Codes kept for a non-IPC reason even though the *first* literal lives in the
#: IPC layer; the table cites the module that actually owns the code.
PROVENANCE_OVERRIDES = {
    "invalid_json": (
        "src/infoworld/parsing/json_parser.py:42",
        "保留：inflow-parsing M3 复用（IPC 帧解码也用它，主要来源是 JSON 解析器）",
    ),
}

OWNER = [
    ("src/infoworld/domain/", "inflow-domain / inflow-storage M1"),
    ("src/infoworld/parsing/", "inflow-parsing M3"),
    ("src/infoworld/jobs/", "inflow-jobs M2"),
    ("src/infoworld/rag/", "inflow-rag M4"),
    ("src/infoworld/agent/", "inflow-agent M5"),
    ("src/infoworld/memory/", "inflow-memory M6"),
    ("src/infoworld/storage/", "inflow-storage M1"),
    ("src/infoworld/api/", "inflow-core M1.5+"),
    ("src/infoworld/services/", "inflow-core 用例层（services → inflow-core）"),
    ("src/infoworld/runtime/", "inflow-storage 路径/ACL"),
    ("src/infoworld/mcp_server.py", "inflow-cli MCP M7"),
    ("src/infoworld/cli.py", "inflow-cli M7"),
    ("src/infoworld/ipc/", "inflow-core M7（仅参数校验）"),
]


def owner_for(path: str) -> str:
    for prefix, name in OWNER:
        if path.startswith(prefix):
            return name
    return "未分配"


def variant(code: str) -> str:
    return "".join(part.capitalize() for part in code.split("_"))


data = json.loads(GEN.read_text(encoding="utf-8-sig"))
codes: dict[str, list[list]] = data["codes"]

rows: list[tuple[str, str, str, str, bool]] = []
for code, sites in codes.items():
    path, line, _ = sites[0]
    excluded = code in EXCLUDED
    site = f"{path}:{line}"
    if excluded:
        reason = f"排除：{EXCLUDED[code]}在重写后消失（进程内调用 + rmcp，无管道/连接文件）"
        owner = "—"
    else:
        reason = f"保留：{owner_for(path)} 复用"
        owner = owner_for(path)
        override = PROVENANCE_OVERRIDES.get(code)
        if override is not None:
            site, reason = override
    rows.append((code, variant(code), site, reason, excluded, owner))  # type: ignore[arg-type]

for code, (site, why) in CONTRACT_ONLY.items():
    rows.append((code, variant(code), site, f"保留：{why}", False, "inflow-core M7"))  # type: ignore[arg-type]

rows.sort(key=lambda row: row[0])

kept = [row for row in rows if not row[4]]
excluded_rows = [row for row in rows if row[4]]

variants = [row[1] for row in rows]
dupes = {v for v in variants if variants.count(v) > 1}
if dupes:
    sys.exit(f"variant collision: {sorted(dupes)}")
if not all(row[0] == row[0].lower() for row in rows):
    sys.exit("non-lowercase code")

# --- Rust enum body -----------------------------------------------------
block = "\n".join(
    f"    {row[1]} => \"{row[0]}\"," for row in kept
)

# --- ERROR_CODES.md -----------------------------------------------------
md: list[str] = []
md.append("# inflow-domain 稳定错误码表")
md.append("")
md.append("> 生成方式：`tools/scan_codes.py` 扫描 `src/infoworld/**/*.py` 中")
md.append("> `default_code = \"...\"` 与 `code=\"...\"` 两种字面量，去重并按")
md.append("> `file:line` 记录首次出现位置；随后叠加 M0 契约的排除清单；最后由")
md.append("> `tools/gen_error_codes.py` 渲染本表。**不要手改表格**，改脚本重新生成。")
md.append(">")
md.append("> 重新生成（仓库根目录）：")
md.append(">")
md.append("> ```pwsh")
md.append("> python crates/inflow-domain/tools/scan_codes.py . | Out-File -Encoding utf8 codes.json")
md.append("> python crates/inflow-domain/tools/gen_error_codes.py codes.json crates/inflow-domain")
md.append("> ```")
md.append("")
md.append("## 统计")
md.append("")
md.append(f"- 扫描命中的去重字面量：**{len(codes)}** 个")
md.append(f"- 其中按契约排除的 IPC/运行时传输层专属码：**{len(excluded_rows)}** 个")
md.append(f"- 契约补入（`default_code`/`code=` 都扫不到但计划 §8 明列）：**{len(CONTRACT_ONLY)}** 个")
md.append(f"- 交付的 `ErrorCode` 变体：**{len(kept)}** 个")
md.append("")
md.append("对照 §9 第 19 条（错误码稳定集合不变）：一旦随版本发布，**只增不减、不改拼写**。")
md.append("")
md.append("## 排除准则")
md.append("")
md.append("重写后进程内调用 + `rmcp`（stdio）取代了命名管道/RPC 传输层，因此下列")
md.append("「传输层专属」码不再有产生者；保留它们只会让调用方写死不可达分支：")
md.append("")
md.append("- 命名管道：`pipe_*`、`invalid_pipe_name`、`named_pipe_unsupported`")
md.append("- IPC 帧：`invalid_frame`、`empty_frame`、`frame_too_large`、`invalid_payload`、`invalid_encoding`")
md.append("- 握手/客户端：`ipc_error`、`unsupported_protocol_version`、`invalid_response`、`method_not_found`")
md.append("- 单实例与连接文件：`core_already_running`、`core_not_running`、`connection_file_*`、`invalid_connection_file`、`instance_lock_error`")
md.append("")
md.append("`invalid_json` **保留**：它同时是解析器的错误码（`src/infoworld/parsing/json_parser.py`），")
md.append("不只是 IPC 帧解码错误。")
md.append("")
md.append("## 不在本表内的码")
md.append("")
md.append("`error_code=\"...\"`（任务结果落库列 `jobs.error_code`）不属于")
md.append("`IwError` 的稳定码集合，故未收编；它们由 `inflow-jobs` 自行约束")
md.append("（长度上限见 `limits::MAX_ERROR_CODE_LENGTH`）。扫描到的有：")
md.append("")
md.append("`" + "`, `".join(sorted(data["job_error_codes"])) + "`")
md.append("")
md.append("## 对照表")
md.append("")
md.append("| 稳定码 | Rust 变体 | 来源 | 保留 / 排除理由 |")
md.append("| --- | --- | --- | --- |")
for code, var, site, reason, _flag, _owner in rows:
    md.append(f"| `{code}` | `{var}` | `{site}` | {reason} |")
md.append("")

(OUT_DIR / "ERROR_CODES.md").write_text("\n".join(md), encoding="utf-8")
print(f"kept={len(kept)} excluded={len(excluded_rows)} "
      f"contract_only={len(CONTRACT_ONLY)} scanned={len(codes)}")
print("# --- paste into crates/inflow-domain/src/error.rs (error_codes! { ... }) ---")
print(block)
