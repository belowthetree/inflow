import { fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import type {
  CaptureSecretInput,
  CaptureSecretResult,
  CaptureTextInput,
  CaptureTextResult,
} from "../bridge/types";
import { CaptureComposer } from "./CaptureComposer";

function makeResult(title: string): CaptureTextResult {
  return {
    item: {
      id: "item-1",
      title,
      primaryType: "note",
      content: "正文",
      tags: [],
      source: { kind: "text", label: "测试" },
      securityLevel: "normal",
      cloudPolicy: "local_only",
      hasSecret: false,
      saveMode: "inline",
      createdAt: "2026-12-04T10:00:00.000Z",
      updatedAt: "2026-12-04T10:00:00.000Z",
      revision: 1,
    },
    jobId: "job-1",
  };
}

function makeSecretResult(title: string): CaptureSecretResult {
  const result = makeResult(title);
  return {
    item: {
      ...result.item,
      id: "secret-item",
      securityLevel: "private",
      hasSecret: true,
    },
    jobId: null,
  };
}

function makeWebpageResult(title: string): CaptureTextResult {
  return {
    item: {
      ...makeResult(title).item,
      id: "url-item",
      primaryType: "webpage",
      content: "",
      format: "html",
      source: {
        kind: "url",
        label: "example.com",
        location: "https://example.com/article",
      },
    },
    jobId: "job-fetch-1",
  };
}

function renderComposer(
  onCapture = vi.fn<(input: CaptureTextInput) => Promise<CaptureTextResult>>(),
  onCaptureSecret = vi.fn<
    (input: CaptureSecretInput) => Promise<CaptureSecretResult>
  >(),
) {
  render(
    <CaptureComposer
      onCapture={onCapture}
      onCaptureSecret={onCaptureSecret}
      savedHint="已保存"
    />,
  );
  return {
    onCapture,
    onCaptureSecret,
    text: screen.getByLabelText("内容"),
    title: screen.getByLabelText("标题（可选）"),
    cloud: screen.getByLabelText("允许云端模型处理这条内容"),
    submit: screen.getByRole("button", { name: "收入信息库" }),
  };
}

describe("CaptureComposer", () => {
  it("enables cloud processing by default and leaves cloudPolicy to the core default", async () => {
    const user = userEvent.setup();
    const { onCapture, text, title, cloud, submit } = renderComposer(
      vi.fn(async () => makeResult("默认云端")),
    );

    expect(cloud).toBeChecked();
    await user.type(text, "默认云端的正文");
    await user.type(title, "默认云端");
    await user.click(submit);

    expect(onCapture).toHaveBeenCalledTimes(1);
    const input = onCapture.mock.calls[0][0];
    expect(input.text).toBe("默认云端的正文");
    expect(input.title).toBe("默认云端");
    // `undefined` lets the core default (`cloud_allowed` for normal text) apply.
    expect(input.cloudPolicy).toBeUndefined();
  });

  it("sends local_only when unchecked, then resets back to checked", async () => {
    const user = userEvent.setup();
    const { onCapture, text, title, cloud, submit } = renderComposer(
      vi.fn(async () => makeResult("显式本地")),
    );

    await user.type(text, "显式本地的正文");
    await user.type(title, "  显式本地  ");
    await user.click(cloud);
    expect(cloud).not.toBeChecked();
    await user.click(submit);

    expect(onCapture).toHaveBeenCalledTimes(1);
    const input = onCapture.mock.calls[0][0];
    expect(input.cloudPolicy).toBe("local_only");
    // The title is trimmed and an empty one stays undefined.
    expect(input.title).toBe("显式本地");

    // A successful capture resets the draft and restores the default checked
    // state so the next note does not silently inherit a one-off opt-out.
    expect(cloud).toBeChecked();
    expect(text).toHaveValue("");
    expect(title).toHaveValue("");
    expect(await screen.findByText(/已收入「显式本地」/)).toBeInTheDocument();

    await user.type(text, "第二条正文");
    await user.click(submit);
    expect(onCapture).toHaveBeenCalledTimes(2);
    expect(onCapture.mock.calls[1][0].cloudPolicy).toBeUndefined();
  });

  it("refuses an empty note without calling the bridge", async () => {
    const user = userEvent.setup();
    const { onCapture, text, cloud, submit } = renderComposer();

    await user.click(cloud);
    expect(cloud).not.toBeChecked();
    await user.type(text, "   ");
    await user.click(submit);

    expect(onCapture).not.toHaveBeenCalled();
    expect(await screen.findByRole("alert")).toHaveTextContent("请输入要保存的内容。");
    // A rejected capture keeps the choice so the user can fix the text and retry.
    expect(cloud).not.toBeChecked();
  });

  it("shows the bridge error and keeps the draft when the capture fails", async () => {
    const user = userEvent.setup();
    const { onCapture, text, cloud, submit } = renderComposer(
      vi.fn(async () => {
        throw new Error("validation_error: private content requires cloud_policy = local_only");
      }),
    );

    await user.type(text, "会失败的正文");
    await user.click(cloud);
    await user.click(submit);

    expect(onCapture).toHaveBeenCalledTimes(1);
    expect(await screen.findByRole("alert")).toHaveTextContent("private content requires");
    expect(text).toHaveValue("会失败的正文");
    expect(cloud).not.toBeChecked();
  });
});

describe("CaptureComposer 密码模式", () => {
  it("提交调 captureSecret、描述默认允许云端且可取消，密码框为 password 且成功后清空", async () => {
    const user = userEvent.setup();
    localStorage.clear();
    const onCapture = vi.fn<
      (input: CaptureTextInput) => Promise<CaptureTextResult>
    >();
    const onCaptureSecret = vi.fn<
      (input: CaptureSecretInput) => Promise<CaptureSecretResult>
    >(async () => makeSecretResult("银行"));
    renderComposer(onCapture, onCaptureSecret);

    await user.click(screen.getByRole("button", { name: "密码" }));
    expect(screen.getByRole("button", { name: "密码" })).toHaveAttribute(
      "aria-pressed",
      "true",
    );

    const description = screen.getByLabelText("描述");
    const secret = screen.getByLabelText("密码");
    // 描述复用收入正文的 id，密钥是独立输入。
    expect(description).toHaveAttribute("id", "capture-text");
    expect(secret).toHaveAttribute("id", "capture-secret");
    // 密码框必须是掩码输入且不参与浏览器自动填充。
    expect(secret).toHaveAttribute("type", "password");
    expect(secret).toHaveAttribute("autocomplete", "new-password");
    // 密码模式渲染描述云端开关且默认勾选（仅描述可走云端，密码本体绝不上传）。
    const cloud = screen.getByLabelText("允许云端模型处理这条描述（密码本体绝不上传）");
    expect(cloud).toBeChecked();

    await user.type(description, "  银行登录  ");
    await user.type(screen.getByLabelText("标题（可选）"), "  银行  ");
    await user.type(secret, "s3cret-pass");
    expect(secret).toHaveValue("s3cret-pass");
    // 明文不落 localStorage。
    expect(localStorage.length).toBe(0);

    await user.click(screen.getByRole("button", { name: "收入信息库" }));

    expect(onCaptureSecret).toHaveBeenCalledTimes(1);
    expect(onCapture).not.toHaveBeenCalled();
    const input = onCaptureSecret.mock.calls[0][0];
    expect(input).toEqual({
      description: "银行登录",
      secret: "s3cret-pass",
      title: "银行",
      cloudPolicy: "cloud_allowed",
    });
    expect(await screen.findByText(/已收入「银行」/)).toBeInTheDocument();
    // 成功后立即清空描述、标题与密码，云端开关保持密码模式默认勾选。
    expect(screen.getByLabelText("描述")).toHaveValue("");
    expect(screen.getByLabelText("标题（可选）")).toHaveValue("");
    expect(screen.getByLabelText("密码")).toHaveValue("");
    expect(cloud).toBeChecked();
    expect(localStorage.length).toBe(0);

    // 取消勾选后提交 local_only。
    await user.click(cloud);
    expect(cloud).not.toBeChecked();
    await user.type(screen.getByLabelText("描述"), "本地密码描述");
    await user.type(screen.getByLabelText("密码"), "local-only-pass");
    await user.click(screen.getByRole("button", { name: "收入信息库" }));
    expect(onCaptureSecret).toHaveBeenLastCalledWith({
      description: "本地密码描述",
      secret: "local-only-pass",
      title: undefined,
      cloudPolicy: "local_only",
    });

    // 切换模式也会清空上一次的成功反馈并恢复普通模式默认勾选云端。
    await user.click(screen.getByRole("button", { name: "普通" }));
    expect(screen.queryByText(/已收入「银行」/)).not.toBeInTheDocument();
  });

  it("切换模式清空错误、反馈与密钥，并各自恢复默认云端策略", async () => {
    const user = userEvent.setup();
    const onCaptureSecret = vi.fn<
      (input: CaptureSecretInput) => Promise<CaptureSecretResult>
    >(async () => makeSecretResult("银行"));
    renderComposer(vi.fn(), onCaptureSecret);

    await user.click(screen.getByRole("button", { name: "密码" }));
    const secretCloud = screen.getByLabelText(
      "允许云端模型处理这条描述（密码本体绝不上传）",
    );
    expect(secretCloud).toBeChecked();
    await user.click(secretCloud);
    expect(secretCloud).not.toBeChecked();

    // 空描述：本地报错，不调用桥接。
    await user.click(screen.getByRole("button", { name: "收入信息库" }));
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "请输入用于检索的描述。",
    );
    expect(onCaptureSecret).not.toHaveBeenCalled();

    await user.type(screen.getByLabelText("描述"), "银行登录");
    await user.type(screen.getByLabelText("密码"), "临时密码");

    await user.click(screen.getByRole("button", { name: "普通" }));
    // 错误与反馈清空，明文不留在 state，普通模式默认勾选云端。
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    expect(screen.queryByLabelText("密码")).not.toBeInTheDocument();
    expect(screen.getByLabelText("内容")).toBeInTheDocument();
    const cloud = screen.getByLabelText("允许云端模型处理这条内容");
    expect(cloud).toBeChecked();
    expect(document.querySelector("#capture-cloud")).toBe(cloud);

    await user.click(screen.getByRole("button", { name: "密码" }));
    expect(screen.getByLabelText("密码")).toHaveValue("");
  });

  it("缺少描述或密码时都不调用桥接", async () => {
    const user = userEvent.setup();
    const onCaptureSecret = vi.fn<
      (input: CaptureSecretInput) => Promise<CaptureSecretResult>
    >(async () => makeSecretResult("银行"));
    renderComposer(vi.fn(), onCaptureSecret);

    await user.click(screen.getByRole("button", { name: "密码" }));
    await user.type(screen.getByLabelText("描述"), "银行登录");
    await user.click(screen.getByRole("button", { name: "收入信息库" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("请输入密码。");
    expect(onCaptureSecret).not.toHaveBeenCalled();
  });

  it("密码收入失败显示真实错误并保留输入", async () => {
    const user = userEvent.setup();
    const onCaptureSecret = vi.fn<
      (input: CaptureSecretInput) => Promise<CaptureSecretResult>
    >(async () => {
      throw new Error("validation_error: description too long");
    });
    renderComposer(vi.fn(), onCaptureSecret);

    await user.click(screen.getByRole("button", { name: "密码" }));
    await user.type(screen.getByLabelText("描述"), "银行登录");
    await user.type(screen.getByLabelText("密码"), "s3cret-pass");
    await user.click(screen.getByRole("button", { name: "收入信息库" }));

    expect(await screen.findByRole("alert")).toHaveTextContent(
      "validation_error: description too long",
    );
    // 失败不伪造成功，保留草稿便于改正后重试。
    expect(screen.getByLabelText("密码")).toHaveValue("s3cret-pass");
    expect(screen.getByLabelText("描述")).toHaveValue("银行登录");
  });

  it("快速收入仅保留普通与密码两个切换按钮，不渲染链接模式入口", () => {
    renderComposer();

    expect(screen.getByTestId("capture-mode-text")).toBeInTheDocument();
    expect(screen.getByTestId("capture-mode-secret")).toBeInTheDocument();
    expect(screen.queryByTestId("capture-mode-url")).toBeNull();
    expect(screen.queryByRole("button", { name: "链接" })).toBeNull();
  });

  it("普通模式粘贴单个纯 HTTP(S) 链接时提示自动识别并经 onCapture 转网页抓取", async () => {
    const user = userEvent.setup();
    const onCapture = vi.fn<
      (input: CaptureTextInput) => Promise<CaptureTextResult>
    >(async () => makeWebpageResult("example.com/guide"));
    const { text, submit } = renderComposer(onCapture, vi.fn());

    await user.type(text, "https://example.com/guide");
    expect(
      screen.getByText(
        "检测到纯网页链接，提交后将自动识别为网页链接卡片并抓取内容。",
      ),
    ).toBeInTheDocument();
    expect(
      screen.getByLabelText("允许云端模型总结与分类这篇网页"),
    ).toBeInTheDocument();

    await user.click(submit);

    expect(onCapture).toHaveBeenCalledWith({
      text: "https://example.com/guide",
      title: undefined,
      cloudPolicy: undefined,
    });
    expect(await screen.findByRole("status")).toHaveTextContent(
      "已添加网页「example.com/guide」· 后台正在抓取正文与图片",
    );
  });

  it("正文包含链接时提示将作为子项抓取并按普通笔记提交", async () => {
    const user = userEvent.setup();
    const onCapture = vi.fn<
      (input: CaptureTextInput) => Promise<CaptureTextResult>
    >(async () => {
      const base = makeResult("阅读清单");
      return {
        ...base,
        item: {
          ...base.item,
          linkedWebpages: [
            {
              itemId: "child-1",
              url: "https://example.com/guide",
              title: "example.com/guide",
              fetched: false,
            },
            {
              itemId: "child-2",
              url: "https://example.org/spec",
              title: "example.org/spec",
              fetched: false,
            },
          ],
        },
      };
    });
    const { text, submit } = renderComposer(onCapture, vi.fn());

    fireEvent.change(text, {
      target: {
        value:
          "参考资料：\nhttps://example.com/guide 和 [规范](https://example.org/spec)",
      },
    });
    expect(
      screen.getByText(
        "检测到 2 个网页链接，提交后将作为子项自动抓取并展示跳转入口。",
      ),
    ).toBeInTheDocument();

    await user.click(submit);

    expect(onCapture).toHaveBeenCalledTimes(1);
    expect(await screen.findByRole("status")).toHaveTextContent(
      "已收入「阅读清单」· 包含 2 个链接子项，正在后台抓取",
    );
  });

  it("普通模式粘贴无前缀单链接时同样自动识别为网页链接", async () => {
    const user = userEvent.setup();
    const onCapture = vi.fn<
      (input: CaptureTextInput) => Promise<CaptureTextResult>
    >(async () => makeWebpageResult("baike.baidu.com/item/测试/1"));
    const { text, submit } = renderComposer(onCapture, vi.fn());

    await user.type(text, "baike.baidu.com/item/%E6%B5%8B%E8%AF%95/1");
    expect(
      screen.getByText(
        "检测到纯网页链接，提交后将自动识别为网页链接卡片并抓取内容。",
      ),
    ).toBeInTheDocument();

    await user.click(submit);

    expect(onCapture).toHaveBeenCalledWith({
      text: "baike.baidu.com/item/%E6%B5%8B%E8%AF%95/1",
      title: undefined,
      cloudPolicy: undefined,
    });
    expect(await screen.findByRole("status")).toHaveTextContent(
      "已添加网页「baike.baidu.com/item/测试/1」· 后台正在抓取正文与图片",
    );
  });

  it("多于一条纯链接不当作单链接卡片，超过 3 条时提示仅抓取前 3 个子项", async () => {
    const user = userEvent.setup();
    const onCapture = vi.fn<
      (input: CaptureTextInput) => Promise<CaptureTextResult>
    >(async () => {
      const base = makeResult("多链接文本");
      return {
        ...base,
        item: {
          ...base.item,
          linkedWebpages: [1, 2, 3].map((idx) => ({
            itemId: `child-${idx}`,
            url: `https://site${idx}.example.com`,
            title: `site${idx}.example.com`,
            fetched: false,
          })),
        },
      };
    });
    const { text, submit } = renderComposer(onCapture, vi.fn());

    fireEvent.change(text, {
      target: { value: "example.com/a\nexample.org/b" },
    });
    expect(
      screen.getByText(
        "检测到 2 个网页链接，提交后将作为子项自动抓取并展示跳转入口。",
      ),
    ).toBeInTheDocument();

    fireEvent.change(text, {
      target: {
        value:
          "site1.example.com\nsite2.example.com\nsite3.example.com\nsite4.example.com\nsite5.example.com",
      },
    });
    expect(
      screen.getByText(
        "检测到 5 个网页链接，提交后将作为文本保存，仅自动抓取前 3 个链接作为子项。",
      ),
    ).toBeInTheDocument();

    await user.click(submit);
    expect(await screen.findByRole("status")).toHaveTextContent(
      "已收入「多链接文本」· 包含 3 个链接子项，正在后台抓取",
    );
  });
});
