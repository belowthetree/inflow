import { useCallback, useEffect, useState } from "react";
import { describeError } from "../bridge/DesktopBridge";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import type { ItemRelationSummary, NarrativeSummary } from "../bridge/types";
import { t } from "../i18n";
import { useRequestGuard } from "./useAsyncResource";

export interface ItemContextController {
  relations: ItemRelationSummary[];
  relationsState: "idle" | "loading" | "ready" | "error";
  relationsError: string | null;
  retryRelations: () => void;
  narratives: NarrativeSummary[];
  narrativesState: "idle" | "loading" | "ready" | "error";
  narrativesError: string | null;
  retryNarratives: () => void;
}

/** 内部状态机：与控制器暴露的两个状态字段同构。 */
type LoadState = ItemContextController["relationsState"];

/**
 * 一个条目的详情上下文：关联条目与该条目所属叙事。
 *
 * - `itemId` 为 null（没有选中条目）时两个读取都回到 idle 与空数组，不发请求；
 * - 关联与叙事并行读取、各自独立维护 loading/ready/error，一个失败不影响另一个；
 * - 切换条目或卸载时作废在途请求（`useRequestGuard`），迟到的响应不写入；
 * - `retryRelations` / `retryNarratives` 只重读自己那一路，不重读条目详情本身；
 * - `reloadToken` 变化时两路都重读：调用方用它把「同一条目被重新读取」
 *   （例如后台任务完成、详情被重读）映射成关联 / 叙事的刷新。
 */
export function useItemContext(
  bridge: DesktopBridge,
  itemId: string | null,
  reloadToken = 0,
): ItemContextController {
  const [relations, setRelations] = useState<ItemRelationSummary[]>([]);
  const [relationsState, setRelationsState] = useState<LoadState>("idle");
  const [relationsError, setRelationsError] = useState<string | null>(null);
  const [relationsReload, setRelationsReload] = useState(0);
  const relationsGuard = useRequestGuard();

  const [narratives, setNarratives] = useState<NarrativeSummary[]>([]);
  const [narrativesState, setNarrativesState] = useState<LoadState>("idle");
  const [narrativesError, setNarrativesError] = useState<string | null>(null);
  const [narrativesReload, setNarrativesReload] = useState(0);
  const narrativesGuard = useRequestGuard();

  const loadRelations = useCallback(async () => {
    const requestId = relationsGuard.next();
    if (itemId === null) {
      setRelations([]);
      setRelationsError(null);
      setRelationsState("idle");
      return;
    }
    setRelations([]);
    setRelationsState("loading");
    setRelationsError(null);
    try {
      const list = await bridge.relationsForItem(itemId);
      if (!relationsGuard.isCurrent(requestId)) {
        return;
      }
      setRelations(list);
      setRelationsState("ready");
    } catch (error) {
      if (!relationsGuard.isCurrent(requestId)) {
        return;
      }
      setRelations([]);
      setRelationsState("error");
      setRelationsError(
        describeError(error, t("hook.itemContext.relationsLoadFailed")),
      );
    }
  }, [bridge, itemId, relationsGuard]);

  const loadNarratives = useCallback(async () => {
    const requestId = narrativesGuard.next();
    if (itemId === null) {
      setNarratives([]);
      setNarrativesError(null);
      setNarrativesState("idle");
      return;
    }
    setNarratives([]);
    setNarrativesState("loading");
    setNarrativesError(null);
    try {
      const list = await bridge.narrativesForItem(itemId);
      if (!narrativesGuard.isCurrent(requestId)) {
        return;
      }
      setNarratives(list);
      setNarrativesState("ready");
    } catch (error) {
      if (!narrativesGuard.isCurrent(requestId)) {
        return;
      }
      setNarratives([]);
      setNarrativesState("error");
      setNarrativesError(
        describeError(error, t("hook.itemContext.narrativesLoadFailed")),
      );
    }
  }, [bridge, itemId, narrativesGuard]);

  useEffect(() => {
    void loadRelations();
    return () => {
      // 换条目或卸载后，上一轮的迟到响应不再写入状态。
      relationsGuard.invalidate();
    };
  }, [loadRelations, relationsGuard, relationsReload, reloadToken]);

  useEffect(() => {
    void loadNarratives();
    return () => {
      narrativesGuard.invalidate();
    };
  }, [loadNarratives, narrativesGuard, narrativesReload, reloadToken]);

  const retryRelations = useCallback(() => {
    if (itemId === null) {
      return;
    }
    setRelationsReload((count) => count + 1);
  }, [itemId]);

  const retryNarratives = useCallback(() => {
    if (itemId === null) {
      return;
    }
    setNarrativesReload((count) => count + 1);
  }, [itemId]);

  return {
    relations,
    relationsState,
    relationsError,
    retryRelations,
    narratives,
    narrativesState,
    narrativesError,
    retryNarratives,
  };
}
