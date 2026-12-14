import { useEffect, useRef, useState } from "react";
import type { ReactNode } from "react";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import type { QuickSearchSettings } from "../bridge/types";
import { useEmbeddingSettings } from "../hooks/useEmbeddingSettings";
import type { EmbeddingSettingsController } from "../hooks/useEmbeddingSettings";
import { useProviderStorageSettings } from "../hooks/useProviderStorageSettings";
import { useWhisperModel } from "../hooks/useWhisperModel";
import type { WhisperModelController } from "../hooks/useWhisperModel";
import { DEFAULT_QUICK_SEARCH_SHORTCUT } from "../lib/quickSearchShortcut";
import { BrandMark } from "./BrandMark";
import type { ModelsController } from "./SettingsDialog";
import { OnboardingApiStep } from "./onboarding/OnboardingApiStep";
import { OnboardingDepsStep } from "./onboarding/OnboardingDepsStep";

export type OnboardingPageId =
  | "welcome"
  | "api"
  | "deps"
  | "capture"
  | "search";

type TopicTone = "blue" | "red" | "green" | "neutral";

interface OnboardingStep {
  title: string;
  body: string;
}

interface OnboardingPageMeta {
  id: OnboardingPageId;
  label: string;
  eyebrow?: string;
  title: string;
  lead: string;
  tone: TopicTone;
  iconPath: string;
}

const ONBOARDING_PAGES: ReadonlyArray<OnboardingPageMeta> = [
  {
    id: "welcome",
    label: "欢迎页",
    title: "欢迎使用信息流",
    lead: "本地优先的个人多模态信息管家 · 先保存，再理解",
    tone: "neutral",
    iconPath: "",
  },
  {
    id: "api",
    label: "API 设置",
    eyebrow: "01 · API 设置",
    title: "连接 AI 模型与联网抓取（可选）",
    lead: "配置对话与整理使用的模型 API（支持 OpenCode Go、OpenAI 兼容服务或本机 Ollama），也可按需开启 DeepSeek 联网抓取；点击「下一页」可随时跳过稍后配置。",
    tone: "blue",
    iconPath: "M4 7h10M18 7h2M14 4.5v5M4 17h4M12 17h8M8 14.5v5",
  },
  {
    id: "deps",
    label: "依赖下载",
    eyebrow: "02 · 依赖下载",
    title: "按需下载本地离线模型（可选）",
    lead: "一键下载应用内 ONNX 语义向量模型与 whisper.cpp 语音转写模型，获得完全离线的语义检索与音视频转文字体验；即使稍后下载也能正常使用核心能力。",
    tone: "green",
    iconPath: "M12 3.5v11M7.5 10.5 12 15l4.5-4.5M4.5 18.5h15",
  },
  {
    id: "capture",
    label: "添加内容",
    eyebrow: "03 · 添加内容",
    title: "直接拖入文件就可以使用",
    lead: "把文件或文件夹直接拖进窗口或桌面浮窗，系统会自动解析并建立本地索引；文章与密码也可以在主页直接记录。",
    tone: "green",
    iconPath:
      "M6.5 3.5h8l3.5 3.5v13.5h-11.5zM14.5 3.5V7h3.5M9.5 12.5h5M9.5 16h5",
  },
  {
    id: "search",
    label: "搜索与快捷键",
    eyebrow: "04 · 快速搜索",
    title: "使用快捷键或在应用里搜索",
    lead: "随时随地用全局快捷键唤出悬浮搜索框，或在主窗口输入关键词即时检索与提问。",
    tone: "neutral",
    iconPath: "M11 17.5a6.5 6.5 0 1 0 0-13 6.5 6.5 0 0 0 0 13zM16 16l4.2 4.2",
  },
];

