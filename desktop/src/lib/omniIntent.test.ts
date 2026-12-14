import { describe, expect, it } from "vitest";
import {
  AUTO_LONG_TEXT_LENGTH,
  detectPasswordCandidate,
  resolveOmniIntent,
} from "./omniIntent";

describe("omniIntent 自动意图分流与密码优先检测", () => {
  it("常规密码搜索关键词不会误判为新密码录入", () => {
    for (const query of [
      "密码",
      "测试服务器密码",
      "WiFi密码是多少",
      "生产环境密码怎么找",
      "password reset",
      "token limit",
      "api key guide",
      "SearchResultFeed2",
      "my_config_v2",
      "2026-12-14",
      "v1.2.3-beta",
      "192.168.1.1:8080",
      "C:\\Users\\demo\\secret.txt",
      "https://example.com/auth?token=Kx9mP2q888",
    ]) {
      expect(detectPasswordCandidate(query)).toBeNull();
    }
  });

  it("显式键值型密码可抽出描述与凭据", () => {
    const wifi = detectPasswordCandidate("公司 Wi-Fi 密码：Kx9#mP2q");
    expect(wifi).toMatchObject({
      candidateDescription: "公司 Wi-Fi",
      candidateSecret: "Kx9#mP2q",
      reason: "labeled",
    });

    const gitlab = detectPasswordCandidate("gitlab pwd = abc_1234");
    expect(gitlab).toMatchObject({
      candidateDescription: "gitlab",
      candidateSecret: "abc_1234",
      reason: "labeled",
    });

    const pin = detectPasswordCandidate("银行卡 PIN: 482910");
    expect(pin).toMatchObject({
      candidateDescription: "银行卡",
      candidateSecret: "482910",
      reason: "labeled",
    });

    const pureLabeled = detectPasswordCandidate("密码：Abc#9988");
    expect(pureLabeled).toMatchObject({
      candidateDescription: "",
      candidateSecret: "Abc#9988",
      reason: "labeled",
    });

    const compactCjk = detectPasswordCandidate("办公网密码：Kx9#mP2q");
    expect(compactCjk).toMatchObject({
      candidateDescription: "办公网",
      candidateSecret: "Kx9#mP2q",
      reason: "labeled",
    });
  });

  it("已知密钥前缀与高复杂度随机串可识别并抽出", () => {
    const openai = detectPasswordCandidate(
      "OpenAI 备用 Key sk-proj-abcDEF1234567890",
    );
    expect(openai).toMatchObject({
      candidateDescription: "OpenAI 备用 Key",
      candidateSecret: "sk-proj-abcDEF1234567890",
      reason: "known_prefix",
    });

    const github = detectPasswordCandidate("ghp_1234567890abcdefABCD");
    expect(github).toMatchObject({
      candidateDescription: "",
      candidateSecret: "ghp_1234567890abcdefABCD",
      reason: "known_prefix",
    });

    const random = detectPasswordCandidate("Kx9#mP2q");
    expect(random).toMatchObject({
      candidateDescription: "",
      candidateSecret: "Kx9#mP2q",
      reason: "high_complexity",
    });
  });

  it("auto 模式严格按 密码确认 -> 纯链接 -> 多行/长文 -> 搜索 优先级判定", () => {
    expect(resolveOmniIntent("auto", "   ")).toEqual({ kind: "idle" });

    // 1. 类密码优先
    const secretIntent = resolveOmniIntent(
      "auto",
      "公司 Wi-Fi 密码：Kx9#mP2q\n楼层 3F",
    );
    expect(secretIntent.kind).toBe("secret_confirm");

    // 确认后直接进入密码输入态
    expect(
      resolveOmniIntent("auto", "公司 Wi-Fi", { confirmedSecret: true }),
    ).toEqual({ kind: "secret", fromAutoConfirm: true });

    // 拒绝后忽略当前候选值，继续按多行长文/链接/搜索分流
    expect(
      resolveOmniIntent("auto", "公司 Wi-Fi 密码：Kx9#mP2q\n楼层 3F", {
        ignoredSecretToken: "Kx9#mP2q",
      }),
    ).toEqual({ kind: "capture_text", reason: "multiline" });

    expect(
      resolveOmniIntent("auto", "公司 Wi-Fi 密码：Kx9#mP2q", {
        ignoredSecretToken: "Kx9#mP2q",
      }),
    ).toEqual({ kind: "search" });

    // 2. 纯链接（含无协议域名）
    expect(resolveOmniIntent("auto", "example.com/guide")).toEqual({
      kind: "url",
      normalizedUrl: "https://example.com/guide",
    });

    // 3. 多行与长文
    expect(resolveOmniIntent("auto", "第一行\n第二行")).toEqual({
      kind: "capture_text",
      reason: "multiline",
    });
    expect(
      resolveOmniIntent("auto", "这是一段较长的记录内容".repeat(10)),
    ).toEqual({
      kind: "capture_text",
      reason: "long_text",
    });
    expect(AUTO_LONG_TEXT_LENGTH).toBe(80);

    // 4. 普通短文本
    expect(resolveOmniIntent("auto", "Tauri 架构")).toEqual({ kind: "search" });

    // 显式切回搜索
    expect(
      resolveOmniIntent("auto", "第一行\n第二行", { forceSearch: true }),
    ).toEqual({ kind: "search" });
  });

  it("手动档位锁定各自行为", () => {
    expect(resolveOmniIntent("search", "第一行\n密码：Kx9#mP2q")).toEqual({
      kind: "search",
    });
    expect(resolveOmniIntent("search", "")).toEqual({ kind: "idle" });
    expect(resolveOmniIntent("capture_text", "短词")).toEqual({
      kind: "capture_text",
      reason: "manual",
    });
    expect(resolveOmniIntent("capture_secret", "")).toEqual({
      kind: "secret",
      fromAutoConfirm: false,
    });
  });

  it("已知密钥与键值后接英文标点或引号时仍可识别，嵌入 URL 参数仍不误判", () => {
    for (const sample of [
      "ghp_abcdefghijklmnop,",
      "ghp_abcdefghijklmnop.",
      "ghp_abcdefghijklmnop;",
      '"ghp_abcdefghijklmnop",',
    ]) {
      expect(detectPasswordCandidate(sample)).toMatchObject({
        candidateDescription: "",
        candidateSecret: "ghp_abcdefghijklmnop",
        reason: "known_prefix",
      });
    }

    expect(
      detectPasswordCandidate('("sk-proj-abcDEF1234567890");'),
    ).toMatchObject({
      candidateDescription: "",
      candidateSecret: "sk-proj-abcDEF1234567890",
      reason: "known_prefix",
    });

    expect(
      detectPasswordCandidate('请保存 "sk-proj-abcDEF1234567890", 备用'),
    ).toMatchObject({
      candidateDescription: "请保存 备用",
      candidateSecret: "sk-proj-abcDEF1234567890",
      reason: "known_prefix",
    });

    expect(
      detectPasswordCandidate('GitHub token: "ghp_abcdefghijklmnop", 备注'),
    ).toMatchObject({
      candidateDescription: "GitHub 备注",
      candidateSecret: "ghp_abcdefghijklmnop",
      reason: "labeled",
    });

    expect(
      detectPasswordCandidate('OPENAI_API_KEY="sk-proj-abcDEF1234567890",'),
    ).toMatchObject({
      candidateDescription: "OPENAI_API_KEY",
      candidateSecret: "sk-proj-abcDEF1234567890",
      reason: "known_prefix",
    });

    expect(detectPasswordCandidate("密码：Kx9#mP2q!")).toMatchObject({
      candidateDescription: "",
      candidateSecret: "Kx9#mP2q!",
      reason: "labeled",
    });

    expect(detectPasswordCandidate('密码："Kx9#mP2q!",')).toMatchObject({
      candidateDescription: "",
      candidateSecret: "Kx9#mP2q!",
      reason: "labeled",
    });

    expect(
      detectPasswordCandidate(
        "参考 https://example.com/auth?token=sk-proj-abcDEF1234567890 文档",
      ),
    ).toBeNull();
  });
});
