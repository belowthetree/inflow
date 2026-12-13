import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import { DesktopBridgeError } from "../bridge/DesktopBridge";
import type {
  ItemRelationSummary,
  LibraryItem,
  NarrativeSummary,
} from "../bridge/types";
import { ItemDetail } from "./ItemDetail";

function item(overrides: Partial<LibraryItem> = {}): LibraryItem {
  return {
    id: "item-1",
    title: "测试条目",
    primaryType: "note",
    content: "正文",
    tags: [],
    source: { kind: "text", label: "手动输入", location: "inline:item-1" },
    securityLevel: "normal",
    cloudPolicy: "local_only",
    hasSecret: false,
    saveMode: "inline",
    createdAt: "2026-11-26T12:00:00.000000+00:00",
    updatedAt: "2026-11-26T12:00:00.000000+00:00",
    revision: 1,
    ...overrides,
  };
}

describe("ItemDetail 来源展示", () => {
  it("文本来源不显示内部 inline 地址", () => {
    render(
      <ItemDetail item={item()} state="ready" error={null} onRetry={() => {}} />,
    );

    expect(screen.queryByText("地址")).not.toBeInTheDocument();
    expect(screen.queryByText(/inline:item-1/)).not.toBeInTheDocument();
  });

  it("文件来源默认折叠本机路径，点击后才展开", async () => {
    const user = userEvent.setup();
    render(
      <ItemDetail
        item={item({
          primaryType: "document",
          cloudPolicy: "local_only",
          saveMode: "managed",
          source: {
            kind: "file",
            label: "report.pdf",
            location: "C:\\docs\\private\\report.pdf",
          },
        })}
        state="ready"
        error={null}
        onRetry={() => {}}
      />,
    );

    const summary = screen.getByText("显示本机路径");
    const details = summary.closest("details");
    expect(details).not.toHaveAttribute("open");

    await user.click(summary);

    expect(details).toHaveAttribute("open");
    expect(screen.getByText("C:\\docs\\private\\report.pdf")).toBeInTheDocument();
  });

  it("URL 来源显示完整地址", () => {
    render(
      <ItemDetail
        item={item({
          primaryType: "webpage",
          source: {
            kind: "url",
            label: "example.com",
            location: "https://example.com/docs",
          },
        })}
        state="ready"
        error={null}
        onRetry={() => {}}
      />,
    );

    expect(
      screen.getByText("https://example.com/docs"),
    ).toBeInTheDocument();
  });

  it("展示核心分类类别与标签", () => {
    render(
      <ItemDetail
        item={item({
          primaryType: "document",
          category: "文档",
          tags: ["PDF", "报告"],
          format: "pdf",
        })}
        state="ready"
        error={null}
        onRetry={() => {}}
      />,
    );

    // 类别同时出现在顶部类型徽标和详情元信息中。
    expect(screen.getAllByText("文档")).toHaveLength(2);
    expect(screen.getByText("PDF")).toHaveClass("detail-format");
    expect(screen.getByRole("list", { name: "标签" })).toHaveTextContent(
      "#PDF",
    );
    expect(screen.getByRole("list", { name: "标签" })).toHaveTextContent(
      "#报告",
    );
  });
});

function relation(
  overrides: Partial<ItemRelationSummary> = {},
): ItemRelationSummary {
  return {
    relationId: "rel-1",
    otherItemId: "item-2",
    otherTitle: "架构取舍",
    kind: "shared_tags",
    score: 0.42,
    sharedCategory: "架构",
    sharedTags: ["设计", "方案"],
    semanticSimilarity: 0.82,
    ...overrides,
  };
}

function narrative(
  overrides: Partial<NarrativeSummary> = {},
): NarrativeSummary {
  return {
    id: "narrative-1",
    title: "架构取舍的来龙去脉",
    purposeKey: "architecture_review",
    purpose: "用于讨论职责边界。",
    summary: "两条信息记录了同一个架构决策。",
    status: "active",
    origin: "pipeline",
    algorithmVersion: 1,
    revision: 2,
    itemIds: ["item-1", "item-2"],
    createdAt: "2026-11-26T12:00:00.000000+00:00",
    updatedAt: "2026-11-26T12:00:00.000000+00:00",
    ...overrides,
  };
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((done) => {
    resolve = done;
  });
  return { promise, resolve };
}

