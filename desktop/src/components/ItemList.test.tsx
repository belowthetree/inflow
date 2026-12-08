import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import type { LibraryItem } from "../bridge/types";
import type { ReanalyzeItemAction } from "../hooks/useItemReanalyze";
import { ItemList } from "./ItemList";

function makeItem(
  id: string,
  title: string,
  overrides: Partial<LibraryItem> = {},
): LibraryItem {
  return {
    id,
    title,
    primaryType: "note",
    content: `${title} 的正文`,
    tags: [],
    source: { kind: "text", label: "测试" },
    securityLevel: "normal",
    cloudPolicy: "local_only",
    hasSecret: false,
    saveMode: "inline",
    createdAt: "2026-12-01T10:00:00.000Z",
    updatedAt: "2026-12-01T10:00:00.000Z",
    revision: 1,
    ...overrides,
  };
}

interface ListOptions {
  items?: LibraryItem[];
  selectedId?: string | null;
  listState?: "loading" | "ready" | "error";
  loadedOnce?: boolean;
  listError?: string | null;
  query?: string;
  onSelect?: (id: string) => void;
  onDelete?: (id: string) => Promise<void>;
  onReanalyze?: ReanalyzeItemAction;
  onClearSearch?: () => void;
  onRetry?: () => void;
  emptyTitle?: string;
  emptyDescription?: string;
}

function renderList(options: ListOptions = {}) {
  const props = {
    items: options.items ?? [],
    selectedId: options.selectedId ?? null,
    listState: options.listState ?? "ready",
    loadedOnce: options.loadedOnce ?? true,
    listError: options.listError ?? null,
    query: options.query ?? "",
    onSelect: options.onSelect ?? vi.fn(),
    onDelete: options.onDelete ?? vi.fn(async () => undefined),
    onReanalyze: options.onReanalyze,
    onClearSearch: options.onClearSearch ?? vi.fn(),
    onRetry: options.onRetry ?? vi.fn(),
    emptyTitle: options.emptyTitle,
    emptyDescription: options.emptyDescription,
  };
  return render(<ItemList {...props} />);
}

