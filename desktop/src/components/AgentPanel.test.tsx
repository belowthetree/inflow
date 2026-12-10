import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { AgentPanel } from "./AgentPanel";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import type {
  AgentAskResult,
  AgentRunPage,
  AgentSessionDetail,
  AgentSessionSummary,
  AgentStreamEvent,
} from "../bridge/types";
import { createBridgeStub } from "../test/bridgeStub";

function result(
  sessionId: string,
  overrides: Partial<AgentAskResult> = {},
): AgentAskResult {
  return {
    sessionId,
    mode: "llm",
    status: "answered",
    answer: "基于条目的回答",
    steps: 2,
    citations: [],
    ...overrides,
  };
}

function page(
  overrides: Partial<AgentRunPage> = {},
): AgentRunPage {
  return {
    runId: "run-1",
    cursor: 1,
    events: [],
    done: false,
    result: null,
    ...overrides,
  };
}

function textEvent(text: string): AgentStreamEvent {
  return { type: "text", text };
}

function renderPanel(overrides: Partial<DesktopBridge> = {}) {
  const bridge = createBridgeStub(overrides);
  render(
    <AgentPanel
      bridge={bridge}
      modeLabel="本地核心"
      onOpenCitation={vi.fn()}
    />,
  );
  return bridge;
}

