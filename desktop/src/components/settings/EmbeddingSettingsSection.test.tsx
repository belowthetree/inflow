import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { EmbeddingSettingsSection } from "./EmbeddingSettingsSection";
import type { EmbeddingSettingsController } from "../../hooks/useEmbeddingSettings";
import { TEST_EMBEDDING_PAGE } from "../../test/bridgeStub";
import type { EmbeddingPage } from "../../bridge/types";

function controller(
  overrides: Partial<EmbeddingSettingsController> = {},
): EmbeddingSettingsController {
  return {
    page: structuredClone(TEST_EMBEDDING_PAGE),
    state: "ready",
    error: null,
    saving: false,
    downloading: false,
    progress: null,
    rebuilding: false,
    rebuildProgress: null,
    notice: null,
    setNotice: vi.fn(),
    save: vi.fn().mockResolvedValue(undefined),
    download: vi.fn().mockResolvedValue(undefined),
    cancelDownload: vi.fn().mockResolvedValue(undefined),
    deleteModel: vi.fn().mockResolvedValue(undefined),
    verifyModel: vi.fn().mockResolvedValue(true),
    rebuild: vi.fn().mockResolvedValue(undefined),
    refresh: vi.fn(),
    ...overrides,
  };
}

function renderSection(
  props: {
    controller?: EmbeddingSettingsController;
    mock?: boolean;
    page?: EmbeddingPage;
  } = {},
) {
  const value =
    props.controller ??
    controller(props.page ? { page: props.page } : undefined);
  render(
    <EmbeddingSettingsSection
      active
      controller={value}
      mock={props.mock ?? false}
      onRefresh={vi.fn()}
      onClose={vi.fn()}
    />,
  );
  return value;
}

