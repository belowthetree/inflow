import { useEffect, useRef, useState } from "react";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import { describeError } from "../bridge/DesktopBridge";
import type { LibraryItem } from "../bridge/types";
import type {
  ItemReanalyzeMap,
  ReanalyzeItemAction,
} from "../hooks/useItemReanalyze";
import { useResolvedReanalyze } from "../hooks/useItemReanalyze";
import type { DetailState } from "../hooks/useLibrary";
import { ItemDetailPanel } from "./library-workspace/ItemDetailPanel";
import { FormatContentViewer } from "./presenters/FormatContentViewer";
import { ReanalyzeButton, ReanalyzeFeedback } from "./ReanalyzeButton";

export interface ItemDetailModalProps {
  open: boolean;
  bridge: DesktopBridge;
  item: LibraryItem | null;
  state: DetailState;
  error: string | null;
  onClose: () => void;
  onRetry: () => void;
  onOpenItem: (itemId: string) => void;
  onItemUpdated: (item: LibraryItem) => void;
  onDeleteItem?: (itemId: string) => Promise<void>;
  onJobsMutated?: () => void;
  onReanalyze?: ReanalyzeItemAction;
  reanalyzeStates?: ItemReanalyzeMap;
}

/**
 * 居中条目详情模态窗：
 * 结合多格式受控预览（图片/音视频/PDF/JSON/表格/Markdown/密码隔离）与既有
 * `ItemDetailPanel`（元数据纠错、密码按需解密、关联条目与所属叙事）。
 *
 * 遮罩点击与 Escape 关闭；打开时聚焦「关闭条目详情」按钮，关闭后把焦点交还
 * 打开前的元素（仍在 DOM 时），不主动把焦点移入正文。
 */
export function ItemDetailModal({
  open,
  bridge,
  item,
  state,
  error,
  onClose,
  onRetry,
  onOpenItem,
  onItemUpdated,
  onDeleteItem,
  onJobsMutated,
  onReanalyze,
  reanalyzeStates,
}: ItemDetailModalProps) {
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [deleting, setDeleting] = useState(false);
  const [deleteError, setDeleteError] = useState<string | null>(null);
  const closeButtonRef = useRef<HTMLButtonElement | null>(null);
  const previousFocusRef = useRef<HTMLElement | null>(null);
  const reanalyze = useResolvedReanalyze(onReanalyze, reanalyzeStates);
  const currentReanalyzeEntry = item ? reanalyze.getEntry(item.id) : undefined;

  useEffect(() => {
    setConfirmDelete(false);
    setDeleteError(null);
  }, [item?.id, open]);

  // 打开时记录来源焦点并聚焦关闭按钮；关闭（含卸载）时把焦点交还来源元素。
  useEffect(() => {
    if (!open) {
      return;
    }
    previousFocusRef.current =
      document.activeElement instanceof HTMLElement
        ? document.activeElement
        : null;
    closeButtonRef.current?.focus();
    return () => {
      const previous = previousFocusRef.current;
      previousFocusRef.current = null;
      if (previous && previous.isConnected) {
        previous.focus();
      }
    };
  }, [open]);

  useEffect(() => {
    if (!open) return;
    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        onClose();
      }
    };
    window.addEventListener("keydown", handleKeyDown);
    return () => {
      window.removeEventListener("keydown", handleKeyDown);
    };
  }, [open, onClose]);

  if (!open) {
    return null;
  }

  const handleConfirmDelete = async () => {
    if (!item || !onDeleteItem || deleting) return;
    setDeleting(true);
    setDeleteError(null);
    try {
      await onDeleteItem(item.id);
      setConfirmDelete(false);
      onClose();
    } catch (err) {
      setDeleteError(describeError(err, "删除条目失败，请稍后重试。"));
    } finally {
      setDeleting(false);
    }
  };

  return (
    <div
      className="item-modal-backdrop"
      role="presentation"
      onClick={onClose}
    >
      <div
        className="item-modal-panel"
        role="dialog"
        aria-modal="true"
        aria-label={item ? `条目详情：${item.title}` : "条目详情"}
        onClick={(event) => event.stopPropagation()}
      >
        <header className="item-modal-header">
          <div className="item-modal-heading">
            <span className="pane-eyebrow">ITEM INSPECTOR</span>
            <strong>{item?.title ?? "条目详情"}</strong>
          </div>
          <div className="item-modal-actions">
            {item && reanalyze.trigger ? (
              <ReanalyzeButton
                itemTitle={item.title}
                entry={currentReanalyzeEntry}
                variant="pill"
                className="ghost-button compact-btn drawer-reanalyze-btn"
                disabled={deleting}
                onClick={() => reanalyze.trigger?.(item.id)}
              />
            ) : null}
            {item && onDeleteItem ? (
              confirmDelete ? (
                <span className="item-modal-confirm-group">
                  <button
                    type="button"
                    className="danger-button compact-btn"
                    disabled={deleting}
                    onClick={() => void handleConfirmDelete()}
                  >
                    {deleting ? "删除中…" : "确认删除"}
                  </button>
                  <button
                    type="button"
                    className="ghost-button compact-btn"
                    disabled={deleting}
                    onClick={() => setConfirmDelete(false)}
                  >
                    取消
                  </button>
                </span>
              ) : (
                <button
                  type="button"
                  className="ghost-button compact-btn"
                  onClick={() => setConfirmDelete(true)}
                >
                  删除
                </button>
              )
            ) : null}
            <button
              ref={closeButtonRef}
              type="button"
              className="ghost-button compact-btn"
              aria-label="关闭条目详情"
              onClick={onClose}
            >
              关闭
            </button>
          </div>
        </header>

        {deleteError ? (
          <p className="field-error item-drawer-error" role="alert">
            {deleteError}
          </p>
        ) : null}
        <ReanalyzeFeedback
          entry={currentReanalyzeEntry}
          className="item-drawer-error"
        />

        <div className="item-modal-body">
          {item ? (
            <FormatContentViewer
              item={item}
              runtime={bridge.info.runtime}
              bridge={bridge}
              onOpenItem={onOpenItem}
              onItemUpdated={onItemUpdated}
              onJobsMutated={onJobsMutated}
            />
          ) : null}

          <ItemDetailPanel
            bridge={bridge}
            item={item}
            state={state}
            error={error}
            onRetry={onRetry}
            onOpenItem={onOpenItem}
            onItemUpdated={onItemUpdated}
          />
        </div>
      </div>
    </div>
  );
}
