import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import { describeError } from "../bridge/DesktopBridge";
import type {
  CaptureSecretInput,
  CaptureSecretResult,
  CaptureTextInput,
  CaptureTextResult,
  LibraryItem,
} from "../bridge/types";
import { t } from "../i18n";
import {
  buildCaptureErrorNotice,
  buildSecretCaptureNotice,
  buildTextCaptureNotice,
  type CaptureNotice,
} from "../lib/captureFeedback";
import { resolveOmniIntent } from "../lib/omniIntent";
import type { OmniResolvedIntent } from "../lib/omniIntent";
import { useOmniMode } from "../lib/omniModeSettings";
import type { OmniManualMode } from "../lib/omniModeSettings";
import {
  extractTextLinks,
  normalizeLooseHttpUrl,
} from "../lib/textLinks";
import type { ExtractedTextLinks } from "../lib/textLinks";
import type { SearchWorkspaceController } from "./useSearchWorkspace";

export interface UseOmniComposerOptions {
  bridge: DesktopBridge;
  workspace: SearchWorkspaceController;
  onCaptureText: (input: CaptureTextInput) => Promise<CaptureTextResult>;
  onCaptureSecret: (input: CaptureSecretInput) => Promise<CaptureSecretResult>;
  savedHint: string;
  /** 每次提交文本/网页/密码得到明确结果（成功或请求失败）时通知外层弹出 Tips。 */
  onCaptureNotify?: (notice: CaptureNotice) => void;
  /** 用户主动编辑/清除草稿时触发（例如快速搜索浮窗关闭当前条目详情预览）。 */
  onDraftUserEdited?: () => void;
}

export type OmniCaptureStatus = "idle" | "saving" | "saved" | "error";
export type OmniCaptureErrorSource = "validation" | "submit" | null;

export interface OmniComposerController {
  manualMode: OmniManualMode;
  resolvedIntent: OmniResolvedIntent;
  effectiveIntent: OmniResolvedIntent;
  draft: string;
  title: string;
  titleOpen: boolean;
  secret: string;
  allowCloud: boolean;
  captureStatus: OmniCaptureStatus;
  captureError: string | null;
  captureErrorSource: OmniCaptureErrorSource;
  captureFeedback: string | null;
  textLinks: ExtractedTextLinks;
  duplicateWebpage: LibraryItem | null;
  setDraftFromUser: (next: string) => void;
  setTitle: (next: string) => void;
  setTitleOpen: (open: boolean | ((prev: boolean) => boolean)) => void;
  setSecretFromUser: (next: string) => void;
  setAllowCloudFromUser: (next: boolean) => void;
  changeManualMode: (next: OmniManualMode) => void;
  confirmDetectedSecret: () => { descriptionEmpty: boolean };
  rejectDetectedSecret: () => void;
  exitConfirmedSecret: () => void;
  switchDraftToSearch: () => void;
  submitCapture: () => Promise<boolean>;
  clearInput: () => void;
  purgeSensitiveState: () => void;
}

/**
 * 统一搜索与收入输入台状态协调器（主窗口与全局快速搜索浮窗共用）：
 *
 * - 在 `auto` 档先同步判定类密码串，命中确认框时立即阻断实时检索与搜索历史；
 * - 负责密码确认 / 拒绝继续分流 / 手动切模式 / 纯链接静默查重 / 收入状态机；
 * - 确保外部恢复历史、跨窗移交或点击叙事胶囊时同步更新草稿并展示检索结果。
 */
