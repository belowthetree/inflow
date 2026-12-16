import { useCallback, useRef, useState } from "react";
import { describeError } from "../bridge/DesktopBridge";
import type { NarrativeSummary } from "../bridge/types";
import { t } from "../i18n";

export type NarrativeLoadState = "loading" | "ready" | "error";

/** 模态窗所属条目的叙事读取结果；与选中任务无关。 */
export interface NarrativesView {
  itemId: string;
  state: NarrativeLoadState;
  narratives: NarrativeSummary[];
  error: string | null;
}

export interface NarrativesController {
  view: NarrativesView | null;
  /** 读取一个条目的叙事摘要；关闭或切换条目后迟到的响应被丢弃。 */
  load: (itemId: string) => void;
  /** 丢弃当前结果并让在途请求失效（关闭模态窗或任务中心时调用）。 */
  reset: () => void;
}

/**
 * 模态窗所属条目的叙事读取状态。
 *
 * 叙事属于条目而不是任务，因此只在打开模态窗时按 itemId 读取一次；请求序号
 * 与在途条目 id 双重校验，保证关闭或切换条目后迟到的响应不写入。
 */
export function useNarratives(
  onLoadNarratives: (itemId: string) => Promise<NarrativeSummary[]>,
): NarrativesController {
  const [view, setView] = useState<NarrativesView | null>(null);
  const requestRef = useRef(0);
  const activeItemRef = useRef<string | null>(null);

  const reset = useCallback(() => {
    requestRef.current += 1;
    activeItemRef.current = null;
    setView(null);
  }, []);

  const load = useCallback(
    (itemId: string) => {
      const requestId = ++requestRef.current;
      activeItemRef.current = itemId;
      setView({ itemId, state: "loading", narratives: [], error: null });
      void onLoadNarratives(itemId)
        .then((list) => {
          // 关闭模态窗、组消失或切换到其他条目后，迟到响应不得写入。
          if (
            requestId !== requestRef.current ||
            activeItemRef.current !== itemId
          ) {
            return;
          }
          setView({ itemId, state: "ready", narratives: list, error: null });
        })
        .catch((narrativeError: unknown) => {
          if (
            requestId !== requestRef.current ||
            activeItemRef.current !== itemId
          ) {
            return;
          }
          setView({
            itemId,
            state: "error",
            narratives: [],
            error: describeError(
              narrativeError,
              t("task.narratives.loadFailed"),
            ),
          });
        });
    },
    [onLoadNarratives],
  );

  return { view, load, reset };
}
