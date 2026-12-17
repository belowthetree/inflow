#!/usr/bin/env bash
set -euo pipefail

# inflow repository gate: workspace + desktop/src-tauri rustfmt, clippy (-D warnings),
# cargo test, i18n static guard, and browser extension checks.

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

if [[ -d "${HOME}/.cargo/bin" ]]; then
    export PATH="${HOME}/.cargo/bin:${PATH}"
fi

if ! command -v cargo >/dev/null 2>&1; then
    echo "[错误] 未找到 Rust/Cargo。请先安装 Rustup（https://rustup.rs）。" >&2
    exit 1
fi

FIX=0
SKIP_TESTS=0
PACKAGES=()

while [[ $# -gt 0 ]]; do
    case "$1" in
        --fix)
            FIX=1
            shift
            ;;
        --skip-tests)
            SKIP_TESTS=1
            shift
            ;;
        -p|--package)
            if [[ $# -lt 2 ]]; then
                echo "[错误] $1 需要指定 crate 名称。" >&2
                exit 2
            fi
            PACKAGES+=("$2")
            shift 2
            ;;
        -h|--help)
            cat <<'EOF'
Usage: ./scripts/check.sh [--fix] [--skip-tests] [-p <crate> ...]
EOF
            exit 0
            ;;
        *)
            echo "[错误] 未知参数：$1" >&2
            exit 2
            ;;
    esac
done

SCOPE=()
if [[ ${#PACKAGES[@]} -gt 0 ]]; then
    for pkg in "${PACKAGES[@]}"; do
        SCOPE+=("-p" "$pkg")
    done
else
    SCOPE=("--workspace")
fi

cd "$REPO_ROOT"
failures=()
KC_DIR=""

cleanup_keychain() {
    if [[ -n "$KC_DIR" ]]; then
        security delete-keychain "$KC_DIR/inflow-check.keychain-db" >/dev/null 2>&1 || true
        rm -rf "$KC_DIR"
    fi
}
trap cleanup_keychain EXIT

if [[ $SKIP_TESTS -eq 0 && "$(uname -s)" == "Darwin" && -z "${INFOWORLD_KEYCHAIN_PATH:-}" ]]; then
    KC_DIR="$(mktemp -d)"
    KC_PATH="${KC_DIR}/inflow-check.keychain-db"
    KC_PW="$(openssl rand -hex 24)"
    security create-keychain -p "$KC_PW" "$KC_PATH"
    security set-keychain-settings -lut 3600 "$KC_PATH"
    security unlock-keychain -p "$KC_PW" "$KC_PATH"
    export INFOWORLD_KEYCHAIN_PATH="$KC_PATH"
fi

run_step() {
    local label="$1"
    shift
    echo ""
    echo "==> $label"
    echo "    $*"
    if "$@"; then
        echo "    [通过] $label"
    else
        echo "    [失败] $label" >&2
        failures+=("$label")
    fi
}

run_desktop_cargo() {
    local label="$1"
    shift
    echo ""
    echo "==> $label"
    echo "    (desktop/src-tauri) $*"
    if (cd "$REPO_ROOT/desktop/src-tauri" && "$@"); then
        echo "    [通过] $label"
    else
        echo "    [失败] $label" >&2
        failures+=("$label")
    fi
}

if [[ $FIX -eq 1 ]]; then
    run_step "rustfmt" cargo fmt --all
else
    run_step "rustfmt" cargo fmt --all --check
fi

run_step "clippy" cargo clippy "${SCOPE[@]}" --all-targets -- -D warnings

if [[ ${#PACKAGES[@]} -eq 0 ]]; then
    if [[ $FIX -eq 1 ]]; then
        run_desktop_cargo "desktop/src-tauri rustfmt" cargo fmt
    else
        run_desktop_cargo "desktop/src-tauri rustfmt" cargo fmt --check
    fi
    run_desktop_cargo "desktop/src-tauri clippy" cargo clippy --all-targets -- -D warnings
fi

if [[ $SKIP_TESTS -eq 0 ]]; then
    run_step "cargo test" cargo test "${SCOPE[@]}"
    if [[ ${#PACKAGES[@]} -eq 0 ]]; then
        run_desktop_cargo "desktop/src-tauri test" cargo test
    fi
else
    echo ""
    echo "==> cargo test （已跳过）"
fi

if [[ ${#PACKAGES[@]} -eq 0 ]]; then
    if ! command -v node >/dev/null 2>&1; then
        echo ""
        echo "==> i18n & extension checks"
        echo "    [失败] 未找到 Node.js，无法执行 i18n 与扩展门禁。" >&2
        failures+=("node")
    else
        run_step "i18n static guard" node "$REPO_ROOT/scripts/check-i18n.mjs"
        run_step "extension locale sync" node "$REPO_ROOT/scripts/sync-extension-locales.mjs" --check
        if [[ $SKIP_TESTS -eq 0 ]]; then
            run_step "extension tests" node --test "$REPO_ROOT/extensions/browser-clipper/protocol.test.mjs"
        fi
    fi
fi

echo ""
if [[ ${#failures[@]} -gt 0 ]]; then
    echo "检查失败: ${failures[*]}" >&2
    exit 1
fi

echo "检查通过。"