export function useOmniComposer({
  bridge,
  workspace,
  onCaptureText,
  onCaptureSecret,
  savedHint,
  onCaptureNotify,
  onDraftUserEdited,
}: UseOmniComposerOptions): OmniComposerController {
  const [manualMode, setManualModePref] = useOmniMode();
  const [draft, setDraft] = useState<string>(workspace.query);
  const [title, setTitleState] = useState("");
  const [titleOpen, setTitleOpen] = useState(false);
  // 密码明文只保留在内存 state，拒绝/切换/保存/隐藏时立即清空。
  const [secret, setSecret] = useState("");
  const [allowCloud, setAllowCloud] = useState(true);
  const [confirmedSecret, setConfirmedSecret] = useState(false);
  const [ignoredSecretToken, setIgnoredSecretToken] = useState<string | null>(
    null,
  );
  const [forceSearch, setForceSearch] = useState(false);
  const [externalSearchOverride, setExternalSearchOverride] = useState(false);

  const [captureStatus, setCaptureStatus] =
    useState<OmniCaptureStatus>("idle");
  const [captureError, setCaptureError] = useState<string | null>(null);
  const [captureErrorSource, setCaptureErrorSource] =
    useState<OmniCaptureErrorSource>(null);
  const [captureFeedback, setCaptureFeedback] = useState<string | null>(null);
  const [duplicateWebpage, setDuplicateWebpage] = useState<LibraryItem | null>(
    null,
  );

  const lastSyncedQueryRef = useRef(workspace.query);
  const lastResetCountRef = useRef(workspace.resetCount);
  const dedupRequestRef = useRef(0);
  const onCaptureNotifyRef = useRef(onCaptureNotify);
  onCaptureNotifyRef.current = onCaptureNotify;
  const onDraftUserEditedRef = useRef(onDraftUserEdited);
  onDraftUserEditedRef.current = onDraftUserEdited;

  const resolvedIntent = useMemo(
    () =>
      resolveOmniIntent(manualMode, draft, {
        confirmedSecret,
        ignoredSecretToken,
        forceSearch,
      }),
    [manualMode, draft, confirmedSecret, ignoredSecretToken, forceSearch],
  );

  const effectiveIntent: OmniResolvedIntent = useMemo(() => {
    if (externalSearchOverride && draft.trim()) {
      return { kind: "search" };
    }
    return resolvedIntent;
  }, [externalSearchOverride, draft, resolvedIntent]);

  const textLinks = useMemo(() => {
    if (effectiveIntent.kind === "secret") {
      return { urls: [], onlySingleLink: false, totalUniqueCount: 0 };
    }
    return extractTextLinks(draft);
  }, [draft, effectiveIntent.kind]);

  // 同步来自搜索历史恢复、跨窗口移交、Agent 填充搜索或实体胶囊的外部 query 变更。
  useEffect(() => {
    if (workspace.query === lastSyncedQueryRef.current) {
      return;
    }
    lastSyncedQueryRef.current = workspace.query;
    setDraft(workspace.query);
    setSecret("");
    setConfirmedSecret(false);
    setIgnoredSecretToken(null);
    setForceSearch(false);
    setExternalSearchOverride(Boolean(workspace.query.trim()));
    setCaptureStatus("idle");
    setCaptureError(null);
    setCaptureErrorSource(null);
    setCaptureFeedback(null);
    setDuplicateWebpage(null);
  }, [workspace.query]);

  // 监听 workspace.resetToHome()（例如点击「新搜索」或浮窗超时复位）。
  useEffect(() => {
    if (workspace.resetCount === lastResetCountRef.current) {
      return;
    }
    lastResetCountRef.current = workspace.resetCount;
    lastSyncedQueryRef.current = workspace.query;
    setDraft(workspace.query);
    setTitleState("");
    setTitleOpen(false);
    setSecret("");
    setAllowCloud(true);
    setConfirmedSecret(false);
    setIgnoredSecretToken(null);
    setForceSearch(false);
    setExternalSearchOverride(false);
    setCaptureStatus("idle");
    setCaptureError(null);
    setCaptureErrorSource(null);
    setCaptureFeedback(null);
    setDuplicateWebpage(null);
  }, [workspace.resetCount, workspace.query]);

  // 组件卸载时彻底清空未提交密码明文。
  useEffect(() => {
    return () => {
      setSecret("");
    };
  }, []);

  // 纯网页链接意图下的静默查重（不阻断输入，失败静默忽略）。
  useEffect(() => {
    if (effectiveIntent.kind !== "url") {
      dedupRequestRef.current += 1;
      setDuplicateWebpage(null);
      return;
    }
    const targetUrl = effectiveIntent.normalizedUrl;
    const reqId = ++dedupRequestRef.current;
    const timer = window.setTimeout(() => {
      void bridge
        .searchItems({ query: targetUrl, limit: 8 })
        .then((res) => {
          if (reqId !== dedupRequestRef.current) {
            return;
          }
          const matched =
            res.items.find(
              (item) =>
                item.source.kind === "url" &&
                normalizeLooseHttpUrl(item.source.location) === targetUrl,
            ) ?? null;
          setDuplicateWebpage(matched);
        })
        .catch(() => {
          if (reqId === dedupRequestRef.current) {
            setDuplicateWebpage(null);
          }
        });
    }, 200);

    return () => {
      window.clearTimeout(timer);
    };
  }, [bridge, effectiveIntent]);

  const resetFeedback = useCallback(() => {
    if (captureStatus === "saved" || captureStatus === "error") {
      setCaptureStatus("idle");
      setCaptureError(null);
      setCaptureErrorSource(null);
      setCaptureFeedback(null);
    }
  }, [captureStatus]);

  const syncWorkspaceQuery = useCallback(
    (nextQuery: string) => {
      if (workspace.query === nextQuery && lastSyncedQueryRef.current === nextQuery) {
        return;
      }
      lastSyncedQueryRef.current = nextQuery;
      workspace.setQuery(nextQuery);
    },
    [workspace],
  );

  const setDraftFromUser = useCallback(
    (next: string) => {
      onDraftUserEditedRef.current?.();
      setDraft(next);
      setExternalSearchOverride(false);
      if (captureStatus === "saved" || captureStatus === "error") {
        setCaptureStatus("idle");
        setCaptureError(null);
        setCaptureErrorSource(null);
        setCaptureFeedback(null);
      }

      const empty = !next.trim();
      // 已进入自动确认密码录入态时，清空/退格描述不得退出密码录入或清空密码；
      // 退出该态仅由显式动作触发（清除按钮、改为搜索、切换档位、密码框 Esc、提交或浮窗隐藏）。
      const nextConfirmed = confirmedSecret;
      const nextIgnored = empty ? null : ignoredSecretToken;
      const nextForceSearch = empty ? false : forceSearch;

      if (empty) {
        setIgnoredSecretToken(null);
        setForceSearch(false);
        setDuplicateWebpage(null);
        if (manualMode !== "capture_secret" && !confirmedSecret) {
          setSecret("");
        }
      }

      const nextIntent = resolveOmniIntent(manualMode, next, {
        confirmedSecret: nextConfirmed,
        ignoredSecretToken: nextIgnored,
        forceSearch: nextForceSearch,
      });

      if (nextIntent.kind === "search") {
        syncWorkspaceQuery(next);
      } else if (
        nextIntent.kind === "idle" &&
        (manualMode === "auto" || manualMode === "search")
      ) {
        syncWorkspaceQuery("");
      } else if (workspace.stage === "live" && workspace.query !== "") {
        // 非搜索态（尤其是命中疑似密码时）绝不把草稿传给实时检索。
        syncWorkspaceQuery("");
      }
    },
    [
      captureStatus,
      confirmedSecret,
      forceSearch,
      ignoredSecretToken,
      manualMode,
      syncWorkspaceQuery,
      workspace.query,
      workspace.stage,
    ],
  );

  const setTitle = useCallback(
    (next: string) => {
      setTitleState(next);
      resetFeedback();
    },
    [resetFeedback],
  );

  const setSecretFromUser = useCallback(
    (next: string) => {
      setSecret(next);
      resetFeedback();
    },
    [resetFeedback],
  );

  const setAllowCloudFromUser = useCallback(
    (next: boolean) => {
      setAllowCloud(next);
      resetFeedback();
    },
    [resetFeedback],
  );

  const changeManualMode = useCallback(
    (nextMode: OmniManualMode) => {
      setManualModePref(nextMode);
      setConfirmedSecret(false);
      setIgnoredSecretToken(null);
      setForceSearch(false);
      setExternalSearchOverride(false);
      setCaptureStatus("idle");
      setCaptureError(null);
      setCaptureErrorSource(null);
      setCaptureFeedback(null);

      if (nextMode !== "capture_secret") {
        setSecret("");
      }

      const nextIntent = resolveOmniIntent(nextMode, draft);
      if (nextIntent.kind === "search") {
        syncWorkspaceQuery(draft);
      } else if (
        nextIntent.kind === "idle" &&
        (nextMode === "auto" || nextMode === "search")
      ) {
        syncWorkspaceQuery("");
      } else if (workspace.stage === "live" && workspace.query !== "") {
        syncWorkspaceQuery("");
      }
    },
    [draft, setManualModePref, syncWorkspaceQuery, workspace.query, workspace.stage],
  );

  const confirmDetectedSecret = useCallback(() => {
    if (effectiveIntent.kind !== "secret_confirm") {
      return { descriptionEmpty: !draft.trim() };
    }
    const { candidateDescription, candidateSecret } = effectiveIntent.candidate;
    setConfirmedSecret(true);
    setExternalSearchOverride(false);
    setDraft(candidateDescription);
    setSecret(candidateSecret);
    setCaptureStatus("idle");
    setCaptureError(null);
    setCaptureErrorSource(null);
    setCaptureFeedback(null);
    if (workspace.stage === "live" && workspace.query !== "") {
      syncWorkspaceQuery("");
    }
    return { descriptionEmpty: !candidateDescription.trim() };
  }, [
    draft,
    effectiveIntent,
    syncWorkspaceQuery,
    workspace.query,
    workspace.stage,
  ]);

  const rejectDetectedSecret = useCallback(() => {
    if (effectiveIntent.kind !== "secret_confirm") {
      return;
    }
    const rejectedToken = effectiveIntent.candidate.candidateSecret;
    setIgnoredSecretToken(rejectedToken);
    setConfirmedSecret(false);
    setSecret("");
    setCaptureStatus("idle");
    setCaptureError(null);
    setCaptureErrorSource(null);

    const nextIntent = resolveOmniIntent("auto", draft, {
      ignoredSecretToken: rejectedToken,
      forceSearch,
    });
    if (nextIntent.kind === "search") {
      syncWorkspaceQuery(draft);
    }
  }, [draft, effectiveIntent, forceSearch, syncWorkspaceQuery]);

  const exitConfirmedSecret = useCallback(() => {
    setSecret("");
    if (confirmedSecret) {
      setConfirmedSecret(false);
    }
    setCaptureStatus("idle");
    setCaptureError(null);
    setCaptureErrorSource(null);
    if (confirmedSecret) {
      const nextIntent = resolveOmniIntent(manualMode, draft, {
        confirmedSecret: false,
        ignoredSecretToken,
        forceSearch,
      });
      if (nextIntent.kind === "search") {
        syncWorkspaceQuery(draft);
      }
    }
  }, [
    confirmedSecret,
    draft,
    forceSearch,
    ignoredSecretToken,
    manualMode,
    syncWorkspaceQuery,
  ]);

  const switchDraftToSearch = useCallback(() => {
    setSecret("");
    setConfirmedSecret(false);
    setForceSearch(true);
    setExternalSearchOverride(true);
    setCaptureStatus("idle");
    setCaptureError(null);
    setCaptureErrorSource(null);
    setCaptureFeedback(null);
    syncWorkspaceQuery(draft);
  }, [draft, syncWorkspaceQuery]);

  const submitCapture = useCallback(async (): Promise<boolean> => {
    if (captureStatus === "saving") {
      return false;
    }
    if (effectiveIntent.kind === "secret_confirm") {
      return false;
    }
    if (effectiveIntent.kind === "secret") {
      const description = draft.trim();
      if (!description) {
        setCaptureStatus("error");
        setCaptureErrorSource("validation");
        setCaptureError(t("hook.omni.descriptionRequired"));
        return false;
      }
      if (!secret.trim()) {
        setCaptureStatus("error");
        setCaptureErrorSource("validation");
        setCaptureError(t("hook.omni.secretRequired"));
        return false;
      }
      setCaptureStatus("saving");
      setCaptureError(null);
      setCaptureErrorSource(null);
      setCaptureFeedback(null);
      try {
        const result = await onCaptureSecret({
          description,
          secret,
          title: title.trim() || undefined,
          cloudPolicy: allowCloud ? "cloud_allowed" : "local_only",
        });
        const notice = buildSecretCaptureNotice(result, savedHint);
        setDraft("");
        setTitleState("");
        setTitleOpen(false);
        setSecret("");
        setAllowCloud(true);
        setConfirmedSecret(false);
        setIgnoredSecretToken(null);
        setForceSearch(false);
        setExternalSearchOverride(false);
        setDuplicateWebpage(null);
        setCaptureErrorSource(null);
        setCaptureStatus("saved");
        setCaptureFeedback(notice.message);
        onCaptureNotifyRef.current?.(notice);
        if (workspace.stage === "live" && workspace.query !== "") {
          syncWorkspaceQuery("");
        }
        return true;
      } catch (err) {
        const message = describeError(
          err,
          t("hook.omni.secretCaptureFailed"),
        );
        setCaptureStatus("error");
        setCaptureErrorSource("submit");
        setCaptureError(message);
        onCaptureNotifyRef.current?.(buildCaptureErrorNotice(message));
        return false;
      }
    }

    const text = draft.trim();
    if (!text) {
      setCaptureStatus("error");
      setCaptureErrorSource("validation");
      setCaptureError(t("hook.omni.contentRequired"));
      return false;
    }
    setCaptureStatus("saving");
    setCaptureError(null);
    setCaptureErrorSource(null);
    setCaptureFeedback(null);
    try {
      const result = await onCaptureText({
        text,
        title: title.trim() || undefined,
        cloudPolicy: allowCloud ? undefined : "local_only",
      });
      const notice = buildTextCaptureNotice(result, savedHint);
      setDraft("");
      setTitleState("");
      setTitleOpen(false);
      setSecret("");
      setAllowCloud(true);
      setConfirmedSecret(false);
      setIgnoredSecretToken(null);
      setForceSearch(false);
      setExternalSearchOverride(false);
      setDuplicateWebpage(null);
      setCaptureErrorSource(null);
      setCaptureStatus("saved");
      setCaptureFeedback(notice.message);
      onCaptureNotifyRef.current?.(notice);
      if (workspace.stage === "live" && workspace.query !== "") {
        syncWorkspaceQuery("");
      }
      return true;
    } catch (err) {
      const message = describeError(err, t("capture.drop.failFallback"));
      setCaptureStatus("error");
      setCaptureErrorSource("submit");
      setCaptureError(message);
      onCaptureNotifyRef.current?.(buildCaptureErrorNotice(message));
      return false;
    }
  }, [
    allowCloud,
    captureStatus,
    draft,
    effectiveIntent.kind,
    onCaptureSecret,
    onCaptureText,
    savedHint,
    secret,
    syncWorkspaceQuery,
    title,
    workspace.query,
    workspace.stage,
  ]);

  const clearInput = useCallback(() => {
    onDraftUserEditedRef.current?.();
    setDraft("");
    setTitleState("");
    setTitleOpen(false);
    setSecret("");
    setConfirmedSecret(false);
    setIgnoredSecretToken(null);
    setForceSearch(false);
    setExternalSearchOverride(false);
    setCaptureStatus("idle");
    setCaptureError(null);
    setCaptureErrorSource(null);
    setCaptureFeedback(null);
    setDuplicateWebpage(null);
    if (workspace.stage === "agent") {
      workspace.resetToHome();
    } else {
      syncWorkspaceQuery("");
    }
  }, [syncWorkspaceQuery, workspace]);

  const purgeSensitiveState = useCallback(() => {
    setSecret("");
    setConfirmedSecret(false);
    setCaptureError(null);
    setCaptureErrorSource(null);
    if (
      effectiveIntent.kind === "secret_confirm" ||
      effectiveIntent.kind === "secret" ||
      manualMode === "capture_secret"
    ) {
      setDraft("");
      setTitleState("");
      setTitleOpen(false);
      setIgnoredSecretToken(null);
    }
  }, [effectiveIntent.kind, manualMode]);

  return {
    manualMode,
    resolvedIntent,
    effectiveIntent,
    draft,
    title,
    titleOpen,
    secret,
    allowCloud,
    captureStatus,
    captureError,
    captureErrorSource,
    captureFeedback,
    textLinks,
    duplicateWebpage,
    setDraftFromUser,
    setTitle,
    setTitleOpen,
    setSecretFromUser,
    setAllowCloudFromUser,
    changeManualMode,
    confirmDetectedSecret,
    rejectDetectedSecret,
    exitConfirmedSecret,
    switchDraftToSearch,
    submitCapture,
    clearInput,
    purgeSensitiveState,
  };
}
