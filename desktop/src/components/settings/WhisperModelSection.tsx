import type { WhisperModelOrigin } from "../../bridge/types";
import type { WhisperModelController } from "../../hooks/useWhisperModel";
import { ErrorNotice } from "../ErrorNotice";
import type { WhisperModelForm } from "./useWhisperModelForm";

function formatBytes(bytes: number): string {
  if (bytes >= 1024 ** 3) {
    return `${(bytes / 1024 ** 3).toFixed(1)} GiB`;
  }
  if (bytes >= 1024 ** 2) {
    return `${Math.round(bytes / 1024 ** 2)} MiB`;
  }
  if (bytes >= 1024) {
    return `${Math.round(bytes / 1024)} KiB`;
  }
  return `${bytes} B`;
}

function originLabel(origin: WhisperModelOrigin): string {
  return origin === "managed" ? "受管目录" : "自定义路径";
}

interface WhisperModelSectionProps {
  whisper: WhisperModelController;
  /** 草稿与选择状态由设置对话框持有，关闭再打开时保持原值。 */
  form: WhisperModelForm;
}

export function WhisperModelSection({
  whisper,
  form,
}: WhisperModelSectionProps) {
  const {
    activeProfileId,
    onSelectProfile,
    modelPathDraft,
    onModelPathChange,
    modelPickerError,
    onPickModel,
  } = form;
  return (
    <section
      className="settings-section"
      aria-labelledby="whisper-model-title"
    >
      <div className="settings-section-title">
        <h4 id="whisper-model-title">whisper 模型 · 语音转写</h4>
        <span className="settings-badge settings-badge-muted">按需获取</span>
      </div>
      <p className="settings-hint">
        模型不随安装包分发。应用内下载只使用固定 whisper.cpp
        官方目录并校验 SHA1；也可以导入本机 ggml 文件，或直接选用已有文件。
      </p>

      {whisper.state === "loading" ? (
        <p className="settings-loading" role="status">
          正在读取 whisper 模型状态…
        </p>
      ) : null}
      {whisper.error ? (
        <ErrorNotice
          compact
          message={whisper.error}
          onRetry={whisper.refresh}
        />
      ) : null}

      {whisper.status ? (
        <>
          <dl className="storage-summary" aria-label="whisper 模型状态">
            <div>
              <dt>ASR 状态</dt>
              <dd>
                {whisper.status.available ? "可用" : "不可用"} ·{" "}
                {whisper.status.engine} · {whisper.status.mode}
              </dd>
            </div>
            <div>
              <dt>已配置模型</dt>
              <dd>
                {whisper.status.model
                  ? `${whisper.status.model.name}（${formatBytes(whisper.status.model.sizeBytes)}，${originLabel(whisper.status.model.origin)}）`
                  : "未配置"}
              </dd>
            </div>
            <div>
              <dt>说明</dt>
              <dd>{whisper.status.detail}</dd>
            </div>
          </dl>

          <div className="settings-grid">
            <label className="settings-field">
              <span>固定模型目录</span>
              <select
                aria-label="固定 whisper 模型"
                value={activeProfileId}
                disabled={whisper.busy}
                onChange={(event) => onSelectProfile(event.target.value)}
              >
                {whisper.status.profiles.map((profile) => (
                  <option key={profile.id} value={profile.id}>
                    {profile.label}
                  </option>
                ))}
              </select>
            </label>
            <div className="settings-field">
              <span>下载与取消</span>
              <div className="quick-buttons">
                <button
                  type="button"
                  className="primary-button primary-button-small"
                  aria-label="下载并启用模型"
                  disabled={whisper.busy || !activeProfileId}
                  onClick={() => void whisper.download(activeProfileId)}
                >
                  {whisper.busy ? "下载中…" : "下载并启用"}
                </button>
                <button
                  type="button"
                  className="text-button"
                  aria-label="取消模型下载"
                  disabled={!whisper.busy}
                  onClick={() => void whisper.cancelDownload()}
                >
                  取消下载
                </button>
              </div>
            </div>
          </div>

          {whisper.progress?.active ? (
            <p className="settings-hint" role="status">
              已下载 {formatBytes(whisper.progress.downloadedBytes)} /{" "}
              {formatBytes(whisper.progress.totalBytes)}
            </p>
          ) : null}

          <label className="settings-field settings-field-wide">
            <span>本机模型文件路径</span>
            <input
              aria-label="本机模型文件路径"
              placeholder="例如 D:\\models\\ggml-small.bin"
              value={modelPathDraft}
              disabled={whisper.busy}
              onChange={(event) => onModelPathChange(event.target.value)}
            />
          </label>
          <div className="quick-buttons">
            <button
              type="button"
              className="text-button"
              aria-label="使用此模型文件"
              disabled={whisper.busy || !modelPathDraft.trim()}
              onClick={() => void whisper.usePath(modelPathDraft)}
            >
              使用此文件
            </button>
            <button
              type="button"
              className="text-button"
              aria-label="导入模型文件"
              disabled={whisper.busy}
              onClick={onPickModel}
            >
              导入模型文件…
            </button>
          </div>
          {modelPickerError ? (
            <p className="field-error" role="alert">
              {modelPickerError}
            </p>
          ) : null}
          {whisper.notice ? (
            <p className="settings-saved" role="status">
              {whisper.notice}
            </p>
          ) : null}
        </>
      ) : null}
    </section>
  );
}
