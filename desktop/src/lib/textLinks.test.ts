import { describe, expect, it } from "vitest";
import {
  extractTextLinks,
  MAX_TEXT_EXTRACTED_LINKS,
  safeHostname,
  safeHttpUrl,
} from "./textLinks";

describe("extractTextLinks & URL 安全工具", () => {
  it("识别独立纯链接与 <url> 包裹且标记为 onlySingleLink", () => {
    const plain = extractTextLinks("  \n  HTTPS://Example.com/docs/Rust_(v2)?a=1#frag  \t");
    expect(plain).toEqual({
      urls: ["https://Example.com/docs/Rust_(v2)?a=1#frag"],
      onlySingleLink: true,
    });

    const angle = extractTextLinks(" <http://[::1]:8080/health> ");
    expect(angle).toEqual({
      urls: ["http://[::1]:8080/health"],
      onlySingleLink: true,
    });

    const queryNested = extractTextLinks(
      "https://jump.example.com/?next=https://inner.example.com/path",
    );
    expect(queryNested).toEqual({
      urls: ["https://jump.example.com/?next=https://inner.example.com/path"],
      onlySingleLink: true,
    });
  });

  it("识别正文、Markdown 链接与中文标点边界，且保留嵌套括号", () => {
    const md = extractTextLinks(
      "参考 [架构文档](https://example.com/spec_(draft))，还有https://example.com/post。",
    );
    expect(md).toEqual({
      urls: [
        "https://example.com/spec_(draft)",
        "https://example.com/post",
      ],
      onlySingleLink: false,
    });

    const labelOnly = extractTextLinks("[官网](https://example.com/)");
    expect(labelOnly).toEqual({
      urls: ["https://example.com/"],
      onlySingleLink: false,
    });

    const sameTwice = extractTextLinks("https://a.com https://a.com");
    expect(sameTwice).toEqual({
      urls: ["https://a.com"],
      onlySingleLink: false,
    });
  });

  it("过滤危险协议与内嵌凭证、去重并限制最多 12 条链接", () => {
    const noisy = extractTextLinks(
      "见 https://a.com/x, (https://b.com/y), 重复 https://a.com/x，忽略 javascript:alert(1) ftp://c.com nothttp://bad.com https://user:pw@secret.com",
    );
    expect(noisy).toEqual({
      urls: ["https://a.com/x", "https://b.com/y"],
      onlySingleLink: false,
    });

    const many = Array.from(
      { length: 15 },
      (_, idx) => `https://example.com/item/${idx + 1}`,
    ).join(" ");
    const capped = extractTextLinks(many);
    expect(capped.urls).toHaveLength(MAX_TEXT_EXTRACTED_LINKS);
    expect(capped.onlySingleLink).toBe(false);
  });

  it("safeHttpUrl 与 safeHostname 拒绝非法协议与内嵌用户名", () => {
    expect(safeHttpUrl("https://docs.example.org/guide")).toBe(
      "https://docs.example.org/guide",
    );
    expect(safeHostname("https://Docs.Example.org:8443/guide")).toBe(
      "docs.example.org",
    );
    expect(safeHttpUrl("javascript:alert(1)")).toBeNull();
    expect(safeHttpUrl("data:text/html,<script>1</script>")).toBeNull();
    expect(safeHttpUrl("https://user@example.com/")).toBeNull();
  });
});