const WELCOME_HIGHLIGHTS: ReadonlyArray<{
  label: string;
  tone: TopicTone;
  iconPath: string;
}> = [
  {
    label: "密码保险箱",
    tone: "red",
    iconPath: "M7 10.5V7.5a5 5 0 0 1 10 0v3M5.5 10.5h13v9.5h-13zM12 14v2.5",
  },
  {
    label: "文章与笔记",
    tone: "blue",
    iconPath:
      "M5.5 4.5h13a1.5 1.5 0 0 1 1.5 1.5v12a1.5 1.5 0 0 1-1.5 1.5h-13A1.5 1.5 0 0 1 4 18V6a1.5 1.5 0 0 1 1.5-1.5zM8 9.5h8M8 13h8M8 16.5h5",
  },
  {
    label: "文件与文件夹",
    tone: "green",
    iconPath:
      "M3.5 6.8a2 2 0 0 1 2-2h4.1l1.9 2h7a2 2 0 0 1 2 2v8.4a2 2 0 0 1-2 2h-13a2 2 0 0 1-2-2z",
  },
  {
    label: "全局快捷搜索",
    tone: "neutral",
    iconPath: "M11 17.5a6.5 6.5 0 1 0 0-13 6.5 6.5 0 0 0 0 13zM16 16l4.2 4.2",
  },
];

export interface OnboardingGuideProps {
  open: boolean;
  bridge: DesktopBridge;
  onClose: () => void;
  models?: ModelsController;
  embedding?: EmbeddingSettingsController;
  whisper?: WhisperModelController;
  mock?: boolean;
  onRefreshSetup?: () => void;
}

function isEditableElement(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) {
    return false;
  }
  const tag = target.tagName;
  return (
    tag === "INPUT" ||
    tag === "TEXTAREA" ||
    tag === "SELECT" ||
    target.isContentEditable
  );
}

function TopicGlyph({ path }: { path: string }) {
  return (
    <svg
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth={1.8}
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
      focusable="false"
    >
      <path d={path} />
    </svg>
  );
}

function renderShortcutCombo(shortcut: string): ReactNode {
  const parts = shortcut
    .split("+")
    .map((part) => part.trim())
    .filter(Boolean);
  return parts.map((part, index) => (
    <span key={`${part}-${index}`} className="onboarding-kbd-group">
      {index > 0 ? <span className="onboarding-kbd-plus">+</span> : null}
      <kbd>{part}</kbd>
    </span>
  ));
}

function getPageDetails(
  pageId: Exclude<OnboardingPageId, "welcome">,
  activeShortcut: string,
): {
  steps: OnboardingStep[];
  tip: string;
} {
  if (pageId === "api") {
    return {
      steps: [
        {
          title: "选择对话与整理模型",
          body: "支持 OpenCode Go、任意 OpenAI 兼容服务，以及本机免密钥的 Ollama；保存后会同步作为默认对话与自动流水线模型。",
        },
        {
          title: "填写密钥并测试连接",
          body: "支持一键拉取可用模型列表与连通性测试；API Key 仅在本机凭据库中通过系统 DPAPI 加密存储，绝不会明文回显。",
        },
        {
          title: "按需启用 DeepSeek 联网抓取",
          body: "可展开下方折叠项配置 DeepSeek fetch API，用于补充存在反爬限制网页的全文抓取；未配置时自动使用内置抓取器。",
        },
      ],
      tip: "所有配置均可随时点「下一页」跳过；暂无云端 API 也可直接使用本地收入与全文/离线检索。",
    };
  }

  if (pageId === "deps") {
    return {
      steps: [
        {
          title: "本地向量检索模型（ONNX）",
          body: "下载 BGE / MiniLM 等内置模型后，可在完全离线环境下获得高精度语义搜索与关联推荐，正文中无需外发云端。",
        },
        {
          title: "本地语音转写模型（whisper.cpp）",
          body: "用于音频与视频文件的本地语音识别与时间轴提取，可按本机存储与精度需求选择合适规格。",
        },
        {
          title: "下载过程支持随时切换页面",
          body: "向量模型触发下载后，即使进入后续引导页或关闭向导，仍可在主窗口右上角随时查看实时下载进度。",
        },
      ],
      tip: "未下载前应用仍可使用内置哈希检索与文本解析；之后随时可在「设置 → 数据与引擎」管理或重建索引。",
    };
  }

  if (pageId === "capture") {
    return {
      steps: [
        {
          title: "拖入文件与文件夹",
          body: "将 PDF、Word / Excel / PPT、图片、音视频、3D 模型或整个本地文件夹，直接拖入主窗口、快捷搜索浮窗或桌面浮窗磁贴即可收入（文件夹仅关联路径，不复制原文件；展开输入台也可点击「选择文件… / 选择文件夹…」）。",
        },
        {
          title: "随时记录文章与笔记",
          body: "在顶部统一输入胶囊保持「自动识别」或切换左侧圆球到「添加信息」，输入多行正文或粘贴网页链接，按 Ctrl + Enter 立即保存（纯链接按 Enter 自动抓取网页）。",
        },
        {
          title: "本机加密保存密码",
          body: "在输入胶囊粘贴含密码文本会自动抽出并弹出确认框，也可拨动左侧圆球到「添加密码」手动填写描述与密码；密码由本机 Windows DPAPI 加密封存，明文永不离开本机。",
        },
      ],
      tip: "文件收入后会在后台自动完成文本提取、OCR 识图、语音转写与目录监控，无需手动整理。",
    };
  }

  return {
      steps: [
      {
        title: "全局快捷键随时唤出",
        body: `在任意应用界面（即使主窗口已最小化至系统托盘），按下 ${activeShortcut} 即可在屏幕上方唤出统一快捷输入台：既可搜索与问 Agent，也能直接输入笔记、链接、密码或拖入文件，按 Esc 随时收起。`,
      },
      {
        title: "在应用里搜索与问 Agent",
        body: "在主窗口居中输入胶囊输入关键词，即时触发本地全文 + 向量混合检索；按 Enter 让 Agent 结合本地命中生成带引用的深度回答；左侧 4 档药丸开关会记住你的上一次选择。",
      },
      {
        title: "结果快捷操作",
        body: "按 Tab 切入结果区、↑ / ↓ 切换；右键密码卡片直接「复制」（详情查看 30 秒自动隐藏），右键文件 / 文件夹卡片可「打开」或「定位」，点击文件夹卡片展开匹配子项。",
      },
    ],
    tip: "快捷键可在「设置 → 快捷搜索」中修改；随时可在左侧栏底部「使用说明」再次查看本指南。",
  };
}