describe("ItemDetail 关联信息", () => {
  it("展示分数、共享分类 / 标签与语义相似度，整条可点击打开对端", async () => {
    const user = userEvent.setup();
    const onOpenItem = vi.fn();
    render(
      <ItemDetail
        item={item()}
        state="ready"
        error={null}
        onRetry={() => {}}
        relations={[
          relation(),
          relation({
            relationId: "rel-2",
            otherItemId: "item-3",
            otherTitle: null,
            score: 0.3,
            sharedCategory: null,
            sharedTags: [],
            semanticSimilarity: null,
          }),
        ]}
        relationsState="ready"
        relationsError={null}
        onRetryRelations={() => {}}
        onOpenItem={onOpenItem}
      />,
    );

    expect(
      screen.getByRole("heading", { name: "关联信息" }),
    ).toBeInTheDocument();
    const first = screen.getByRole("button", { name: /架构取舍/ });
    expect(first).toHaveTextContent("0.42");
    expect(first).toHaveTextContent("共享分类 架构");
    expect(first).toHaveTextContent("共享标签 设计、方案");
    expect(first).toHaveTextContent("语义 0.82");
    // 对端标题缺失时显示占位文案，没有语义相似度时不编造一行。
    expect(screen.getByText("已删除的条目")).toBeInTheDocument();
    const second = screen.getByRole("button", { name: /已删除的条目/ });
    expect(second).toHaveTextContent("0.30");
    expect(second).not.toHaveTextContent("语义");

    await user.click(first);
    expect(onOpenItem).toHaveBeenCalledWith("item-2");
  });

  it("没有 onOpenItem 时只展示、不提供按钮", () => {
    render(
      <ItemDetail
        item={item()}
        state="ready"
        error={null}
        onRetry={() => {}}
        relations={[relation()]}
        relationsState="ready"
        relationsError={null}
      />,
    );

    expect(screen.getByText("架构取舍")).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: /架构取舍/ }),
    ).not.toBeInTheDocument();
  });

  it("读取中、读取失败与空数组各有明确状态", async () => {
    const user = userEvent.setup();
    const onRetryRelations = vi.fn();
    const { rerender } = render(
      <ItemDetail
        item={item()}
        state="ready"
        error={null}
        onRetry={() => {}}
        relations={[]}
        relationsState="loading"
        relationsError={null}
        onRetryRelations={onRetryRelations}
      />,
    );
    expect(screen.getByRole("status")).toHaveTextContent("读取关联中…");

    rerender(
      <ItemDetail
        item={item()}
        state="ready"
        error={null}
        onRetry={() => {}}
        relations={[]}
        relationsState="error"
        relationsError="无法读取关联信息。"
        onRetryRelations={onRetryRelations}
      />,
    );
    expect(screen.getByRole("alert")).toHaveTextContent("无法读取关联信息。");
    await user.click(screen.getByRole("button", { name: "重试" }));
    expect(onRetryRelations).toHaveBeenCalledTimes(1);

    rerender(
      <ItemDetail
        item={item()}
        state="ready"
        error={null}
        onRetry={() => {}}
        relations={[]}
        relationsState="ready"
        relationsError={null}
        onRetryRelations={onRetryRelations}
      />,
    );
    expect(screen.getByText("暂无关联")).toBeInTheDocument();
  });
});

describe("ItemDetail 所属叙事", () => {
  it("展示标题、用途与摘要", () => {
    render(
      <ItemDetail
        item={item()}
        state="ready"
        error={null}
        onRetry={() => {}}
        narratives={[narrative()]}
        narrativesState="ready"
        narrativesError={null}
      />,
    );

    expect(
      screen.getByRole("heading", { name: "所属叙事与用途" }),
    ).toBeInTheDocument();
    expect(screen.getByText("架构取舍的来龙去脉")).toBeInTheDocument();
    expect(screen.getByText("用于讨论职责边界。")).toBeInTheDocument();
    expect(
      screen.getByText("两条信息记录了同一个架构决策。"),
    ).toBeInTheDocument();
  });

  it("空数组显示暂无叙事，读取失败可单独重试叙事", async () => {
    const user = userEvent.setup();
    const onRetryNarratives = vi.fn();
    const { rerender } = render(
      <ItemDetail
        item={item()}
        state="ready"
        error={null}
        onRetry={() => {}}
        narratives={[]}
        narrativesState="ready"
        narrativesError={null}
      />,
    );
    expect(screen.getByText("暂无叙事")).toBeInTheDocument();

    rerender(
      <ItemDetail
        item={item()}
        state="ready"
        error={null}
        onRetry={() => {}}
        narratives={[]}
        narrativesState="error"
        narrativesError="无法读取所属叙事。"
        onRetryNarratives={onRetryNarratives}
      />,
    );
    expect(screen.getByRole("alert")).toHaveTextContent("无法读取所属叙事。");
    await user.click(screen.getByRole("button", { name: "重试" }));
    expect(onRetryNarratives).toHaveBeenCalledTimes(1);
  });
});

