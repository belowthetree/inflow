import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";
import type { LibraryItem } from "../bridge/types";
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
});
