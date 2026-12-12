import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { ModelProvidersPanel } from "./ModelProvidersPanel";
import type {
  ModelProviderSettings,
  ModelSettings,
} from "../bridge/types";

const opencode: ModelProviderSettings = {
  id: "opencode_go",
  label: "OpenCode Go",
  kind: "opencode_go",
  model: "deepseek-v4.1-flash",
  enabledModels: ["deepseek-v4.1-flash", "kimi-k3"],
  baseUrl: "https://opencode.ai/inference/go/openai/v1",
  apiKeyEnv: "OPENCODE_API_KEY",
  reasoningEffort: "auto",
  visionEnabled: true,
  apiKeyConfigured: true,
  apiKeySource: "store",
  available: true,
};

const ollama: ModelProviderSettings = {
  id: "ollama",
  label: "Ollama",
  kind: "ollama",
  model: "qwen2.5:7b",
  enabledModels: ["qwen2.5:7b"],
  baseUrl: "http://127.0.0.1:11434",
  apiKeyEnv: "",
  reasoningEffort: "medium",
  visionEnabled: false,
  apiKeyConfigured: false,
  apiKeySource: "none",
  available: true,
};

const settings: ModelSettings = {
  activeProvider: "opencode_go",
  available: true,
  providers: [opencode],
};

const twoProviders: ModelSettings = {
  activeProvider: "opencode_go",
  available: true,
  providers: [opencode, ollama],
};

function renderPanel(
  overrides: Partial<Parameters<typeof ModelProvidersPanel>[0]> = {},
) {
  const props: Parameters<typeof ModelProvidersPanel>[0] = {
    settings,
    loading: false,
    error: null,
    saving: false,
    onSave: vi
      .fn()
      .mockImplementation(
        async (
          providers: Parameters<
            NonNullable<Parameters<typeof ModelProvidersPanel>[0]["onSave"]>
          >[0],
          activeProvider: string,
        ) => ({
          activeProvider,
          available: false,
          providers: providers.map((provider) => ({
            ...provider,
            reasoningEffort: provider.reasoningEffort ?? "auto",
            visionEnabled: provider.visionEnabled ?? true,
            apiKeyConfigured: false,
            apiKeySource: "none" as const,
            available: false,
          })),
        }),
      ),
    onSaveKey: vi.fn().mockResolvedValue(settings),
    onListModels: vi.fn().mockResolvedValue({
      provider: "opencode_go",
      models: ["deepseek-v4.1-flash", "kimi-k3", "glm-5.3"],
    }),
    onTestModel: vi.fn().mockResolvedValue({
      provider: "opencode_go",
      model: "deepseek-v4.1-flash",
      reply: "pong",
    }),
    onRefresh: vi.fn(),
    onClose: vi.fn(),
    ...overrides,
  };
  render(<ModelProvidersPanel {...props} />);
  return props;
}

function cardFor(name: string): HTMLElement {
  const card = screen
    .getAllByText(name, { selector: ".model-provider-name" })[0]
    ?.closest("li");
  if (!(card instanceof HTMLElement)) {
    throw new Error(`card not found: ${name}`);
  }
  return card;
}

