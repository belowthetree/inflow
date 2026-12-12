import { useEffect, useRef, useState } from "react";
import type { FormEvent, KeyboardEvent, RefObject } from "react";
import type {
  CaptureSecretInput,
  CaptureSecretResult,
  CaptureTextInput,
  CaptureTextResult,
  CategorySummary,
} from "../../bridge/types";
import type { SearchMode } from "../../hooks/useSearchWorkspace";
import { BrandMark } from "../BrandMark";
import { CaptureComposer } from "../CaptureComposer";

export interface SearchHeroBarProps {
  variant: "hero" | "compact";
  /** `home` 为主窗口完整搜索栏（空态常驻快速收入，其余状态 `+` 展开）；`quick` 为全局快速搜索浮窗模式。 */
  mode?: "home" | "quick";
  inputRef?: RefObject<HTMLInputElement | null>;
  query: string;
  onQueryChange: (value: string) => void;
  onSubmitAgent: () => void;
  /**
   * 输入框按无修饰键 Tab 时调用：把焦点移入搜索结果区。
   * 返回 `true` 表示焦点已移入（此时拦截浏览器默认焦点顺序）；`false` 保持原生顺序。
   */
  onFocusResults?: () => boolean;
  onClearQuery: () => void;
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
  /** 通知外层是否有弹层展开，便于快速搜索协调 ESC 关闭顺序与动态高度。 */
  onPopoverOpenChange?: (open: boolean) => void;
  /** 外层递增此信号以强制关闭弹层（例如快速搜索窗口隐藏时）。 */
  closePopoverSignal?: number;
  // 快速收入（`mode="quick"` 时可省略）
  isMock?: boolean;
  savedHint?: string;
  picking?: boolean;
  pickerError?: string | null;
  fileDropMessage?: string | null;
  fileDropError?: string | null;
  onPickFiles?: () => void;
  onPickFolder?: () => void;
  onCaptureText?: (input: CaptureTextInput) => Promise<CaptureTextResult>;
  onCaptureSecret?: (input: CaptureSecretInput) => Promise<CaptureSecretResult>;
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

/**
 * Search-First 核心搜索框：
 * - 空态居中展示（`variant="hero"`），输入/提交后平滑上移至顶部吸顶（`variant="compact"`）；
 * - 空态首页把快速收入（普通文本 / 加密密码 / 选择文件）常驻在搜索框正下方，
 *   其余状态仍由左侧 `+` 展开快速收入弹层；
 * - 右侧集成检索通道切换、分类/格式筛选，以及按 Enter 触发 Agent 深度推荐。
 */
export function SearchHeroBar({
  variant,
  mode = "home",
  inputRef,
  query,
  onQueryChange,
  onSubmitAgent,
  onFocusResults,
  onClearQuery,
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
  savedHint = "",
  picking = false,
  pickerError = null,
  fileDropMessage = null,
  fileDropError = null,
  onPickFiles,
  onPickFolder,
  onCaptureText,
  onCaptureSecret,
  agentPending,
}: SearchHeroBarProps) {
  const isQuick = mode === "quick";
  const [captureOpen, setCaptureOpen] = useState(false);
  const [filterOpen, setFilterOpen] = useState(false);
  const [tagDraft, setTagDraft] = useState("");
  const containerRef = useRef<HTMLDivElement | null>(null);

  // 快速收入面板内容（主窗口才渲染；全局快速搜索浮窗不提供收入）。
  const capturePanel =
    !isQuick && onCaptureText && onCaptureSecret ? (
      <>
        <CaptureComposer
          onCapture={onCaptureText}
          onCaptureSecret={onCaptureSecret}
          savedHint={savedHint}
        />
        {!isMock && onPickFiles ? (
          <div className="library-file-row">
            <button
              type="button"
              className="ghost-button"
              disabled={picking}
              onClick={onPickFiles}
            >
              {picking ? "选择中…" : "选择文件…"}
            </button>
            {onPickFolder ? (
              <button
                type="button"
                className="ghost-button"
                disabled={picking}
                onClick={onPickFolder}
              >
                {picking ? "选择中…" : "选择文件夹…"}
              </button>
            ) : null}
            <p className="file-drop-hint">
              或直接将文档、图片、音视频或本地文件夹拖入窗口
            </p>
          </div>
        ) : null}
        {pickerError ? (
          <p className="field-error" role="alert">
            {pickerError}
          </p>
        ) : null}
        {fileDropMessage ? (
          <p className="file-drop-status" role="status">
            {fileDropMessage}
          </p>
        ) : null}
        {fileDropError ? (
          <p className="field-error" role="alert">
            {fileDropError}
          </p>
        ) : null}
      </>
    ) : null;
  // 空态首页（`variant="hero"`）把快速收入常驻在搜索框正下方，不再需要「＋」弹层。
  const captureResident =
    !isQuick && variant === "hero" && capturePanel !== null;

  useEffect(() => {
    onPopoverOpenChange?.(captureOpen || filterOpen);
  }, [captureOpen, filterOpen, onPopoverOpenChange]);

  useEffect(() => {
    if (closePopoverSignal !== undefined) {
      setCaptureOpen(false);
      setFilterOpen(false);
    }
  }, [closePopoverSignal]);

  // 常驻态没有收入弹层：从吸顶态回到空态首页时收起可能仍开着的弹层，
  // 免得 ESC / Tab 仍被弹层逻辑拦截。
  useEffect(() => {
    if (captureResident) {
      setCaptureOpen(false);
    }
  }, [captureResident]);

  useEffect(() => {
    if (!captureOpen && !filterOpen) {
      return;
    }
    const handlePointerDown = (event: MouseEvent) => {
      if (
        containerRef.current &&
        !containerRef.current.contains(event.target as Node)
      ) {
        setCaptureOpen(false);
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
        setCaptureOpen(false);
        setFilterOpen(false);
      }
    };
    window.addEventListener("mousedown", handlePointerDown);
    window.addEventListener("keydown", handleKey, true);
    return () => {
      window.removeEventListener("mousedown", handlePointerDown);
      window.removeEventListener("keydown", handleKey, true);
    };
  }, [captureOpen, filterOpen]);

  const activeFilterCount =
    (categoryFilter ? 1 : 0) +
    tagFilters.length +
    (formatFilter ? 1 : 0) +
    (searchMode !== "hybrid" ? 1 : 0);

  const handleSubmit = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (!query.trim()) {
      return;
    }
    setCaptureOpen(false);
    setFilterOpen(false);
    onSubmitAgent();
  };

