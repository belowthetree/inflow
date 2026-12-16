import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

/**
 * 契约门禁：Tauri command 的四份清单必须始终一致。
 *
 * 1. `desktop/src-tauri/src/lib.rs` 的 `generate_handler!` 注册；
 * 2. `desktop/src-tauri/src/commands/**` 的 `#[tauri::command]` 函数；
 * 3. `desktop/src/bridge/TauriDesktopBridge.ts` 的 `invoke` 调用；
 * 4. `docs/desktop-contract.md` §3 的命令表。
 *
 * 目前没有构建期机制阻止只改其中一处；这份测试把漂移变成红灯。
 */

function read(...segments: string[]): string {
  return readFileSync(new URL(segments.join("/"), import.meta.url), "utf8");
}

/** `commands::library::capture_text,` 形式的注册项（取最后一段函数名）。 */
function registeredCommands(): Set<string> {
  const source = read("../../src-tauri/src/lib.rs");
  const start = source.indexOf("generate_handler![");
  expect(start, "lib.rs must register commands with generate_handler!").toBeGreaterThanOrEqual(0);
  const end = source.indexOf("])", start);
  expect(end, "generate_handler! block must terminate with ])").toBeGreaterThan(start);
  const block = source.slice(start, end);
  const names = new Set<string>();
  for (const match of block.matchAll(/^\s*(?:[a-z_]+::)+([a-z_]+),/gm)) {
    names.add(match[1]);
  }
  return names;
}

/** `this.call<T>("capture_text", ...)` 形式的调用。 */
function invokedCommands(): Set<string> {
  const source = read("./TauriDesktopBridge.ts");
  const names = new Set<string>();
  for (const match of source.matchAll(
    /this\.call(?:<[^>]*>)?\(\s*"([a-z_]+)"/g,
  )) {
    names.add(match[1]);
  }
  return names;
}

/** §3 表格第三列里的行内代码名，例如 `` `capture_text` `` / `` `cancel_job` / `retry_job` ``。 */
function contractedCommands(): Set<string> {
  const markdown = read("../../../docs/desktop-contract.md");
  const section = markdown
    .split(/^## /m)
    .find((part) => part.startsWith("3. Tauri command"));
  expect(section, "desktop-contract.md §3 command table is missing").toBeDefined();
  const names = new Set<string>();
  for (const line of section!.split("\n")) {
    if (!line.startsWith("|")) continue;
    const cells = line.split("|");
    // `| 类别 | command | 参数 | 返回 |` -> index 2 is the command cell.
    if (cells.length < 3) continue;
    for (const match of cells[2].matchAll(/`([a-z_]+)`/g)) {
      names.add(match[1]);
    }
  }
  return names;
}

function difference(actual: Set<string>, expected: Set<string>): string[] {
  return [...actual].filter((name) => !expected.has(name)).sort();
}

describe("Tauri command contract", () => {
  it("registers exactly the commands the TS bridge invokes", () => {
    const registered = registeredCommands();
    const invoked = invokedCommands();
    expect(registered.size).toBe(124);
    expect(difference(invoked, registered)).toEqual([]);
    expect(difference(registered, invoked)).toEqual([]);
  });

  it("documents every registered command in desktop-contract.md §3", () => {
    const registered = registeredCommands();
    const contracted = contractedCommands();
    expect(difference(registered, contracted)).toEqual([]);
    expect(difference(contracted, registered)).toEqual([]);
  });
});