describe("AgentPanel", () => {
  it("Enter 发送、Shift+Enter 换行，并在流式期间阻止重复提交", async () => {
    const user = userEvent.setup();
    let resolvePage!: (value: AgentRunPage) => void;
    const agentStart = vi
      .fn<DesktopBridge["agentStart"]>()
      .mockResolvedValue({ runId: "run-1", sessionId: "session-A" });
    const agentEvents = vi
      .fn<DesktopBridge["agentEvents"]>()
      .mockImplementationOnce(
        () =>
          new Promise<AgentRunPage>((resolve) => {
            resolvePage = resolve;
          }),
      );
    renderPanel({ agentStart, agentEvents });

    const input = screen.getByLabelText("向 Agent 提问");
    await user.type(input, "第一行");
    await user.keyboard("{Shift>}{Enter}{/Shift}");
    await user.type(input, "第二行");
    expect(input).toHaveValue("第一行\n第二行");
    expect(agentStart).not.toHaveBeenCalled();

    await user.keyboard("{Enter}");
    await waitFor(() => expect(agentStart).toHaveBeenCalledTimes(1));
    expect(screen.getByRole("button", { name: "发送问题" })).toBeDisabled();
    expect(
      screen.getByRole("button", { name: "停止生成" }),
    ).toBeInTheDocument();
    expect(screen.getByText("正在连接模型…")).toBeInTheDocument();

    await user.type(input, "等待时的新问题");
    await user.keyboard("{Enter}");
    expect(agentStart).toHaveBeenCalledTimes(1);

    await act(async () => {
      resolvePage(
        page({
          events: [textEvent("基于条目的回答")],
          done: true,
          result: result("session-A"),
        }),
      );
    });
    expect(await screen.findByText("基于条目的回答")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "发送问题" })).toBeEnabled();
    expect(
      screen.queryByRole("button", { name: "停止生成" }),
    ).not.toBeInTheDocument();
  });

  it("先显示工具活动，再逐段追加模型文本", async () => {
    const user = userEvent.setup();
    const agentStart = vi
      .fn<DesktopBridge["agentStart"]>()
      .mockResolvedValue({ runId: "run-2", sessionId: "session-tools" });
    const agentEvents = vi
      .fn<DesktopBridge["agentEvents"]>()
      .mockResolvedValueOnce(
        page({
          cursor: 1,
          events: [{ type: "tool", phase: "start", name: "info_search" }],
        }),
      )
      .mockResolvedValueOnce(
        page({
          cursor: 3,
          events: [
            { type: "tool", phase: "end", name: "info_search", ok: true },
            textEvent("你"),
          ],
        }),
      )
      .mockResolvedValueOnce(
        page({
          cursor: 4,
          events: [textEvent("好")],
          done: true,
          result: result("session-tools", { answer: "你好" }),
        }),
      );
    renderPanel({ agentStart, agentEvents });

    await user.type(screen.getByLabelText("向 Agent 提问"), "查一下{Enter}");
    expect(
      await screen.findByText("正在检索本地信息…"),
    ).toBeInTheDocument();
    expect(await screen.findByText("你好")).toBeInTheDocument();
    await waitFor(() => expect(agentEvents).toHaveBeenCalledTimes(3));
  });

  it("完成时补齐引用，点击引用打开条目", async () => {
    const user = userEvent.setup();
    const onOpenCitation = vi.fn();
    const citation = {
      index: 1,
      itemId: "item-1",
      documentId: "doc-1",
      chunkId: "chunk-1",
      title: "悬浮球设计",
      sourceLocator: null,
      snippet: "拖动到屏幕边缘",
    };
    const agentStart = vi
      .fn<DesktopBridge["agentStart"]>()
      .mockResolvedValue({ runId: "run-3", sessionId: "session-cite" });
    const agentEvents = vi
      .fn<DesktopBridge["agentEvents"]>()
      .mockResolvedValueOnce(
        page({
          cursor: 2,
          events: [textEvent("找到条目")],
        }),
      )
      .mockResolvedValueOnce(
        page({
          cursor: 2,
          events: [],
          done: true,
          result: result("session-cite", {
            answer: "找到条目",
            citations: [citation],
          }),
        }),
      );
    const bridge = createBridgeStub({ agentStart, agentEvents });
    render(
      <AgentPanel
        bridge={bridge}
        modeLabel="本地核心"
        onOpenCitation={onOpenCitation}
      />,
    );

    await user.type(screen.getByLabelText("向 Agent 提问"), "悬浮球{Enter}");
    const button = await screen.findByRole("button", {
      name: "打开引用 1：悬浮球设计",
    });
    await user.click(button);
    expect(onOpenCitation).toHaveBeenCalledWith("item-1");
  });

  it("停止生成会取消运行、保留已收到文本并结束轮询", async () => {
    const user = userEvent.setup();
    const agentStart = vi
      .fn<DesktopBridge["agentStart"]>()
      .mockResolvedValue({ runId: "run-4", sessionId: "session-stop" });
    const agentEvents = vi
      .fn<DesktopBridge["agentEvents"]>()
      .mockResolvedValueOnce(
        page({ cursor: 1, events: [textEvent("部分回答")] }),
      )
      .mockImplementation(
        () => new Promise<AgentRunPage>(() => undefined),
      );
    const agentCancel = vi
      .fn<DesktopBridge["agentCancel"]>()
      .mockResolvedValue({ cancelled: true });
    renderPanel({ agentStart, agentEvents, agentCancel });

    await user.type(screen.getByLabelText("向 Agent 提问"), "慢问题{Enter}");
    expect(await screen.findByText("部分回答")).toBeInTheDocument();

    const callsBeforeStop = agentEvents.mock.calls.length;
    await user.click(screen.getByRole("button", { name: "停止生成" }));

    expect(agentCancel).toHaveBeenCalledWith("run-4");
    expect(screen.getByText("部分回答")).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "停止生成" }),
    ).not.toBeInTheDocument();
    await user.type(screen.getByLabelText("向 Agent 提问"), "继续问");
    expect(screen.getByRole("button", { name: "发送问题" })).toBeEnabled();
    await new Promise((resolve) => setTimeout(resolve, 250));
    expect(agentEvents.mock.calls.length).toBe(callsBeforeStop);
  });

  it("启动失败显示错误，重试不重复添加用户消息", async () => {
    const user = userEvent.setup();
    const agentStart = vi
      .fn<DesktopBridge["agentStart"]>()
      .mockRejectedValueOnce(new Error("核心连接中断"))
      .mockResolvedValueOnce({ runId: "run-5", sessionId: "session-retry" });
    const agentEvents = vi
      .fn<DesktopBridge["agentEvents"]>()
      .mockResolvedValue(
        page({
          done: true,
          events: [textEvent("基于条目的回答")],
          result: result("session-retry"),
        }),
      );
    renderPanel({ agentStart, agentEvents });

    await user.type(screen.getByLabelText("向 Agent 提问"), "检索周报{Enter}");
    expect(await screen.findByRole("alert")).toHaveTextContent("核心连接中断");
    expect(screen.getAllByLabelText("你的消息")).toHaveLength(1);

    await user.click(screen.getByRole("button", { name: "重试上一条问题" }));
    expect(await screen.findByText("基于条目的回答")).toBeInTheDocument();
    expect(agentStart).toHaveBeenCalledTimes(2);
    expect(screen.getAllByLabelText("你的消息")).toHaveLength(1);
  });

  it("模型不可用且 answer 为 null 时展示诚实的状态说明", async () => {
    const user = userEvent.setup();
    const agentStart = vi
      .fn<DesktopBridge["agentStart"]>()
      .mockResolvedValue({ runId: "run-6", sessionId: "session-offline" });
    const agentEvents = vi
      .fn<DesktopBridge["agentEvents"]>()
      .mockResolvedValue(
        page({
          done: true,
          result: result("session-offline", {
            status: "llm_unavailable",
            answer: null,
            steps: 0,
          }),
        }),
      );
    renderPanel({ agentStart, agentEvents });

    await user.type(screen.getByLabelText("向 Agent 提问"), "你好{Enter}");
    expect(
      await screen.findByText(/模型当前不可用。请检查设置中的提供商与 API Key/),
    ).toBeInTheDocument();
  });

  it("展开历史会话、加载选中会话并继续在该会话提问", async () => {
    const user = userEvent.setup();
    const summary: AgentSessionSummary = {
      sessionId: "old-session",
      title: "旧的周报问题",
      createdAt: "2026-11-27T10:00:00.000Z",
      updatedAt: "2026-11-27T10:05:00.000Z",
      messageCount: 2,
    };
    const detail: AgentSessionDetail = {
      sessionId: "old-session",
      title: summary.title,
      createdAt: summary.createdAt,
      updatedAt: summary.updatedAt,
      messages: [
        {
          id: "old-user",
          role: "user",
          content: "以前的问题",
          // 真实核心的用户消息不带这些字段的语义值；generated 类型按
          // AgentSessionMessage 的 wire 形状要求它们存在（steps 为 null）
          status: null,
          mode: null,
          steps: 0,
          citations: [],
          createdAt: summary.createdAt,
        },
        {
          id: "old-agent",
          role: "agent",
          content: "以前的回答",
          status: "answered",
          mode: "llm",
          steps: 2,
          citations: [],
          createdAt: summary.updatedAt,
        },
      ],
    };
    const listAgentSessions = vi
      .fn<DesktopBridge["listAgentSessions"]>()
      .mockResolvedValue({ sessions: [summary], total: 1 });
    const getAgentSession = vi
      .fn<DesktopBridge["getAgentSession"]>()
      .mockResolvedValue(detail);
    const agentStart = vi
      .fn<DesktopBridge["agentStart"]>()
      .mockResolvedValue({ runId: "run-old", sessionId: "old-session" });
    const agentEvents = vi
      .fn<DesktopBridge["agentEvents"]>()
      .mockResolvedValue(
        page({
          done: true,
          events: [textEvent("新回答")],
          result: result("old-session", { answer: "新回答" }),
        }),
      );
    renderPanel({
      agentStart,
      agentEvents,
      listAgentSessions,
      getAgentSession,
    });

    await user.click(
      screen.getByRole("button", { name: "查看历史会话" }),
    );
    expect(await screen.findByText("旧的周报问题")).toBeInTheDocument();
    expect(screen.getByText(/2 条消息/)).toBeInTheDocument();

    await user.click(
      screen.getByRole("button", { name: /旧的周报问题/ }),
    );
    expect(await screen.findByText("以前的问题")).toBeInTheDocument();
    expect(screen.getByText("以前的回答")).toBeInTheDocument();

    await user.type(screen.getByLabelText("向 Agent 提问"), "继续问{Enter}");
    await waitFor(() => expect(agentStart).toHaveBeenCalledTimes(1));
    expect(agentStart.mock.calls[0]?.[0].sessionId).toBe("old-session");
    expect(await screen.findByText("新回答")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: /新对话/ }));
    expect(screen.queryAllByLabelText("你的消息")).toHaveLength(0);
  });

  it("历史会话为空、加载失败与重试", async () => {
    const user = userEvent.setup();
    const listAgentSessions = vi
      .fn<DesktopBridge["listAgentSessions"]>()
      .mockRejectedValueOnce(new Error("核心连接中断"))
      .mockResolvedValueOnce({ sessions: [], total: 0 });
    renderPanel({ listAgentSessions });

    await user.click(
      screen.getByRole("button", { name: "查看历史会话" }),
    );
    expect(await screen.findByRole("alert")).toHaveTextContent("核心连接中断");
    await user.click(screen.getByRole("button", { name: "重试" }));
    expect(
      await screen.findByText(/还没有历史会话/),
    ).toBeInTheDocument();
    expect(listAgentSessions).toHaveBeenCalledTimes(2);
  });

  it("切换历史会话会先停止正在生成的运行", async () => {
    const user = userEvent.setup();
    const summary: AgentSessionSummary = {
      sessionId: "old-session",
      title: "旧会话",
      createdAt: "2026-11-27T10:00:00.000Z",
      updatedAt: "2026-11-27T10:00:00.000Z",
      messageCount: 1,
    };
    const agentStart = vi
      .fn<DesktopBridge["agentStart"]>()
      .mockResolvedValue({ runId: "run-active", sessionId: "active-session" });
    const agentEvents = vi
      .fn<DesktopBridge["agentEvents"]>()
      .mockImplementation(() => new Promise<AgentRunPage>(() => undefined));
    const agentCancel = vi
      .fn<DesktopBridge["agentCancel"]>()
      .mockResolvedValue({ cancelled: true });
    const listAgentSessions = vi
      .fn<DesktopBridge["listAgentSessions"]>()
      .mockResolvedValue({ sessions: [summary], total: 1 });
    const getAgentSession = vi
      .fn<DesktopBridge["getAgentSession"]>()
      .mockResolvedValue({
        sessionId: "old-session",
        title: summary.title,
        createdAt: summary.createdAt,
        updatedAt: summary.updatedAt,
        messages: [
          {
            id: "old-user",
            role: "user",
            content: "历史里的问题",
            status: null,
            mode: null,
            steps: 0,
            citations: [],
            createdAt: summary.createdAt,
          },
        ],
      });
    renderPanel({
      agentStart,
      agentEvents,
      agentCancel,
      listAgentSessions,
      getAgentSession,
    });

    await user.type(screen.getByLabelText("向 Agent 提问"), "正在生成{Enter}");
    await waitFor(() => expect(agentStart).toHaveBeenCalledTimes(1));
    await user.click(
      screen.getByRole("button", { name: "查看历史会话" }),
    );
    await user.click(await screen.findByRole("button", { name: /旧会话/ }));

    expect(agentCancel).toHaveBeenCalledWith("run-active");
    expect(await screen.findByText("历史里的问题")).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "停止生成" }),
    ).not.toBeInTheDocument();
  });

  it("同一会话复用 sessionId，新对话生成新 ID 并清空消息", async () => {    const user = userEvent.setup();
    const agentStart = vi
      .fn<DesktopBridge["agentStart"]>()
      .mockImplementation(async (input) => ({
        runId: `run-${agentStart.mock.calls.length}`,
        sessionId: input.sessionId ?? "generated",
      }));
    const agentEvents = vi
      .fn<DesktopBridge["agentEvents"]>()
      .mockResolvedValue(
        page({
          done: true,
          events: [textEvent("回答")],
          result: result("session", { answer: "回答" }),
        }),
      );
    renderPanel({ agentStart, agentEvents });

    const input = screen.getByLabelText("向 Agent 提问");
    await user.type(input, "第一个问题{Enter}");
    await waitFor(() => expect(agentStart).toHaveBeenCalledTimes(1));
    const firstSessionId = agentStart.mock.calls[0]?.[0].sessionId;
    expect(firstSessionId).toBeTruthy();

    await waitFor(() =>
      expect(
        screen.queryByRole("button", { name: "停止生成" }),
      ).not.toBeInTheDocument(),
    );
    await user.type(input, "第二个问题{Enter}");
    await waitFor(() => expect(agentStart).toHaveBeenCalledTimes(2));
    expect(agentStart.mock.calls[1]?.[0].sessionId).toBe(firstSessionId);

    await user.click(screen.getByRole("button", { name: /新对话/ }));
    expect(screen.queryAllByLabelText("你的消息")).toHaveLength(0);
    expect(screen.getByText("从自己的信息里找到答案")).toBeInTheDocument();

    await user.type(input, "新会话的问题{Enter}");
    await waitFor(() => expect(agentStart).toHaveBeenCalledTimes(3));
    expect(agentStart.mock.calls[2]?.[0].sessionId).toBeTruthy();
    expect(agentStart.mock.calls[2]?.[0].sessionId).not.toBe(firstSessionId);
  });

  it("勾选允许本次写入才传 confirmedTools，且每次发送后复位", async () => {
    const user = userEvent.setup();
    const agentStart = vi
      .fn<DesktopBridge["agentStart"]>()
      .mockResolvedValue({ runId: "run-write", sessionId: "session-write" });
    const agentEvents = vi
      .fn<DesktopBridge["agentEvents"]>()
      .mockResolvedValue(
        page({
          done: true,
          events: [textEvent("回答")],
          result: result("session-write", { answer: "回答" }),
        }),
      );
    renderPanel({ agentStart, agentEvents });

    const allowWrites = screen.getByTestId("agent-allow-writes");
    expect(allowWrites).not.toBeChecked();
    expect(
      screen.getByText(/允许后 Agent 可在本次对话中新增 \/ 修改条目与记忆条目/),
    ).toBeInTheDocument();

    const input = screen.getByLabelText("向 Agent 提问");
    await user.type(input, "第一个问题{Enter}");
    await waitFor(() => expect(agentStart).toHaveBeenCalledTimes(1));
    // 未勾选时不新增该字段，保持旧的只读参数形状。
    expect(agentStart.mock.calls[0]?.[0]).not.toHaveProperty("confirmedTools");
    expect(allowWrites).not.toBeChecked();

    await waitFor(() =>
      expect(
        screen.queryByRole("button", { name: "停止生成" }),
      ).not.toBeInTheDocument(),
    );

    await user.click(allowWrites);
    expect(allowWrites).toBeChecked();
    await user.type(input, "写入一条记忆{Enter}");
    await waitFor(() => expect(agentStart).toHaveBeenCalledTimes(2));
    expect(agentStart.mock.calls[1]?.[0].confirmedTools).toEqual([
      "info_capture",
      "info_update",
      "memory_upsert",
      "memory_feedback",
    ]);
    // 逐次授权：发送后立即复位，下一次回到只读。
    await waitFor(() => expect(allowWrites).not.toBeChecked());
  });

  it("记忆写工具的活动文案可读且不显示工具参数里的标题与正文", async () => {
    const user = userEvent.setup();
    // 核心事件类型没有 arguments 字段；这里额外塞入 title/content，验证界面只按
    // 工具名给固定文案，绝不把工具参数渲染出来（未来核心若透传参数也不能泄漏）。
    const toolEvent = (
      name: string,
      extra: Record<string, unknown> = {},
    ): AgentStreamEvent =>
      ({ type: "tool", phase: "start", name, ...extra }) as AgentStreamEvent;
    const agentStart = vi
      .fn<DesktopBridge["agentStart"]>()
      .mockResolvedValue({ runId: "run-memory", sessionId: "session-memory" });
    const agentEvents = vi
      .fn<DesktopBridge["agentEvents"]>()
      .mockResolvedValueOnce(
        page({
          cursor: 1,
          events: [
            toolEvent("memory_upsert", {
              title: "机密笔记标题",
              content: "机密笔记正文",
            }),
          ],
        }),
      )
      .mockResolvedValueOnce(
        page({
          cursor: 2,
          events: [
            toolEvent("memory_feedback", {
              title: "机密笔记标题",
              content: "机密笔记正文",
            }),
          ],
        }),
      )
      .mockResolvedValueOnce(
        page({
          cursor: 3,
          events: [],
          done: true,
          result: result("session-memory", { answer: "已写入" }),
        }),
      );
    renderPanel({ agentStart, agentEvents });

    await user.type(screen.getByLabelText("向 Agent 提问"), "记住这条{Enter}");

    expect(await screen.findByText("正在写入记忆条目…")).toBeInTheDocument();
    expect(
      await screen.findByText("正在确认记忆条目…"),
    ).toBeInTheDocument();
    expect(screen.queryByText("机密笔记标题")).not.toBeInTheDocument();
    expect(screen.queryByText("机密笔记正文")).not.toBeInTheDocument();
  });

  it("多轮工具调用前导叙述不会拼接进最终回答，并以规范 answer 收口", async () => {
    const user = userEvent.setup();
    const agentStart = vi
      .fn<DesktopBridge["agentStart"]>()
      .mockResolvedValue({ runId: "run-clean", sessionId: "session-clean" });
    const agentEvents = vi
      .fn<DesktopBridge["agentEvents"]>()
      .mockResolvedValueOnce(
        page({
          cursor: 3,
          events: [
            textEvent("I'll look into this."),
            { type: "tool", phase: "start", name: "info_search" },
            { type: "tool", phase: "end", name: "info_search", ok: true },
          ],
        }),
      )
      .mockResolvedValueOnce(
        page({
          cursor: 6,
          events: [
            textEvent("Let me dig deeper."),
            { type: "tool", phase: "start", name: "info_folder_entries" },
            { type: "tool", phase: "end", name: "info_folder_entries", ok: true },
          ],
        }),
      )
      .mockResolvedValueOnce(
        page({
          cursor: 7,
          events: [textEvent("已在 model 文件夹中找到石塔相关资源。")],
          done: true,
          result: result("session-clean", {
            answer: "已在 model 文件夹中找到石塔相关资源。",
          }),
        }),
      );
    renderPanel({ agentStart, agentEvents });

    await user.type(screen.getByLabelText("向 Agent 提问"), "塔{Enter}");
    expect(
      await screen.findByText("已在 model 文件夹中找到石塔相关资源。"),
    ).toBeInTheDocument();
    expect(screen.queryByText(/I'll look into this/)).not.toBeInTheDocument();
    expect(screen.queryByText(/Let me dig deeper/)).not.toBeInTheDocument();
  });

  it("no_answer 时不泄露 INSUFFICIENT_EVIDENCE 哨兵并显示中文提示", async () => {
    const user = userEvent.setup();
    const agentStart = vi
      .fn<DesktopBridge["agentStart"]>()
      .mockResolvedValue({ runId: "run-noans", sessionId: "session-noans" });
    const agentEvents = vi
      .fn<DesktopBridge["agentEvents"]>()
      .mockResolvedValue(
        page({
          cursor: 1,
          events: [textEvent("INSUFFICIENT_EVIDENCE")],
          done: true,
          result: result("session-noans", {
            status: "no_answer",
            answer: null,
          }),
        }),
      );
    renderPanel({ agentStart, agentEvents });

    await user.type(screen.getByLabelText("向 Agent 提问"), "不存在的资料{Enter}");
    expect(
      await screen.findByText("当前信息库没有足够的依据回答这个问题。"),
    ).toBeInTheDocument();
    expect(screen.queryByText(/INSUFFICIENT_EVIDENCE/)).not.toBeInTheDocument();
  });

  it("max_steps 且 answer 为 null 时显示检索步数上限中文说明", async () => {
    const user = userEvent.setup();
    const agentStart = vi
      .fn<DesktopBridge["agentStart"]>()
      .mockResolvedValue({ runId: "run-max", sessionId: "session-max" });
    const agentEvents = vi
      .fn<DesktopBridge["agentEvents"]>()
      .mockResolvedValue(
        page({
          cursor: 2,
          events: [
            { type: "tool", phase: "start", name: "info_search" },
            { type: "tool", phase: "end", name: "info_search", ok: true },
          ],
          done: true,
          result: result("session-max", {
            status: "max_steps",
            answer: null,
            steps: 8,
          }),
        }),
      );
    renderPanel({ agentStart, agentEvents });

    await user.type(screen.getByLabelText("向 Agent 提问"), "复杂查询{Enter}");
    expect(
      await screen.findByText(
        "本次检索步骤已达上限，暂未生成完整回答，请尝试细化问题或重试。",
      ),
    ).toBeInTheDocument();
  });
});
