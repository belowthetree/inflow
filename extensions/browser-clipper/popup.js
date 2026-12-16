import { applyDocumentI18n, formatNativeMessage, msg } from "./lib/i18n.js";

const api = globalThis.browser ?? globalThis.chrome;

const statusDot = document.getElementById("status-dot");
const statusTitle = document.getElementById("status-title");
const statusDetail = document.getElementById("status-detail");
const captureBtn = document.getElementById("capture-page-btn");
const refreshBtn = document.getElementById("refresh-btn");
const feedbackEl = document.getElementById("popup-feedback");

let activeTab = null;

function setFeedback(text, isError = false) {
  feedbackEl.textContent = text || "";
  feedbackEl.className = isError ? "popup-feedback is-error" : "popup-feedback";
}

function setStatus(kind, title, detail) {
  statusDot.className = `status-dot is-${kind}`;
  statusTitle.textContent = title;
  statusDetail.textContent = detail;
}

function isHttpUrl(raw) {
  return (
    typeof raw === "string" &&
    (raw.startsWith("http://") || raw.startsWith("https://"))
  );
}

async function queryActiveTab() {
  const tabs = await api.tabs.query({ active: true, currentWindow: true });
  activeTab = tabs?.[0] || null;
  const validUrl = isHttpUrl(activeTab?.url);
  captureBtn.disabled = !validUrl;
  if (!validUrl) {
    captureBtn.title = msg(
      "hintHttpOnly",
      undefined,
      "仅支持 http:// 或 https:// 页面",
    );
  } else {
    captureBtn.title = "";
  }
}

async function checkHostConnection() {
  setStatus(
    "checking",
    msg("statusCheckingTitle", undefined, "正在检查连接…"),
    msg("statusCheckingDetail", undefined, "检测桌面端与本地宿主状态"),
  );
  setFeedback("");
  try {
    const res = await api.runtime.sendMessage({ type: "popup:ping" });
    if (res?.ok) {
      if (res.desktopRunning) {
        setStatus(
          "online",
          res.version
            ? msg("statusOnlineTitleVersion", [res.version], "桌面端已连接 v$1")
            : msg("statusOnlineTitle", undefined, "桌面端已连接"),
          msg("statusOnlineDetail", undefined, "图片与网页将实时入库并解析"),
        );
      } else {
        setStatus(
          "offline-ready",
          res.version
            ? msg(
                "statusOfflineReadyTitleVersion",
                [res.version],
                "桌面端未运行 v$1",
              )
            : msg("statusOfflineReadyTitle", undefined, "桌面端未运行"),
          msg(
            "statusOfflineReadyDetail",
            undefined,
            "宿主就绪（将暂存离线队列，打开桌面端后自动解析）",
          ),
        );
      }
      await queryActiveTab();
      return;
    }
    setStatus(
      "error",
      msg("statusDisconnectedTitle", undefined, "未连接到信息流宿主"),
      formatNativeMessage(
        res,
        "statusDisconnectedDetail",
        "请先在桌面端「设置 → 采集与集成」启用浏览器扩展桥接",
      ),
    );
    captureBtn.disabled = true;
  } catch (err) {
    setStatus(
      "error",
      msg("statusDisconnectedTitle", undefined, "未连接到信息流宿主"),
      err instanceof Error
        ? err.message
        : msg(
            "statusDisconnectedCatch",
            undefined,
            "请确认信息流桌面端已安装并启用桥接",
          ),
    );
    captureBtn.disabled = true;
  }
}

captureBtn.addEventListener("click", async () => {
  if (!activeTab || !isHttpUrl(activeTab.url)) {
    return;
  }
  captureBtn.disabled = true;
  setFeedback(msg("feedbackSending", undefined, "正在发送到信息流…"));
  try {
    const res = await api.runtime.sendMessage({
      type: "popup:capture_page",
      url: activeTab.url,
      title: activeTab.title || "",
    });
    if (res?.ok) {
      setFeedback(
        formatNativeMessage(res, "feedbackPageSaved", "已收藏当前网页"),
      );
    } else {
      setFeedback(
        formatNativeMessage(res, "feedbackSaveFailed", "收藏失败"),
        true,
      );
    }
  } catch (err) {
    setFeedback(err instanceof Error ? err.message : String(err), true);
  } finally {
    captureBtn.disabled = !isHttpUrl(activeTab?.url);
  }
});

refreshBtn.addEventListener("click", () => {
  void checkHostConnection();
});

applyDocumentI18n();
void queryActiveTab();
void checkHostConnection();
