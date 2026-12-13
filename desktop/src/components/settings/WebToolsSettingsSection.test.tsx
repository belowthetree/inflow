import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";
import { MockDesktopBridge } from "../../bridge/MockDesktopBridge";
import { DesktopBridgeError } from "../../bridge/DesktopBridge";
import { createBridgeStub } from "../../test/bridgeStub";
import { WebToolsSettingsSection } from "./WebToolsSettingsSection";

describe("WebToolsSettingsSection", () => {
  it("默认开启开关，填写密钥即可启用 DeepSeek，并在暂停或清除密钥时清晰提示与回退", async () => {
    const user = userEvent.setup();
    const bridge = new MockDesktopBridge({ seed: false, latencyMs: 0 });
    const onClose = () => {};

    render(
      <WebToolsSettingsSection
        active
        bridge={bridge}
        mock
        onClose={onClose}
      />,
    );

    expect(
      await screen.findByTestId("web-tools-status-badge"),
    ).toHaveTextContent("内置抓取模式（未配置密钥）");
    expect(screen.getByTestId("web-tools-enabled")).toBeChecked();

    // 直接填写密钥与自定义地址，先测试再保存。
    const baseInput = screen.getByTestId("web-tools-base-url");
    await user.clear(baseInput);
    await user.type(baseInput, "https://proxy.example.com/ds");
    const keyInput = screen.getByTestId("web-tools-api-key");
    await user.type(keyInput, "sk-test-deepseek-key");

    await user.type(
      screen.getByTestId("web-tools-test-url"),
      "https://baike.baidu.com/item/1",
    );
    await user.click(screen.getByTestId("web-tools-test"));
    expect(
      await screen.findByTestId("web-tools-test-result"),
    ).toHaveTextContent("当前更改尚未保存");

    await user.click(screen.getByTestId("web-tools-save"));

    await waitFor(() => {
      expect(screen.getByTestId("web-tools-status-badge")).toHaveTextContent(
        "DeepSeek Fetch 已启用",
      );
    });
    expect(screen.getByTestId("web-tools-api-key")).toHaveValue("");
    expect(screen.getByTestId("web-tools-clear-key")).toBeInTheDocument();

    // 关闭开关并保存时展示暂停提示，支持一键启用。
    await user.click(screen.getByTestId("web-tools-enabled"));
    await user.click(screen.getByTestId("web-tools-save"));
    expect(
      await screen.findByTestId("web-tools-disabled-warning"),
    ).toBeInTheDocument();
    expect(screen.getByTestId("web-tools-status-badge")).toHaveTextContent(
      "已暂停（当前用内置抓取）",
    );

    await user.click(screen.getByTestId("web-tools-quick-enable"));
    await waitFor(() => {
      expect(screen.getByTestId("web-tools-status-badge")).toHaveTextContent(
        "DeepSeek Fetch 已启用",
      );
    });
    expect(
      screen.queryByTestId("web-tools-disabled-warning"),
    ).not.toBeInTheDocument();

    // 清除密钥后徽章提示回退内置抓取。
    await user.click(screen.getByTestId("web-tools-clear-key"));
    await waitFor(() => {
      expect(screen.getByTestId("web-tools-status-badge")).toHaveTextContent(
        "内置抓取模式（未配置密钥）",
      );
    });
    expect(screen.queryByTestId("web-tools-clear-key")).not.toBeInTheDocument();

    // 恢复默认设置（恢复默认地址并启用开关）。
    await user.click(screen.getByRole("button", { name: "恢复默认" }));
    await waitFor(() => {
      expect(screen.getByTestId("web-tools-base-url")).toHaveValue(
        "https://api.deepseek.com",
      );
    });
    expect(screen.getByTestId("web-tools-enabled")).toBeChecked();
  });

  it("测试失败时直接展示核心返回的错误信息", async () => {
    const user = userEvent.setup();
    const bridge = createBridgeStub({
      testWebTools: async () => {
        throw new DesktopBridgeError(
          "DeepSeek Web Tools API key is invalid or unauthorized (HTTP 401)",
          "model_http_error",
          { status: 401 },
        );
      },
    });

    render(
      <WebToolsSettingsSection
        active
        bridge={bridge}
        onClose={() => {}}
      />,
    );

    await screen.findByTestId("web-tools-status-badge");
    await user.click(screen.getByTestId("web-tools-test"));

    expect(await screen.findByRole("alert")).toHaveTextContent("HTTP 401");
  });
});
