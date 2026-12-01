import { useState } from "react";
import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import type {
  PipelineModelSettings,
  PipelineSettings,
  PipelineSettingsView,
} from "../bridge/types";
import { createBridgeStub, testPipelineSettingsView } from "../test/bridgeStub";
import { usePipelineSettings } from "./usePipelineSettings";

function completeDraft(): PipelineSettings {
  const settings = testPipelineSettingsView().settings;
  settings.stages[0].options.max_tags = 6;
  settings.stages[2].enabled = false;
  return settings;
}

function normalizedView(): PipelineSettingsView {
  const view = testPipelineSettingsView();
  view.settings.enabled = false;
  view.settings.stages[0].options.max_tags = 3;
  return view;
}

function modelSettings(
  selected: PipelineModelSettings["selected"] = null,
): PipelineModelSettings {
  return {
    options: [
      {
        providerId: "opencode_go",
        providerLabel: "OpenCode Go",
        model: "deepseek-v4.1-flash",
      },
    ],
    selected,
  };
}

function selectedModel(): PipelineModelSettings["selected"] {
  return {
    providerId: "opencode_go",
    providerLabel: "OpenCode Go",
    model: "deepseek-v4.1-flash",
  };
}

function Harness({
  bridge,
  enabled = true,
  draft,
}: {
  bridge: DesktopBridge;
  enabled?: boolean;
  draft: PipelineSettings;
}) {
  const controller = usePipelineSettings(bridge, enabled);
  const [modelRejected, setModelRejected] = useState(false);
  return (
    <div>
      <span data-testid="state">{controller.state}</span>
      <span data-testid="enabled">
        {controller.view ? String(controller.view.settings.enabled) : "none"}
      </span>
      <span data-testid="max-tags">
        {String(controller.view?.settings.stages[0]?.options.max_tags ?? "")}
      </span>
      <span data-testid="narrative-enabled">
        {controller.view
          ? String(controller.view.settings.stages[2]?.enabled)
          : "none"}
      </span>
      <span data-testid="error">{controller.error ?? ""}</span>
      <span data-testid="saving">{String(controller.saving)}</span>
      <span data-testid="model-state">{controller.modelState}</span>
      <span data-testid="model-options">
        {String(controller.pipelineModel?.options.length ?? 0)}
      </span>
      <span data-testid="model-selected">
        {controller.pipelineModel?.selected
          ? `${controller.pipelineModel.selected.providerId}::${controller.pipelineModel.selected.model}`
          : "none"}
      </span>
      <span data-testid="model-error">{controller.modelError ?? ""}</span>
      <span data-testid="model-saving">{String(controller.modelSaving)}</span>
      <span data-testid="model-rejected">{String(modelRejected)}</span>
      <button
        type="button"
        onClick={() => {
          void controller.save(draft).catch(() => undefined);
        }}
      >
        save
      </button>
      <button
        type="button"
        onClick={() => {
          setModelRejected(false);
          void controller
            .saveModel({
              providerId: "opencode_go",
              model: "deepseek-v4.1-flash",
            })
            .catch(() => setModelRejected(true));
        }}
      >
        save-model
      </button>
      <button
        type="button"
        onClick={() => {
          void controller
            .saveModel({ providerId: null, model: null })
            .catch(() => undefined);
        }}
      >
        clear-model
      </button>
      <button type="button" onClick={controller.refresh}>
        refresh
      </button>
    </div>
  );
}