describe("ModelProvidersPanel", () => {
  it("展示提供商卡片、密钥状态与当前标记", () => {
    renderPanel();

    expect(
      screen.getAllByText("OpenCode Go", { selector: ".model-provider-name" }),
    ).toHaveLength(1);
    expect(
      screen.queryByText("OpenCode Go", { selector: ".model-provider-tag" }),
    ).not.toBeInTheDocument();
    expect(screen.getByText("密钥已配置")).toBeInTheDocument();
    expect(screen.getByText("当前")).toBeInTheDocument();
    expect(screen.getByText("deepseek-v4.1-flash")).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "设为当前" }),
    ).toBeDisabled();
    expect(screen.getByRole("button", { name: "添加" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "保存设置" })).toBeDisabled();
  });

  it("字段未修改时保存按钮禁用且点击无效；修改后启用，改回原值或撤销修改后重新禁用", async () => {
    const user = userEvent.setup();
    const props = renderPanel();
    const saveButton = screen.getByRole("button", { name: "保存设置" });

    expect(saveButton).toBeDisabled();
    await user.click(saveButton);
    expect(props.onSave).not.toHaveBeenCalled();

    await user.click(screen.getByRole("button", { name: "编辑" }));
    await user.click(screen.getByRole("button", { name: "显示" }));
    expect(saveButton).toBeDisabled();

    const label = screen.getByLabelText("显示名称");
    await user.clear(label);
    await user.type(label, "改过的名字");
    expect(saveButton).toBeEnabled();

    await user.clear(label);
    await user.type(label, "OpenCode Go");
    expect(saveButton).toBeDisabled();

    await user.clear(label);
    await user.type(label, "临时名字");
    expect(saveButton).toBeEnabled();
    await user.click(screen.getByRole("button", { name: "撤销修改" }));
    expect(saveButton).toBeDisabled();
    expect(props.onSave).not.toHaveBeenCalled();
  });

  it("编辑模型行与 Base URL 后保存全部提供商", async () => {
    const user = userEvent.setup();
    const props = renderPanel();

    await user.click(screen.getByRole("button", { name: "编辑" }));
    const baseUrl = screen.getByLabelText("Base URL");
    await user.clear(baseUrl);
    await user.type(baseUrl, "https://gateway.example/v1");

    const firstModel = screen.getByLabelText("模型 1");
    await user.clear(firstModel);
    await user.type(firstModel, "deepseek-v4.1-pro");
    await user.click(screen.getByRole("button", { name: "保存设置" }));

    expect(props.onSave).toHaveBeenCalledWith(
      [
        expect.objectContaining({
          id: "opencode_go",
          baseUrl: "https://gateway.example/v1",
          model: "deepseek-v4.1-pro",
          enabledModels: ["deepseek-v4.1-pro", "kimi-k3"],
        }),
      ],
      "opencode_go",
    );
  });

  it("切换当前提供商并保存活动提供商", async () => {
    const user = userEvent.setup();
    const props = renderPanel({ settings: twoProviders });

    await user.click(
      within(cardFor("Ollama")).getByRole("button", { name: "设为当前" }),
    );
    expect(
      within(cardFor("Ollama")).getByText("当前"),
    ).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "保存设置" }));
    expect(props.onSave).toHaveBeenCalledWith(
      expect.any(Array),
      "ollama",
    );
  });

  it("删除提供商需要确认，保存时不再包含它", async () => {
    const user = userEvent.setup();
    const props = renderPanel({ settings: twoProviders });

    await user.click(
      within(cardFor("Ollama")).getByRole("button", { name: "删除" }),
    );
    expect(screen.getByText(/删除「Ollama」及其独立密钥/)).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "确认删除" }));
    expect(
      screen.queryByText("Ollama", { selector: ".model-provider-name" }),
    ).not.toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "保存设置" }));
    const [providers] = vi.mocked(props.onSave).mock.calls[0];
    expect(providers.map((provider) => provider.id)).toEqual(["opencode_go"]);
  });

  it("添加预设提供商并进入编辑", async () => {
    const user = userEvent.setup();
    const props = renderPanel({ settings: { ...settings, providers: [] } });

    expect(screen.getByText("尚未添加提供商")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "添加" }));
    await user.click(screen.getByRole("button", { name: /Ollama/ }));
    expect(screen.getByLabelText("Base URL")).toHaveValue(
      "http://127.0.0.1:11434",
    );
    expect(screen.getByLabelText("思考强度")).toHaveValue("auto");

    await user.click(screen.getByRole("button", { name: "保存设置" }));
    const [providers] = vi.mocked(props.onSave).mock.calls[0];
    expect(providers).toEqual([
      expect.objectContaining({
        id: "ollama",
        kind: "ollama",
        reasoningEffort: "auto",
      }),
    ]);
  });

  it("思考强度缺省跟随模型默认，保存时提交所选档位", async () => {
    const user = userEvent.setup();
    const props = renderPanel();

    await user.click(screen.getByRole("button", { name: "编辑" }));
    const select = screen.getByLabelText("思考强度");
    expect(select).toHaveValue("auto");
    expect(
      screen.getByText("默认不发送思考参数，实际支持档位由模型决定。"),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("option", { name: "跟随模型默认" }),
    ).toBeInTheDocument();

    await user.selectOptions(select, "high");
    await user.click(screen.getByRole("button", { name: "保存设置" }));

    expect(props.onSave).toHaveBeenCalledWith(
      [
        expect.objectContaining({
          id: "opencode_go",
          reasoningEffort: "high",
          visionEnabled: true,
        }),
      ],
      "opencode_go",
    );
  });

  it("图片理解开关默认开启，关闭后可回填并在保存时提交", async () => {
    const user = userEvent.setup();
    const props = renderPanel({ settings: twoProviders });

    await user.click(
      within(cardFor("OpenCode Go")).getByRole("button", { name: "编辑" }),
    );
    const toggle = screen.getByLabelText("支持图片理解");
    expect(toggle).toBeChecked();
    expect(
      screen.getByText(/若模型不支持发图将自动降级为纯文本继续回答/),
    ).toBeInTheDocument();

    await user.click(toggle);
    expect(toggle).not.toBeChecked();
    await user.click(screen.getByRole("button", { name: "保存设置" }));

    expect(props.onSave).toHaveBeenCalledWith(
      expect.arrayContaining([
        expect.objectContaining({
          id: "opencode_go",
          visionEnabled: false,
        }),
      ]),
      "opencode_go",
    );

    await user.click(
      within(cardFor("Ollama")).getByRole("button", { name: "编辑" }),
    );
    expect(screen.getByLabelText("支持图片理解")).not.toBeChecked();
  });

  it("已保存的思考强度回填到编辑器", async () => {
    const user = userEvent.setup();
    renderPanel({ settings: twoProviders });

    await user.click(
      within(cardFor("Ollama")).getByRole("button", { name: "编辑" }),
    );
    expect(screen.getByLabelText("思考强度")).toHaveValue("medium");
  });

  it("测试连接使用草稿里的思考强度", async () => {
    const user = userEvent.setup();
    const props = renderPanel();

    await user.click(screen.getByRole("button", { name: "编辑" }));
    await user.selectOptions(screen.getByLabelText("思考强度"), "high");
    await user.click(screen.getByRole("button", { name: "测试连接" }));

    expect(props.onTestModel).toHaveBeenLastCalledWith(
      expect.objectContaining({
        providerId: "opencode_go",
        model: "deepseek-v4.1-flash",
        reasoningEffort: "high",
      }),
    );
  });

  it("获取模型后可勾选候选加入模型列表", async () => {
    const user = userEvent.setup();
    const props = renderPanel();

    await user.click(screen.getByRole("button", { name: "编辑" }));
    await user.click(screen.getByRole("button", { name: "获取模型" }));
    expect(props.onListModels).toHaveBeenCalledWith(
      expect.objectContaining({ providerId: "opencode_go" }),
    );

    const candidate = await screen.findByRole("checkbox", { name: /glm-5\.3/ });
    await user.click(candidate);
    await user.click(
      screen.getByRole("button", { name: /添加所选（1）/ }),
    );
    expect(screen.getByLabelText("模型 3")).toHaveValue("glm-5.3");

    await user.click(screen.getByRole("button", { name: "保存设置" }));
    const [providers] = vi.mocked(props.onSave).mock.calls[0];
    expect(providers[0].enabledModels).toContain("glm-5.3");
  });

  it("测试连接显示成功回复与真实错误", async () => {
    const user = userEvent.setup();
    const props = renderPanel();

    await user.click(screen.getByRole("button", { name: "编辑" }));
    await user.click(screen.getByRole("button", { name: "测试连接" }));
    expect(await screen.findByText(/连接成功：pong/)).toBeInTheDocument();
    expect(props.onTestModel).toHaveBeenLastCalledWith(
      expect.objectContaining({
        providerId: "opencode_go",
        model: "deepseek-v4.1-flash",
      }),
    );

    vi.mocked(props.onTestModel).mockRejectedValueOnce(
      new Error("model endpoint returned HTTP 402: Insufficient balance"),
    );
    await user.click(screen.getByRole("button", { name: "测试连接" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("HTTP 402");
  });

  it("新 API Key 在保存提供商之后写入", async () => {
    const user = userEvent.setup();
    const props = renderPanel();

    await user.click(screen.getByRole("button", { name: "编辑" }));
    await user.type(screen.getByLabelText("新 API Key"), "draft-secret");
    await user.click(screen.getByRole("button", { name: "保存设置" }));

    expect(props.onSave).toHaveBeenCalled();
    expect(props.onSaveKey).toHaveBeenCalledWith({
      providerId: "opencode_go",
      apiKey: "draft-secret",
    });
  });

  it("OpenCode Go 端点不匹配时提示并可一键切换", async () => {
    const user = userEvent.setup();
    renderPanel({
      settings: {
        ...settings,
        providers: [
          {
            ...opencode,
            baseUrl: "https://opencode.ai/inference/openai/v1",
          },
        ],
      },
    });

    await user.click(screen.getByRole("button", { name: "编辑" }));
    expect(screen.getByText(/只能用于 Go 专属端点/)).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "改用 Go 端点" }));
    expect(screen.getByLabelText("Base URL")).toHaveValue(
      "https://opencode.ai/inference/go/openai/v1",
    );
    expect(
      screen.queryByText(/只能用于 Go 专属端点/),
    ).not.toBeInTheDocument();
  });

  it("撤销修改恢复已保存内容", async () => {
    const user = userEvent.setup();
    renderPanel();

    await user.click(screen.getByRole("button", { name: "编辑" }));
    const label = screen.getByLabelText("显示名称");
    await user.clear(label);
    await user.type(label, "改过的名字");
    expect(screen.getByDisplayValue("改过的名字")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "撤销修改" }));
    expect(screen.queryByDisplayValue("改过的名字")).not.toBeInTheDocument();
    expect(
      screen.getAllByText("OpenCode Go", { selector: ".model-provider-name" }),
    ).toHaveLength(1);
  });

  it("读取失败时显示错误并允许重试", async () => {
    const props = renderPanel({
      loading: false,
      error: "核心连接中断",
    });
    expect(screen.getByText("核心连接中断")).toBeInTheDocument();
    await userEvent
      .setup()
      .click(screen.getByRole("button", { name: "重试" }));
    expect(props.onRefresh).toHaveBeenCalledTimes(1);
  });
});
