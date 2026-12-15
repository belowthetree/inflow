import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
} from "react";
import type { FormEvent, KeyboardEvent, RefObject } from "react";
import type { CategorySummary } from "../../bridge/types";
import type { OmniComposerController } from "../../hooks/useOmniComposer";
import type { SearchMode } from "../../hooks/useSearchWorkspace";
import { submitShortcutLabel } from "../../lib/platform";
import { MAX_TEXT_EXTRACTED_LINKS } from "../../lib/textLinks";
import { BrandMark } from "../BrandMark";
import { OmniModeSwitch } from "./OmniModeSwitch";
import { SecretDetectConfirm } from "./SecretDetectConfirm";

export interface SearchHeroBarProps {
  variant: "hero" | "compact";
  /** `home` 为主窗口统一输入台；`quick` 为全局快速搜索浮窗模式（完整共用搜索与收入能力）。 */
  mode?: "home" | "quick";
  inputRef?: RefObject<HTMLTextAreaElement | null>;
  omni: OmniComposerController;
  onSubmitAgent: () => void;
  /**
   * 输入框按无修饰键 Tab 时调用：把焦点移入搜索结果区。
   * 返回 `true` 表示焦点已移入（此时拦截浏览器默认焦点顺序）；`false` 保持原生顺序。
   */
  onFocusResults?: () => boolean;
  onOpenItem?: (itemId: string) => void;
  searchMode: SearchMode;
  onSearchModeChange: (mode: SearchMode) => void;
  categories: CategorySummary[];
  categoryFilter: string | null;
  onCategoryFilterChange: (category: string | null) => void;
  tagFilters: string[];
  onToggleTagFilter: (tag: string) => void;
  formatFilter: string | null;
  onFormatFilterChange: (format: string | null) => void;
  onClearFilters: () => void;
  hasActiveFilters: boolean;
  /** 通知外层是否有弹层或密码确认框展开，便于快速搜索协调 ESC 关闭顺序与动态高度。 */
  onPopoverOpenChange?: (open: boolean) => void;
  /** 外层递增此信号以强制关闭弹层或确认态（例如快速搜索窗口隐藏或沙箱 ESC 时）。 */
  closePopoverSignal?: number;
  isMock?: boolean;
  picking?: boolean;
  pickerError?: string | null;
  fileDropMessage?: string | null;
  fileDropError?: string | null;
  onPickFiles?: () => void;
  onPickFolder?: () => void;
  /** 外层已通过 CaptureToast 展示添加结果时抑制重复的内联结果段落（仍保留本地表单校验错误）。 */
  suppressCaptureStatus?: boolean;
  agentPending: boolean;
}

const SEARCH_MODES: Array<{ id: SearchMode; label: string; hint: string }> = [
  { id: "hybrid", label: "混合", hint: "全文 FTS + 向量语义 RRF 融合" },
  { id: "fts", label: "文本", hint: "精确关键词全文匹配" },
  { id: "vector", label: "语义", hint: "向量相似度语义匹配" },
];

const FORMAT_OPTIONS: Array<{ id: string; label: string }> = [
  { id: "", label: "全部格式" },
  { id: "folder", label: "文件夹" },
  { id: "markdown", label: "Markdown" },
  { id: "pdf", label: "PDF" },
  { id: "word", label: "Word" },
  { id: "excel", label: "Excel 表格" },
  { id: "ppt", label: "PPT" },
  { id: "image", label: "图片" },
  { id: "audio", label: "音频" },
  { id: "video", label: "视频" },
  { id: "webpage", label: "网页" },
  { id: "json", label: "JSON" },
  { id: "secret", label: "密码条目" },
];

const MAX_TEXTAREA_HEIGHT_PX = 200;