function FeatureVisual({
  pageId,
  activeShortcut,
  quickSearchSettings,
}: {
  pageId: Exclude<OnboardingPageId, "welcome">;
  activeShortcut: string;
  quickSearchSettings: QuickSearchSettings | null;
}) {
  if (pageId === "capture") {
    return (
      <div className="onboarding-visual-card">
        <div className="onboarding-mock-dropzone">
          <div className="onboarding-mock-formats">
            <span className="onboarding-mock-fmt">
              <span className="onboarding-mock-mini-icon tone-red">
                <TopicGlyph path="M6.5 3.5h8l3.5 3.5v13.5h-11.5zM14.5 3.5V7h3.5M9.5 12.5h5M9.5 16h5" />
              </span>
              <small>PDF</small>
            </span>
            <span className="onboarding-mock-fmt">
              <span className="onboarding-mock-mini-icon tone-green">
                <TopicGlyph path="M4.5 5.5h15v13h-15zM4.5 10.5h15M9.5 5.5v13M14.5 5.5v13" />
              </span>
              <small>表格</small>
            </span>
            <span className="onboarding-mock-fmt">
              <span className="onboarding-mock-mini-icon tone-blue">
                <TopicGlyph path="M4.5 5.5h15v13h-15zM4.5 15.5l4.2-4.2 3 3 3.8-4.8 4 6" />
              </span>
              <small>图片</small>
            </span>
            <span className="onboarding-mock-fmt">
              <span className="onboarding-mock-mini-icon tone-green">
                <TopicGlyph path="M4 10v4M8 7.5v9M12 4.5v15M16 7.5v9M20 10v4" />
              </span>
              <small>音频</small>
            </span>
            <span className="onboarding-mock-fmt">
              <span className="onboarding-mock-mini-icon tone-blue">
                <TopicGlyph path="M3.5 6.8a2 2 0 0 1 2-2h4.1l1.9 2h7a2 2 0 0 1 2 2v8.4a2 2 0 0 1-2 2h-13a2 2 0 0 1-2-2z" />
              </span>
              <small>文件夹</small>
            </span>
          </div>
          <div className="onboarding-mock-floating-target">
            <BrandMark size={48} surface="floating" state="open" />
            <span className="onboarding-mock-paper-tag">松开收入</span>
          </div>
          <p className="onboarding-mock-drop-caption">
            直接拖入主窗口或桌面浮窗 · 单次最多 20 项
          </p>
        </div>

        <div className="onboarding-mock-inline-modes">
          <div className="onboarding-mock-mode-row">
            <span className="onboarding-mock-pill is-active">自动 / 添加信息</span>
            <span className="onboarding-mock-mode-desc">
              多行自动展开 · Ctrl + Enter 保存 · 纯链接自动抓取
            </span>
          </div>
          <div className="onboarding-mock-mode-row">
            <span className="onboarding-mock-pill">添加密码</span>
            <span className="onboarding-secret-pill">本地加密</span>
            <span className="onboarding-mock-mode-desc">自动识别弹出确认，明文绝不上传</span>
          </div>
        </div>
      </div>
    );
  }

  return (
    <div className="onboarding-visual-card">
      <div className="onboarding-mock-hotkey-hero">
        <div className="onboarding-mock-hotkey-keys">
          {renderShortcutCombo(activeShortcut)}
        </div>
        {quickSearchSettings && !quickSearchSettings.enabled ? (
          <span className="onboarding-status-pill">当前已关闭</span>
        ) : null}
      </div>
      <div className="onboarding-mock-spotlight">
        <BrandMark size={24} surface="app" />
        <span className="onboarding-mock-spotlight-text">
          搜索本地文章、文件、文件夹、密码描述…
        </span>
        <span className="onboarding-mock-primary">↵ 问 Agent</span>
      </div>
      <div className="onboarding-mock-key-legend">
        <span>
          <kbd>Tab</kbd> 进入结果
        </span>
        <span>
          <kbd>↑↓</kbd> 切换
        </span>
        <span>
          <kbd>Enter</kbd> 问 Agent
        </span>
        <span>
          <kbd>Esc</kbd> 收起
        </span>
      </div>
    </div>
  );
}

