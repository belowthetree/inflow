import { useEffect, useState } from "react";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import { describeError } from "../bridge/DesktopBridge";
import type { LibraryItem } from "../bridge/types";
import type { DetailState } from "../hooks/useLibrary";
import { ItemDetailPanel } from "./library-workspace/ItemDetailPanel";
import { FormatContentViewer } from "./presenters/FormatContentViewer";

export interface ItemDetailDrawerProps {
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
}

/**
 * 右侧滑出条目详情抽屉：
 * 结合多格式受控预览（图片/音视频/PDF/JSON/表格/Markdown/密码隔离）与既有
 * `ItemDetailPanel`（元数据纠错、密码按需解密、关联条目与所属叙事）。
 */
export function ItemDetailDrawer({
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
}: ItemDetailDrawerProps) {
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [deleting, setDeleting] = useState(false);
  const [deleteError, setDeleteError] = useState<string | null>(null);

  useEffect(() => {
    setConfirmDelete(false);
    setDeleteError(null);
  }, [item?.id, open]);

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
      className="item-drawer-backdrop"
      role="presentation"
      onClick={onClose}
    >
      <aside
        className="item-drawer-panel"
        role="dialog"
        aria-modal="true"
        aria-label={item ? `条目详情：${item.title}` : "条目详情"}
        onClick={(event) => event.stopPropagation()}
      >
        <header className="item-drawer-header">
          <div className="item-drawer-heading">
            <span className="pane-eyebrow">ITEM INSPECTOR</span>
            <strong>{item?.title ?? "条目详情"}</strong>
          </div>
          <div className="item-drawer-actions">
            {item && onDeleteItem ? (
              confirmDelete ? (
                <span className="drawer-confirm-group">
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

        <div className="item-drawer-body">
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
      </aside>
    </div>
  );
}
