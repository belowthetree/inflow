import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { SettingsDialog } from "./SettingsDialog";
import type { ParsingSettings, ParsingStatus } from "../bridge/types";
import { DEFAULT_PARSING_SETTINGS } from "../bridge/types";

const status: ParsingStatus = {
  settings: { ...DEFAULT_PARSING_SETTINGS },
  ocr: {
    mode: "auto",
    engine: "windows-ocr",
    available: true,
    detail: "中文(简体，中国)",
  },
  asr: {
    mode: "auto",
    engine: "null",
    available: false,
    detail: "未检测到可用的语音转写引擎",
  },
};

function renderDialog(
  overrides: Partial<Parameters<typeof SettingsDialog>[0]> = {},
) {
  const props = {
    open: true,
    settings: { ...DEFAULT_PARSING_SETTINGS },
    status,
    state: "ready" as const,
    error: null,
    saving: false,
    onClose: vi.fn(),
    onRefresh: vi.fn(),
    onSave: vi.fn().mockResolvedValue(undefined),
    ...overrides,
  };
  render(<SettingsDialog {...props} />);
  return props;
}

describe("SettingsDialog", () => {
  it("展示 OCR/ASR 配置与引擎检测结果", () => {
    renderDialog();

    expect(
      screen.getByRole("dialog", { name: "解析设置" }),
    ).toBeInTheDocument();
    expect(screen.getByLabelText("OCR 引擎")).toHaveValue("auto");
    expect(screen.getByLabelText("ASR 引擎")).toHaveValue("auto");
    expect(
      screen.getByLabelText("Windows OCR 语言标签"),
    ).toBeInTheDocument();
    expect(screen.getByText(/中文\(简体，中国\)/)).toBeInTheDocument();
    expect(screen.getByText(/未检测到可用的语音转写引擎/)).toBeInTheDocument();
  });

  it("修改引擎并保存完整草稿", async () => {
    const user = userEvent.setup();
    const props = renderDialog();

    await user.selectOptions(screen.getByLabelText("ASR 引擎"), "whisper_cpp");
    await user.type(screen.getByLabelText("whisper 命令或路径"), "C:\\tools\\whisper-cli.exe");
    await user.type(screen.getByLabelText("语音模型文件"), "C:\\models\\ggml-small.bin");
    await user.click(screen.getByRole("button", { name: "保存设置" }));

    expect(props.onSave).toHaveBeenCalledTimes(1);
    const saved = (props.onSave as ReturnType<typeof vi.fn>).mock
      .calls[0]?.[0] as ParsingSettings;
    expect(saved.asrEngine).toBe("whisper_cpp");
    expect(saved.asrCommand).toBe("C:\\tools\\whisper-cli.exe");
    expect(saved.asrModel).toBe("C:\\models\\ggml-small.bin");
  });

  it("显示后端错误并允许重新检测", async () => {
    const user = userEvent.setup();
    const props = renderDialog({
      state: "error",
      error: "核心连接中断",
    });

    expect(screen.getByText("核心连接中断")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "重新检测" }));
    expect(props.onRefresh).toHaveBeenCalledTimes(1);
  });
});
