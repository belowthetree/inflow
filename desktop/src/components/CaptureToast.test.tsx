import { act, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { useCaptureToast } from "../hooks/useCaptureToast";
import type { ShowCaptureToastInput } from "../hooks/useCaptureToast";
import { CaptureToast } from "./CaptureToast";

function ToastHarness({
  variant = "floating",
  onOpenItem,
}: {
  variant?: "floating" | "inline";
  onOpenItem?: (itemId: string) => void;
}) {
  const { toast, showToast, dismissToast } = useCaptureToast();
  return (
    <div>
      <button
        type="button"
        onClick={() =>
          showToast({
            tone: "success",
            title: "已添加信息",
            message: "已收入「项目周报」· 已保存",
            itemId: "item-1",
          })
        }
      >
        触发成功提示
      </button>
      <button
        type="button"
        onClick={() =>
          showToast({
            tone: "error",
            title: "添加失败",
            message: "磁盘写入失败，请稍后重试。",
          })
        }
      >
        触发失败提示
      </button>
      <button
        type="button"
        onClick={() =>
          showToast({
            tone: "info",
            title: "正在添加",
            message: "正在收入文件或文件夹…",
          })
        }
      >
        触发进行中提示
      </button>
      <button
        type="button"
        onClick={() =>
          showToast({
            tone: "success",
            title: "已添加网页",
            message: "已添加网页「example.com」· 后台正在抓取正文与图片",
            itemId: "item-2",
          } satisfies ShowCaptureToastInput)
        }
      >
        触发第二条成功提示
      </button>
      <CaptureToast
        toast={toast}
        variant={variant}
        onDismiss={dismissToast}
        onOpenItem={onOpenItem}
      />
    </div>
  );
}

describe("CaptureToast 与 useCaptureToast", () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it("成功提示弹出 role=status 并在 4000ms 后自动消失", () => {
    const { container } = render(<ToastHarness />);
    expect(screen.queryByTestId("capture-toast")).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "触发成功提示" }));

    const toast = screen.getByTestId("capture-toast");
    expect(toast).toHaveAttribute("role", "status");
    expect(toast).toHaveAttribute("data-tone", "success");
    expect(toast).toHaveTextContent("已添加信息");
    expect(toast).toHaveTextContent("已收入「项目周报」· 已保存");
    expect(container.querySelector(".capture-toast-host.is-floating")).toBeInTheDocument();

    act(() => {
      vi.advanceTimersByTime(3999);
    });
    expect(screen.getByTestId("capture-toast")).toBeInTheDocument();

    act(() => {
      vi.advanceTimersByTime(1);
    });
    expect(screen.queryByTestId("capture-toast")).not.toBeInTheDocument();
  });

  it("失败提示弹出 role=alert 并在 6000ms 后自动消失", () => {
    render(<ToastHarness variant="inline" />);

    fireEvent.click(screen.getByRole("button", { name: "触发失败提示" }));

    const toast = screen.getByTestId("capture-toast");
    expect(toast).toHaveAttribute("role", "alert");
    expect(toast).toHaveAttribute("data-tone", "error");
    expect(toast).toHaveTextContent("添加失败");
    expect(toast).toHaveTextContent("磁盘写入失败，请稍后重试。");
    expect(screen.queryByRole("button", { name: "查看" })).not.toBeInTheDocument();

    act(() => {
      vi.advanceTimersByTime(5999);
    });
    expect(screen.getByTestId("capture-toast")).toBeInTheDocument();

    act(() => {
      vi.advanceTimersByTime(1);
    });
    expect(screen.queryByTestId("capture-toast")).not.toBeInTheDocument();
  });

  it("支持点击关闭按钮立即收起，也支持点击「查看」打开对应条目并收起", () => {
    const onOpenItem = vi.fn();
    render(<ToastHarness onOpenItem={onOpenItem} />);

    fireEvent.click(screen.getByRole("button", { name: "触发成功提示" }));
    fireEvent.click(screen.getByRole("button", { name: "关闭提示" }));
    expect(screen.queryByTestId("capture-toast")).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "触发成功提示" }));
    fireEvent.click(screen.getByRole("button", { name: "查看" }));
    expect(onOpenItem).toHaveBeenCalledWith("item-1");
    expect(screen.queryByTestId("capture-toast")).not.toBeInTheDocument();
  });

  it("连续触发多条提示时重置自动关闭计时器并更新展示内容", () => {
    render(<ToastHarness />);

    fireEvent.click(screen.getByRole("button", { name: "触发成功提示" }));
    act(() => {
      vi.advanceTimersByTime(3000);
    });
    expect(screen.getByTestId("capture-toast")).toHaveTextContent("项目周报");

    fireEvent.click(screen.getByRole("button", { name: "触发第二条成功提示" }));
    act(() => {
      vi.advanceTimersByTime(2000);
    });
    // 若未重置计时器，此时早已超过首条的 4000ms；新提示应依然可见。
    expect(screen.getByTestId("capture-toast")).toHaveTextContent("example.com");

    act(() => {
      vi.advanceTimersByTime(2000);
    });
    expect(screen.queryByTestId("capture-toast")).not.toBeInTheDocument();
  });

  it("进行中 info 提示常驻不自动消失，直到被新提示替换或手动关闭", () => {
    render(<ToastHarness variant="inline" />);

    fireEvent.click(screen.getByRole("button", { name: "触发进行中提示" }));
    act(() => {
      vi.advanceTimersByTime(20_000);
    });
    expect(screen.getByTestId("capture-toast")).toHaveAttribute("data-tone", "info");
    expect(screen.getByTestId("capture-toast")).toHaveTextContent("正在收入文件或文件夹…");

    fireEvent.click(screen.getByRole("button", { name: "触发成功提示" }));
    expect(screen.getByTestId("capture-toast")).toHaveAttribute("data-tone", "success");
  });
});
