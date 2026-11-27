import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { AgentPanel } from "./AgentPanel";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import type { AgentAskResult } from "../bridge/types";
import { createBridgeStub } from "../test/bridgeStub";

function result(
  sessionId: string,
  overrides: Partial<AgentAskResult> = {},
): AgentAskResult {
  return {
    sessionId,
    mode: "local",
    status: "answered",
    answer: "基于条目的回答",
    steps: 2,
    citations: [],
    ...overrides,
  };
}

describe("AgentPanel", () => {
  it("Enter 发送、Shift+Enter 换行，并在等待期间阻止重复提交", async () => {
    const user = userEvent.setup();
    let resolveAsk!: (value: AgentAskResult) => void;
    const agentAsk = vi.fn<DesktopBridge["agentAsk"]>().mockImplementation(
      () =>
        new Promise<AgentAskResult>((resolve) => {
          resolveAsk = resolve;
        }),
    );
    render(
      <AgentPanel
        bridge={createBridgeStub({ agentAsk })}
        modeLabel="本地核心"
        onOpenCitation={vi.fn()}
      />,
    );

    const input = screen.getByLabelText("向 Agent 提问");
    await user.type(input, "第一行");
    await user.keyboard("{Shift>}{Enter}{/Shift}");
    await user.type(input, "第二行");
    expect(input).toHaveValue("第一行\n第二行");
    expect(agentAsk).not.toHaveBeenCalled();

    await user.keyboard("{Enter}");
    expect(agentAsk).toHaveBeenCalledTimes(1);
    expect(screen.getByRole("button", { name: "发送问题" })).toBeDisabled();
    expect(screen.getByText("正在检索并整理回答")).toBeInTheDocument();

    await user.type(input, "等待时的新问题");
    await user.keyboard("{Enter}");
    expect(agentAsk).toHaveBeenCalledTimes(1);

    await act(async () => {
      resolveAsk(result("session-A"));
    });
    expect(await screen.findByText("基于条目的回答")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "发送问题" })).toBeEnabled();
  });

  it("同一会话复用 sessionId，新对话生成新 ID 并清空消息", async () => {
    const user = userEvent.setup();
    const agentAsk = vi
      .fn<DesktopBridge["agentAsk"]>()
      .mockImplementation(async (input) => result(input.sessionId ?? "generated"));
    render(
      <AgentPanel
        bridge={createBridgeStub({ agentAsk })}
        modeLabel="本地核心"
        onOpenCitation={vi.fn()}
      />,
    );

    const input = screen.getByLabelText("向 Agent 提问");
    await user.type(input, "第一个问题{Enter}");
    await waitFor(() => expect(agentAsk).toHaveBeenCalledTimes(1));
    const firstSessionId = agentAsk.mock.calls[0]?.[0].sessionId;
    expect(firstSessionId).toBeTruthy();

    await user.type(input, "第二个问题{Enter}");
    await waitFor(() => expect(agentAsk).toHaveBeenCalledTimes(2));
    expect(agentAsk.mock.calls[1]?.[0].sessionId).toBe(firstSessionId);

    await user.click(screen.getByRole("button", { name: /新对话/ }));
    expect(screen.queryAllByLabelText("你的消息")).toHaveLength(0);
    expect(screen.getByText("从自己的信息里找到答案")).toBeInTheDocument();

    await user.type(input, "新会话的问题{Enter}");
    await waitFor(() => expect(agentAsk).toHaveBeenCalledTimes(3));
    expect(agentAsk.mock.calls[2]?.[0].sessionId).toBeTruthy();
    expect(agentAsk.mock.calls[2]?.[0].sessionId).not.toBe(firstSessionId);
  });

  it("显示请求错误，重试不重复添加用户消息", async () => {
    const user = userEvent.setup();
    const agentAsk = vi
      .fn<DesktopBridge["agentAsk"]>()
      .mockRejectedValueOnce(new Error("核心连接中断"))
      .mockResolvedValueOnce(result("session-retry"));
    render(
      <AgentPanel
        bridge={createBridgeStub({ agentAsk })}
        modeLabel="本地核心"
        onOpenCitation={vi.fn()}
      />,
    );

    await user.type(screen.getByLabelText("向 Agent 提问"), "检索周报{Enter}");
    expect(await screen.findByRole("alert")).toHaveTextContent("核心连接中断");
    expect(screen.getAllByLabelText("你的消息")).toHaveLength(1);

    await user.click(screen.getByRole("button", { name: "重试上一条问题" }));
    expect(await screen.findByText("基于条目的回答")).toBeInTheDocument();
    expect(agentAsk).toHaveBeenCalledTimes(2);
    expect(screen.getAllByLabelText("你的消息")).toHaveLength(1);
  });

  it("模型不可用且 answer 为 null 时展示诚实的状态说明", async () => {
    const user = userEvent.setup();
    const agentAsk = vi.fn<DesktopBridge["agentAsk"]>().mockResolvedValue(
      result("session-offline", {
        status: "llm_unavailable",
        answer: null,
        steps: 0,
      }),
    );
    render(
      <AgentPanel
        bridge={createBridgeStub({ agentAsk })}
        modeLabel="本地核心"
        onOpenCitation={vi.fn()}
      />,
    );

    await user.type(screen.getByLabelText("向 Agent 提问"), "你好{Enter}");
    expect(
      await screen.findByText(/模型当前不可用。请检查设置中的提供商与 API Key/),
    ).toBeInTheDocument();
  });
});
