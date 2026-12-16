import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { applyLocaleSettingsSnapshot } from "../../i18n";
import { setPlatformOverrideForTest } from "../../lib/platform";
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
    expect(
      screen.getByText("设置已保存；如果向量状态未就绪，请重建向量。"),
    ).toBeInTheDocument();
  });

  it("本机模式显示两个推理设备选项，默认自动并报告当前 GPU", () => {
    const page = structuredClone(TEST_EMBEDDING_PAGE);
    page.runtime = {
      requestedDevice: "auto",
      activeDevice: "gpu",
      fallbackReason: null,
    };
    renderSection({ page });

    const auto = screen.getByRole("radio", { name: /自动（优先 GPU）/ });
    const cpu = screen.getByRole("radio", { name: /仅 CPU/ });
    expect(auto).toBeChecked();
    expect(cpu).not.toBeChecked();
    expect(auto).toBeEnabled();
    expect(screen.getByText("当前设备：GPU（DirectML）")).toBeInTheDocument();

    const meta = document.querySelector(".embedding-vector-meta");
    expect(meta).not.toBeNull();
    expect(
      within(meta as HTMLElement).getByText("推理设备"),
    ).toBeInTheDocument();
    expect(
      within(meta as HTMLElement).getByText("GPU（DirectML）"),
    ).toBeInTheDocument();
  });

  it("切换推理设备保存当前内置模型与维度，并提示重建", async () => {
    const user = userEvent.setup();
    const value = renderSection();

    await user.click(screen.getByRole("radio", { name: /仅 CPU/ }));

    await waitFor(() =>
      expect(value.save).toHaveBeenCalledWith({
        provider: "builtin_onnx",
        model: "bge-small-zh-v1.5",
        dimensions: 512,
        device: "cpu",
      }),
    );
    await waitFor(() =>
      expect(value.setNotice).toHaveBeenCalledWith(
        "推理设备已保存；切换设备后建议重建向量索引。",
      ),
    );
  });

  it("CPU 回退时显示回退原因", () => {
    const page = structuredClone(TEST_EMBEDDING_PAGE);
    page.runtime = {
      requestedDevice: "auto",
      activeDevice: "cpu",
      fallbackReason: "DirectML 不可用：未找到兼容的显卡。",
    };
    renderSection({ page });

    const status = screen.getByText(/当前设备：CPU/);
    expect(status).toHaveTextContent("DirectML 不可用：未找到兼容的显卡。");
    // 回退只影响运行状态，已保存的偏好仍然是 auto。
    expect(
      screen.getByRole("radio", { name: /自动（优先 GPU）/ }),
    ).toBeChecked();
  });

  it("内置哈希模式下禁用推理设备并提示先选择本机模型", () => {
    const page = structuredClone(TEST_EMBEDDING_PAGE);
    page.settings = {
      ...page.settings,
      provider: "local_hashing",
      model: "hashing-v2",
      dimensions: 384,
    };
    renderSection({ page });

    expect(
      screen.getByRole("radio", { name: /自动（优先 GPU）/ }),
    ).toBeDisabled();
    expect(screen.getByRole("radio", { name: /仅 CPU/ })).toBeDisabled();
    expect(
      screen.getByText("当前使用内置哈希，选择本机模型后可配置推理设备。"),
    ).toBeInTheDocument();
    // 非内置提供商没有本机推理设备，状态区不应出现误导性的设备行。
    const meta = document.querySelector(".embedding-vector-meta");
    expect(meta).not.toBeNull();
    expect(within(meta as HTMLElement).queryByText("推理设备")).toBeNull();
  });

  it("Mock 模式禁用下载并说明原因", () => {
    renderSection({ mock: true });
    const m3 = screen.getByRole("article", { name: "BGE-M3 多语" });
    expect(within(m3).getByRole("button", { name: "下载模型" })).toBeDisabled();
    expect(screen.getByText(/浏览器预览只能修改当前实例/)).toBeInTheDocument();
  });

  it("外部提供商字段未变化时保存按钮禁用且点击无效，改回原值后重新禁用", async () => {
    const user = userEvent.setup();
    const page = structuredClone(TEST_EMBEDDING_PAGE);
    page.settings = {
      provider: "ollama",
      model: "bge-m3",
      dimensions: 1024,
      baseUrl: "http://127.0.0.1:11434",
      apiKeyEnv: "",
      device: "auto",
    };
    const value = renderSection({ page });

    const saveButton = screen.getByRole("button", { name: "保存设置" });
    expect(saveButton).toBeDisabled();
    await user.click(saveButton);
    expect(value.save).not.toHaveBeenCalled();

    const modelInput = screen.getByLabelText("向量模型");
    await user.clear(modelInput);
    await user.type(modelInput, "bge-m3-pro");
    expect(saveButton).toBeEnabled();

    await user.clear(modelInput);
    await user.type(modelInput, "bge-m3");
    expect(saveButton).toBeDisabled();
  });

  it("macOS 下展示 Apple Silicon CPU 文案而不显示 DirectML", () => {
    setPlatformOverrideForTest("macos");
    try {
      const page = structuredClone(TEST_EMBEDDING_PAGE);
      page.runtime = {
        requestedDevice: "auto",
        activeDevice: "cpu",
        fallbackReason: null,
      };
      renderSection({ page });

      expect(
        screen.getByRole("radio", { name: /自动（Apple Silicon CPU）/ }),
      ).toBeChecked();
      expect(
        screen.getByText("当前设备：CPU（Apple Silicon）"),
      ).toBeInTheDocument();
      expect(screen.queryByText(/DirectML/)).toBeNull();
    } finally {
      setPlatformOverrideForTest(null);
    }
  });

  it("英文界面将 bge-m3 排首位并标注 Recommended，中文界面推荐 bge-small-zh-v1.5", () => {
    const { rerender } = render(
      <EmbeddingSettingsSection
        active
        controller={controller()}
        mock={false}
        onRefresh={vi.fn()}
        onClose={vi.fn()}
      />,
    );
    const zhArticles = screen.getAllByRole("article");
    expect(zhArticles[0]).toHaveAccessibleName("BGE Small 中文");
    expect(within(zhArticles[0]!).getByText("推荐")).toBeInTheDocument();

    applyLocaleSettingsSnapshot({
      preference: "en",
      resolved: "en",
      systemLocale: "en",
      aiOutputLanguage: "follow_content",
    });
    rerender(
      <EmbeddingSettingsSection
        active
        controller={controller()}
        mock={false}
        onRefresh={vi.fn()}
        onClose={vi.fn()}
      />,
    );
    const enArticles = screen.getAllByRole("article");
    expect(enArticles[0]).toHaveAccessibleName("BGE-M3 Multilingual");
    expect(within(enArticles[0]!).getByText("Recommended")).toBeInTheDocument();
    expect(
      within(enArticles[2]!).getByText("Lightweight English"),
    ).toBeInTheDocument();
  });
});