/**
 * Search-First 统一搜索与收入输入台：
 * - 默认呈单行玻璃胶囊形态（Hero 66px / 吸顶 54px / 浮窗 58px）；
 * - 左侧集成 4 档药丸圆球开关（自动识别 / 搜索 / 添加信息 / 添加密码）；
 * - 仅挂载一个永不卸载的 `<textarea rows={1}>`，多行/链接/信息/密码态原地平滑展开；
 * - 主窗口与全局快速搜索浮窗完全共用这一组件。
 */
export function SearchHeroBar({
  variant,
  mode = "home",
  inputRef,
  omni,
  onSubmitAgent,
  onFocusResults,
  onOpenItem,
  searchMode,
  onSearchModeChange,
  categories,
  categoryFilter,
  onCategoryFilterChange,
  tagFilters,
  onToggleTagFilter,
  formatFilter,
  onFormatFilterChange,
  onClearFilters,
  hasActiveFilters,
  onPopoverOpenChange,
  closePopoverSignal,
  isMock = false,
  picking = false,
  pickerError = null,
  fileDropMessage = null,
  fileDropError = null,
  onPickFiles,
  onPickFolder,
  suppressCaptureStatus = false,
  agentPending,
}: SearchHeroBarProps) {
  const isQuick = mode === "quick";
  const [filterOpen, setFilterOpen] = useState(false);
  const [tagDraft, setTagDraft] = useState("");
  const [autoWrapped, setAutoWrapped] = useState(false);
  const [layoutTick, setLayoutTick] = useState(0);

  const containerRef = useRef<HTMLDivElement | null>(null);
  const internalTextareaRef = useRef<HTMLTextAreaElement | null>(null);
  const secretInputRef = useRef<HTMLInputElement | null>(null);
  const wrapLengthRef = useRef(0);
  const wrapContainerWidthRef = useRef(0);
  const lastTextareaWidthRef = useRef<number | null>(null);
  const prevPopoverSignalRef = useRef(closePopoverSignal);

  const setTextareaRef = useCallback(
    (node: HTMLTextAreaElement | null) => {
      internalTextareaRef.current = node;
      if (inputRef) {
        inputRef.current = node;
      }
    },
    [inputRef],
  );

  const intent = omni.effectiveIntent;
  const isSecretConfirm = intent.kind === "secret_confirm";
  const isSecretActive = intent.kind === "secret";
  const isUrlActive = intent.kind === "url";
  const isCaptureTextActive = intent.kind === "capture_text";
  const isCaptureFlow = isUrlActive || isCaptureTextActive || isSecretActive;
  const hasNewline = /\r|\n/.test(omni.draft);

  const isExpanded =
    hasNewline ||
    autoWrapped ||
    isSecretConfirm ||
    isSecretActive ||
    isUrlActive ||
    isCaptureTextActive;

  // 监听输入框宽度变化（如窗口缩放或历史抽屉开合），宽度变化后触发重新测量高度与折行状态。
  useEffect(() => {
    const el = internalTextareaRef.current;
    if (!el) {
      return;
    }
    lastTextareaWidthRef.current = Math.round(el.getBoundingClientRect().width);

    if (typeof ResizeObserver !== "undefined") {
      const observer = new ResizeObserver((entries) => {
        const entry = entries[0];
        const nextWidth = Math.round(
          entry?.contentRect?.width ?? el.getBoundingClientRect().width,
        );
        if (nextWidth !== lastTextareaWidthRef.current) {
          lastTextareaWidthRef.current = nextWidth;
          setLayoutTick((n) => n + 1);
        }
      });
      observer.observe(el);
      return () => {
        observer.disconnect();
      };
    }

    const handleResize = () => {
      setLayoutTick((n) => n + 1);
    };
    window.addEventListener("resize", handleResize);
    return () => {
      window.removeEventListener("resize", handleResize);
    };
  }, []);

  // 自适应测量多行文本折行与高度：保持单行胶囊与多行展开间平滑切换，避免临界宽度抖动。
  useLayoutEffect(() => {
    const el = internalTextareaRef.current;
    if (!el) {
      return;
    }
    if (!omni.draft) {
      if (autoWrapped) {
        setAutoWrapped(false);
      }
      wrapLengthRef.current = 0;
      wrapContainerWidthRef.current = 0;
      el.style.height = "";
      el.style.overflowY = "hidden";
      return;
    }

    const containerWidth = Math.round(
      containerRef.current?.getBoundingClientRect().width ?? 0,
    );

    if (
      autoWrapped &&
      !hasNewline &&
      omni.draft.length <= Math.max(0, wrapLengthRef.current - 8)
    ) {
      setAutoWrapped(false);
      wrapLengthRef.current = 0;
      wrapContainerWidthRef.current = 0;
    }

    const computed = window.getComputedStyle(el);
    const lineHeight = Number.parseFloat(computed.lineHeight) || 24;
    const padY =
      (Number.parseFloat(computed.paddingTop) || 0) +
      (Number.parseFloat(computed.paddingBottom) || 0);
    const singleLineThreshold = lineHeight + padY + 8;

    el.style.height = "auto";
    const scrollHeight = el.scrollHeight;

    if (
      autoWrapped &&
      !hasNewline &&
      containerWidth > 0 &&
      wrapContainerWidthRef.current > 0 &&
      containerWidth >= wrapContainerWidthRef.current + 24 &&
      scrollHeight > 0 &&
      scrollHeight <= singleLineThreshold
    ) {
      setAutoWrapped(false);
      wrapLengthRef.current = 0;
      wrapContainerWidthRef.current = 0;
    }

    const wrapsNow =
      !hasNewline && scrollHeight > 0 && scrollHeight > singleLineThreshold;
    if (!autoWrapped && wrapsNow) {
      wrapLengthRef.current = omni.draft.length;
      wrapContainerWidthRef.current = containerWidth;
      setAutoWrapped(true);
    }

    if ((isExpanded || wrapsNow) && scrollHeight > 0) {
      const clamped = Math.min(
        Math.max(scrollHeight, Math.ceil(lineHeight + padY)),
        MAX_TEXTAREA_HEIGHT_PX,
      );
      el.style.height = `${clamped}px`;
      el.style.overflowY =
        scrollHeight > MAX_TEXTAREA_HEIGHT_PX ? "auto" : "hidden";
    } else {
      el.style.height = "";
      el.style.overflowY = "hidden";
    }
  }, [autoWrapped, hasNewline, isExpanded, layoutTick, omni.draft, variant]);

  const hasOverlay = filterOpen || isSecretConfirm;
  useEffect(() => {
    onPopoverOpenChange?.(hasOverlay);
  }, [hasOverlay, onPopoverOpenChange]);

  useEffect(() => {
    if (closePopoverSignal === undefined) {
      return;
    }
    if (prevPopoverSignalRef.current === closePopoverSignal) {
      return;
    }
    prevPopoverSignalRef.current = closePopoverSignal;
    setFilterOpen(false);
    if (isSecretConfirm) {
      omni.rejectDetectedSecret();
    }
  }, [closePopoverSignal, isSecretConfirm, omni]);

  // 进入非搜索态时自动收起搜索筛选弹层，避免界面堆叠。
  useEffect(() => {
    if (isCaptureFlow || isSecretConfirm) {
      setFilterOpen(false);
    }
  }, [isCaptureFlow, isSecretConfirm]);

  useEffect(() => {
    if (!filterOpen && !isSecretConfirm) {
      return;
    }
    const handlePointerDown = (event: MouseEvent) => {
      if (
        filterOpen &&
        containerRef.current &&
        !containerRef.current.contains(event.target as Node)
      ) {
        setFilterOpen(false);
      }
    };
    const handleKey = (event: globalThis.KeyboardEvent) => {
      if (event.isComposing || event.keyCode === 229) {
        return;
      }
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        if (filterOpen) {
          setFilterOpen(false);
        } else if (isSecretConfirm) {
          omni.rejectDetectedSecret();
          internalTextareaRef.current?.focus();
        }
      }
    };
    window.addEventListener("mousedown", handlePointerDown);
    window.addEventListener("keydown", handleKey, true);
    return () => {
      window.removeEventListener("mousedown", handlePointerDown);
      window.removeEventListener("keydown", handleKey, true);
    };
  }, [filterOpen, isSecretConfirm, omni]);

  const activeFilterCount =
    (categoryFilter ? 1 : 0) +
    tagFilters.length +
    (formatFilter ? 1 : 0) +
    (searchMode !== "hybrid" ? 1 : 0);

  const handleConfirmSecret = useCallback(() => {
    const { descriptionEmpty } = omni.confirmDetectedSecret();
    window.setTimeout(() => {
      if (descriptionEmpty) {
        internalTextareaRef.current?.focus();
      } else {
        secretInputRef.current?.focus();
      }
    }, 0);
  }, [omni]);

  const handleRejectSecret = useCallback(() => {
    omni.rejectDetectedSecret();
    window.setTimeout(() => {
      internalTextareaRef.current?.focus();
    }, 0);
  }, [omni]);

  const handleClear = useCallback(() => {
    omni.clearInput();
    window.setTimeout(() => {
      internalTextareaRef.current?.focus();
    }, 0);
  }, [omni]);

  const handleFormSubmit = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (isSecretConfirm) {
      handleConfirmSecret();
      return;
    }
    if (isCaptureFlow) {
      void omni.submitCapture();
      return;
    }
    if (!omni.draft.trim() || agentPending) {
      return;
    }
    setFilterOpen(false);
    onSubmitAgent();
  };

  const handleTextareaKeyDown = (event: KeyboardEvent<HTMLTextAreaElement>) => {
    // 保护中文输入法选词回车与候选翻页 Tab。
    if (event.nativeEvent.isComposing || event.keyCode === 229) {
      return;
    }

    if ((event.ctrlKey || event.metaKey) && event.key === "Enter") {
      event.preventDefault();
      if (isSecretConfirm) {
        handleConfirmSecret();
      } else {
        setFilterOpen(false);
        void omni.submitCapture();
      }
      return;
    }

    if (event.key === "Escape") {
      if (isSecretConfirm) {
        event.preventDefault();
        event.stopPropagation();
        handleRejectSecret();
        return;
      }
      if (isQuick) {
        event.preventDefault();
      }
      return;
    }

    if (
      event.key === "Tab" &&
      !event.shiftKey &&
      !event.ctrlKey &&
      !event.altKey &&
      !event.metaKey &&
      !filterOpen &&
      !isSecretConfirm &&
      !isCaptureFlow &&
      onFocusResults
    ) {
      if (onFocusResults()) {
        event.preventDefault();
      }
      return;
    }

    if (
      event.key === "Enter" &&
      !event.shiftKey &&
      !event.ctrlKey &&
      !event.metaKey &&
      !event.altKey
    ) {
      if (isSecretConfirm) {
        event.preventDefault();
        handleConfirmSecret();
        return;
      }
      if (isSecretActive) {
        event.preventDefault();
        secretInputRef.current?.focus();
        return;
      }
      if (isUrlActive) {
        event.preventDefault();
        void omni.submitCapture();
        return;
      }
      if (isCaptureTextActive) {
        // 信息编辑态允许 Enter 正常换行；Ctrl+Enter 提交。
        return;
      }
      // 搜索态 / 闲置态：Enter 提交给 Agent。
      if (omni.draft.trim()) {
        event.preventDefault();
        setFilterOpen(false);
        onSubmitAgent();
      } else {
        event.preventDefault();
      }
    }
  };

  const handleSecretInputKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.nativeEvent.isComposing || event.keyCode === 229) {
      return;
    }
    if (event.key === "Enter") {
      event.preventDefault();
      void omni.submitCapture();
      return;
    }
    if (event.key === "Escape") {
      if (intent.kind === "secret" && intent.fromAutoConfirm) {
        event.preventDefault();
        event.stopPropagation();
        omni.exitConfirmedSecret();
        internalTextareaRef.current?.focus();
        return;
      }
      if (!isQuick && omni.secret) {
        event.preventDefault();
        event.stopPropagation();
        omni.exitConfirmedSecret();
      }
    }
  };

  const addTagDraft = () => {
    const cleaned = tagDraft.trim().replace(/^#/, "");
    if (!cleaned) return;
    if (!tagFilters.includes(cleaned)) {
      onToggleTagFilter(cleaned);
    }
    setTagDraft("");
  };

  const submitHint = submitShortcutLabel();
  const placeholder = isSecretActive
    ? "输入这条密码用于检索的描述…"
    : omni.manualMode === "capture_text"
      ? `输入或粘贴要保存的笔记、文章或网页链接（${submitHint} 收入）…`
      : omni.manualMode === "search"
        ? "搜索本地笔记、文档、图片、密码描述… 按 Enter 问 Agent"
        : "搜索本地信息、粘贴网页链接或直接记录内容…";

  const showClear = Boolean(
    omni.draft ||
      omni.secret ||
      omni.title ||
      (intent.kind === "secret" && intent.fromAutoConfirm),
  );
  const childLinksCount = !omni.textLinks.onlySingleLink
    ? omni.textLinks.urls.length
    : 0;
  const totalLinksCount = !omni.textLinks.onlySingleLink
    ? omni.textLinks.totalUniqueCount
    : 0;
  const saving = omni.captureStatus === "saving";

  const filterButton = (
    <button
      type="button"
      className={`search-pill-filter-btn${filterOpen || activeFilterCount > 0 ? " is-active" : ""}`}
      aria-label="检索模式与筛选"
      aria-expanded={filterOpen}
      title="切换混合/文本/语义模式或按分类、格式、标签筛选"
      onClick={() => setFilterOpen((open) => !open)}
    >
      <span>
        {SEARCH_MODES.find((item) => item.id === searchMode)?.label ?? "混合"}
      </span>
      {activeFilterCount > 0 ? (
        <span className="search-filter-count">{activeFilterCount}</span>
      ) : null}
    </button>
  );

  const agentSubmitButton = (
    <button
      type="submit"
      className="search-pill-submit"
      disabled={!omni.draft.trim() || agentPending}
      title="按 Enter 发送给 Agent 思考并给出新推荐"
    >
      {agentPending ? "思考中…" : "↵ 问 Agent"}
    </button>
  );

  return (
    <div
      ref={containerRef}
      className={`search-hero-wrap is-${variant}${isQuick ? " is-quick" : ""}${isExpanded ? " is-expanded" : ""}`}
    >
      <form
        className={`search-hero-pill${isExpanded ? " is-expanded" : ""}${isSecretActive ? " is-secret-mode" : ""}`}
        role="search"
        aria-label={isQuick ? "快速搜索框" : "主搜索框"}
        onSubmit={handleFormSubmit}
      >
        <div className="omni-top-row">
          {isQuick ? (
            <span className="quick-search-brand" aria-hidden="true">
              <BrandMark size={24} surface="app" />
            </span>
          ) : null}

          <OmniModeSwitch
            mode={omni.manualMode}
            secretAccent={isSecretActive || isSecretConfirm}
            compact={variant === "compact" || isQuick}
            disabled={saving}
            onChange={(nextMode) => {
              omni.changeManualMode(nextMode);
              window.setTimeout(() => {
                internalTextareaRef.current?.focus();
              }, 0);
            }}
          />

          <label className="sr-only" htmlFor="search-hero-input">
            搜索本地信息或按 Enter 问 Agent
          </label>
          <textarea
            ref={setTextareaRef}
            id="search-hero-input"
            role="searchbox"
            rows={1}
            className="search-hero-input"
            autoComplete="off"
            placeholder={placeholder}
            value={omni.draft}
            onChange={(event) => omni.setDraftFromUser(event.target.value)}
            onKeyDown={handleTextareaKeyDown}
          />

          {showClear ? (
            <button
              type="button"
              className="search-pill-clear"
              aria-label="清除搜索"
              title="清除内容"
              onClick={handleClear}
            >
              ×
            </button>
          ) : null}

          {!isExpanded ? (
            <div className="omni-inline-actions">
              {filterButton}
              {agentSubmitButton}
            </div>
          ) : null}
        </div>

        {isExpanded && isSecretConfirm ? (
          <SecretDetectConfirm
            candidate={intent.candidate}
            onConfirm={handleConfirmSecret}
            onReject={handleRejectSecret}
          />
        ) : null}

        {isExpanded && isSecretActive ? (
          <div className="omni-secret-section">
            <div className="omni-secret-row">
              <span className="omni-secret-badge">本地加密</span>
              <label className="sr-only" htmlFor="capture-secret">
                密码
              </label>
              <input
                ref={secretInputRef}
                id="capture-secret"
                className="omni-secret-input"
                type="password"
                autoComplete="new-password"
                spellCheck={false}
                placeholder="输入要保存的密码（只在本机封存）"
                value={omni.secret}
                onChange={(event) => omni.setSecretFromUser(event.target.value)}
                onKeyDown={handleSecretInputKeyDown}
              />
            </div>
            <p className="omni-secret-note">
              密码只在本机加密保存，绝不会发送给云端模型或进入搜索历史。
            </p>
          </div>
        ) : null}

        {isExpanded && isUrlActive ? (
          <div className="omni-url-bar">
            <span className="omni-url-copy">
              检测到纯网页链接，提交后将自动识别为网页链接卡片并抓取内容。
            </span>
            <div className="omni-url-actions">
              {omni.duplicateWebpage ? (
                <>
                  <span className="omni-dup-pill">库内已收录</span>
                  {onOpenItem ? (
                    <button
                      type="button"
                      className="text-button"
                      onClick={() => onOpenItem(omni.duplicateWebpage!.id)}
                    >
                      查看详情
                    </button>
                  ) : null}
                </>
              ) : null}
              <button
                type="button"
                className="text-button"
                onClick={omni.switchDraftToSearch}
              >
                在库中搜索此链接
              </button>
            </div>
          </div>
        ) : null}

        {isExpanded && isCaptureTextActive && totalLinksCount > MAX_TEXT_EXTRACTED_LINKS ? (
          <p className="capture-url-detect-hint">
            {`检测到 ${totalLinksCount} 个网页链接，提交后将作为文本保存，仅自动抓取前 ${MAX_TEXT_EXTRACTED_LINKS} 个链接作为子项。`}
          </p>
        ) : isExpanded && isCaptureTextActive && childLinksCount > 0 ? (
          <p className="capture-url-detect-hint">
            {`检测到 ${childLinksCount} 个网页链接，提交后将作为子项自动抓取并展示跳转入口。`}
          </p>
        ) : null}

        {isExpanded && isCaptureFlow && omni.titleOpen ? (
          <div className="omni-title-row">
            <label className="sr-only" htmlFor="capture-title">
              标题（可选）
            </label>
            <input
              id="capture-title"
              className="omni-title-input"
              type="text"
              placeholder={
                isUrlActive
                  ? "标题（可选，抓取后自动提取网页标题）"
                  : "标题（可选，默认取首行）"
              }
              value={omni.title}
              onChange={(event) => omni.setTitle(event.target.value)}
            />
          </div>
        ) : null}

        {isExpanded && !isSecretConfirm ? (
          <div className="omni-bottom-bar">
            {isCaptureFlow ? (
              <>
                <div className="omni-bottom-left">
                  {!isSecretActive && !isMock && onPickFiles ? (
                    <button
                      type="button"
                      className="ghost-button compact-btn"
                      disabled={picking}
                      onClick={onPickFiles}
                    >
                      {picking ? "选择中…" : "选择文件…"}
                    </button>
                  ) : null}
                  {!isSecretActive && !isMock && onPickFolder ? (
                    <button
                      type="button"
                      className="ghost-button compact-btn"
                      disabled={picking}
                      onClick={onPickFolder}
                    >
                      {picking ? "选择中…" : "选择文件夹…"}
                    </button>
                  ) : null}
                  <button
                    type="button"
                    className={`ghost-button compact-btn${omni.titleOpen ? " is-active" : ""}`}
                    aria-expanded={omni.titleOpen}
                    onClick={() => omni.setTitleOpen((open) => !open)}
                  >
                    {omni.titleOpen ? "收起标题" : "＋ 标题"}
                  </button>
                  <label className="capture-cloud-toggle" htmlFor="capture-cloud">
                    <input
                      id="capture-cloud"
                      type="checkbox"
                      checked={omni.allowCloud}
                      onChange={(event) =>
                        omni.setAllowCloudFromUser(event.target.checked)
                      }
                    />
                    <span>
                      {isSecretActive
                        ? "允许云端模型处理这条描述（密码本体绝不上传）"
                        : isUrlActive
                          ? "允许云端模型总结与分类这篇网页"
                          : "允许云端模型处理这条内容"}
                    </span>
                  </label>
                </div>

                <div className="omni-bottom-right">
                  {omni.manualMode === "auto" && !isUrlActive ? (
                    <button
                      type="button"
                      className="ghost-button compact-btn"
                      onClick={omni.switchDraftToSearch}
                    >
                      改为搜索
                    </button>
                  ) : null}
                  <button
                    type="submit"
                    className="primary-button compact-btn"
                    disabled={saving}
                  >
                    {saving
                      ? "收入中…"
                      : isUrlActive
                        ? "收入网页"
                        : "收入信息库"}
                  </button>
                </div>
              </>
            ) : (
              <>
                <div className="omni-bottom-left">
                  <span className="omni-search-multiline-hint">
                    多行搜索 · Enter 问 Agent · {submitHint} 收入信息库
                  </span>
                  <button
                    type="button"
                    className="ghost-button compact-btn"
                    disabled={saving}
                    onClick={() => void omni.submitCapture()}
                  >
                    ＋ 收入信息库
                  </button>
                </div>
                <div className="omni-bottom-right">
                  {filterButton}
                  {agentSubmitButton}
                </div>
              </>
            )}
          </div>
        ) : null}
      </form>

      {!suppressCaptureStatus && omni.captureFeedback ? (
        <p className="omni-feedback is-status" role="status">
          {omni.captureFeedback}
        </p>
      ) : null}
      {omni.captureError &&
      (!suppressCaptureStatus || omni.captureErrorSource !== "submit") ? (
        <p className="omni-feedback is-error" role="alert">
          {omni.captureError}
        </p>
      ) : null}
      {!suppressCaptureStatus && pickerError ? (
        <p className="omni-feedback is-error" role="alert">
          {pickerError}
        </p>
      ) : null}
      {!suppressCaptureStatus && fileDropMessage ? (
        <p className="omni-feedback is-status" role="status">
          {fileDropMessage}
        </p>
      ) : null}
      {!suppressCaptureStatus && fileDropError ? (
        <p className="omni-feedback is-error" role="alert">
          {fileDropError}
        </p>
      ) : null}

      {hasActiveFilters || searchMode !== "hybrid" ? (
        <div className="search-active-filters" aria-label="当前筛选条件">
          {searchMode !== "hybrid" ? (
            <button
              type="button"
              className="active-filter-chip"
              onClick={() => onSearchModeChange("hybrid")}
            >
              模式：{SEARCH_MODES.find((m) => m.id === searchMode)?.label} ×
            </button>
          ) : null}
          {categoryFilter ? (
            <button
              type="button"
              className="active-filter-chip"
              onClick={() => onCategoryFilterChange(null)}
            >
              分类：{categoryFilter} ×
            </button>
          ) : null}
          {formatFilter ? (
            <button
              type="button"
              className="active-filter-chip"
              onClick={() => onFormatFilterChange(null)}
            >
              格式：
              {FORMAT_OPTIONS.find((f) => f.id === formatFilter)?.label ??
                formatFilter}{" "}
              ×
            </button>
          ) : null}
          {tagFilters.map((tag) => (
            <button
              key={tag}
              type="button"
              className="active-filter-chip"
              onClick={() => onToggleTagFilter(tag)}
            >
              #{tag} ×
            </button>
          ))}
          <button
            type="button"
            className="active-filter-reset"
            onClick={() => {
              onSearchModeChange("hybrid");
              onClearFilters();
            }}
          >
            重置全部
          </button>
        </div>
      ) : null}

      {filterOpen ? (
        <section
          className="search-popover search-filter-popover"
          aria-label="检索模式与筛选面板"
        >
          <div className="filter-group">
            <span className="filter-group-label">检索通道</span>
            <div className="filter-mode-row" role="group" aria-label="检索模式">
              {SEARCH_MODES.map((m) => (
                <button
                  key={m.id}
                  type="button"
                  className={`filter-pill${searchMode === m.id ? " is-active" : ""}`}
                  aria-pressed={searchMode === m.id}
                  title={m.hint}
                  onClick={() => onSearchModeChange(m.id)}
                >
                  {m.label}
                </button>
              ))}
            </div>
          </div>

          <div className="filter-group">
            <span className="filter-group-label">文件 / 内容格式</span>
            <div className="filter-chip-wrap">
              {FORMAT_OPTIONS.map((opt) => {
                const selected = (formatFilter ?? "") === opt.id;
                return (
                  <button
                    key={opt.id || "all"}
                    type="button"
                    className={`filter-pill${selected ? " is-active" : ""}`}
                    aria-pressed={selected}
                    onClick={() =>
                      onFormatFilterChange(opt.id ? opt.id : null)
                    }
                  >
                    {opt.label}
                  </button>
                );
              })}
            </div>
          </div>

          {categories.length > 0 ? (
            <div className="filter-group">
              <span className="filter-group-label">分类</span>
              <div className="filter-chip-wrap">
                <button
                  type="button"
                  className={`filter-pill${categoryFilter === null ? " is-active" : ""}`}
                  onClick={() => onCategoryFilterChange(null)}
                >
                  全部分类
                </button>
                {categories.map((cat) => (
                  <button
                    key={cat.name}
                    type="button"
                    className={`filter-pill${categoryFilter === cat.name ? " is-active" : ""}`}
                    onClick={() =>
                      onCategoryFilterChange(
                        categoryFilter === cat.name ? null : cat.name,
                      )
                    }
                  >
                    {cat.name} ({cat.count})
                  </button>
                ))}
              </div>
            </div>
          ) : null}

          <div className="filter-group">
            <span className="filter-group-label">标签过滤（AND）</span>
            <div className="filter-tag-row">
              <input
                type="text"
                className="filter-tag-input"
                aria-label="添加标签过滤"
                placeholder="输入标签后按回车添加"
                value={tagDraft}
                onChange={(event) => setTagDraft(event.target.value)}
                onKeyDown={(event) => {
                  if (event.key === "Enter") {
                    event.preventDefault();
                    addTagDraft();
                  }
                }}
              />
              <button
                type="button"
                className="ghost-button compact-btn"
                onClick={addTagDraft}
              >
                添加
              </button>
            </div>
          </div>
        </section>
      ) : null}
    </div>
  );
}
