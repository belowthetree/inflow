/**
 * 信息流桌面桥接层的公共类型与界面元数据。
 *
 * M7 T5 起，`inflow-core::dto` 经 ts-rs 生成到 `./generated` 是桌面 DTO 的
 * **唯一来源**。本文件只保留两类内容：
 *
 * 1. 对 generated 的 re-export（`export *`），页面、Hook、Mock 与真实桥接
 *    都从同一份生成类型取形状，禁止再手写同名的 DTO 镜像；
 * 2. 纯界面/演示数据：中文标签、默认值、内置提供商预设、浏览器 Mock 的
 *    模型目录，以及桥接自述与错误负载这类不属于核心 wire DTO 的运行时类型。
 *
 * 新增或修改数据字段时，应先改 `inflow-core`/`inflow-domain` 并用 `cargo run -p
 * inflow-core --bin export` 重新生成，而不是在这里补字段。
 */

export * from "./generated";

import whisperCatalogFixture from "../test/fixtures/whisper-catalog.json";

import type {
  ItemType,
  JobStatus,
  ModelProviderKind,
  ModelSettings,
  ParsingSettings,
  ParsingStatus,
  PowerProfile,
  SecurityLevel,
  StorageMode,
  WatchAutoPipelineMode,
  WatchPowerMode,
  WatchRuntimeStatus,
  WatchSettings,
  WebToolsSettings,
  WhisperModelProfileInfo,
  WhisperModelStatus,
} from "./generated";

export const ITEM_TYPE_LABELS: Record<ItemType, string> = {
  note: "笔记",
  document: "文档",
  webpage: "网页",
  image: "图片",
  audio: "音频",
  video: "视频",
  model_3d: "3D 模型",
  file: "文件",
  folder: "文件夹",
  other: "其他",
};

/**
 * 安全级别来自 generated 的 `SecurityLevel`。secret 仍只作类型预留：
 * 嵌入式核心以 `secret_not_supported` 明确拒绝，不允许伪造成功。
 */
export const SECURITY_LEVEL_LABELS: Record<SecurityLevel, string> = {
  normal: "普通",
  private: "私密",
  secret: "秘密",
};

/** 三种保存方式（generated `StorageMode`）的展示文案。 */
export const SAVE_MODE_LABELS: Record<StorageMode, string> = {
  inline: "文本入库",
  managed: "受管复制",
  reference: "原址引用",
};

/**
 * 核心归一化后的格式 token → 展示文案。
 *
 * token 一律小写；索引签名保留未知值，便于旧核心升级后仍能显示而不是报错。
 */
export const FORMAT_LABELS: Record<string, string> = {
  pdf: "PDF",
  word: "Word",
  excel: "Excel",
  ppt: "PPT",
  html: "HTML",
  markdown: "Markdown",
  json: "JSON",
  text: "文本",
  image: "图片",
  audio: "音频",
  video: "视频",
  model_3d: "3D 模型",
  folder: "文件夹",
};

export const FOLDER_KIND_LABELS: Record<string, string> = {
  code_repo: "代码项目",
  docs_collection: "文档资料集",
  media_library: "媒体素材库",
  data_workspace: "数据工作区",
  mixed: "综合文件夹",
  empty: "空文件夹",
};

export const FOLDER_FAMILY_LABELS: Record<string, string> = {
  code: "代码",
  doc: "文档",
  pdf: "PDF",
  data: "数据",
  image: "图片",
  media: "音视频",
  model3d: "3D 模型",
  archive: "压缩包",
  other: "其他",
};

/**
 * 把核心的格式 token 转成展示文案：已知 token 用固定标签，未知 token 转大写，
 * 空值（缺省、null 或空字符串）返回 null，调用方据此隐藏格式徽标。
 *
 * 参数接受任意字符串：`LibraryItem.format` 是 generated 的 `ItemFormat`，
 * 但旧核心升级后可能多出新 token，界面应继续展示而不是先报类型错误。
 */