describe("usePipelineSettings", () => {
  it("只在设置打开时读取，并保存完整草稿", async () => {
    const getPipelineSettings = vi
      .fn<DesktopBridge["getPipelineSettings"]>()
      .mockResolvedValue(testPipelineSettingsView());
    const updatePipelineSettings = vi
      .fn<DesktopBridge["updatePipelineSettings"]>()
      .mockResolvedValue(normalizedView());
    const bridge = createBridgeStub({
      getPipelineSettings,
      updatePipelineSettings,
    });
    const draft = completeDraft();

    const { rerender } = render(
      <Harness bridge={bridge} enabled={false} draft={draft} />,
    );
    expect(getPipelineSettings).not.toHaveBeenCalled();
    expect(screen.getByTestId("state")).toHaveTextContent("idle");

    rerender(<Harness bridge={bridge} enabled draft={draft} />);
    await waitFor(() =>
      expect(screen.getByTestId("state")).toHaveTextContent("ready"),
    );
    expect(getPipelineSettings).toHaveBeenCalledTimes(1);
    expect(screen.getByTestId("enabled")).toHaveTextContent("true");
    expect(screen.getByTestId("max-tags")).toHaveTextContent("8");

    await userEvent.click(screen.getByRole("button", { name: "save" }));

    // 保存使用界面草稿的完整内容（未改动的工序与选项也一并提交）。
    expect(updatePipelineSettings).toHaveBeenCalledTimes(1);
    expect(updatePipelineSettings.mock.calls[0]?.[0]).toEqual(draft);
    // 保存后以核心返回的规范化为准，而不是回显草稿。
    await waitFor(() =>
      expect(screen.getByTestId("enabled")).toHaveTextContent("false"),
    );
    expect(screen.getByTestId("max-tags")).toHaveTextContent("3");
    expect(screen.getByTestId("narrative-enabled")).toHaveTextContent("true");
    expect(screen.getByTestId("saving")).toHaveTextContent("false");
  });

  it("保存失败保留旧视图与真实错误，再次保存可恢复", async () => {
    const updatePipelineSettings = vi
      .fn<DesktopBridge["updatePipelineSettings"]>()
      .mockRejectedValueOnce(new Error("核心拒绝保存流水线设置"))
      .mockResolvedValueOnce(normalizedView());
    const bridge = createBridgeStub({ updatePipelineSettings });

    render(<Harness bridge={bridge} draft={completeDraft()} />);
    await waitFor(() =>
      expect(screen.getByTestId("state")).toHaveTextContent("ready"),
    );

    await userEvent.click(screen.getByRole("button", { name: "save" }));
    await waitFor(() =>
      expect(screen.getByTestId("error")).toHaveTextContent(
        "核心拒绝保存流水线设置",
      ),
    );
    expect(screen.getByTestId("enabled")).toHaveTextContent("true");
    expect(screen.getByTestId("max-tags")).toHaveTextContent("8");

    await userEvent.click(screen.getByRole("button", { name: "save" }));
    await waitFor(() =>
      expect(screen.getByTestId("error")).toHaveTextContent(""),
    );
    expect(screen.getByTestId("enabled")).toHaveTextContent("false");
    expect(screen.getByTestId("max-tags")).toHaveTextContent("3");
  });

  it("读取失败显示错误，重新读取后恢复", async () => {
    const getPipelineSettings = vi
      .fn<DesktopBridge["getPipelineSettings"]>()
      .mockRejectedValueOnce(new Error("核心连接中断"))
      .mockResolvedValueOnce(testPipelineSettingsView());
    const bridge = createBridgeStub({ getPipelineSettings });

    render(<Harness bridge={bridge} draft={completeDraft()} />);

    await waitFor(() =>
      expect(screen.getByTestId("state")).toHaveTextContent("error"),
    );
    expect(screen.getByTestId("error")).toHaveTextContent("核心连接中断");

    await userEvent.click(screen.getByRole("button", { name: "refresh" }));
    await waitFor(() =>
      expect(screen.getByTestId("state")).toHaveTextContent("ready"),
    );
    expect(screen.getByTestId("error")).toHaveTextContent("");
    expect(screen.getByTestId("enabled")).toHaveTextContent("true");
    expect(getPipelineSettings).toHaveBeenCalledTimes(2);
  });

  it("模型读取失败只影响模型区，不阻塞工序设置", async () => {
    const getPipelineModel = vi
      .fn<DesktopBridge["getPipelineModel"]>()
      .mockRejectedValue(new Error("模型读取失败"));
    const bridge = createBridgeStub({ getPipelineModel });

    render(<Harness bridge={bridge} draft={completeDraft()} />);

    await waitFor(() =>
      expect(screen.getByTestId("state")).toHaveTextContent("ready"),
    );
    await waitFor(() =>
      expect(screen.getByTestId("model-state")).toHaveTextContent("error"),
    );
    expect(screen.getByTestId("model-error")).toHaveTextContent("模型读取失败");
    expect(screen.getByTestId("error")).toHaveTextContent("");
    expect(screen.getByTestId("enabled")).toHaveTextContent("true");
    expect(screen.getByTestId("max-tags")).toHaveTextContent("8");
    expect(screen.getByTestId("model-options")).toHaveTextContent("0");
  });

  it("工序设置读取失败时模型区仍可用", async () => {
    const getPipelineSettings = vi
      .fn<DesktopBridge["getPipelineSettings"]>()
      .mockRejectedValue(new Error("设置读取失败"));
    const getPipelineModel = vi
      .fn<DesktopBridge["getPipelineModel"]>()
      .mockResolvedValue(modelSettings());
    const bridge = createBridgeStub({ getPipelineSettings, getPipelineModel });

    render(<Harness bridge={bridge} draft={completeDraft()} />);

    await waitFor(() =>
      expect(screen.getByTestId("state")).toHaveTextContent("error"),
    );
    await waitFor(() =>
      expect(screen.getByTestId("model-state")).toHaveTextContent("ready"),
    );
    expect(screen.getByTestId("error")).toHaveTextContent("设置读取失败");
    expect(screen.getByTestId("model-error")).toHaveTextContent("");
    expect(screen.getByTestId("model-options")).toHaveTextContent("1");
  });

  it("saveModel 用核心返回视图更新选择，保存中禁止重复提交", async () => {
    let resolveSave!: (value: PipelineModelSettings) => void;
    const updatePipelineModel = vi
      .fn<DesktopBridge["updatePipelineModel"]>()
      .mockImplementation(
        () =>
          new Promise<PipelineModelSettings>((resolve) => {
            resolveSave = resolve;
          }),
      );
    const bridge = createBridgeStub({ updatePipelineModel });

    render(<Harness bridge={bridge} draft={completeDraft()} />);
    await waitFor(() =>
      expect(screen.getByTestId("model-state")).toHaveTextContent("ready"),
    );

    const saveButton = screen.getByRole("button", { name: "save-model" });
    await userEvent.click(saveButton);
    await waitFor(() =>
      expect(screen.getByTestId("model-saving")).toHaveTextContent("true"),
    );
    expect(updatePipelineModel).toHaveBeenCalledTimes(1);
    expect(updatePipelineModel).toHaveBeenCalledWith({
      providerId: "opencode_go",
      model: "deepseek-v4.1-flash",
    });

    // 保存中再次触发不会重复调用核心。
    await userEvent.click(saveButton);
    expect(updatePipelineModel).toHaveBeenCalledTimes(1);

    act(() => {
      resolveSave(modelSettings(selectedModel()));
    });

    await waitFor(() =>
      expect(screen.getByTestId("model-saving")).toHaveTextContent("false"),
    );
    expect(screen.getByTestId("model-selected")).toHaveTextContent(
      "opencode_go::deepseek-v4.1-flash",
    );
    expect(screen.getByTestId("model-state")).toHaveTextContent("ready");
    expect(screen.getByTestId("model-error")).toHaveTextContent("");
  });

  it("saveModel 失败保留旧选择、写入模型错误并抛出", async () => {
    const updatePipelineModel = vi
      .fn<DesktopBridge["updatePipelineModel"]>()
      .mockRejectedValue(new Error("核心拒绝流水线模型"));
    const bridge = createBridgeStub({ updatePipelineModel });

    render(<Harness bridge={bridge} draft={completeDraft()} />);
    await waitFor(() =>
      expect(screen.getByTestId("model-state")).toHaveTextContent("ready"),
    );

    await userEvent.click(screen.getByRole("button", { name: "save-model" }));

    await waitFor(() =>
      expect(screen.getByTestId("model-error")).toHaveTextContent(
        "核心拒绝流水线模型",
      ),
    );
    expect(screen.getByTestId("model-rejected")).toHaveTextContent("true");
    expect(screen.getByTestId("model-selected")).toHaveTextContent("none");
    expect(screen.getByTestId("model-saving")).toHaveTextContent("false");
  });

  it("关闭设置后迟到的模型读取响应被丢弃", async () => {
    let resolveModel!: (value: PipelineModelSettings) => void;
    const getPipelineModel = vi
      .fn<DesktopBridge["getPipelineModel"]>()
      .mockImplementation(
        () =>
          new Promise<PipelineModelSettings>((resolve) => {
            resolveModel = resolve;
          }),
      );
    const bridge = createBridgeStub({ getPipelineModel });

    const { rerender } = render(
      <Harness bridge={bridge} draft={completeDraft()} />,
    );
    await waitFor(() =>
      expect(screen.getByTestId("model-state")).toHaveTextContent("loading"),
    );

    rerender(<Harness bridge={bridge} enabled={false} draft={completeDraft()} />);
    act(() => {
      resolveModel(modelSettings(selectedModel()));
    });

    await waitFor(() =>
      expect(screen.getByTestId("model-state")).toHaveTextContent("loading"),
    );
    expect(screen.getByTestId("model-options")).toHaveTextContent("0");
    expect(screen.getByTestId("model-selected")).toHaveTextContent("none");
  });
});
