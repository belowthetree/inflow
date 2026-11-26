import type {
  CaptureFileResult,
  CaptureTextInput,
  CaptureTextResult,
  DesktopBridgeInfo,
  LibraryItem,
  SearchItemsInput,
  SearchItemsResult,
} from "./types";

/**
 * 桌面端唯一允许的数据入口。
 *
 * 约定：
 * - 所有方法异步，失败时抛出 DesktopBridgeError；
 * - 不在桥接层做缓存或持久化（持久化属于本地核心服务）；
 * - 界面层不得假设 Mock 数据会被保存。
 */
export interface DesktopBridge {
  readonly info: DesktopBridgeInfo;
  captureText(input: CaptureTextInput): Promise<CaptureTextResult>;
  /**
   * 收入用户通过原生拖放/选择器显式选中的单个本机文件。
   * `path` 必须是绝对路径；桥接层不提供目录、通配符或远程路径能力。
   */
  captureFile(path: string): Promise<CaptureFileResult>;
  searchItems(input?: SearchItemsInput): Promise<SearchItemsResult>;
  getItem(id: string): Promise<LibraryItem | null>;
  /** 从悬浮球唤起主窗口；Mock 下由宿主注入回调。 */
  openMainWindow(): Promise<void>;
}

export type DesktopBridgeErrorCode =
  | "invalid_input"
  | "ipc_error"
  | "core_unavailable"
  | "not_found"
  | "unauthorized"
  | "core_error";

export class DesktopBridgeError extends Error {
  readonly code: DesktopBridgeErrorCode;

  constructor(message: string, code: DesktopBridgeErrorCode = "ipc_error") {
    super(message);
    this.name = "DesktopBridgeError";
    this.code = code;
  }
}

/** 把 unknown 异常转换为可直接展示的中文消息。 */
export function describeError(
  error: unknown,
  fallback = "操作失败，请稍后重试。",
): string {
  if (error instanceof Error && error.message.trim()) {
    return error.message;
  }
  if (typeof error === "string" && error.trim()) {
    return error;
  }
  return fallback;
}