  const handleKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    // 保护中文输入法选词回车，不提前触发 Agent。
    if (event.nativeEvent.isComposing || event.keyCode === 229) {
      return;
    }
    if (isQuick && event.key === "Escape") {
      // 阻止 WebView2 对 <input type="search"> 原生按 ESC 清空输入，交给浮窗统一关闭逻辑。
      event.preventDefault();
      return;
    }
    if (
      event.key === "Tab" &&
      !event.shiftKey &&
      !event.ctrlKey &&
      !event.altKey &&
      !event.metaKey &&
      !captureOpen &&
      !filterOpen &&
      onFocusResults
    ) {
      // 有可聚焦的搜索结果时 Tab 直接进入结果区；无结果或弹层展开时保持原生顺序。
      // 输入法合成态已在函数开头提前返回，候选翻页用的 Tab 不会被抢。
      if (onFocusResults()) {
        event.preventDefault();
      }
      return;
    }
    if (event.key === "Enter" && query.trim()) {
      event.preventDefault();
      setCaptureOpen(false);
      setFilterOpen(false);
      onSubmitAgent();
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

  return (
    <>
      <div
        ref={containerRef}
        className={`search-hero-wrap is-${variant}${isQuick ? " is-quick" : ""}`}
      >
        <form
          className="search-hero-pill"
          role="search"
          aria-label={isQuick ? "快速搜索框" : "主搜索框"}
          onSubmit={handleSubmit}
        >
          {isQuick ? (
            <span className="quick-search-brand" aria-hidden="true">
              <BrandMark size={28} surface="app" />
            </span>
          ) : (
            <>
              {captureResident ? null : (
                <button
                  type="button"
                  className={`search-pill-icon-btn${captureOpen ? " is-active" : ""}`}
                  aria-label="快速收入"
                  aria-expanded={captureOpen}
                  title="快速收入文本、密码或本机文件"
                  onClick={() => {
                    setCaptureOpen((open) => !open);
                    setFilterOpen(false);
                  }}
                >
                  <span aria-hidden="true">＋</span>
                </button>
              )}

              <span className="search-pill-magnifier" aria-hidden="true">
                <svg
                  viewBox="0 0 24 24"
                  width="18"
                  height="18"
                  fill="none"
                  stroke="currentColor"
                  strokeWidth="1.9"
                  strokeLinecap="round"
                  strokeLinejoin="round"
                >
                  <circle cx="11" cy="11" r="6.5" />
                  <path d="m16 16 4.2 4.2" />
                </svg>
              </span>
            </>
          )}

          <label className="sr-only" htmlFor="search-hero-input">
            搜索本地信息或按 Enter 问 Agent
          </label>
          <input
            ref={inputRef}
            id="search-hero-input"
            type="search"
            className="search-hero-input"
            autoComplete="off"
            placeholder="搜索本地笔记、文档、图片、密码描述… 按 Enter 交给 Agent 深度推荐"
            value={query}
            onChange={(event) => onQueryChange(event.target.value)}
            onKeyDown={handleKeyDown}
          />

          {query ? (
            <button
              type="button"
              className="search-pill-clear"
              aria-label="清除搜索"
              title="清除搜索"
              onClick={onClearQuery}
            >
              ×
            </button>
          ) : null}

          <button
            type="button"
            className={`search-pill-filter-btn${filterOpen || activeFilterCount > 0 ? " is-active" : ""}`}
            aria-label="检索模式与筛选"
            aria-expanded={filterOpen}
            title="切换混合/文本/语义模式或按分类、格式、标签筛选"
            onClick={() => {
              setFilterOpen((open) => !open);
              setCaptureOpen(false);
            }}
          >
            <span>
              {SEARCH_MODES.find((item) => item.id === searchMode)?.label ?? "混合"}
            </span>
            {activeFilterCount > 0 ? (
              <span className="search-filter-count">{activeFilterCount}</span>
            ) : null}
          </button>

          <button
            type="submit"
            className="search-pill-submit"
            disabled={!query.trim() || agentPending}
            title="按 Enter 发送给 Agent 思考并给出新推荐"
          >
            {agentPending ? "思考中…" : "↵ 问 Agent"}
          </button>
        </form>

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

        {!captureResident && captureOpen && capturePanel ? (
          <section
            className="search-popover search-capture-popover"
            aria-label="快速收入面板"
          >
            {capturePanel}
          </section>
        ) : null}

        {filterOpen ? (
          <section
            className="search-popover search-filter-popover"
            aria-label="检索模式与筛选面板"
          >
            <div className="filter-group">
              <span className="filter-group-label">检索通道</span>
              <div className="filter-mode-row" role="group" aria-label="检索模式">
                {SEARCH_MODES.map((mode) => (
                  <button
                    key={mode.id}
                    type="button"
                    className={`filter-pill${searchMode === mode.id ? " is-active" : ""}`}
                    aria-pressed={searchMode === mode.id}
                    title={mode.hint}
                    onClick={() => onSearchModeChange(mode.id)}
                  >
                    {mode.label}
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

      {captureResident ? (
        <section className="search-capture-resident" aria-label="快速收入面板">
          {capturePanel}
        </section>
      ) : null}
    </>
  );
}