export function formatLabel(format?: string | null): string | null {
  const token = format?.trim().toLowerCase();
  if (!token) {
    return null;
  }
  return FORMAT_LABELS[token] ?? token.toUpperCase();
}

export const JOB_STATUS_LABELS: Record<JobStatus, string> = {
  queued: "排队中",
  running: "解析中",
  retry_wait: "等待重试",
  succeeded: "已完成",
  failed: "失败",
  cancelled: "已取消",
};

/** 外部监控电源模式展示文案。 */
export const WATCH_POWER_MODE_LABELS: Record<WatchPowerMode, string> = {
  auto: "智能省电（推荐）",
  eco: "始终节能",
  ac_only: "仅插电时同步",
  performance: "即时性能",
};

/** 外部变动后自动触发 AI 流水线的策略文案。 */
export const WATCH_AUTO_PIPELINE_LABELS: Record<WatchAutoPipelineMode, string> = {
  on_meaningful_change: "正文有实质变化时（含 120s 冷却）",
  local_only: "仅本地更新索引与快照（不自动消耗云端模型）",
  always: "每次内容变更都重新运行 AI 流水线",
};

/** 当前实时电源档位文案。 */
export const POWER_PROFILE_LABELS: Record<PowerProfile, string> = {
  ac: "插电运行",
  battery: "电池节流",
  eco_saver: "省电暂停",
};

/** 单条目监控覆盖模式文案。 */
export const WATCH_MODE_LABELS: Record<string, string> = {
  inherit: "跟随全局",
  enabled: "始终监控",
  disabled: "停止监控",
};

/** 单条目监控运行态文案。 */
export const WATCH_STATUS_LABELS: Record<string, string> = {
  active: "监控中",
  idle: "空闲",
  paused_power: "省电暂停",
  throttled: "高频节流",
  missing: "路径失效",
  cloud_placeholder: "云端占位",
  unsupported_drive: "网络盘未监控",
  error: "监控异常",
};

/** 外部监控与节能的默认设置；字段与 generated `WatchSettings` 一致。 */
export const DEFAULT_WATCH_SETTINGS: WatchSettings = {
  enabled: true,
  watchFolders: true,
  watchReferenceFiles: true,
  watchManagedFiles: false,
  powerMode: "auto",
  batteryPauseThresholdPercent: 20,
  deferHeavyOnBattery: true,
  debounceSeconds: 5,
  autoPipelineMode: "on_meaningful_change",
  watchNetworkDrives: false,
  extraIgnorePatterns: [],
};

/** 浏览器 Mock 与测试桩使用的监控运行态默认值。 */
export const DEFAULT_WATCH_RUNTIME_STATUS: WatchRuntimeStatus = {
  running: false,
  enabled: true,
  powerProfile: "ac",
  onAc: true,
  energySaver: false,
  osHandleCount: 0,
  activeTargets: 0,
  deferredTargets: 0,
  throttledTargets: 0,
  missingTargets: 0,
  cloudPlaceholderTargets: 0,
  truncatedTargets: 0,
};

/** 解析设置的界面默认草稿；字段与 generated `ParsingSettings` 完全一致。 */
export const DEFAULT_PARSING_SETTINGS: ParsingSettings = {
  ocrEngine: "auto",
  tesseractPath: "",
  ocrLanguages: "chi_sim+eng",
  windowsOcrLanguage: "",
  asrEngine: "auto",
  asrCommand: "",
  asrModel: "",
  asrLanguage: "zh",
  fasterWhisperModel: "base",
  modelRenderer: "auto",
  modelSnapshotSize: "640",
  modelSnapshotViews: "single",
};

