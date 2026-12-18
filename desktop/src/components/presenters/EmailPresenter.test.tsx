import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import type { LibraryItem } from "../../bridge/types";
import { createBridgeStub } from "../../test/bridgeStub";
import { FormatContentViewer } from "./FormatContentViewer";

const EMAIL_ITEM_ID = "018f7e5c-8e6f-7b6c-b9f4-3fd6d8c19e01";
const SAVED_ATT_ITEM_ID = "018f7e5c-8e6f-7b6c-b9f4-3fd6d8c19e02";

function makeEmailItem(overrides: Partial<LibraryItem> = {}): LibraryItem {
  return {
    id: EMAIL_ITEM_ID,
    title: "Weekly Systems Digest #42",
    primaryType: "email",
    content: "# Weekly Systems Digest\n\nBody text with safe links [RFC](https://example.org/rfc).",
    summary: "Highlights from this week's newsletter.",
    tags: ["newsletter"],
    category: "邮件",
    format: "markdown",
    source: {
      kind: "text",
      label: "Systems Digest",
      labelKind: "subscription_email",
    },
    securityLevel: "normal",
    cloudPolicy: "cloud_allowed",
    hasSecret: false,
    saveMode: "inline",
    emailMeta: {
      from: "Editor <editor@example.org>",
      to: ["reader@example.com"],
      cc: ["team@example.com"],
      date: "2026-12-18T08:30:00.000Z",
      mailbox: "Newsletters",
      messageId: "<msg-42@example.org>",
      subscriptionName: "Systems Digest",
      attachments: [
        {
          filename: "architecture.pdf",
          mimeType: "application/pdf",
          sizeBytes: 24_576,
          savedItemId: SAVED_ATT_ITEM_ID,
        },
        {
          filename: "promo.docx",
          mimeType: "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
          sizeBytes: 8_192,
          skippedReason: "policy_ignore",
        },
      ],
    },
    createdAt: "2026-12-18T08:31:00.000Z",
    updatedAt: "2026-12-18T08:31:00.000Z",
    revision: 1,
    ...overrides,
  };
}

describe("EmailPresenter 邮件详情查看器", () => {
  it("渲染结构化信封元信息、防远程图片提示、SafeMarkdown 正文与可跳转附件清单", async () => {
    const user = userEvent.setup();
    const onOpenItem = vi.fn();
    const bridge = createBridgeStub();
    const { container } = render(
      <FormatContentViewer
        item={makeEmailItem()}
        runtime="tauri"
        bridge={bridge}
        onOpenItem={onOpenItem}
      />,
    );

    const region = screen.getByRole("region", { name: "邮件正文与元信息" });
    expect(region).toBeInTheDocument();
    expect(screen.getByTestId("email-headers")).toHaveTextContent(
      "Editor <editor@example.org>",
    );
    expect(screen.getByTestId("email-headers")).toHaveTextContent(
      "reader@example.com",
    );
    expect(screen.getByText("邮箱文件夹：Newsletters")).toBeInTheDocument();
    expect(screen.getByText(/拦截远程图片/)).toBeInTheDocument();
    expect(container.querySelectorAll("img")).toHaveLength(0);

    const attachments = screen.getByTestId("email-attachments");
    expect(attachments).toHaveTextContent("architecture.pdf");
    expect(attachments).toHaveTextContent("promo.docx");
    expect(attachments).toHaveTextContent("仅记录清单（未保存文件）");

    await user.click(screen.getByRole("button", { name: "打开附件" }));
    expect(onOpenItem).toHaveBeenCalledWith(SAVED_ATT_ITEM_ID);
  });
});