describe("ItemDetail 分类与标签纠错", () => {
  it("不传新 props 时不渲染关联、叙事与纠错区", () => {
    render(
      <ItemDetail
        item={item()}
        state="ready"
        error={null}
        onRetry={() => {}}
      />,
    );

    expect(
      screen.queryByRole("heading", { name: "关联信息" }),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByRole("heading", { name: "所属叙事与用途" }),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "编辑分类与标签" }),
    ).not.toBeInTheDocument();
  });

  it("editable 但没有 onUpdateItem 时不渲染纠错入口", () => {
    render(
      <ItemDetail
        item={item()}
        state="ready"
        error={null}
        onRetry={() => {}}
        editable
      />,
    );

    expect(
      screen.queryByRole("button", { name: "编辑分类与标签" }),
    ).not.toBeInTheDocument();
  });

  it("展开后保存只提交分类与标签，并以写后条目回调", async () => {
    const user = userEvent.setup();
    const onUpdateItem = vi
      .fn()
      .mockResolvedValue(
        item({ category: "文档", tags: ["PDF", "报告"], revision: 2 }),
      );
    const onItemUpdated = vi.fn();
    render(
      <ItemDetail
        item={item({ category: "旧分类", tags: ["旧"] })}
        state="ready"
        error={null}
        onRetry={() => {}}
        editable
        onUpdateItem={onUpdateItem}
        onItemUpdated={onItemUpdated}
      />,
    );

    await user.click(screen.getByRole("button", { name: "编辑分类与标签" }));
    const category = screen.getByLabelText("分类");
    const tags = screen.getByLabelText("标签（空格分隔）");
    expect(category).toHaveValue("旧分类");
    expect(tags).toHaveValue("旧");

    await user.clear(category);
    await user.type(category, "文档");
    await user.clear(tags);
    await user.type(tags, "PDF 报告 PDF");
    await user.click(screen.getByRole("button", { name: "保存" }));

    await waitFor(() => expect(onUpdateItem).toHaveBeenCalledTimes(1));
    expect(onUpdateItem).toHaveBeenCalledWith({
      itemId: "item-1",
      expectedRevision: 1,
      category: "文档",
      tags: ["PDF", "报告"],
    });
    expect(onItemUpdated).toHaveBeenCalledWith(
      expect.objectContaining({ id: "item-1", revision: 2 }),
    );

    const notice = await screen.findByRole("status");
    expect(notice).toHaveTextContent("已保存，流水线不会再覆盖此分类");
    expect(screen.queryByLabelText("分类")).not.toBeInTheDocument();
  });

  it("空分类提交空字符串，空标签提交空数组", async () => {
    const user = userEvent.setup();
    const onUpdateItem = vi.fn().mockResolvedValue(item({ revision: 2 }));
    render(
      <ItemDetail
        item={item({ category: "旧分类", tags: ["旧"] })}
        state="ready"
        error={null}
        onRetry={() => {}}
        editable
        onUpdateItem={onUpdateItem}
      />,
    );

    await user.click(screen.getByRole("button", { name: "编辑分类与标签" }));
    await user.clear(screen.getByLabelText("分类"));
    await user.clear(screen.getByLabelText("标签（空格分隔）"));
    await user.click(screen.getByRole("button", { name: "保存" }));

    await waitFor(() => expect(onUpdateItem).toHaveBeenCalledTimes(1));
    expect(onUpdateItem).toHaveBeenCalledWith({
      itemId: "item-1",
      expectedRevision: 1,
      category: "",
      tags: [],
    });
  });

  it("revision_conflict 提示已重新读取并让上层重读详情", async () => {
    const user = userEvent.setup();
    const onRetry = vi.fn();
    const onItemUpdated = vi.fn();
    const onUpdateItem = vi.fn().mockRejectedValue(
      new DesktopBridgeError("条目的修订版本已过期。", "revision_conflict"),
    );
    render(
      <ItemDetail
        item={item()}
        state="ready"
        error={null}
        onRetry={onRetry}
        editable
        onUpdateItem={onUpdateItem}
        onItemUpdated={onItemUpdated}
      />,
    );

    await user.click(screen.getByRole("button", { name: "编辑分类与标签" }));
    await user.type(screen.getByLabelText("分类"), "新分类");
    await user.click(screen.getByRole("button", { name: "保存" }));

    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("条目已被更新，已重新读取，请重试");
    expect(onRetry).toHaveBeenCalledTimes(1);
    expect(onItemUpdated).not.toHaveBeenCalled();
    // 不伪造成功，仍停在编辑态。
    expect(screen.getByLabelText("分类")).toHaveValue("新分类");
    expect(
      screen.queryByText("已保存，流水线不会再覆盖此分类"),
    ).not.toBeInTheDocument();
  });

  it("validation_error 显示字段级真实错误并保留草稿", async () => {
    const user = userEvent.setup();
    const onUpdateItem = vi
      .fn()
      .mockRejectedValue(
        new DesktopBridgeError("分类不能超过 40 个字符。", "validation_error"),
      );
    const onItemUpdated = vi.fn();
    render(
      <ItemDetail
        item={item()}
        state="ready"
        error={null}
        onRetry={() => {}}
        editable
        onUpdateItem={onUpdateItem}
        onItemUpdated={onItemUpdated}
      />,
    );

    await user.click(screen.getByRole("button", { name: "编辑分类与标签" }));
    await user.type(screen.getByLabelText("分类"), "新分类");
    await user.click(screen.getByRole("button", { name: "保存" }));

    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("分类不能超过 40 个字符。");
    expect(onItemUpdated).not.toHaveBeenCalled();
    expect(screen.getByLabelText("分类")).toHaveValue("新分类");
    expect(screen.getByRole("button", { name: "保存" })).toBeEnabled();
  });

  it("保存中禁用输入与按钮", async () => {
    const user = userEvent.setup();
    const pending = deferred<LibraryItem>();
    const onUpdateItem = vi.fn().mockReturnValue(pending.promise);
    render(
      <ItemDetail
        item={item()}
        state="ready"
        error={null}
        onRetry={() => {}}
        editable
        onUpdateItem={onUpdateItem}
      />,
    );

    await user.click(screen.getByRole("button", { name: "编辑分类与标签" }));
    await user.type(screen.getByLabelText("分类"), "文档");
    await user.click(screen.getByRole("button", { name: "保存" }));

    expect(screen.getByLabelText("分类")).toBeDisabled();
    expect(screen.getByLabelText("标签（空格分隔）")).toBeDisabled();
    expect(screen.getByRole("button", { name: "保存中…" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "取消" })).toBeDisabled();

    await act(async () => {
      pending.resolve(item({ revision: 2 }));
    });
    await waitFor(() =>
      expect(screen.queryByLabelText("分类")).not.toBeInTheDocument(),
    );
  });

  it("切换条目时退出编辑态并丢弃草稿", async () => {
    const user = userEvent.setup();
    const onUpdateItem = vi.fn().mockResolvedValue(item({ revision: 2 }));
    const { rerender } = render(
      <ItemDetail
        item={item()}
        state="ready"
        error={null}
        onRetry={() => {}}
        editable
        onUpdateItem={onUpdateItem}
      />,
    );

    await user.click(screen.getByRole("button", { name: "编辑分类与标签" }));
    await user.type(screen.getByLabelText("分类"), "上一条的草稿");
    expect(screen.getByLabelText("分类")).toHaveValue("上一条的草稿");

    rerender(
      <ItemDetail
        item={item({ id: "item-2", title: "另一个条目", category: "另一分类" })}
        state="ready"
        error={null}
        onRetry={() => {}}
        editable
        onUpdateItem={onUpdateItem}
      />,
    );

    expect(screen.queryByLabelText("分类")).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "编辑分类与标签" }));
    expect(screen.getByLabelText("分类")).toHaveValue("另一分类");
  });
});

