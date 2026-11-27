/**
 * InfoWorld 桌面桥接层的公共数据类型。
 *
 * 这些类型是桌面壳与本地核心服务之间的最小契约：
 * - 核心服务负责持久化、分类、索引和任务；
 * - 桌面端只通过 DesktopBridge 读写，不直接接触数据库或文件。
 *
 * 字段命名与 docs/information-butler-design.md 中的领域模型保持可映射关系，
 * 但这里刻意只暴露界面当前需要的子集。
 */

/** 与核心 `domain.enums.ItemType` 保持同名，便于后续 IPC 直接映射。 */
export type ItemType =
  | "note"
  | "document"
  | "webpage"
  | "image"
  | "audio"
  | "video"
  | "file"
  | "other";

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
 * 与设计文档一致的安全级别。secret 仅作类型预留：本轮没有保险库，
 * Mock 会拒绝收入秘密内容，接入核心后也必须由核心侧过滤和隔离。
 */
export type SecurityLevel = "normal" | "private" | "secret";

export const SECURITY_LEVEL_LABELS: Record<SecurityLevel, string> = {
  normal: "普通",
  private: "私密",
  secret: "秘密",
};

/** 三种保存方式，首期只用到 inline；其余为后续收入文件/链接预留。 */
export type SaveMode = "inline" | "managed" | "reference";

