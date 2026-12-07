/**
 * 跨窗口轻量数据刷新广播（快速搜索浮窗 ↔ 主窗口）。
 *
 * 两个窗口共用同一个进程内 `Arc<IwCore>`；当快速搜索浮窗写入搜索历史、
 * 修改/删除条目或发起 Agent 会话时，通过 `BroadcastChannel` 通知主窗口静默刷新。
 */

const SYNC_CHANNEL_NAME = "infoworld.window.sync";

type SyncMessageKind = "history-mutated" | "library-mutated";

function postSyncMessage(kind: SyncMessageKind): void {
  if (typeof BroadcastChannel === "undefined") {
    return;
  }
  try {
    const channel = new BroadcastChannel(SYNC_CHANNEL_NAME);
    channel.postMessage({ kind, at: Date.now() });
    channel.close();
  } catch {
    // 受限环境静默忽略，不影响本地写入。
  }
}

export function notifyHistoryMutatedAcrossWindows(): void {
  postSyncMessage("history-mutated");
}

export function notifyLibraryMutatedAcrossWindows(): void {
  postSyncMessage("library-mutated");
}

export function subscribeCrossWindowSync(handlers: {
  onHistoryMutated?: () => void;
  onLibraryMutated?: () => void;
}): () => void {
  if (typeof BroadcastChannel === "undefined") {
    return () => {};
  }
  let channel: BroadcastChannel | null = null;
  try {
    channel = new BroadcastChannel(SYNC_CHANNEL_NAME);
    channel.onmessage = (event: MessageEvent<{ kind?: SyncMessageKind }>) => {
      const kind = event.data?.kind;
      if (kind === "history-mutated") {
        handlers.onHistoryMutated?.();
      } else if (kind === "library-mutated") {
        handlers.onLibraryMutated?.();
      }
    };
  } catch {
    return () => {};
  }
  return () => {
    try {
      channel?.close();
    } catch {
      // 忽略关闭异常。
    }
  };
}