const SECRET_TEXT = "pw-9f2c-very-secret";

const originalClipboard = Object.getOwnPropertyDescriptor(
  navigator,
  "clipboard",
);

function stubClipboard(writeText: (text: string) => Promise<void>) {
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: { writeText },
  });
}

afterEach(() => {
  vi.useRealTimers();
  if (originalClipboard) {
    Object.defineProperty(navigator, "clipboard", originalClipboard);
  } else {
    Reflect.deleteProperty(navigator, "clipboard");
  }
});

describe("ItemDetail 密码显示", () => {
  it("hasSecret 为 false 时不显示密码入口", () => {
    render(
      <ItemDetail
        item={item({ hasSecret: false })}
        state="ready"
        error={null}
        onRetry={() => {}}
        onRevealSecret={vi.fn(async () => ({ secret: SECRET_TEXT }))}
      />,
    );

    expect(
      screen.queryByRole("button", { name: "显示密码" }),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByRole("heading", { name: "密码" }),
    ).not.toBeInTheDocument();
  });

  it("点击显示密码后出现明文与复制，复制写入剪贴板", async () => {
    const user = userEvent.setup();
    const writeText = vi.fn(async (_text: string) => {});
    stubClipboard(writeText);
    const onRevealSecret = vi.fn(async () => ({ secret: SECRET_TEXT }));
    render(
      <ItemDetail
        item={item({ hasSecret: true })}
        state="ready"
        error={null}
        onRetry={() => {}}
        onRevealSecret={onRevealSecret}
      />,
    );

    expect(screen.queryByText(SECRET_TEXT)).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "显示密码" }));

    expect(await screen.findByText(SECRET_TEXT)).toBeInTheDocument();
    expect(onRevealSecret).toHaveBeenCalledWith("item-1");
    await user.click(screen.getByRole("button", { name: "复制" }));
    expect(writeText).toHaveBeenCalledWith(SECRET_TEXT);
    expect(await screen.findByRole("status")).toHaveTextContent(
      "已复制到剪贴板",
    );
  });

  it("剪贴板不可用时给出可见提示，明文仍显示", async () => {
    const user = userEvent.setup();
    Reflect.deleteProperty(navigator, "clipboard");
    render(
      <ItemDetail
        item={item({ hasSecret: true })}
        state="ready"
        error={null}
        onRetry={() => {}}
        onRevealSecret={vi.fn(async () => ({ secret: SECRET_TEXT }))}
      />,
    );

    await user.click(screen.getByRole("button", { name: "显示密码" }));
    expect(await screen.findByText(SECRET_TEXT)).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "复制" }));

    expect(await screen.findByRole("alert")).toHaveTextContent(
      "无法访问剪贴板，请手动选择并复制。",
    );
    expect(screen.getByText(SECRET_TEXT)).toBeInTheDocument();
  });

  it("30 秒后自动隐藏明文并清掉定时器", async () => {
    vi.useFakeTimers();
    render(
      <ItemDetail
        item={item({ hasSecret: true })}
        state="ready"
        error={null}
        onRetry={() => {}}
        onRevealSecret={vi.fn(async () => ({ secret: SECRET_TEXT }))}
      />,
    );

    // 用 fireEvent 而不是 userEvent：后者自带延时也会被假定时器接管。
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "显示密码" }));
    });
    expect(screen.getByText(SECRET_TEXT)).toBeInTheDocument();
    expect(vi.getTimerCount()).toBe(1);

    act(() => {
      vi.advanceTimersByTime(29_999);
    });
    expect(screen.getByText(SECRET_TEXT)).toBeInTheDocument();

    act(() => {
      vi.advanceTimersByTime(1);
    });
    expect(screen.queryByText(SECRET_TEXT)).not.toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "显示密码" }),
    ).toBeInTheDocument();
    expect(vi.getTimerCount()).toBe(0);
  });

  it("切换条目后明文消失，自动隐藏定时器被清理", async () => {
    vi.useFakeTimers();
    const onRevealSecret = vi.fn(async () => ({ secret: SECRET_TEXT }));
    const { rerender, unmount } = render(
      <ItemDetail
        item={item({ hasSecret: true })}
        state="ready"
        error={null}
        onRetry={() => {}}
        onRevealSecret={onRevealSecret}
      />,
    );

    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "显示密码" }));
    });
    expect(screen.getByText(SECRET_TEXT)).toBeInTheDocument();
    expect(vi.getTimerCount()).toBe(1);

    rerender(
      <ItemDetail
        item={item({ id: "item-2", title: "另一个条目", hasSecret: true })}
        state="ready"
        error={null}
        onRetry={() => {}}
        onRevealSecret={onRevealSecret}
      />,
    );
    expect(screen.queryByText(SECRET_TEXT)).not.toBeInTheDocument();
    // 切换条目时旧定时器被清掉，不会在 30 秒后操作新条目的状态。
    expect(vi.getTimerCount()).toBe(0);

    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "显示密码" }));
    });
    expect(screen.getByText(SECRET_TEXT)).toBeInTheDocument();
    expect(vi.getTimerCount()).toBe(1);

    // 关闭详情（卸载）后明文与定时器都不再存在。
    unmount();
    expect(vi.getTimerCount()).toBe(0);
  });

  it("明文不写 localStorage、console，也不进入任何 DOM 属性", async () => {
    const user = userEvent.setup();
    localStorage.clear();
    const consoleSpies = (
      ["log", "info", "warn", "error", "debug"] as const
    ).map((method) => vi.spyOn(console, method).mockImplementation(() => {}));
    render(
      <ItemDetail
        item={item({ hasSecret: true })}
        state="ready"
        error={null}
        onRetry={() => {}}
        onRevealSecret={vi.fn(async () => ({ secret: SECRET_TEXT }))}
      />,
    );

    await user.click(screen.getByRole("button", { name: "显示密码" }));
    expect(await screen.findByText(SECRET_TEXT)).toBeInTheDocument();

    expect(localStorage.length).toBe(0);
    for (const spy of consoleSpies) {
      const leaked = spy.mock.calls.some((args) =>
        args.some((argument) => String(argument).includes(SECRET_TEXT)),
      );
      expect(leaked).toBe(false);
    }
    for (const element of document.querySelectorAll("*")) {
      for (const attribute of Array.from(element.attributes)) {
        expect(attribute.value).not.toContain(SECRET_TEXT);
      }
    }
  });

  it.each([
    ["no_secret", "这条记录没有保存密码"],
    ["decrypt_failed", "密码解密失败，数据可能被改动"],
    ["key_unavailable", "本机保险箱密钥不可用"],
  ])(
    "secret_store_error(%s) 显示可读文案",
    async (reason, expected) => {
      const user = userEvent.setup();
      render(
        <ItemDetail
          item={item({ hasSecret: true })}
          state="ready"
          error={null}
          onRetry={() => {}}
          onRevealSecret={vi.fn(async () => {
            throw new DesktopBridgeError(
              "核心返回的原始消息",
              "secret_store_error",
              { reason },
            );
          })}
        />,
      );

      await user.click(screen.getByRole("button", { name: "显示密码" }));
      expect(await screen.findByRole("alert")).toHaveTextContent(expected);
      expect(
        screen.queryByRole("button", { name: "复制" }),
      ).not.toBeInTheDocument();
    },
  );

  it("未知原因回退到 describeError 的错误原文", async () => {
    const user = userEvent.setup();
    render(
      <ItemDetail
        item={item({ hasSecret: true })}
        state="ready"
        error={null}
        onRetry={() => {}}
        onRevealSecret={vi.fn(async () => {
          throw new DesktopBridgeError(
            "保险箱暂时不可用。",
            "secret_store_error",
            { reason: "other" },
          );
        })}
      />,
    );

    await user.click(screen.getByRole("button", { name: "显示密码" }));
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "保险箱暂时不可用。",
    );
  });
});

