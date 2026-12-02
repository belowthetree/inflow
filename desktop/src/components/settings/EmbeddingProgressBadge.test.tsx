import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { EmbeddingProgressBadge } from "./EmbeddingProgressBadge";
import type { EmbeddingSettingsController } from "../../hooks/useEmbeddingSettings";
import { TEST_EMBEDDING_PAGE } from "../../test/bridgeStub";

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

describe("EmbeddingProgressBadge", () => {
  it("没有进行中的下载/重建时不渲染", () => {
    const { container } = render(
      <EmbeddingProgressBadge
        embedding={controller()}
        onOpen={vi.fn()}
      />,
    );
    expect(container).toBeEmptyDOMElement();
  });

  it("下载中显示字节进度，点击跳到向量检索", async () => {
    const user = userEvent.setup();
    const onOpen = vi.fn();
    render(
      <EmbeddingProgressBadge
        embedding={controller({
          downloading: true,
          progress: {
            active: true,
            modelId: "bge-m3",
            downloadedBytes: 5 * 1024 * 1024,
            totalBytes: 10 * 1024 * 1024,
            file: "onnx/model_int8.onnx",
            filesDone: 1,
            filesTotal: 5,
          },
        })}
        onOpen={onOpen}
      />,
    );

    expect(screen.getByText("模型下载")).toBeInTheDocument();
    expect(screen.getByText("50%")).toBeInTheDocument();
    expect(
      screen.getByRole("progressbar", { name: "模型下载进度" }),
    ).toHaveAttribute("value", "50");
    await user.click(
      screen.getByRole("button", { name: /模型下载 50%/ }),
    );
    expect(onOpen).toHaveBeenCalledTimes(1);
  });

  it("重建中显示 chunk 进度", () => {
    render(
      <EmbeddingProgressBadge
        embedding={controller({
          rebuilding: true,
          rebuildProgress: {
            active: true,
            completedChunks: 3,
            totalChunks: 10,
          },
        })}
        onOpen={vi.fn()}
      />,
    );
    expect(screen.getByText("向量重建")).toBeInTheDocument();
    expect(screen.getByText("3 / 10 块")).toBeInTheDocument();
    expect(
      screen.getByRole("progressbar", { name: "向量重建进度" }),
    ).toHaveAttribute("value", "30");
  });
});
