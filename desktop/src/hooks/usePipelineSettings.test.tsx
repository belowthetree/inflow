import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import type { PipelineSettings, PipelineSettingsView } from "../bridge/types";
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
      <button
        type="button"
        onClick={() => {
          void controller.save(draft).catch(() => undefined);
        }}
      >
        save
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
});