describe("ItemDetail 云策略", () => {
  it("显示当前策略，normal 条目可切换为 cloud_allowed 并回填", async () => {
    const user = userEvent.setup();
    const updated = item({ cloudPolicy: "cloud_allowed", revision: 2 });
    const onUpdateItem = vi.fn(async () => updated);
    const onItemUpdated = vi.fn();
    const { rerender } = render(
      <ItemDetail
        item={item()}
        state="ready"
        error={null}
        onRetry={() => {}}
        editable
        onUpdateItem={onUpdateItem}
        onItemUpdated={onItemUpdated}
      />,
    );

    expect(screen.getByTestId("cloud-policy-current")).toHaveTextContent(
      "本地处理",
    );
    const toggle = screen.getByRole("checkbox", {
      name: "允许云端模型处理这条内容",
    });
    expect(toggle).not.toBeChecked();

    await user.click(toggle);

    await waitFor(() =>
      expect(onUpdateItem).toHaveBeenCalledWith({
        itemId: "item-1",
        expectedRevision: 1,
        cloudPolicy: "cloud_allowed",
      }),
    );
    expect(onItemUpdated).toHaveBeenCalledWith(updated);
    expect(toggle).toBeChecked();
    expect(await screen.findByRole("status")).toHaveTextContent(
      "已保存云策略",
    );

    // 回填：上层把核心写后条目传回详情，当前策略随之更新。
    rerender(
      <ItemDetail
        item={updated}
        state="ready"
        error={null}
        onRetry={() => {}}
        editable
        onUpdateItem={onUpdateItem}
        onItemUpdated={onItemUpdated}
      />,
    );
    expect(screen.getByTestId("cloud-policy-current")).toHaveTextContent(
      "允许云端模型处理",
    );
  });

  it("private 条目控件禁用并说明只能在本地处理", () => {
    const onUpdateItem = vi.fn();
    render(
      <ItemDetail
        item={item({ securityLevel: "private" })}
        state="ready"
        error={null}
        onRetry={() => {}}
        editable
        onUpdateItem={onUpdateItem}
      />,
    );

    const toggle = screen.getByRole("checkbox", {
      name: "允许云端模型处理这条内容",
    });
    expect(toggle).toBeDisabled();
    expect(screen.getByText("私密条目只能在本地处理")).toBeInTheDocument();
    expect(onUpdateItem).not.toHaveBeenCalled();
  });

  it("密码条目（normal）允许切换描述的云策略并说明密码本体绝不上传", async () => {
    const user = userEvent.setup();
    const updated = item({
      hasSecret: true,
      securityLevel: "normal",
      cloudPolicy: "local_only",
      revision: 2,
    });
    const onUpdateItem = vi.fn(async () => updated);
    const onItemUpdated = vi.fn();
    render(
      <ItemDetail
        item={item({
          hasSecret: true,
          securityLevel: "normal",
          cloudPolicy: "cloud_allowed",
        })}
        state="ready"
        error={null}
        onRetry={() => {}}
        editable
        onUpdateItem={onUpdateItem}
        onItemUpdated={onItemUpdated}
      />,
    );

    const toggle = screen.getByRole("checkbox", {
      name: "允许云端模型处理这条描述",
    });
    expect(toggle).toBeEnabled();
    expect(toggle).toBeChecked();
    expect(
      screen.getByText(
        "云策略仅作用于描述文本；密码本体始终只在本机加密解密，绝不上传。",
      ),
    ).toBeInTheDocument();

    await user.click(toggle);
    expect(onUpdateItem).toHaveBeenCalledWith({
      itemId: "item-1",
      expectedRevision: 1,
      cloudPolicy: "local_only",
    });
    expect(onItemUpdated).toHaveBeenCalledWith(updated);
  });

  it("revision_conflict 保留选择并提示重试", async () => {
    const user = userEvent.setup();
    const onRetry = vi.fn();
    const onUpdateItem = vi.fn(async () => {
      throw new DesktopBridgeError("条目的修订版本已过期。", "revision_conflict");
    });
    render(
      <ItemDetail
        item={item()}
        state="ready"
        error={null}
        onRetry={onRetry}
        editable
        onUpdateItem={onUpdateItem}
      />,
    );

    const toggle = screen.getByRole("checkbox", {
      name: "允许云端模型处理这条内容",
    });
    await user.click(toggle);

    expect(await screen.findByRole("alert")).toHaveTextContent(
      "条目已被更新，已重新读取，请重试",
    );
    expect(onRetry).toHaveBeenCalledTimes(1);
    // 草稿（用户选择）保留，控件恢复可点，未伪造成功。
    expect(toggle).toBeChecked();
    expect(toggle).toBeEnabled();
    expect(screen.queryByText("已保存云策略")).not.toBeInTheDocument();
  });

  it("其他保存失败回退到原策略并显示真实错误", async () => {
    const user = userEvent.setup();
    const onUpdateItem = vi.fn(async () => {
      throw new DesktopBridgeError("云策略暂不可修改。", "core_error");
    });
    render(
      <ItemDetail
        item={item()}
        state="ready"
        error={null}
        onRetry={() => {}}
        editable
        onUpdateItem={onUpdateItem}
      />,
    );

    const toggle = screen.getByRole("checkbox", {
      name: "允许云端模型处理这条内容",
    });
    await user.click(toggle);

    expect(await screen.findByRole("alert")).toHaveTextContent(
      "云策略暂不可修改。",
    );
    expect(toggle).not.toBeChecked();
  });
});