/** 浏览器 Mock 的解析状态默认值；真实状态只由核心返回。 */
export const DEFAULT_PARSING_STATUS: ParsingStatus = {
  settings: DEFAULT_PARSING_SETTINGS,
  ocr: {
    mode: "auto",
    engine: "mock",
    available: false,
    detail: "浏览器预览没有 OCR 引擎",
  },
  asr: {
    mode: "auto",
    engine: "mock",
    available: false,
    detail: "浏览器预览没有语音转写引擎",
  },
  model3d: {
    mode: "auto",
    engine: "builtin-software",
    available: true,
    detail: "内置纯 Rust 软渲染器（640px，2× SSAA）",
  },
};

/** 多提供商设置的空默认值；真实值只由核心读取。 */
export const DEFAULT_MODEL_SETTINGS: ModelSettings = {
  activeProvider: "",
  available: false,
  providers: [],
};

/**
 * 添加提供商时的内置预设。
 *
 * 这是纯界面目录（与核心的提供商校验无关），字段都是 generated
 * `ModelProviderInput`/`ModelProviderKind` 的展示组合，不是 wire DTO。
 */
export interface ModelProviderPreset {
  kind: ModelProviderKind;
  label: string;
  description: string;
  model: string;
  baseUrl: string;
  apiKeyEnv: string;
}

export const MODEL_PROVIDER_PRESETS: ModelProviderPreset[] = [
  {
    kind: "opencode_go",
    label: "OpenCode Go",
    description:
      "OpenCode Go 订阅通道；Base URL 必须使用 /inference/go 端点，按量付费端点会按余额计费。",
    model: "deepseek-v4.1-flash",
    baseUrl: "https://opencode.ai/inference/go/openai/v1",
    apiKeyEnv: "OPENCODE_API_KEY",
  },
  {
    kind: "openai_compatible",
    label: "OpenAI 兼容",
    description: "连接兼容 /chat/completions 的远端或本地服务。",
    model: "gpt-4o-mini",
    baseUrl: "https://api.openai.com/v1",
    apiKeyEnv: "OPENAI_API_KEY",
  },
  {
    kind: "ollama",
    label: "Ollama",
    description: "连接本机 Ollama 原生 /api/chat 端点，无需云端密钥。",
    model: "qwen2.5:7b",
    baseUrl: "http://127.0.0.1:11434",
    apiKeyEnv: "",
  },
];

export const DEFAULT_MODEL_PRESET = MODEL_PROVIDER_PRESETS[0];

/**
 * 浏览器 Mock 的固定 whisper 模型目录。
 *
 * 数据来自核心导出的 `desktop/src/test/fixtures/whisper-catalog.json`
 * （`cargo run -p inflow-core --bin export -- --fixtures desktop/src/test/fixtures`），
 * 即内置 catalog 的公开字段（id/label/fileName/sizeBytes/sha1）；Mock 不再手写
 * 第二份文案与字节数。真实目录由 `inflow-core` 编译内置并带 SHA1；Mock 只用于界面
 * 预览，不下载、不读写本机文件。列表顺序与核心保持一致。
 */
export const MOCK_WHISPER_PROFILES: WhisperModelProfileInfo[] =
  whisperCatalogFixture.map(({ id, fileName, label, sizeBytes }) => ({
    id,
    fileName,
    label,
    sizeBytes,
  }));

/** 模型状态缺省值：未配置、不可用，但目录可用。 */
export const DEFAULT_WHISPER_MODEL_STATUS: WhisperModelStatus = {
  engine: "whisper-cli",
  mode: "auto",
  configured: false,
  available: false,
  detail: "尚未配置 whisper.cpp 模型",
  model: null,
  profiles: MOCK_WHISPER_PROFILES,
};

/**
 * 桌面壳的运行模式。`mock` 明确代表内存演示，`tauri` 代表真实嵌入式核心；
 * 它由桥接实现自述，不属于核心 DTO。
 */
export type BridgeRuntime = "mock" | "tauri";

