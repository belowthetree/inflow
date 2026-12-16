#!/usr/bin/env bash
set -euo pipefail

# 信息流 macOS / Unix 开发入口（对应 Windows 根目录 run.bat）。

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
cd "$ROOT"

RAW_MODE="${1:-app}"
MODE="$(printf '%s' "$RAW_MODE" | tr '[:upper:]' '[:lower:]')"

usage() {
    cat <<'EOF'
用法: ./run.sh [app / dev / browser / check / build / help]
  app      快速启动桌面应用（默认；核心缺失或更新时自动编译）
  dev      完整 Tauri 开发启动（监听 Rust 源码变化）
  browser  启动浏览器 Mock 预览（内存数据，不持久化）
  check    Rust workspace 门禁 + 前端 Vitest/typecheck
  build    npm run tauri:build，构建 macOS .app / .dmg 安装包
  help     显示本帮助
EOF
}

if [[ "$MODE" == "help" || "$MODE" == "-h" || "$MODE" == "--help" ]]; then
    usage
    exit 0
fi

# 补齐 macOS 常见工具路径（支持从 Finder 双击 run.command 或最小化环境直接运行）。
bootstrap_path() {
    local dir
    if [[ -d "${HOME}/.cargo/bin" ]] && [[ ":${PATH}:" != *":${HOME}/.cargo/bin:"* ]]; then
        export PATH="${HOME}/.cargo/bin:${PATH}"
    fi
    for dir in /opt/homebrew/bin /opt/homebrew/sbin /usr/local/bin /usr/sbin /sbin; do
        if [[ -d "$dir" ]] && [[ ":${PATH}:" != *":${dir}:"* ]]; then
            export PATH="${PATH}:${dir}"
        fi
    done

    if ! command -v node >/dev/null 2>&1; then
        for dir in "${HOME}/.volta/bin" "${HOME}/.fnm/current/bin" "${HOME}/.asdf/shims" "${HOME}/.local/share/mise/shims"; do
            if [[ -x "${dir}/node" ]] && [[ ":${PATH}:" != *":${dir}:"* ]]; then
                export PATH="${dir}:${PATH}"
                break
            fi
        done
    fi

    if ! command -v node >/dev/null 2>&1 && [[ -d "${HOME}/.nvm/versions/node" ]]; then
        local nvm_bin=""
        nvm_bin="$(ls -d "${HOME}/.nvm/versions/node"/*/bin 2>/dev/null | sort -V | tail -n 1 || true)"
        if [[ -z "$nvm_bin" ]]; then
            nvm_bin="$(ls -d "${HOME}/.nvm/versions/node"/*/bin 2>/dev/null | tail -n 1 || true)"
        fi
        if [[ -n "$nvm_bin" && -x "${nvm_bin}/node" ]]; then
            export PATH="${nvm_bin}:${PATH}"
        fi
    fi
}

ensure_node() {
    if ! command -v node >/dev/null 2>&1; then
        echo "[错误] 未找到 Node.js，请安装 Node.js 20.19 或更高版本（如：brew install node）。" >&2
        return 1
    fi
    if ! command -v npm >/dev/null 2>&1; then
        echo "[错误] 未找到 npm，请确认 Node.js 安装完整。" >&2
        return 1
    fi
    return 0
}

ensure_desktop_deps() {
    if [[ -d "${ROOT}/desktop/node_modules" ]]; then
        return 0
    fi
    echo "[初始化] 安装桌面依赖 ..."
    if ! (cd "${ROOT}/desktop" && npm install); then
        echo "[错误] 桌面依赖安装失败，请检查网络或手动运行: cd desktop && npm install" >&2
        return 1
    fi
    return 0
}

ensure_rust() {
    if command -v cargo >/dev/null 2>&1; then
        return 0
    fi

    local toolchain_dir=""
    if [[ -n "${INFOWORLD_TOOLCHAIN:-}" && -x "${INFOWORLD_TOOLCHAIN}/cargo/bin/cargo" ]]; then
        toolchain_dir="${INFOWORLD_TOOLCHAIN}"
    elif [[ -x "${ROOT}/../InfoWorld-toolchain/cargo/bin/cargo" ]]; then
        toolchain_dir="${ROOT}/../InfoWorld-toolchain"
    fi

    if [[ -z "$toolchain_dir" ]]; then
        echo "[错误] 未找到 Rust/Cargo。" >&2
        echo "  安装 Rust: https://rustup.rs" >&2
        echo "  或把独立工具链放到: ${ROOT}/../InfoWorld-toolchain" >&2
        echo "  或设置 INFOWORLD_TOOLCHAIN 指向包含 cargo/bin/cargo 的目录。" >&2
        return 1
    fi

    toolchain_dir="$(cd "$toolchain_dir" && pwd -P)"
    export CARGO_HOME="${toolchain_dir}/cargo"
    export RUSTUP_HOME="${toolchain_dir}/rustup"
    export PATH="${toolchain_dir}/cargo/bin:${PATH}"
    echo "[环境] 使用独立 Rust 工具链: ${toolchain_dir}"
    return 0
}

