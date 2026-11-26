import { invoke } from "@tauri-apps/api/core";
import { DesktopBridgeError, describeError } from "./DesktopBridge";
import type { DesktopBridge } from "./DesktopBridge";
import type {
  CaptureTextInput,
  CaptureTextResult,
  DesktopBridgeInfo,
  LibraryItem,
  SearchItemsInput,
  SearchItemsResult,
} from "./types";

/**
 * Tauri IPC 桥接的正式位置。
 *
 * 前端契约已经固定，Rust 侧命令（src-tauri/src/bridge.rs）当前是显式占位：
 * 数据命令返回“本地核心尚未接入”，不会伪造持久化结果。
 * 接入 Python 核心后，只需在 Rust 命令内转发命名管道 JSON-RPC，前端无需改动。
 */
export class TauriDesktopBridge implements DesktopBridge {
  readonly info: DesktopBridgeInfo = {
    runtime: "tauri",
    bridgeName: "TauriDesktopBridge",
    storage: "pending-core",
    persistence: false,
    description:
      "Tauri 运行环境：IPC 桥接已预留，但本地核心服务尚未接入；当前不会保存任何数据。",
  };

  async captureText(input: CaptureTextInput): Promise<CaptureTextResult> {
    return this.call<CaptureTextResult>("capture_text", { input });
  }

  async searchItems(input: SearchItemsInput = {}): Promise<SearchItemsResult> {
    return this.call<SearchItemsResult>("search_items", {
      query: input.query ?? "",
      limit: input.limit ?? null,
    });
  }

  async getItem(id: string): Promise<LibraryItem | null> {
    return this.call<LibraryItem | null>("get_item", { id });
  }

  async openMainWindow(): Promise<void> {
    await this.call<void>("open_main_window");
  }

  private async call<T>(
    command: string,
    args: Record<string, unknown> = {},
  ): Promise<T> {
    try {
      return await invoke<T>(command, args);
    } catch (error) {
      throw new DesktopBridgeError(
        describeError(error, `桌面核心请求失败：${command}`),
        "core_unavailable",
      );
    }
  }
}
