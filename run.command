#!/usr/bin/env bash
set -uo pipefail

# macOS Finder 双击启动入口：直接调用根目录 run.sh（默认 app 模式）。
# 失败时保留终端窗口以便查看诊断信息。

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
cd "$ROOT"

if [[ $# -eq 0 ]]; then
    "$ROOT/run.sh" app
else
    "$ROOT/run.sh" "$@"
fi
STATUS=$?

if [[ $STATUS -ne 0 && $STATUS -ne 2 ]]; then
    echo ""
    read -r -p "运行失败（退出码 ${STATUS}），按回车键关闭窗口..." _
fi

exit "$STATUS"
