import type { DesktopBridgeInfo } from "../bridge/types";

interface DevModeBannerProps {
  info: DesktopBridgeInfo;
}

/**
 * 明确告知当前数据不会持久化。只在桥接层自述 persistence=false 时出现，
 * 防止 Mock 数据被误认为真实入库。
 */
export function DevModeBanner({ info }: DevModeBannerProps) {
  if (info.persistence) {
    return null;
  }

  const title = info.runtime === "mock" ? "开发模式" : "本地核心未连接";

  return (
    <div className="dev-banner" role="status" data-testid="dev-banner">
      <span className="dev-banner-dot" aria-hidden="true" />
      <span className="dev-banner-text">
        <strong>{title}</strong>
        <span>{info.description}</span>
      </span>
      <span className="dev-banner-bridge">{info.bridgeName}</span>
    </div>
  );
}