/**
 * Rust 命令的序列化错误负载。
 *
 * Tauri 会把命令的 `Err` 值原样作为 invoke 的 rejection 值，因此这里与
 * `inflow-domain` 的 `IwError { code, message, details }` 保持结构一致。
 * `code` 是稳定领域码（例如 `validation_error`、`unsupported_operation`、
 * `secret_not_supported`），桥接层必须原样透传。
 */
export interface CoreCommandErrorPayload {
  code: string;
  message: string;
  details?: unknown;
}

/**
 * 桥接层自述信息，用于界面明确展示当前运行模式。
 * persistence=false 时界面必须提示数据不会持久化。
 */
export interface DesktopBridgeInfo {
  runtime: BridgeRuntime;
  bridgeName: string;
  storage: "memory" | "pending-core" | "local-core";
  persistence: boolean;
  description: string;
}

/** 全局快速搜索快捷键与浮窗壳设置（纯桌面壳偏好，不进入核心 SQLite）。 */
export interface QuickSearchSettings {
  enabled: boolean;
  shortcut: string;
  hideOnBlur: boolean;
  registered: boolean;
  conflictMessage: string | null;
  defaultShortcut: string;
}

/** 更新全局快速搜索设置的部分补丁。 */
export interface QuickSearchSettingsInput {
  enabled?: boolean;
  shortcut?: string;
  hideOnBlur?: boolean;
}

/** 从快速搜索移交到主窗口时附带的筛选条件。 */
export interface QuickSearchHandoffFilters {
  category?: string;
  tags?: string[];
  format?: string;
}

/** 从快速搜索显式点击「在主窗口打开」时传递给主窗口的上下文。 */
export interface QuickSearchHandoff {
  query?: string;
  searchMode?: "hybrid" | "fts" | "vector";
  filters?: QuickSearchHandoffFilters;
  sessionId?: string;
  itemId?: string;
}

/** 开机自动启动偏好与系统注册表注册状态（纯桌面壳偏好，不进入核心 SQLite）。 */
export interface AutostartSettings {
  enabled: boolean;
  registered: boolean;
  supported: boolean;
  errorMessage: string | null;
}

/** 更新开机自动启动设置的输入。 */
export interface AutostartSettingsInput {
  enabled: boolean;
}

/** 系统右键菜单偏好与注册状态（纯桌面壳偏好，仅写当前用户 HKCU 注册表）。 */
export interface ContextMenuSettings {
  enabled: boolean;
  includeBackground: boolean;
  registered: boolean;
  backgroundRegistered: boolean;
  supported: boolean;
  skippedInDev: boolean;
  errorMessage: string | null;
}

/** 更新系统右键菜单设置的局部输入。 */
export interface ContextMenuSettingsInput {
  enabled?: boolean;
  includeBackground?: boolean;
}

/** 浏览器扩展 Native Messaging 宿主偏好与注册状态（纯桌面壳偏好）。 */
export interface BrowserBridgeSettings {
  enabled: boolean;
  registered: boolean;
  supported: boolean;
  cliAvailable: boolean;
  extensionDirAvailable: boolean;
  builtinExtensionId: string;
  customExtensionIds: string[];
  skippedInDev: boolean;
  errorMessage: string | null;
}

/** 更新浏览器扩展桥接设置的局部输入。 */
export interface BrowserBridgeSettingsInput {
  enabled?: boolean;
  customExtensionIds?: string[];
}

/** 全局划词触发模式（对应 `selection-capture.json` 的 `triggerMode`）。 */
export type SelectionTriggerMode = "auto" | "modifier_alt" | "hotkey_only";

/** 内置默认排除的密码管理器进程列表（与 Rust `selection/config.rs` 保持一致）。 */
export const DEFAULT_SELECTION_EXCLUDED_APPS: readonly string[] = [
  "1password.exe",
  "keepass.exe",
  "keepassxc.exe",
  "bitwarden.exe",
  "enpass.exe",
  "lastpass.exe",
  "1password",
  "keepassxc",
  "bitwarden",
];

