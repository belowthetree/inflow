import { useCallback, useEffect, useRef, useState } from "react";
import type { DesktopBridge } from "../../bridge/DesktopBridge";
import type {
  LibraryItem,
  SetItemWatchModeInput,
  UpdateItemInput,
} from "../../bridge/types";
import { useItemContext } from "../../hooks/useItemContext";
import { ItemDetail } from "../ItemDetail";
import type { ItemDetailProps } from "../ItemDetail";

export interface ItemDetailPanelProps extends ItemDetailProps {
  bridge: DesktopBridge;
}

/**
 * 条目详情面板：把详情本身、关联条目、所属叙事与分类/标签纠错接在一起。
 *
 * 关联与叙事由 `useItemContext` 按当前条目的 id 读取，各自独立状态；纠错默认
 * 走桥接的 `updateItem`，写入结果由调用方通过 `onItemUpdated` 传回，面板不写
 * 本地乐观状态。`LibraryPage` 只负责选择条目与把返回的条目放回详情。
 *
 * 同一条目被重新读取（详情对象换了但 id 没变，例如后台任务完成后调用方重读）
 * 时，关联与叙事也重读一次：流水线可能刚重建过这条目的关联。
 */
export function ItemDetailPanel({
  bridge,
  editable = true,
  onUpdateItem,
  onRevealSecret,
  onSetItemWatchMode,
  ...detailProps
}: ItemDetailPanelProps) {
  const itemId = detailProps.item?.id ?? null;
  const [reloadToken, setReloadToken] = useState(0);
  const previous = useRef<{ id: string | null; item: LibraryItem | null }>({
    id: itemId,
    item: detailProps.item ?? null,
  });

  useEffect(() => {
    const item = detailProps.item ?? null;
    if (previous.current.id === itemId && previous.current.item !== item && item) {
      setReloadToken((token) => token + 1);
    }
    previous.current = { id: itemId, item };
  }, [detailProps.item, itemId]);

  const context = useItemContext(bridge, itemId, reloadToken);

  const updateItem = useCallback(
    (input: UpdateItemInput) => bridge.updateItem(input),
    [bridge],
  );

  // 唯一返回明文的桥接方法；明文交给 ItemDetail 的密码区保管，面板不缓存。
  const revealSecret = useCallback(
    (itemIdToReveal: string) => bridge.revealSecret(itemIdToReveal),
    [bridge],
  );

  const setItemWatchMode = useCallback(
    (input: SetItemWatchModeInput) => bridge.setItemWatchMode(input),
    [bridge],
  );

  const openUrl = useCallback(
    (targetItemId: string) => {
      void bridge.openItemUrl({ itemId: targetItemId });
    },
    [bridge],
  );

  return (
    <ItemDetail
      {...detailProps}
      runtime={detailProps.runtime ?? bridge.info.runtime}
      onOpenUrl={detailProps.onOpenUrl ?? openUrl}
      editable={editable}
      onUpdateItem={onUpdateItem ?? updateItem}
      onRevealSecret={onRevealSecret ?? revealSecret}
      onSetItemWatchMode={onSetItemWatchMode ?? setItemWatchMode}
      relations={context.relations}
      relationsState={context.relationsState}
      relationsError={context.relationsError}
      onRetryRelations={context.retryRelations}
      narratives={context.narratives}
      narrativesState={context.narrativesState}
      narrativesError={context.narrativesError}
      onRetryNarratives={context.retryNarratives}
    />
  );
}
