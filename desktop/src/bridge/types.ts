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