/**
 * 全屏五页初次打开与重开使用向导：
 * - 第 1 页欢迎页 → 第 2 页 API 设置（可选） → 第 3 页依赖下载（可选） → 第 4 页添加内容 → 第 5 页搜索与快捷键；
 * - 无任何跳过或跳转按钮，仅提供底部「上一页 / 下一页」（末页为「开始使用」），
 *   同时支持键盘左右方向键 / PageUp / PageDown 翻页（在输入框/下拉框内聚焦时不触发）与 Escape 退出。
 */
export function OnboardingGuide({
  open,
  bridge,
  onClose,
  models,
  embedding,
  whisper,
  mock,
  onRefreshSetup,
}: OnboardingGuideProps) {
  const [activeIndex, setActiveIndex] = useState(0);
  const [quickSearchSettings, setQuickSearchSettings] =
    useState<QuickSearchSettings | null>(null);

  const fallbackProvider = useProviderStorageSettings(bridge, open && !models);
  const fallbackEmbedding = useEmbeddingSettings(bridge, open && !embedding);
  const fallbackWhisper = useWhisperModel(bridge, open && !whisper);

  const effectiveModels: ModelsController = models ?? {
    settings: fallbackProvider.modelSettings,
    providerState: fallbackProvider.state,
    providerError: fallbackProvider.error,
    savingModel: fallbackProvider.savingModel,
    onSaveProviders: fallbackProvider.saveProviders,
    onSaveProviderKey: fallbackProvider.saveProviderKey,
    onListModels: fallbackProvider.listModels,
    onTestModel: fallbackProvider.testModel,
  };
  const effectiveEmbedding = embedding ?? fallbackEmbedding;
  const effectiveWhisper = whisper ?? fallbackWhisper;
  const effectiveMock = mock ?? bridge.info.runtime === "mock";

  const handleRefreshSetup = () => {
    if (onRefreshSetup) {
      onRefreshSetup();
      return;
    }
    fallbackProvider.refresh();
    fallbackEmbedding.refresh();
    fallbackWhisper.refresh();
  };

  const screenRef = useRef<HTMLElement | null>(null);
  const previousFocusRef = useRef<HTMLElement | null>(null);

  // 每次打开回到第 1 页，记录来源焦点并把焦点移入全屏视图；关闭后回焦来源元素。
  useEffect(() => {
    if (!open) {
      return;
    }
    setActiveIndex(0);
    previousFocusRef.current =
      document.activeElement instanceof HTMLElement
        ? document.activeElement
        : null;
    screenRef.current?.focus();

    return () => {
      const previous = previousFocusRef.current;
      previousFocusRef.current = null;
      if (previous && previous.isConnected) {
        previous.focus();
      }
    };
  }, [open]);

  // 读取当前全局快捷搜索配置，用于第 3 页动态展示快捷键、停用状态与冲突提示。
  useEffect(() => {
    if (!open) {
      return;
    }
    let disposed = false;
    void bridge
      .getQuickSearchSettings()
      .then((settings) => {
        if (!disposed) {
          setQuickSearchSettings(settings);
        }
      })
      .catch(() => {
        if (!disposed) {
          setQuickSearchSettings(null);
        }
      });
    return () => {
      disposed = true;
    };
  }, [bridge, open]);

  // 键盘支持：Escape（含输入法保护）退出，左右方向键与 PageUp/PageDown 翻页。
  useEffect(() => {
    if (!open) {
      return;
    }
    const lastIndex = ONBOARDING_PAGES.length - 1;

    const handleKeyDown = (event: globalThis.KeyboardEvent) => {
      if (event.isComposing || event.keyCode === 229) {
        return;
      }
      if (
        event.key === "Escape" &&
        !event.ctrlKey &&
        !event.altKey &&
        !event.metaKey
      ) {
        event.preventDefault();
        event.stopPropagation();
        onClose();
        return;
      }
      if (event.ctrlKey || event.altKey || event.metaKey || event.shiftKey) {
        return;
      }
      if (isEditableElement(event.target)) {
        return;
      }
      if (event.key === "ArrowRight" || event.key === "PageDown") {
        event.preventDefault();
        setActiveIndex((prev) => Math.min(lastIndex, prev + 1));
      } else if (event.key === "ArrowLeft" || event.key === "PageUp") {
        event.preventDefault();
        setActiveIndex((prev) => Math.max(0, prev - 1));
      }
    };

    window.addEventListener("keydown", handleKeyDown, true);
    return () => {
      window.removeEventListener("keydown", handleKeyDown, true);
    };
  }, [onClose, open]);

  if (!open) {
    return null;
  }

  const currentPage = ONBOARDING_PAGES[activeIndex] ?? ONBOARDING_PAGES[0]!;
  const lastIndex = ONBOARDING_PAGES.length - 1;
  const isFirst = activeIndex === 0;
  const isLast = activeIndex === lastIndex;
  const activeShortcut =
    quickSearchSettings?.shortcut || DEFAULT_QUICK_SEARCH_SHORTCUT;

  const pageDetails =
    currentPage.id === "welcome"
      ? null
      : getPageDetails(currentPage.id, activeShortcut);

  return (
    <section
      ref={screenRef}
      tabIndex={-1}
      className="onboarding-screen"
      role="dialog"
      aria-modal="true"
      aria-label="信息流使用说明"
    >
      <header className="onboarding-topbar">
        <div className="onboarding-topbar-brand">
          <BrandMark size={26} surface="app" />
          <strong>信息流</strong>
          <span className="onboarding-topbar-sub">使用说明</span>
        </div>

        <div className="onboarding-topbar-progress">
          <div className="onboarding-progress-track" aria-hidden="true">
            <span
              className="onboarding-progress-fill"
              style={{
                width: `${((activeIndex + 1) / ONBOARDING_PAGES.length) * 100}%`,
              }}
            />
          </div>
          <span className="onboarding-progress-count">
            {activeIndex + 1} / {ONBOARDING_PAGES.length}
          </span>
        </div>
      </header>

      <main className="onboarding-stage">
        {currentPage.id === "welcome" ? (
          <div
            id={`onboarding-slide-${currentPage.id}`}
            className="onboarding-welcome-slide"
          >
            <div className="onboarding-welcome-logo" aria-hidden="true">
              <BrandMark size={72} surface="app" />
            </div>
            <span className="pane-eyebrow">QUICK START</span>
            <h1>{currentPage.title}</h1>
            <p className="onboarding-welcome-lead">{currentPage.lead}</p>

            <div className="onboarding-welcome-tags">
              {WELCOME_HIGHLIGHTS.map((item) => (
                <div key={item.label} className="onboarding-welcome-tag">
                  <span
                    className={`onboarding-chip-icon tone-${item.tone}`}
                    aria-hidden="true"
                  >
                    <TopicGlyph path={item.iconPath} />
                  </span>
                  <span>{item.label}</span>
                </div>
              ))}
            </div>

            <p className="onboarding-welcome-note">
              全部数据与密码均保存在本机；后续 API 与模型配置均可随时跳过并在「设置」里修改。
            </p>
          </div>
        ) : (
          <div
            id={`onboarding-slide-${currentPage.id}`}
            className={`onboarding-feature-slide${
              currentPage.id === "api" || currentPage.id === "deps"
                ? " is-interactive"
                : ""
            }`}
          >
            <div className="onboarding-feature-copy">
              <div className="onboarding-feature-head">
                <span
                  className={`onboarding-topic-icon tone-${currentPage.tone}`}
                  aria-hidden="true"
                >
                  <TopicGlyph path={currentPage.iconPath} />
                </span>
                <div className="onboarding-feature-titles">
                  {currentPage.eyebrow ? (
                    <span className="onboarding-feature-eyebrow">
                      {currentPage.eyebrow}
                    </span>
                  ) : null}
                  <h1>{currentPage.title}</h1>
                </div>
              </div>

              <p className="onboarding-feature-lead">{currentPage.lead}</p>

              {currentPage.id === "search" &&
              quickSearchSettings?.conflictMessage ? (
                <p className="onboarding-warning" role="alert">
                  {quickSearchSettings.conflictMessage}
                </p>
              ) : null}

              {pageDetails ? (
                <>
                  <ol className="onboarding-steps">
                    {pageDetails.steps.map((step, index) => (
                      <li key={step.title} className="onboarding-step">
                        <span
                          className="onboarding-step-num"
                          aria-hidden="true"
                        >
                          {index + 1}
                        </span>
                        <div className="onboarding-step-copy">
                          <strong>{step.title}</strong>
                          <p>{step.body}</p>
                        </div>
                      </li>
                    ))}
                  </ol>

                  <div className="onboarding-tip">
                    <strong>提示</strong>
                    <p>{pageDetails.tip}</p>
                  </div>
                </>
              ) : null}
            </div>

            <div className="onboarding-visual-stage">
              {currentPage.id === "api" ? (
                <OnboardingApiStep
                  bridge={bridge}
                  models={effectiveModels}
                  mock={effectiveMock}
                  onRefresh={handleRefreshSetup}
                />
              ) : currentPage.id === "deps" ? (
                <OnboardingDepsStep
                  embedding={effectiveEmbedding}
                  whisper={effectiveWhisper}
                  mock={effectiveMock}
                  onRefresh={handleRefreshSetup}
                />
              ) : (
                <FeatureVisual
                  pageId={currentPage.id}
                  activeShortcut={activeShortcut}
                  quickSearchSettings={quickSearchSettings}
                />
              )}
            </div>
          </div>
        )}
      </main>

      <footer className="onboarding-bottombar">
        <div className="onboarding-bottombar-inner">
          <div className="onboarding-bottom-slot is-left">
            {!isFirst ? (
              <button
                type="button"
                className="ghost-button"
                onClick={() => setActiveIndex((prev) => Math.max(0, prev - 1))}
              >
                上一页
              </button>
            ) : (
              <span aria-hidden="true" />
            )}
          </div>

          <div className="onboarding-dots" aria-hidden="true">
            {ONBOARDING_PAGES.map((page, index) => (
              <span
                key={page.id}
                className={`onboarding-dot${index === activeIndex ? " is-active" : ""}`}
              />
            ))}
          </div>

          <div className="onboarding-bottom-slot is-right">
            {!isLast ? (
              <button
                type="button"
                className="primary-button"
                onClick={() =>
                  setActiveIndex((prev) => Math.min(lastIndex, prev + 1))
                }
              >
                下一页
              </button>
            ) : (
              <button
                type="button"
                className="primary-button"
                onClick={onClose}
              >
                开始使用
              </button>
            )}
          </div>
        </div>
      </footer>
    </section>
  );
}