preflight_port() {
    local rc=0
    set +e
    "${ROOT}/scripts/start-desktop-app.sh" --root "$ROOT" --port-preflight
    rc=$?
    set -e

    if [[ $rc -ge 2 ]]; then
        echo "[错误] 端口 1420 被占用，Vite 无法启动；请按上方提示结束占用进程后重试。" >&2
        return 1
    fi
    if [[ $rc -eq 1 ]]; then
        echo "[提示] 端口自检未完成（返回码 ${rc}），继续启动；Vite 仍可能报端口冲突。"
    fi
    return 0
}

run_dev() {
    preflight_port
    if [[ "$(uname -s)" == "Darwin" ]]; then
        export MACOSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-14.0}"
    fi
    echo "[运行] 完整启动 Tauri 开发环境（监听 Rust 源码变化）..."
    if ! (cd "${ROOT}/desktop" && npm run tauri:dev); then
        echo "[错误] 桌面应用异常退出。" >&2
        return 1
    fi
    return 0
}

bootstrap_path

echo ""
echo "  信息流"
echo "  =================="
echo "  项目目录 : ${ROOT}"
echo "  运行模式 : ${MODE}"
echo "  核心形态 : 进程内 Rust 核心（inflow-core），无 Python 运行时"
echo ""

case "$MODE" in
    app)
        ensure_node
        ensure_rust
        ensure_desktop_deps
        echo "[启动] 优先使用已编译核心；源码更新会自动重新编译。"
        rc=0
        set +e
        "${ROOT}/scripts/start-desktop-app.sh" --root "$ROOT"
        rc=$?
        set -e
        if [[ $rc -eq 10 ]]; then
            echo "[编译] debug 核心需要重新构建，可能需要几分钟 ..."
            run_dev
        elif [[ $rc -eq 2 ]]; then
            exit 2
        elif [[ $rc -ne 0 ]]; then
            echo "[错误] 快速启动失败，未回退 Cargo；请根据上方信息处理。" >&2
            exit "$rc"
        fi
        ;;

    dev)
        ensure_node
        ensure_rust
        ensure_desktop_deps
        run_dev
        ;;

    browser)
        ensure_node
        ensure_desktop_deps
        preflight_port
        echo "[运行] 启动浏览器预览（内存 Mock，数据不持久化）..."
        echo "        地址: http://127.0.0.1:1420"
        if ! (cd "${ROOT}/desktop" && npm run dev); then
            echo "[错误] Vite 开发服务器异常退出。" >&2
            exit 1
        fi
        ;;

    check)
        ensure_node
        ensure_rust
        ensure_desktop_deps
        echo "[检查] Rust workspace 门禁：rustfmt + clippy -D warnings + cargo test ..."
        "${ROOT}/scripts/check.sh"
        echo "[检查] 前端单元测试与 TypeScript 类型检查 ..."
        (cd "${ROOT}/desktop" && npm test && npm run typecheck)
        echo ""
        echo "[完成] Rust 与前端门禁通过。"
        ;;

    build)
        ensure_node
        ensure_rust
        ensure_desktop_deps
        if [[ "$(uname -s)" == "Darwin" ]]; then
            export MACOSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-14.0}"
        fi
        echo "[打包] npm run tauri:build；产物在 desktop/src-tauri/target/release/bundle ..."
        if ! (cd "${ROOT}/desktop" && npm run tauri:build); then
            echo "[错误] 安装包构建失败。" >&2
            exit 1
        fi
        bundle_dir="${ROOT}/desktop/src-tauri/target/release/bundle"
        if [[ -d "$bundle_dir" ]]; then
            echo ""
            echo "[完成] 产物目录: ${bundle_dir}"
            for artifact in "${bundle_dir}"/macos/*.app "${bundle_dir}"/dmg/*.dmg; do
                if [[ -e "$artifact" ]]; then
                    echo "  ${artifact}"
                fi
            done
        fi
        ;;

    *)
        echo "[错误] 未知模式: ${RAW_MODE}" >&2
        usage >&2
        exit 2
        ;;
esac

echo ""
echo "[完成] 已退出。"