describe("ItemList", () => {
  it("卡片补充类别与格式展示，同时保留类型 aria 标签与兄弟删除按钮", () => {
    const item = makeItem("item-1", "悬浮球交互草案", {
      category: "产品与研发",
      format: "markdown",
    });
    renderList({ items: [item], selectedId: item.id });

    const card = screen.getByRole("button", {
      name: "笔记：悬浮球交互草案",
    });
    expect(card).toHaveAttribute("aria-pressed", "true");

    const listItem = card.closest("li") as HTMLElement;
    expect(within(listItem).getByText("产品与研发")).toBeInTheDocument();
    expect(within(listItem).getByText("Markdown")).toBeInTheDocument();

    const deleteButton = screen.getByRole("button", {
      name: "删除条目：悬浮球交互草案",
    });
    // 删除按钮必须是卡片主体的兄弟节点，不能嵌套按钮。
    expect(deleteButton.parentElement).toBe(card.parentElement);
    expect(within(card).queryByRole("button")).not.toBeInTheDocument();
  });

  it("没有类别与格式时不渲染空的元信息行", () => {
    const item = makeItem("item-1", "普通笔记");
    renderList({ items: [item] });

    const card = screen.getByRole("button", { name: "笔记：普通笔记" });
    const listItem = card.closest("li") as HTMLElement;
    expect(listItem.querySelector(".item-card-meta")).toBeNull();
  });

  it("删除确认区保留既有 aria 文案与单一确认态", async () => {
    const user = userEvent.setup();
    const onDelete = vi.fn(async () => undefined);
    const items = [makeItem("item-1", "条目一"), makeItem("item-2", "条目二")];
    renderList({ items, selectedId: "item-1", onDelete });

    await user.click(screen.getByRole("button", { name: "删除条目：条目二" }));
    expect(screen.getByText("确认删除该条目？")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "删除条目：条目一" }));
    expect(screen.getAllByText("确认删除该条目？")).toHaveLength(1);
    expect(
      screen.getByRole("button", { name: "确认删除：条目一" }),
    ).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "取消" }));
    expect(screen.queryByText("确认删除该条目？")).not.toBeInTheDocument();
    expect(onDelete).not.toHaveBeenCalled();
  });

  it("分类范围空态可覆盖默认信息库空态", () => {
    renderList({
      items: [],
      emptyTitle: "“产品与研发”下还没有条目",
      emptyDescription: "选择全部分类，或改用关键词搜索其他类别。",
    });

    expect(
      screen.getByText("“产品与研发”下还没有条目"),
    ).toBeInTheDocument();
    expect(
      screen.getByText("选择全部分类，或改用关键词搜索其他类别。"),
    ).toBeInTheDocument();
    expect(screen.queryByText("信息库还是空的")).not.toBeInTheDocument();
  });

  it("关键词无结果时提供清除搜索操作", async () => {
    const user = userEvent.setup();
    const onClearSearch = vi.fn();
    renderList({ items: [], query: "悬浮球", onClearSearch });

    expect(screen.getByText("没有匹配的条目")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "清除搜索" }));
    expect(onClearSearch).toHaveBeenCalledTimes(1);
  });

  it("密码条目显示锁形标记，卡片文本不含明文", () => {
    const plaintext = "hunter2-should-never-render";
    const secretItem = makeItem("secret-1", "银行登录", {
      hasSecret: true,
      content: "银行登录的描述",
    });
    renderList({ items: [secretItem] });

    const card = screen.getByRole("button", { name: "笔记：银行登录" });
    const listItem = card.closest("li") as HTMLElement;

    // 可见锁形标记带稳定 aria-label；明文从不出现在卡片（条目本身也没有它）。
    expect(within(listItem).getByLabelText("含密码")).toBeInTheDocument();
    expect(listItem.textContent).not.toContain(plaintext);
    expect(screen.queryByText(plaintext)).not.toBeInTheDocument();
  });

  it("普通条目没有锁形标记", () => {
    const item = makeItem("item-1", "普通笔记");
    renderList({ items: [item] });

    const card = screen.getByRole("button", { name: "笔记：普通笔记" });
    const listItem = card.closest("li") as HTMLElement;
    expect(within(listItem).queryByLabelText("含密码")).not.toBeInTheDocument();
  });

  it("提供 onReanalyze 时渲染兄弟重分析按钮，触发回调并展示成功与失败反馈", async () => {
    const user = userEvent.setup();
    const onSelect = vi.fn();
    const onReanalyze = vi
      .fn()
      .mockResolvedValueOnce({
        item: makeItem("item-1", "研发周报"),
        jobId: "job-1",
        jobType: "process_pipeline",
        alreadyActive: false,
      })
      .mockRejectedValueOnce(new Error("核心任务队列繁忙"));
    const items = [makeItem("item-1", "研发周报"), makeItem("item-2", "设计复盘")];
    renderList({ items, onSelect, onReanalyze });

    const card = screen.getByRole("button", { name: "笔记：研发周报" });
    const reanalyzeBtn = screen.getByRole("button", {
      name: "重新分析：研发周报",
    });
    expect(reanalyzeBtn.parentElement).toBe(card.parentElement);
    expect(within(card).queryByRole("button")).not.toBeInTheDocument();

    await user.click(reanalyzeBtn);
    expect(onReanalyze).toHaveBeenCalledWith("item-1");
    expect(onSelect).not.toHaveBeenCalled();
    expect(await screen.findByText("已加入分析")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "重新分析：设计复盘" }));
    expect(onReanalyze).toHaveBeenCalledWith("item-2");
    expect(await screen.findByRole("alert")).toHaveTextContent("核心任务队列繁忙");
  });
});