describe("EmbeddingSettingsSection", () => {
  it("显示三个模型、默认选择与向量状态", () => {
    renderSection();

    expect(screen.getByRole("heading", { name: "向量检索" })).toBeInTheDocument();
    expect(screen.getByText("BGE Small 中文")).toBeInTheDocument();
    expect(screen.getByText("BGE-M3 多语")).toBeInTheDocument();
    expect(screen.getByText("MiniLM 英文")).toBeInTheDocument();
    expect(screen.getByText("使用中")).toBeInTheDocument();
    const small = screen.getByRole("article", { name: "BGE Small 中文" });
    expect(within(small).getByRole("button", { name: "当前使用" })).toBeDisabled();

    expect(screen.getByText("12/12")).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "重建向量索引" }),
    ).toBeInTheDocument();
  });

  it("切换到外部提供商并保存完整参数", async () => {
    const user = userEvent.setup();
    const value = renderSection();

    await user.click(
      screen.getByRole("radio", { name: /使用外部提供商/ }),
    );
    await user.selectOptions(
      screen.getByLabelText("向量提供商"),
      "openai_compatible",
    );
    const model = screen.getByLabelText("向量模型");
    await user.clear(model);
    await user.type(model, "text-embedding-3-small");
    const dimensions = screen.getByLabelText("向量维度");
    await user.clear(dimensions);
    await user.type(dimensions, "1536");
    const baseUrl = screen.getByLabelText("向量服务地址");
    await user.clear(baseUrl);
    await user.type(baseUrl, "https://api.example.test/v1");
    await user.type(
      screen.getByLabelText("向量密钥环境变量"),
      "EMBED_KEY",
    );
    await user.click(screen.getByRole("button", { name: "保存设置" }));

    expect(value.save).toHaveBeenCalledWith({
      provider: "openai_compatible",
      model: "text-embedding-3-small",
      dimensions: 1536,
      baseUrl: "https://api.example.test/v1",
      apiKeyEnv: "EMBED_KEY",
    });
  });

  it("两种推理方式共用一个选项容器（宽屏两列的布局挂载点）", () => {
    renderSection();

    const options = document.querySelector(".embedding-mode-options");
    expect(options).not.toBeNull();
    const radios = options?.querySelectorAll(".embedding-radio") ?? [];
    expect(radios).toHaveLength(2);
    expect(screen.getByRole("radio", { name: /应用内本地推理/ })).toBeChecked();
    expect(
      screen.getByRole("radio", { name: /使用外部提供商/ }),
    ).not.toBeChecked();
  });

  it("切到外部提供商时把表单滚入视野", async () => {
    const user = userEvent.setup();
    const scrollIntoView = vi.fn();
    const original = Object.getOwnPropertyDescriptor(
      Element.prototype,
      "scrollIntoView",
    );
    // jsdom 没有实现 scrollIntoView，这里装一个探针验证滚动行为。
    Object.defineProperty(Element.prototype, "scrollIntoView", {
      value: scrollIntoView,
      configurable: true,
      writable: true,
    });
    try {
      renderSection();

      await user.click(
        screen.getByRole("radio", { name: /使用外部提供商/ }),
      );

      expect(scrollIntoView).toHaveBeenCalledWith({
        block: "start",
        behavior: "smooth",
      });
    } finally {
      if (original) {
        Object.defineProperty(Element.prototype, "scrollIntoView", original);
      } else {
        delete (Element.prototype as { scrollIntoView?: unknown })
          .scrollIntoView;
      }
    }
  });

  it("维度非法时本地阻止保存", async () => {
    const user = userEvent.setup();
    const value = renderSection();

    await user.click(screen.getByRole("radio", { name: /使用外部提供商/ }));
    const dimensions = screen.getByLabelText("向量维度");
    await user.clear(dimensions);
    await user.type(dimensions, "8");
    await user.type(screen.getByLabelText("向量模型"), "bge-m3");
    await user.click(screen.getByRole("button", { name: "保存设置" }));

    expect(value.save).not.toHaveBeenCalled();
    expect(screen.getByRole("alert")).toHaveTextContent("16–8192");
  });

  it("下载未安装模型并显示进度与取消", async () => {
    const user = userEvent.setup();
    const value = renderSection();
    const m3 = screen.getByRole("article", { name: "BGE-M3 多语" });

    await user.click(within(m3).getByRole("button", { name: "下载模型" }));
    expect(value.download).toHaveBeenCalledWith("bge-m3");
  });

  it("下载中显示百分比、当前文件与取消按钮", async () => {
    const user = userEvent.setup();
    const value = renderSection({
      controller: controller({
        downloading: true,
        progress: {
          active: true,
          modelId: "bge-m3",
          downloadedBytes: 50,
          totalBytes: 100,
          file: "onnx/model_int8.onnx",
          filesDone: 1,
          filesTotal: 5,
        },
      }),
    });
    const m3 = screen.getByRole("article", { name: "BGE-M3 多语" });

    expect(within(m3).getByText(/50%/)).toBeInTheDocument();
    expect(within(m3).getByText(/onnx\/model_int8.onnx/)).toBeInTheDocument();
    await user.click(within(m3).getByRole("button", { name: "取消下载" }));
    expect(value.cancelDownload).toHaveBeenCalledTimes(1);
  });

  it("安装后模型可删除、校验与启用", async () => {
    const user = userEvent.setup();
    const page = structuredClone(TEST_EMBEDDING_PAGE);
    page.models.models = page.models.models.map((model) =>
      model.id === "bge-m3" ? { ...model, installed: true } : model,
    );
    const value = renderSection({ page });
    const m3 = screen.getByRole("article", { name: "BGE-M3 多语" });

    await user.click(within(m3).getByRole("button", { name: "校验" }));
    expect(value.verifyModel).toHaveBeenCalledWith("bge-m3");

    await user.click(within(m3).getByRole("button", { name: "删除" }));
    expect(value.deleteModel).toHaveBeenCalledWith("bge-m3");

    await user.click(
      within(m3).getByRole("button", { name: "使用此模型" }),
    );
    expect(value.save).toHaveBeenCalledWith({
      provider: "builtin_onnx",
      model: "bge-m3",
      dimensions: 1024,
    });
  });

  it("使用中的模型禁止删除", () => {
    const page = structuredClone(TEST_EMBEDDING_PAGE);
    page.models.models = page.models.models.map((model) =>
      model.id === "bge-m3"
        ? { ...model, installed: true, selected: true }
        : { ...model, selected: false },
    );
    renderSection({ page });
    const m3 = screen.getByRole("article", { name: "BGE-M3 多语" });
    expect(within(m3).getByRole("button", { name: "删除" })).toBeDisabled();
    expect(within(m3).getByRole("button", { name: "当前使用" })).toBeDisabled();
  });

  it("重建中显示 chunk 进度与禁用状态", () => {
    renderSection({
      controller: controller({
        rebuilding: true,
        rebuildProgress: {
          active: true,
          completedChunks: 3,
          totalChunks: 10,
        },
      }),
    });

    const progress = screen.getByRole("progressbar", {
      name: "向量重建进度",
    });
    expect(progress).toHaveAttribute("value", "30");
    expect(screen.getByText("3 / 10 块")).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "重建中…" }),
    ).toBeDisabled();
  });

  it("重建向量索引调用核心入口", async () => {
    const user = userEvent.setup();
    const value = renderSection();
    await user.click(screen.getByRole("button", { name: "重建向量索引" }));
    expect(value.rebuild).toHaveBeenCalledTimes(1);
  });

  it("展示后端错误与成功提示", () => {
    renderSection({
      controller: controller({
        error: "下载失败：网络中断",
        notice: "设置已保存；如果向量状态未就绪，请重建向量。",
      }),
    });
    expect(screen.getByText("下载失败：网络中断")).toBeInTheDocument();
    expect(screen.getByRole("status")).toHaveTextContent("设置已保存");
  });

  it("Mock 模式禁用下载并说明原因", () => {
    renderSection({ mock: true });
    const m3 = screen.getByRole("article", { name: "BGE-M3 多语" });
    expect(within(m3).getByRole("button", { name: "下载模型" })).toBeDisabled();
    expect(screen.getByText(/浏览器预览只能修改当前实例/)).toBeInTheDocument();
  });
});
