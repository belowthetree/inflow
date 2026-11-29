/**
 * InfoWorld 桌面桥接层的公共类型与界面元数据。
 *
 * M7 T5 起，`iw-core::dto` 经 ts-rs 生成到 `./generated` 是桌面 DTO 的
 * **唯一来源**。本文件只保留两类内容：
 *
 * 1. 对 generated 的 re-export（`export *`），页面、Hook、Mock 与真实桥接
 *    都从同一份生成类型取形状，禁止再手写同名的 DTO 镜像；
 * 2. 纯界面/演示数据：中文标签、默认值、内置提供商预设、浏览器 Mock 的
 *    模型目录，以及桥接自述与错误负载这类不属于核心 wire DTO 的运行时类型。
 *
 * 新增或修改数据字段时，应先改 `iw-core`/`iw-domain` 并用 `cargo run -p
 * iw-core --bin export` 重新生成，而不是在这里补字段。
 */

export * from "./generated";

import type {
  ItemType,
  JobStatus,
  ModelProviderKind,
  ModelSettings,
  ParsingSettings,
  ParsingStatus,
  SecurityLevel,
  StorageMode,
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
  file: "文件",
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
 * 真实目录由 `iw-core` 编译内置并带 SHA1；Mock 只用于界面预览，不下载、
 * 不读写本机文件。列表顺序与核心保持一致。
 */
export const MOCK_WHISPER_PROFILES: WhisperModelProfileInfo[] = [
  {
    id: "tiny",
    fileName: "ggml-tiny.bin",
    label: "tiny（75 MiB，兜底）",
    sizeBytes: 77_691_713,
  },
  {
    id: "base",
    fileName: "ggml-base.bin",
    label: "base（142 MiB）",
    sizeBytes: 147_951_465,
  },
  {
    id: "small",
    fileName: "ggml-small.bin",
    label: "small（466 MiB，中文起点）",
    sizeBytes: 487_601_967,
  },
  {
    id: "medium",
    fileName: "ggml-medium.bin",
    label: "medium（1.5 GiB）",
    sizeBytes: 1_533_763_059,
  },
  {
    id: "large-v3",
    fileName: "ggml-large-v3.bin",
    label: "large-v3（2.9 GiB）",
    sizeBytes: 3_095_033_483,
  },
  {
    id: "large-v3-turbo",
    fileName: "ggml-large-v3-turbo.bin",
    label: "large-v3-turbo（1.5 GiB）",
    sizeBytes: 1_624_555_275,
  },
  {
    id: "large-v3-turbo-q5_0",
    fileName: "ggml-large-v3-turbo-q5_0.bin",
    label: "large-v3-turbo-q5_0（547 MiB，推荐）",
    sizeBytes: 574_041_195,
  },
];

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
 * `iw-domain` 的 `IwError { code, message, details }` 保持结构一致。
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
