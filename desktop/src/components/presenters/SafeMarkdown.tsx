import { Fragment } from "react";
import type { ReactNode } from "react";
import type { AgentCitation } from "../../bridge/types";
import { useI18n } from "../../i18n";

interface SafeMarkdownProps {
  text: string;
  citations?: AgentCitation[];
  onOpenCitation?: (itemId: string) => void;
  className?: string;
}

const SAFE_LINK_RE = /^https?:\/\/[^\s)]+$/i;
const INTERNAL_ITEM_LINK_RE =
  /^inflow:\/\/item\/([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})$/i;

/**
 * 纯 React 安全 Markdown 渲染器：不使用 `dangerouslySetInnerHTML`。
 *
 * 支持标题、代码块、引用块、无序/有序列表、基础表格、分隔线、行内代码、
 * 粗体/斜体、安全 http(s) 链接，以及可点击的 `[1]` 引用标记。
 */
export function SafeMarkdown({
  text,
  citations,
  onOpenCitation,
  className,
}: SafeMarkdownProps) {
  const { t } = useI18n();
  const formatCitationTitle = (index: number, title: string) =>
    t("presenter.markdown.openCitation", { index, title });
  const citationMap = new Map<number, AgentCitation>();
  if (citations) {
    for (const citation of citations) {
      citationMap.set(citation.index, citation);
    }
  }

  const lines = text.replace(/\r\n/g, "\n").split("\n");
  const blocks: ReactNode[] = [];
  let i = 0;

  while (i < lines.length) {
    const line = lines[i];
    const trimmed = line.trim();

    if (!trimmed) {
      i += 1;
      continue;
    }

    // Fenced code block
    if (trimmed.startsWith("```")) {
      const lang = trimmed.slice(3).trim();
      const isDiff = lang.toLowerCase() === "diff";
      const codeLines: string[] = [];
      i += 1;
      while (i < lines.length && !lines[i].trim().startsWith("```")) {
        codeLines.push(lines[i]);
        i += 1;
      }
      if (i < lines.length) {
        i += 1;
      }
      blocks.push(
        <div
          className={isDiff ? "md-code-block md-code-diff" : "md-code-block"}
          key={`code-${i}`}
        >
          {lang ? <span className="md-code-lang">{lang}</span> : null}
          {isDiff ? (
            <pre className="md-diff-pre">
              <code>
                {codeLines.map((codeLine, lineIdx) => {
                  const lineClass =
                    codeLine.startsWith("+") && !codeLine.startsWith("+++")
                      ? "md-diff-line md-diff-add"
                      : codeLine.startsWith("-") && !codeLine.startsWith("---")
                        ? "md-diff-line md-diff-del"
                        : codeLine.startsWith("@@") ||
                            codeLine.startsWith("... (")
                          ? "md-diff-line md-diff-meta"
                          : "md-diff-line";
                  return (
                    <span className={lineClass} key={lineIdx}>
                      {codeLine}
                    </span>
                  );
                })}
              </code>
            </pre>
          ) : (
            <pre>
              <code>{codeLines.join("\n")}</code>
            </pre>
          )}
        </div>,
      );
      continue;
    }

    // Horizontal rule
    if (/^(-{3,}|\*{3,}|_{3,})$/.test(trimmed)) {
      blocks.push(<hr className="md-hr" key={`hr-${i}`} />);
      i += 1;
      continue;
    }

    // Headings
    const headingMatch = /^(#{1,4})\s+(.+)$/.exec(trimmed);
    if (headingMatch) {
      const level = headingMatch[1].length;
      const content = renderInline(
        headingMatch[2],
        citationMap,
        formatCitationTitle,
        onOpenCitation,
      );
      if (level === 1) {
        blocks.push(
          <h3 className="md-h1" key={`h-${i}`}>
            {content}
          </h3>,
        );
      } else if (level === 2) {
        blocks.push(
          <h4 className="md-h2" key={`h-${i}`}>
            {content}
          </h4>,
        );
      } else {
        blocks.push(
          <h5 className="md-h3" key={`h-${i}`}>
            {content}
          </h5>,
        );
      }
      i += 1;
      continue;
    }

    // Blockquote
    if (trimmed.startsWith(">")) {
      const quoteLines: string[] = [];
      while (i < lines.length && lines[i].trim().startsWith(">")) {
        quoteLines.push(lines[i].trim().replace(/^>\s?/, ""));
        i += 1;
      }
      blocks.push(
        <blockquote className="md-quote" key={`q-${i}`}>
          {quoteLines.map((ql, idx) => (
            <p key={idx}>
              {renderInline(ql, citationMap, formatCitationTitle, onOpenCitation)}
            </p>
          ))}
        </blockquote>,
      );
      continue;
    }

    // Pipe table (header + separator row)
    if (
      trimmed.includes("|") &&
      i + 1 < lines.length &&
      /^\s*\|?[\s:-]+\|[\s|:-]*$/.test(lines[i + 1].trim())
    ) {
      const headers = splitTableRow(trimmed);
      i += 2;
      const rows: string[][] = [];
      while (
        i < lines.length &&
        lines[i].trim().includes("|") &&
        lines[i].trim().length > 0
      ) {
        rows.push(splitTableRow(lines[i].trim()));
        i += 1;
      }
      blocks.push(
        <div className="md-table-wrap" key={`tbl-${i}`}>
          <table className="md-table">
            <thead>
              <tr>
                {headers.map((header, hIdx) => (
                  <th key={hIdx}>
                    {renderInline(header, citationMap, formatCitationTitle, onOpenCitation)}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              {rows.map((row, rIdx) => (
                <tr key={rIdx}>
                  {headers.map((_, cIdx) => (
                    <td key={cIdx}>
                      {renderInline(row[cIdx] ?? "", citationMap, formatCitationTitle, onOpenCitation)}
                    </td>
                  ))}
                </tr>
              ))}
            </tbody>
          </table>
        </div>,
      );
      continue;
    }

    // Unordered list
    if (/^[-*+]\s+/.test(trimmed)) {
      const items: string[] = [];
      while (i < lines.length && /^[-*+]\s+/.test(lines[i].trim())) {
        items.push(lines[i].trim().replace(/^[-*+]\s+/, ""));
        i += 1;
      }
      blocks.push(
        <ul className="md-list" key={`ul-${i}`}>
          {items.map((item, idx) => (
            <li key={idx}>
              {renderInline(item, citationMap, formatCitationTitle, onOpenCitation)}
            </li>
          ))}
        </ul>,
      );
      continue;
    }

    // Ordered list
    if (/^\d+\.\s+/.test(trimmed)) {
      const items: string[] = [];
      while (i < lines.length && /^\d+\.\s+/.test(lines[i].trim())) {
        items.push(lines[i].trim().replace(/^\d+\.\s+/, ""));
        i += 1;
      }
      blocks.push(
        <ol className="md-list md-olist" key={`ol-${i}`}>
          {items.map((item, idx) => (
            <li key={idx}>
              {renderInline(item, citationMap, formatCitationTitle, onOpenCitation)}
            </li>
          ))}
        </ol>,
      );
      continue;
    }

    // Paragraph
    const paraLines: string[] = [];
    while (
      i < lines.length &&
      lines[i].trim().length > 0 &&
      !lines[i].trim().startsWith("```") &&
      !/^(#{1,4})\s+/.test(lines[i].trim()) &&
      !lines[i].trim().startsWith(">") &&
      !/^[-*+]\s+/.test(lines[i].trim()) &&
      !/^\d+\.\s+/.test(lines[i].trim())
    ) {
      paraLines.push(lines[i]);
      i += 1;
    }
    blocks.push(
      <p className="md-p" key={`p-${i}`}>
        {paraLines.map((pl, idx) => (
          <Fragment key={idx}>
            {idx > 0 ? <br /> : null}
            {renderInline(pl, citationMap, formatCitationTitle, onOpenCitation)}
          </Fragment>
        ))}
      </p>,
    );
  }

  return <div className={`safe-markdown${className ? ` ${className}` : ""}`}>{blocks}</div>;
}

function splitTableRow(line: string): string[] {
  const stripped = line.replace(/^\|/, "").replace(/\|$/, "");
  return stripped.split("|").map((cell) => cell.trim());
}

/** 行内语法：行内代码、粗体、斜体、Markdown 链接与 `[1]` 引用胶囊。 */
function renderInline(
  text: string,
  citations: Map<number, AgentCitation>,
  formatCitationTitle: (index: number, title: string) => string,
  onOpenCitation?: (itemId: string) => void,
): ReactNode[] {
  const tokenRe =
    /(`[^`]+`|\*\*[^*]+\*\*|\*[^*]+\*|\[([^\]]+)\]\(((?:https?:\/\/|inflow:\/\/item\/)[^\s)]+)\)|\[(\d{1,3})\])/g;
  const nodes: ReactNode[] = [];
  let lastIndex = 0;
  let match: RegExpExecArray | null;
  let keyCounter = 0;

  while ((match = tokenRe.exec(text)) !== null) {
    if (match.index > lastIndex) {
      nodes.push(text.slice(lastIndex, match.index));
    }
    const token = match[0];
    keyCounter += 1;

    if (token.startsWith("`") && token.endsWith("`")) {
      nodes.push(
        <code className="md-inline-code" key={`ic-${keyCounter}`}>
          {token.slice(1, -1)}
        </code>,
      );
    } else if (token.startsWith("**") && token.endsWith("**")) {
      nodes.push(<strong key={`b-${keyCounter}`}>{token.slice(2, -2)}</strong>);
    } else if (token.startsWith("*") && token.endsWith("*")) {
      nodes.push(<em key={`em-${keyCounter}`}>{token.slice(1, -1)}</em>);
    } else if (match[2] && match[3]) {
      const internalMatch = INTERNAL_ITEM_LINK_RE.exec(match[3]);
      if (internalMatch) {
        if (onOpenCitation) {
          nodes.push(
            <button
              key={`il-${keyCounter}`}
              type="button"
              className="safe-md-item-link"
              onClick={() => onOpenCitation(internalMatch[1])}
            >
              {match[2]}
            </button>,
          );
        } else {
          nodes.push(match[2]);
        }
      } else if (SAFE_LINK_RE.test(match[3])) {
        nodes.push(
          <a
            key={`a-${keyCounter}`}
            href={match[3]}
            target="_blank"
            rel="noopener noreferrer"
            className="md-link"
          >
            {match[2]}
          </a>,
        );
      } else {
        nodes.push(token);
      }
    } else if (match[4]) {
      const citeIndex = Number(match[4]);
      const citation = citations.get(citeIndex);
      if (citation && onOpenCitation) {
        nodes.push(
          <button
            key={`cite-${keyCounter}`}
            type="button"
            className="md-cite-chip"
            title={formatCitationTitle(citeIndex, citation.title)}
            onClick={() => onOpenCitation(citation.itemId)}
          >
            [{citeIndex}]
          </button>,
        );
      } else {
        nodes.push(token);
      }
    } else {
      nodes.push(token);
    }
    lastIndex = tokenRe.lastIndex;
  }

  if (lastIndex < text.length) {
    nodes.push(text.slice(lastIndex));
  }
  return nodes;
}