export const DEFAULT_SELECTION_HOTKEY = "Alt+Shift+S";

/** 全局划词采集偏好、热键注册状态与权限视图（纯桌面壳偏好）。 */
export interface SelectionCaptureSettings {
  enabled: boolean;
  triggerMode: SelectionTriggerMode;
  hotkey: string;
  defaultHotkey: string;
  hotkeyRegistered: boolean;
  hotkeyConflictMessage: string | null;
  clipboardFallback: boolean;
  ignoreFullscreen: boolean;
  minChars: number;
  autoHideMs: number;
  excludedApps: string[];
  defaultExcludedApps: string[];
  supported: boolean;
  active: boolean;
  skippedInDev: boolean;
  accessibilityRequired: boolean;
  accessibilityGranted: boolean;
  errorMessage: string | null;
}

/** 更新全局划词采集设置的局部输入。 */
export interface SelectionCaptureSettingsInput {
  enabled?: boolean;
  triggerMode?: SelectionTriggerMode;
  hotkey?: string;
  clipboardFallback?: boolean;
  ignoreFullscreen?: boolean;
  minChars?: number;
  autoHideMs?: number;
  excludedApps?: string[];
}

/** DeepSeek 联网工具的界面默认值；字段与 generated `WebToolsSettings` 一致。 */
export const DEFAULT_WEB_TOOLS_SETTINGS: WebToolsSettings = {
  enabled: true,
  deepseekBaseUrl: "https://api.deepseek.com",
  apiKeyConfigured: false,
};

/** 更新渠道（正式版 / 预发布版）。 */
export type UpdateChannel = "stable" | "prerelease";

/** 桌面端发行安装形态（对应后端 `InstallKind`）。 */
export type InstallKind = "nsis" | "msi" | "portable" | "macos_app" | "dev";

/** 应用内自动更新状态机阶段。 */
export type UpdateState =
  | "idle"
  | "checking"
  | "up_to_date"
  | "available"
  | "downloading"
  | "verifying"
  | "ready_to_install"
  | "installing"
  | "error";

/** 持久化更新偏好（仅本机生效，存 `<app_config_dir>/updater.json`）。 */
export interface UpdateSettings {
  channel: UpdateChannel;
  autoCheck: boolean;
  checkIntervalHours: number;
  skippedVersion: string | null;
  lastCheckedAt: string | null;
  mirrorPrefix: string | null;
}

/** 更新偏好的部分补丁输入。 */
export interface UpdateSettingsInput {
  channel?: UpdateChannel;
  autoCheck?: boolean;
  skippedVersion?: string | null;
  mirrorPrefix?: string | null;
}

/** 从已验签 `update-manifest.json` 投影出的可升级版本信息。 */
export interface UpdateReleaseInfo {
  version: string;
  tag: string;
  channel: UpdateChannel;
  publishedAt: string;
  releaseUrl: string;
  notes: string;
  fileName: string | null;
  sizeBytes: number;
  canInstallInApp: boolean;
  unsupportedReason: string | null;
}

/** 自动更新运行态快照（含下载字节进度）。 */
export interface UpdateStatus {
  currentVersion: string;
  installKind: InstallKind;
  channel: UpdateChannel;
  state: UpdateState;
  downloadedBytes: number;
  totalBytes: number;
  release: UpdateReleaseInfo | null;
  lastCheckedAt: string | null;
  errorMessage: string | null;
}

export const DEFAULT_UPDATE_SETTINGS: UpdateSettings = {
  channel: "stable",
  autoCheck: true,
  checkIntervalHours: 24,
  skippedVersion: null,
  lastCheckedAt: null,
  mirrorPrefix: null,
};

/** 外部采集事件（桌面单实例转发 / 悬浮提示）推给前端的通知负载。 */
export interface ExternalCaptureNotice {
  tone: "info" | "success" | "error";
  title: string;
  message: string;
  itemId?: string | null;
}
