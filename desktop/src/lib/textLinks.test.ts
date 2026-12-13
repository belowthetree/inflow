import { describe, expect, it } from "vitest";
import {
  extractTextLinks,
  MAX_TEXT_EXTRACTED_LINKS,
  normalizeLooseHttpUrl,
  safeHostname,
  safeHttpUrl,
} from "./textLinks";

describe("extractTextLinks & URL 安全工具", () => {
  it("识别独立纯链接与 <url> 包裹且标记为 onlySingleLink（兼容无协议前缀）", () => {
    const plain = extractTextLinks("  \n  HTTPS://Example.com/docs/Rust_(v2)?a=1#frag  \t");
    expect(plain).toEqual({
      urls: ["https://Example.com/docs/Rust_(v2)?a=1#frag"],
      onlySingleLink: true,
      totalUniqueCount: 1,
    });

    const angle = extractTextLinks(" <http://[::1]:8080/health> ");
    expect(angle).toEqual({
      urls: ["http://[::1]:8080/health"],
      onlySingleLink: true,
      totalUniqueCount: 1,
    });

    const bare = extractTextLinks("  baike.baidu.com/item/%E6%B5%8B%E8%AF%95/1?from=1  ");
    expect(bare).toEqual({
      urls: ["https://baike.baidu.com/item/%E6%B5%8B%E8%AF%95/1?from=1"],
      onlySingleLink: true,
      totalUniqueCount: 1,
    });

    const bareWrapped = extractTextLinks(" <docs.rs/tokio> ");
    expect(bareWrapped).toEqual({
      urls: ["https://docs.rs/tokio"],
      onlySingleLink: true,
      totalUniqueCount: 1,
    });

    const queryNested = extractTextLinks(
      "https://jump.example.com/?next=https://inner.example.com/path",
    );
    expect(queryNested).toEqual({
      urls: ["https://jump.example.com/?next=https://inner.example.com/path"],
      onlySingleLink: true,
      totalUniqueCount: 1,
    });
  });

  it("多链接（含纯链接列表或重复两次）判定为非单链接文本，并处理中文紧邻与 Markdown", () => {
    const multiPure = extractTextLinks("example.com/a\nexample.org/b");
    expect(multiPure).toEqual({
      urls: ["https://example.com/a", "https://example.org/b"],
      onlySingleLink: false,
      totalUniqueCount: 2,
    });

    const dupMixed = extractTextLinks("example.com https://example.com");
    expect(dupMixed).toEqual({
      urls: ["https://example.com"],
      onlySingleLink: false,
      totalUniqueCount: 1,
    });

    const cjkAdjacent = extractTextLinks(
      "访问baidu.com了解详情，官网:www.gov.cn，另有链接:https://example.org/guide_(v2)。",
    );
    expect(cjkAdjacent).toEqual({
      urls: [
        "https://baidu.com",
        "https://www.gov.cn",
        "https://example.org/guide_(v2)",
      ],
      onlySingleLink: false,
      totalUniqueCount: 3,
    });

    const md = extractTextLinks(
      "参考 [架构文档](https://example.com/spec_(draft))，还有example.com/post。",
    );
    expect(md).toEqual({
      urls: [
        "https://example.com/spec_(draft)",
        "https://example.com/post",
      ],
      onlySingleLink: false,
      totalUniqueCount: 2,
    });

    const labelOnly = extractTextLinks("[官网](https://example.com/)");
    expect(labelOnly).toEqual({
      urls: ["https://example.com/"],
      onlySingleLink: false,
      totalUniqueCount: 1,
    });

    const sameTwice = extractTextLinks("https://a.com https://a.com");
    expect(sameTwice).toEqual({
      urls: ["https://a.com"],
      onlySingleLink: false,
      totalUniqueCount: 1,
    });
  });

  it("过滤危险协议、误报词素与内嵌凭证，去重并只保留前 3 条链接", () => {
    const noisy = extractTextLinks(
      "见 https://a.com/x, (https://b.com/y), 以及 https://a.com/x。不要 ftp://c.com javascript:alert(1) nothttp://bad.com https://user:pw@secret.com",
    );
    expect(noisy).toEqual({
      urls: ["https://a.com/x", "https://b.com/y"],
      onlySingleLink: false,
      totalUniqueCount: 2,
    });

    const falsePositives = extractTextLinks(
      "忽略 alice@example.com main.rs README.md config.json user.name logger.info foo.io() foo.com:abc v1.2.3 192.168.1.1 ftp:example.com mailto:bob@example.com badHost-.com https://example.com:99999",
    );
    expect(falsePositives).toEqual({
      urls: [],
      onlySingleLink: false,
      totalUniqueCount: 0,
    });

    const many = [
      ...Array.from({ length: 5 }, (_, idx) => `site${idx + 1}.example.com/item/${idx + 1}`),
      "site1.example.com/item/1",
    ].join(" ");
    const capped = extractTextLinks(many);
    expect(MAX_TEXT_EXTRACTED_LINKS).toBe(3);
    expect(capped.urls).toEqual([
      "https://site1.example.com/item/1",
      "https://site2.example.com/item/2",
      "https://site3.example.com/item/3",
    ]);
    expect(capped.totalUniqueCount).toBe(5);
    expect(capped.onlySingleLink).toBe(false);
  });

  it("normalizeLooseHttpUrl 兼容无前缀输入，safeHttpUrl 严格要求显式协议", () => {
    expect(
      normalizeLooseHttpUrl("  baike.baidu.com/item/%E6%B5%8B%E8%AF%95/1  "),
    ).toBe("https://baike.baidu.com/item/%E6%B5%8B%E8%AF%95/1");
    expect(normalizeLooseHttpUrl("example.com")).toBe("https://example.com");
    expect(normalizeLooseHttpUrl("HTTP://Localhost:8080/health")).toBe(
      "http://Localhost:8080/health",
    );
    for (const bad of [
      "",
      "   ",
      "<example.com>",
      "example.com a",
      "ftp://example.com",
      "javascript:alert(1)",
      "main.rs",
      "alice@example.com",
      "example.com:99999",
    ]) {
      expect(normalizeLooseHttpUrl(bad)).toBeNull();
    }

    expect(safeHttpUrl("example.com")).toBeNull();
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