describe("ItemDetail 外部变动监控", () => {
  it("展示监控状态徽标并允许单独切换单条目监控模式", async () => {
    const user = userEvent.setup();
    const initial = item({
      saveMode: "managed",
      source: { kind: "file", label: "spec.md", location: "E:\\docs\\spec.md" },
      watchStatus: {
        watchMode: "inherit",
        status: "active",
        driveKind: "fixed",
        effectiveEnabled: false,
      },
    });
    const updated = item({
      ...initial,
      watchStatus: {
        watchMode: "enabled",
        status: "active",
        driveKind: "fixed",
        effectiveEnabled: true,
      },
    });
    const onSetItemWatchMode = vi.fn(async () => updated);
    const onItemUpdated = vi.fn();

    render(
      <ItemDetail
        item={initial}
        state="ready"
        error={null}
        onRetry={() => {}}
        editable
        onSetItemWatchMode={onSetItemWatchMode}
        onItemUpdated={onItemUpdated}
      />,
    );

    expect(screen.getByTestId("detail-watch-status")).toHaveTextContent(
      "未启用监控",
    );
    await user.selectOptions(
      screen.getByTestId("detail-watch-mode-select"),
      "enabled",
    );
    await waitFor(() => {
      expect(onSetItemWatchMode).toHaveBeenCalledWith({
        itemId: "item-1",
        watchMode: "enabled",
      });
    });
    expect(onItemUpdated).toHaveBeenCalledWith(updated);
  });

  it("非密码条目的 linkedWebpages 在详情中展示为子项并支持打开子详情、跳转和复制，密码条目隐藏", async () => {
    const user = userEvent.setup();
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(window.navigator, "clipboard", {
      value: { writeText },
      configurable: true,
    });
    const onOpenItem = vi.fn();
    const onOpenUrl = vi.fn();
    const parentWithLinks = item({
      linkedWebpages: [
        {
          itemId: "child-web-99",
          url: "https://handbook.example.org/arch",
          title: "架构手册页",
          summary: "网页核心摘要",
          fetched: true,
        },
      ],
    });

    const { rerender } = render(
      <ItemDetail
        item={parentWithLinks}
        state="ready"
        error={null}
        runtime="tauri"
        onRetry={() => {}}
        onOpenItem={onOpenItem}
        onOpenUrl={onOpenUrl}
      />,
    );

    const region = screen.getByRole("region", { name: "包含的网页链接" });
    expect(region).toBeInTheDocument();
    expect(screen.getByText("网页核心摘要")).toBeInTheDocument();

    await user.click(
      screen.getByRole("button", { name: "查看网页详情：架构手册页" }),
    );
    expect(onOpenItem).toHaveBeenCalledWith("child-web-99");

    await user.click(
      screen.getByRole("button", { name: "打开网页：架构手册页" }),
    );
    expect(onOpenUrl).toHaveBeenCalledWith(
      "child-web-99",
      "https://handbook.example.org/arch",
    );

    await user.click(
      screen.getByRole("button", { name: "复制链接：架构手册页" }),
    );
    expect(writeText).toHaveBeenCalledWith(
      "https://handbook.example.org/arch",
    );

    // 密码条目必须完全隐去关联网页链接
    rerender(
      <ItemDetail
        item={{ ...parentWithLinks, hasSecret: true }}
        state="ready"
        error={null}
        runtime="tauri"
        onRetry={() => {}}
        onOpenItem={onOpenItem}
        onOpenUrl={onOpenUrl}
      />,
    );
    expect(screen.queryByRole("region", { name: "包含的网页链接" })).toBeNull();
  });
});
