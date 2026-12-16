#!/usr/bin/env bash
set -euo pipefail

# macOS / Unix 快速桌面启动器（对应 Windows 的 scripts/start-desktop-app.ps1）。
#
# 功能：
# - --port-preflight：只探测 1420 端口（0 = 空闲，2 = 本项目 Vite 运行中，3 = 其它服务占用）。
# - 默认模式：校验 debug 二进制（inflow-desktop）新鲜度与构建环境覆盖；
#   二进制缺失、源码/配置更新或构建覆盖不确定时返回码 10，由 run.sh 回退完整开发编译；
#   否则按需启动或复用 Vite，直接运行 debug 桌面应用并在退出时仅清理本次启动的进程树。

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
ROOT_PATH="$(cd "$SCRIPT_DIR/.." && pwd -P)"
PORT_PREFLIGHT=0

usage() {
    cat <<'EOF'
用法: ./scripts/start-desktop-app.sh [--root <项目根目录>] [--port-preflight]
EOF
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --root)
            if [[ $# -lt 2 ]]; then
                echo "[错误] --root 需要指定目录路径。" >&2
                exit 1
            fi
            ROOT_PATH="$2"
            shift 2
            ;;
        --port-preflight)
            PORT_PREFLIGHT=1
            shift
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            echo "[错误] 未知参数：$1" >&2
            usage >&2
            exit 1
            ;;
    esac
done

ROOT="$(cd "$ROOT_PATH" && pwd -P)"
DESKTOP_DIR="${ROOT}/desktop"
SRC_TAURI_DIR="${DESKTOP_DIR}/src-tauri"
VITE_PORT=1420
VITE_URL="http://127.0.0.1:${VITE_PORT}/"

# 端口归属判定以本机 TCP 监听表为准，只有确实存在监听者时才发 HTTP 请求做页面指纹。
find_tool() {
    local name="$1"
    shift
    if command -v "$name" >/dev/null 2>&1; then
        command -v "$name"
        return 0
    fi
    local candidate
    for candidate in "$@"; do
        if [[ -x "$candidate" ]]; then
            printf '%s\n' "$candidate"
            return 0
        fi
    done
    return 1
}

NETSTAT_BIN="$(find_tool netstat /usr/sbin/netstat /sbin/netstat || true)"
LSOF_BIN="$(find_tool lsof /usr/sbin/lsof /usr/bin/lsof || true)"

# 返回码：0 = 存在监听者，1 = 确认无监听者，2 = 无法查询监听表（退回页面指纹）。
has_tcp_listener() {
    local port="$1"
    if [[ -n "$NETSTAT_BIN" ]]; then
        "$NETSTAT_BIN" -an -p tcp 2>/dev/null | awk -v p="$port" '
            $6 == "LISTEN" && $4 ~ ("[.:]" p "$") { found = 1; exit }
            END { exit(found ? 0 : 1) }
        '
        return $?
    fi
    if [[ -n "$LSOF_BIN" ]]; then
        "$LSOF_BIN" -nP -iTCP:"$port" -sTCP:LISTEN >/dev/null 2>&1
        return $?
    fi
    return 2
}

get_port_owner_text() {
    local port="$1"
    local lsof_info=""
    if [[ -n "$LSOF_BIN" ]]; then
        lsof_info="$("$LSOF_BIN" -nP -iTCP:"$port" -sTCP:LISTEN 2>/dev/null | awk '
            NR > 1 {
                cmd = $1
                pid = $2
                addr = ""
                for (i = 9; i <= NF; i++) {
                    if ($i == "(LISTEN)") continue
                    addr = (addr == "" ? $i : addr " " $i)
                }
                if (addr == "") addr = "监听地址未知"
                printf "%s；PID %s（%s）\n", addr, pid, cmd
            }
        ' | head -n 1 || true)"
    fi
    if [[ -n "$lsof_info" ]]; then
        printf '%s\n' "$lsof_info"
        return 0
    fi

    local netstat_addrs=""
    if [[ -n "$NETSTAT_BIN" ]]; then
        netstat_addrs="$("$NETSTAT_BIN" -an -p tcp 2>/dev/null | awk -v p="$port" '
            $6 == "LISTEN" && $4 ~ ("[.:]" p "$") {
                if (out != "") out = out "、"
                out = out $4
            }
            END { print out }
        ' || true)"
    fi
    if [[ -n "$netstat_addrs" ]]; then
        printf '%s\n' "$netstat_addrs"
    else
        printf '%s\n' "监听地址未知"
    fi
}

probe_vite_html() {
    local url="$1"
    local raw=""
    if ! raw="$(curl --noproxy '*' --silent --connect-timeout 1 --max-time 2 --write-out $'\n%{http_code}' "$url" 2>/dev/null)"; then
        return 1
    fi

    local status_code="${raw##*$'\n'}"
    local body="${raw%$'\n'*}"
    if [[ "$status_code" == "200" ]] &&
       [[ "$body" == *"<title>inflow</title>"* || "$body" == *"<title>信息流</title>"* ]] &&
       [[ "$body" == *"/src/main.tsx"* ]]; then
        printf 'Project\n'
    else
        printf 'Occupied\n'
    fi
    return 0
}

get_vite_state() {
    local listen_rc=0
    set +e
    has_tcp_listener "$VITE_PORT"
    listen_rc=$?
    set -e

    if [[ $listen_rc -eq 1 ]]; then
        printf 'Missing\n'
        return 0
    fi

    # 端口有监听者（或监听表不可用）时重试几次：Vite 冷启动或重编译时可能短暂不响应。
    local attempt
    local probe_result=""
    for attempt in 1 2 3; do
        if probe_result="$(probe_vite_html "$VITE_URL")"; then
            printf '%s\n' "$probe_result"
            return 0
        fi
        if [[ "$attempt" -lt 3 ]]; then
            sleep 0.4
        fi
    done

    if [[ $listen_rc -eq 2 ]]; then
        printf 'Missing\n'
    else
        printf 'Occupied\n'
    fi
    return 0
}

collect_descendants() {
    local parent_pid="$1"
    local child_pid
    if ! command -v pgrep >/dev/null 2>&1; then
        return 0
    fi
    for child_pid in $(pgrep -P "$parent_pid" 2>/dev/null || true); do
        collect_descendants "$child_pid"
        printf '%s\n' "$child_pid"
    done
}

stop_process_tree() {
    local root_pid="${1:-}"
    if [[ -z "$root_pid" ]]; then
        return 0
    fi

    local pids=()
    local p
    while IFS= read -r p; do
        [[ -n "$p" ]] && pids+=("$p")
    done < <(collect_descendants "$root_pid")
    pids+=("$root_pid")

    for p in "${pids[@]}"; do
        kill -TERM "$p" 2>/dev/null || true
    done

    local i
    for i in 1 2 3 4 5 6 7 8 9 10; do
        if ! kill -0 "$root_pid" 2>/dev/null; then
            break
        fi
        sleep 0.1
    done

    # 再收集一次防止退出前新派生的子进程残留，随后强制结束仍存活的进程。
    local remaining=()
    while IFS= read -r p; do
        [[ -n "$p" ]] && remaining+=("$p")
    done < <(collect_descendants "$root_pid")
    for p in "${pids[@]}"; do
        remaining+=("$p")
    done

    for p in "${remaining[@]}"; do
        kill -KILL "$p" 2>/dev/null || true
    done
}

# run.sh dev / browser 需要自行启动 Vite，先给出可执行的占用诊断。
if [[ $PORT_PREFLIGHT -eq 1 ]]; then
    state="$(get_vite_state)"
    if [[ "$state" == "Missing" ]]; then
        echo "[端口] 127.0.0.1:${VITE_PORT} 空闲。"
        exit 0
    fi

    owner="$(get_port_owner_text "$VITE_PORT")"
    if [[ "$state" == "Project" ]]; then
        echo "[端口] 本项目的信息流 Vite 已在运行：${owner}"
        echo "[端口] dev / browser 需要自行启动 Vite，请先结束该服务后重试。"
        exit 2
    fi

    echo "[端口] 127.0.0.1:${VITE_PORT} 已被其它服务占用：${owner}"
    echo "[端口] 请先结束该进程后重试；启动器不会关闭外部进程。"
    exit 3
fi

# 存在影响构建结果的环境变量覆盖时，现有二进制等价性不可判定，回退完整编译。
for var_name in \
    RUSTFLAGS \
    CARGO_ENCODED_RUSTFLAGS \
    CARGO_BUILD_RUSTFLAGS \
    CARGO_BUILD_TARGET \
    RUSTC \
    RUSTC_WRAPPER \
    CARGO_BUILD_RUSTC \
    CARGO_BUILD_RUSTC_WRAPPER \
    TAURI_CONFIG; do
    if [[ -n "${!var_name:-}" ]]; then
        exit 10
    fi
done

if env | awk -F= '
    {
        key = toupper($1)
        val = substr($0, index($0, "=") + 1)
        if (key ~ /^CARGO_PROFILE_DEV_/ && length(val) > 0) {
            found = 1
            exit
        }
    }
    END { exit(found ? 0 : 1) }
'; then
    exit 10
fi

# 解析 CARGO_TARGET_DIR（相对路径与 Tauri / Cargo 约定一致，以 desktop/src-tauri 为基准）。
if [[ -z "${CARGO_TARGET_DIR:-}" ]]; then
    TARGET_DIR="${SRC_TAURI_DIR}/target"
elif [[ "${CARGO_TARGET_DIR}" == /* ]]; then
    TARGET_DIR="${CARGO_TARGET_DIR}"
else
    TARGET_DIR="${SRC_TAURI_DIR}/${CARGO_TARGET_DIR}"
fi

if [[ ! -d "$TARGET_DIR" ]]; then
    exit 10
fi
TARGET_DIR="$(cd "$TARGET_DIR" && pwd -P)"

EXE_PATH="${TARGET_DIR}/debug/inflow-desktop"
if [[ ! -f "$EXE_PATH" || ! -x "$EXE_PATH" ]]; then
    exit 10
fi

input_is_not_newer() {
    local path="$1"
    if [[ ! -e "$path" ]]; then
        return 1
    fi
    if [[ ! -d "$path" ]]; then
        [[ ! "$path" -nt "$EXE_PATH" ]]
        return $?
    fi

    local newer=""
    newer="$(find "$path" -path "$TARGET_DIR" -prune -o -type f -newer "$EXE_PATH" -print -quit 2>/dev/null || true)"
    [[ -z "$newer" ]]
}

INPUT_PATHS=(
    "${ROOT}/Cargo.toml"
    "${ROOT}/Cargo.lock"
    "${ROOT}/rust-toolchain.toml"
    "${ROOT}/crates"
    "${SRC_TAURI_DIR}"
)

for optional_cargo_config in "${ROOT}/.cargo" "${DESKTOP_DIR}/.cargo"; do
    if [[ -e "$optional_cargo_config" ]]; then
        INPUT_PATHS+=("$optional_cargo_config")
    fi
done

for input_path in "${INPUT_PATHS[@]}"; do
    if ! input_is_not_newer "$input_path"; then
        exit 10
    fi
done

VITE_PID=""
APP_PID=""
STARTED_VITE=0
CLEANED_UP=0

cleanup() {
    if [[ $CLEANED_UP -eq 1 ]]; then
        return 0
    fi
    CLEANED_UP=1
    if [[ $STARTED_VITE -eq 1 ]]; then
        echo "[清理] 正在关闭本次启动的 Vite 进程树。"
    fi
    stop_process_tree "$APP_PID"
    if [[ $STARTED_VITE -eq 1 ]]; then
        stop_process_tree "$VITE_PID"
    fi
}

handle_signal() {
    cleanup
    exit 130
}

trap cleanup EXIT
trap handle_signal INT TERM HUP

vite_state="$(get_vite_state)"
if [[ "$vite_state" == "Occupied" ]]; then
    echo "[错误] 端口 ${VITE_PORT} 已被非本项目的服务占用：$(get_port_owner_text "$VITE_PORT")。启动器不会关闭已有进程，请先结束该进程后重试。" >&2
    exit 1
fi

if [[ "$vite_state" == "Missing" ]]; then
    echo "[启动] 正在启动 Vite 开发服务（最长等待 60 秒）..."
    (
        cd "$DESKTOP_DIR"
        exec npm run dev
    ) </dev/null &
    VITE_PID=$!
    STARTED_VITE=1

    start_sec=$SECONDS
    while true; do
        sleep 0.25
        vite_state="$(get_vite_state)"
        if [[ "$vite_state" == "Project" ]]; then
            break
        fi
        if ! kill -0 "$VITE_PID" 2>/dev/null; then
            echo "[错误] Vite 开发服务提前退出，请查看上方 npm 输出（端口被抢占时 Vite 会以 strictPort 失败退出）。" >&2
            exit 1
        fi
        if (( SECONDS - start_sec >= 60 )); then
            echo "[错误] 等待 Vite 就绪超过 60 秒；端口监听者：$(get_port_owner_text "$VITE_PORT")" >&2
            exit 1
        fi
    done
    echo "[就绪] 本次启动的 Vite 服务已就绪。"
else
    echo "[环境] 复用已运行的信息流 Vite 服务；退出应用不会关闭它。"
fi

echo "[快速] 使用已编译核心；源码更新会自动重新编译。"
echo "[运行] 启动 debug 桌面应用，不经过 Cargo。"
(
    cd "$SRC_TAURI_DIR"
    exec "$EXE_PATH"
) &
APP_PID=$!

set +e
wait "$APP_PID"
EXIT_CODE=$?
set -e
APP_PID=""

if [[ $EXIT_CODE -eq 2 ]]; then
    echo "[提示] 信息流已在后台运行（请检查顶部菜单栏图标），本次启动已取消。"
elif [[ $EXIT_CODE -ne 0 ]]; then
    echo "[错误] 桌面应用异常退出，退出码 ${EXIT_CODE}；请检查上方应用输出。" >&2
fi

exit "$EXIT_CODE"