export const SAVE_MODE_LABELS: Record<SaveMode, string> = {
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
 */
export function formatLabel(format?: string | null): string | null {
  const token = format?.trim().toLowerCase();
  if (!token) {
    return null;
  }
  return FORMAT_LABELS[token] ?? token.toUpperCase();
}

export interface ItemSource {
  kind: "text" | "url" | "file";
  /** 面向用户的来源描述，例如“手动输入”或原始文件名。 */
  label: string;
  /** 原始 URL 或路径。本地路径可能包含隐私，界面默认不展开。 */
  location?: string;
}

export interface LibraryItem {
  id: string;
  title: string;
  /** 决定默认视图，不限制条目的其他视图。 */
  primaryType: ItemType;
  /** 当前规范文本：真实桥接取最新文档的 canonical_text，无文档时为空字符串。 */
  content: string;
  /**
   * 展示用标签。由核心的本地分类规则生成；Mock 预览使用输入标签。
   */
  tags: string[];
  /** 核心分类的展示类别，例如“文档”“笔记”“网页”。 */
  category?: string | null;
  /**
   * 核心归一化后的格式 token，例如 pdf / word / markdown；未知格式或 URL 条目
   * 为 null，旧版本核心不返回该字段时按 null 处理。
   */
  format?: string | null;
  source: ItemSource;
  securityLevel: SecurityLevel;
  saveMode: SaveMode;
  /** ISO 8601 UTC 时间字符串。 */
  createdAt: string;
  updatedAt: string;
  revision: number;
}

export interface CaptureTextInput {
  text: string;
  /** 为空时由核心服务（Mock 中由本地规则）从正文推导标题。 */
  title?: string;
  tags?: string[];
  securityLevel?: SecurityLevel;
}

export interface CaptureTextResult {
  item: LibraryItem;
  /** 后台解析/索引任务 ID；文本收入按契约为 null。 */
  jobId: string | null;
}

export interface CaptureFileResult {
  item: LibraryItem;
  /** 文件收入创建的解析任务 ID；后台 Worker 完成后才会有正文。 */
  jobId: string | null;
}

export interface SearchItemsInput {
  query?: string;
  limit?: number;
}

export interface SearchItemsResult {
  items: LibraryItem[];
  total: number;
  query: string;
}

export type JobStatus =
  | "queued"
  | "running"
  | "retry_wait"
  | "succeeded"
  | "failed"
  | "cancelled";

export const JOB_STATUS_LABELS: Record<JobStatus, string> = {
  queued: "排队中",
  running: "解析中",
  retry_wait: "等待重试",
  succeeded: "已完成",
  failed: "失败",
  cancelled: "已取消",
};

/** 与核心 `jobs` 表同构的任务视图，用于任务中心。 */
export interface BackgroundJob {
  id: string;
  itemId: string;
  itemTitle: string | null;
  type: string;
  status: JobStatus;
  progress: number;
  attempts: number;
  maxAttempts: number;
  errorCode: string | null;
  errorMessage: string | null;
  createdAt: string;
  updatedAt: string;
  startedAt: string | null;
  finishedAt: string | null;
  nextAttemptAt: string | null;
}

export interface JobCounts {
  queued: number;
  running: number;
  retry_wait: number;
  succeeded: number;
  failed: number;
  cancelled: number;
}

export type OcrEngineMode = "auto" | "windows" | "tesseract" | "off";
export type AsrEngineMode =
  | "auto"
  | "faster_whisper"
  | "whisper"
  | "whisper_cpp"
  | "off";

export interface ParsingSettings {
  ocrEngine: OcrEngineMode;
  tesseractPath: string;
  ocrLanguages: string;
  windowsOcrLanguage: string;
  asrEngine: AsrEngineMode;
  asrCommand: string;
  asrModel: string;
  asrLanguage: string;
  fasterWhisperModel: string;
}

export interface ParsingEngineStatus {
  mode: string;
  engine: string;
  available: boolean;
  detail: string;
}

export interface ParsingStatus {
  settings: ParsingSettings;
  ocr: ParsingEngineStatus;
  asr: ParsingEngineStatus;
}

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

/** Agent 引用只携带定位与展示信息，正文仍通过 getItem 按需读取。 */
export interface AgentCitation {
  index: number;
  itemId: string;
  documentId: string;
  chunkId: string;
  title: string;
  sourceLocator: string | null;
  snippet: string;
}

export interface AgentAskInput {
  question: string;
  sessionId?: string;
}

export interface AgentAskResult {
  sessionId: string;
  mode: string;
  status: string;
  /** 模型不可用等核心状态可能没有文本答案，界面必须诚实呈现。 */
  answer: string | null;
  steps: number;
  citations: AgentCitation[];
}

/** 启动一次流式 Agent 运行。 */
export interface AgentStartInput {
  question: string;
  sessionId?: string;
  mode?: string;
  limit?: number;
}

export interface AgentRunStarted {
  runId: string;
  sessionId: string;
}

/** 轮询到的一条增量事件：文本片段或工具调用状态。 */
export interface AgentStreamEvent {
  type: string;
  text?: string | null;
  phase?: string | null;
  name?: string | null;
  ok?: boolean | null;
}

export interface AgentRunPage {
  runId: string;
  cursor: number;
  events: AgentStreamEvent[];
  done: boolean;
  /** done=true 时给出最终结果；运行失败/取消也可能为 null。 */
  result: AgentAskResult | null;
}

export interface AgentCancelResult {
  cancelled: boolean;
}

/** 历史会话摘要（按更新时间倒序）。 */
export interface AgentSessionSummary {
  sessionId: string;
  title: string;
  createdAt: string;
  updatedAt: string;
  messageCount: number;
}

export interface AgentSessionList {
  sessions: AgentSessionSummary[];
  total: number;
}

/** 历史会话中的一条消息；citations 与实时回答使用同一结构。 */
export interface AgentSessionMessage {
  id: string;
  role: "user" | "agent";
  content: string;
  status?: string | null;
  mode?: string | null;
  steps?: number | null;
  citations: AgentCitation[];
  createdAt: string;
}

export interface AgentSessionDetail {
  sessionId: string;
  title: string;
  createdAt: string;
  updatedAt: string;
  messages: AgentSessionMessage[];
}
export type ModelProviderKind =
  | "opencode_go"
  | "openai_compatible"
  | "ollama";

export type ApiKeySource = "store" | "environment" | "none";

/** 单个提供商的安全读取 DTO：刻意不包含 apiKey 字段。 */
export interface ModelProviderSettings {
  id: string;
  label: string;
  kind: ModelProviderKind;
  model: string;
  /** 已配置的模型池；当前模型必须属于该池。 */
  enabledModels: string[];
  baseUrl: string;
  apiKeyEnv: string;
  apiKeyConfigured: boolean;
  apiKeySource: ApiKeySource;
  available: boolean;
}

/** 多提供商模型设置；活动提供商用于 Agent 与回答。 */
export interface ModelSettings {
  activeProvider: string;
  available: boolean;
  providers: ModelProviderSettings[];
}

/** 保存提供商时提交的非秘密配置。 */
export interface ModelProviderInput {
  id: string;
  label: string;
  kind: ModelProviderKind;
  model: string;
  enabledModels: string[];
  baseUrl: string;
  apiKeyEnv: string;
}

/** API Key 是只写补丁；空值由界面省略，显式清除才发送 clearApiKey。 */
export interface ModelProviderKeyPatch {
  apiKey?: string;
  clearApiKey?: boolean;
}

/** 从提供商在线获取模型列表的草稿请求；apiKey 同样只写。 */
export interface ModelListInput {
  /** 已保存提供商的 id，用于回退到它的独立密钥。 */
  providerId?: string;
  provider?: ModelProviderKind;
  baseUrl?: string;
  apiKeyEnv?: string;
  apiKey?: string;
}

/** 提供商返回的模型 ID；不包含任何凭据。 */
export interface ModelListResult {
  provider: ModelProviderKind;
  models: string[];
}

/** 设置页的一次性连接测试；apiKey 同样只写。 */
export interface ModelProbeInput extends ModelListInput {
  model?: string;
}

/** 连接测试的安全结果；空 reply 也表示请求成功。 */
export interface ModelProbeResult {
  provider: ModelProviderKind;
  model: string;
  reply: string;
}

export const DEFAULT_MODEL_SETTINGS: ModelSettings = {
  activeProvider: "",
  available: false,
  providers: [],
};

/** 添加提供商时的内置预设。 */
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

export type StorageSource = "explicit" | "environment" | "settings" | "default";

export interface StorageSettings {
  dataDir: string;
  defaultDataDir: string;
  configuredDataDir: string;
  source: StorageSource;
  canUpdate: boolean;
  restartRequired: boolean;
}

export type BridgeRuntime = "mock" | "tauri";

/**
 * Rust 命令的序列化错误负载。
 *
 * Tauri 会把命令的 `Err` 值原样作为 invoke 的 rejection 值，因此这里与
 * `src-tauri/src/core/error.rs` 的 `CoreError` 保持结构一致。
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
