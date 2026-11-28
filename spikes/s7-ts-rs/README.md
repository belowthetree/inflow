# S7：`ts-rs` 生成前端类型验证（M0.5）

对应 `docs/rust-core-rewrite-plan.md` §8 M0.5 的 S7 行与 §4.2 决策 D4（Rust 类型即契约，删掉手写 DTO）。

## 结论

**通过**，不需要退回 `specta`，更不需要手写。

理由（全部有可复现证据）：

1. `tsc --noEmit` 在 `strict` + `moduleResolution: bundler` + `target: ES2022` 下 **0 错误**；
   追加 `desktop/tsconfig.json` 的严格开关（`noUnusedLocals` / `noUnusedParameters` /
   `isolatedModules` / `noFallthroughCasesInSwitch`）仍然 0 错误。
2. 生成物里 **没有 `any`**（`serde_json::Value` 被映射成递归联合 `JsonValue`，不是 `any`）。
3. 手写层里最容易漂移的四类东西——camelCase 字段重命名、tag 枚举、`Option` 可空、
   `Result<T, ApiError>` 信封——都能直接从 `#[derive(TS)]` 得到，且和 serde 的真实线格式
   由测试逐项对齐（见 `serde_wire_names_are_camel_case` 等 6 个测试）。
4. 唯一发现的静默漂移陷阱是 `skip_serializing_if`（见「风险 4」），有 `#[ts(optional)]`
   这个一等公民解法规避，不构成换方案的理由。

## 环境与版本

| 项 | 值 |
| --- | --- |
| `cargo` / `rustc` | 1.100.0（stable-msvc） |
| `ts-rs` / `ts-rs-macros` | **12.0.1**（`Cargo.lock` 锁定） |
| `chrono` | 0.4.45（`chrono-impl` feature） |
| `serde` / `serde_json` | 1.0.229 / 1.0.154 |
| TypeScript | **7.0.2**（`desktop/node_modules/.bin/tsc.cmd`） |
| 生成入口 | `cargo test`（内含导出断言）或 `cargo run --bin export` |

## 复现

```pwsh
cd E:\Project\InfoWorld\spikes\s7-ts-rs
$env:CARGO_HOME="E:\Project\InfoWorld-toolchain\cargo"; $env:RUSTUP_HOME="E:\Project\InfoWorld-toolchain\rustup"; $env:PATH="E:\Project\InfoWorld-toolchain\cargo\bin;$env:PATH"

cargo run --bin export                                          # 只重新生成 generated/
cargo test                                                      # 生成 + 6 个映射/线格式断言
cargo clippy --all-targets -- -D warnings
cmd /c "E:\Project\InfoWorld\desktop\node_modules\.bin\tsc.cmd -p tsconfig.json"
```

## 逐项映射表（Rust → TS）

| Rust | TypeScript | 说明 |
| --- | --- | --- |
| `String` | `string` | |
| `Option<String>` | `string \| null` | 默认是 `\| null`（因为 serde 序列化成 `null`），**不是** `?:` |
| `#[serde(skip_serializing_if = "Option::is_none")]` | 仍是 `string \| null` | **陷阱**：key 实际会消失；必须补 `#[ts(optional)]` 才变成 `itemTitle?: string` |
| `Vec<String>` | `Array<string>` | |
| `DateTime<Utc>` | **`string`** | `chrono-impl` feature；不带 `Date`，值与 serde 一致是 RFC3339（`"2026-01-02T03:04:05Z"`） |
| `#[serde(rename_all = "camelCase")]` 的字段 | camelCase 属性名 | `item_type` → `itemType`，语义只有一处来源 |
| `#[serde(rename = "type")]` 的字段 | `type: string` | 字段级 rename 也照搬（`dto.rs` 的 `job_type` 场景） |
| 单位变体枚举 + `rename_all = "snake_case"` | `"note" \| "document" \| … \| "other"` | 8 个变体全部覆盖 |
| 内部 tag 的数据枚举 | `{ "type": "start", runId: string } \| { "type": "delta", text: string } \| { "type": "tool", name: string, status: ToolStatus } \| { "type": "done", answer: string } \| { "type": "cancelled" }` | tag 值是 snake_case、**变体字段是 camelCase**（`rename_all_fields` 生效）；unit 变体只剩判别式 |
| `Option<Box<ItemNode>>` | `parent: ItemNode \| null` | `Box` 透明；递归别名通过对象成员递归，TS 合法，可读性没问题 |
| `u64` / `i64` | **`bigint`（默认）** | JSON 无法承载 bigint，属陷阱，必须改 |
| `#[ts(type = "number")]` 的 `u64` / `i64` | `number` | 本 spike 采用：逐字段声明，产物不依赖环境变量 |
| `#[ts(as = "f64")]` 的 `u64` | `number` | 等价写法，但丢语义，仅作对照 |
| `f64` / `u32` | `number` | 无需标注 |
| `serde_json::Value` | `JsonValue`（`serde_json/JsonValue.ts`） | `number \| string \| boolean \| Array<JsonValue> \| { [key in string]: JsonValue } \| null`，**没有 `any`** |
| 泛型 tag 枚举 `CommandResult<T>` | `export type CommandResult<T> = { "status": "ok", data: T } \| { "status": "err", error: ApiError }` | `Result<T, ApiError>` 信封不用手写 |
| `///` 文档注释 | 同名 JSDoc 块 | 注释会被复制进 `.ts`（见「风险 5」） |

## 生成结果

`generated/` 共 12 个文件、**139 行**（其中只有 34 行是 import/类型声明本体，其余是 ts-rs 的文件头与 JSDoc）：

| 文件 | 行数 |
| --- | --- |
| `ItemSummary.ts` | 15 |
| `ItemNode.ts` | 11 |
| `ItemType.ts` / `SecurityLevel.ts` / `CloudPolicy.ts` / `ToolStatus.ts` | 6 × 4 |
| `AgentEvent.ts` | 13 |
| `ApiError.ts` | 18 |
| `NumericBoundary.ts` | 29 |
| `CommandResult.ts` | 12 |
| `serde_json/JsonValue.ts` | 3 |
| `index.ts`（本 spike 的 `export_bindings` 生成的 barrel） | 14 |

代表性输出（原文）：

```ts
// ItemSummary.ts
export type ItemSummary = { id: string, title: string, itemType: ItemType, format: string | null, tags: Array<string>, category: string | null, securityLevel: SecurityLevel, cloudPolicy: CloudPolicy, createdAt: string, updatedAt: string, revision: number, };

// ItemNode.ts
export type ItemNode = { item: ItemSummary, parent: ItemNode | null, };

// CommandResult.ts
export type CommandResult<T> = { "status": "ok", data: T, } | { "status": "err", error: ApiError, };

// serde_json/JsonValue.ts
export type JsonValue = number | string | boolean | Array<JsonValue> | { [key in string]: JsonValue } | null;
```

`index.ts` 的 re-export 列表是扫描生成目录得到的，不是手写清单，因此不会漂移：

```ts
export type { CommandResult } from "./CommandResult";
export type { JsonValue } from "./serde_json/JsonValue";
```

## tsc 证据

### 1）正常编译：0 错误

```
$ cmd /c "E:\Project\InfoWorld\desktop\node_modules\.bin\tsc.cmd -p tsconfig.json"
（无输出）
tsc exit=0
```

追加 desktop 的严格开关后同样是 0 错误：

```
$ cmd /c "...\tsc.cmd -p tsconfig.json --noUnusedLocals --noUnusedParameters --isolatedModules --noFallthroughCasesInSwitch"
（无输出）
exit=0
```

### 2）故意写错的两处：恰好 2 个错误（已注释回 `usage.ts`）

`usage.ts` 第 196、199 行取消注释后：

```
usage.ts(196,7): error TS2322: Type '"folder"' is not assignable to type 'ItemType'.
usage.ts(199,7): error TS2322: Type '{ type: "delta"; }' is not assignable to type 'AgentEvent'.
  Property 'text' is missing in type '{ type: "delta"; }' but required in type '{ type: "delta"; text: string; }'.
```

说明生成的联合类型真的在约束调用方（而不只是文档）：枚举成员写错、tag 枚举漏 payload 字段都会被拦下。
另外 `usage.ts` 里的 `renderEvent` 用 `never` 做了穷尽性检查，`CommandResult` 用判别式收窄，都是靠生成的类型驱动的。

## `any` 断言

```pwsh
Get-ChildItem generated -Recurse -Filter *.ts | Select-String -Pattern '\bany\b'
# no match
```

`serde_json::Value` 是这里唯一的“任意 JSON”入口，ts-rs 12 在启用 `serde-json-impl` 后把它映射成上表的
递归联合 `JsonValue`，因此不需要像旧版本那样接受一个 `any`。如果团队更希望让前端自己收窄，也可以改成
`#[ts(type = "unknown")]`（同样不产生 `any`）。

> 注意：上面这条命令**严格**扫描了所有行（含 JSDoc）。ts-rs 会把 Rust 文档注释复制成 JSDoc，所以
> 注释正文里出现 `any` 字样也会被扫到——本 spike 第一次跑就因此失败，最后把注释措辞改掉而不是给检查加白名单。

## 与 `dto.rs` 手写方案的行数对比

| 方案 | 行数 | 内容 |
| --- | --- | --- |
| `desktop/src-tauri/src/core/dto.rs` | **2,445**（计划文档写 2,243，已漂移 202 行；非空非注释 2,092） | 32 个 `pub struct`、0 个 enum、**23 个映射函数**、38 条 `serde` 属性 |
| `desktop/src/bridge/types.ts` | **491** | 46 个导出类型（36 interface + 10 type），与 `dto.rs` 人工对齐 |
| 本 spike 的 10 个契约类型 | **139** 生成 TS（34 行声明本体） | Rust 侧 `src/lib.rs` 637 行（含 6 个测试与论证注释；纯类型定义约 200 行），**无一行映射代码** |

换算：`dto.rs` 的 2,445 行里，真正“类型形状”的部分只有 32 个 struct；其余 2,000+ 行是
snake→camel 的搬运与拼装。前者变成 `#[derive(TS)]`（本来 M1/M7 就要写这些领域类型，等于零额外成本），
后者整段消失。

## 生成 → 前端可用，还缺什么

已经解决的（不构成缺口）：

- ✅ **`Result<T, ApiError>` 信封**：`CommandResult<T>` 一个泛型定义覆盖所有命令，不必手写联合。
- ✅ **camelCase 契约**：字段名由 serde 决定，前端不需要映射函数；现有 `itemType`/`runId` 命名可原样保留。
- ✅ **`Option` 可空**：`| null` 与 JSON 的 `null` 一致。

仍然需要补的（M7 清单）：

1. **barrel 文件**：ts-rs 一个类型一个文件、不生成 `index.ts`。本 spike 的 `export_bindings()`
   扫描目录生成（M7 应搬进 `iw-domain` 的导出 bin）。
2. **生成目录固定**：`ts-rs` 默认写 `./bindings`，`TS_RS_EXPORT_DIR` 是**运行时**环境变量，
   不设就跟着 cwd 跑。本 spike 用 `env!("CARGO_MANIFEST_DIR")` 生成绝对路径，避免“在仓库根跑一次就
   在根目录多出一份 bindings”。M1.5 应写死到 `desktop/src/bridge/generated/`。
3. **漂移门禁**：`cargo test` 会重写文件，但 CI 需要“生成后再比对”（例如生成前后哈希比对，
   或生成后 `tsc`）。注意本仓库当前不执行 git 命令，建议用文件哈希或 `git diff --exit-code` 由 CI 承担。
4. **错误形状统一**：`ApiError` 的 `code` 必须是 §9 的错误码表；ts-rs 不校验含义，只能靠 `iw-domain`
   里的枚举/常量保证。
5. **运行时校验**：ts-rs 只给静态类型，不做 JSON 校验；如果 M7 需要“核心返回脏数据也不炸”，
   还要 zodschem 或边界校验（本 spike 不涉及）。
6. **命令签名本身**：ts-rs 只映射类型，不生成 Tauri `invoke` 包装；`DesktopBridge` 的方法签名仍需手写
   （但参数/返回值类型来自生成物）。
7. **Vite 构建**：本次**未跑**（S7 通过标准里含“Vite 构建成功”，但本轮不修改 `desktop/`，
   且生成物还没有接进前端）。M1.5 接真数据时验证；风险低——生成的 `.ts` 只有类型、无运行时依赖。

## 风险

1. **版本漂移**：`ts-rs` 12 与 11 行为不同（v12 改过 HashMap 映射、`JsonValue` 输出形态与 export API）。
   建议 `ts-rs = "=12.0.1"` 精确锁定，并保留本 README 的映射表作为行为快照；升级时跑 `cargo test`（6 个断言）+ `tsc`。
2. **`u64` / `i64` 默认 `bigint`**：对 JSON-over-IPC 是错的（前端拿到的是 `number`，`bigint` 绑定会拒收）。
   本 spike 逐字段 `#[ts(type = "number")]`。**不建议**用全局 `TS_RS_LARGE_INT=number`：那会让产物依赖
   环境变量，换一台机器/CI 漏设就生成出 `bigint`，属于“同源码不同产物”。真正会超过 2^53 的值
   （哈希、外部 ID）应改成 `String` 传输。
3. **`serde_json::Value`**：映射成 `JsonValue` 后前端必须显式收窄（`typeof`/`in`），比 `any` 啰嗦但更安全；
   如果团队更看重省事，可用 `#[ts(type = "unknown")]`。无论哪种，`details` 的形状都不受编译期约束——
   这是契约里唯一“动态”的部分，建议 M7 起把高频错误详情也定义成具体类型。
4. **`skip_serializing_if` 陷阱（本 spike 唯一发现的静默漂移）**：字段会被序列化时省略，但 ts-rs 默认仍生成
   `itemTitle: string | null`，前端会以为 key 一定存在。必须补 `#[ts(optional)]`。`dto.rs` 现在就有这种字段
   （`ItemSource.location`），迁移时要逐个加。
5. **文档注释会被复制进 `.ts`**：内部实现说明会出现在前端源码里（虽不影响产物），且注释里的 `any` 等字样会
   干扰 grep 式检查。建议导出的类型只写“接口语义”注释。
6. **导入风格**：生成 `import type { X } from "./X";`（无扩展名）。当前 desktop 是
   `moduleResolution: bundler`，OK；若将来切 `node16`/`nodenext`，需要 `TS_RS_IMPORT_EXTENSION=js`。
7. **未覆盖的 serde 场景**（M7 遇到时补验证）：`#[serde(flatten)]`、多个类型合并到同一文件、
   `Deserialize` 专用类型、`HashMap<K, V>` 键、生命周期泛型。`dto.rs` 当前没有用到前三类的主流写法，
   但 `flatten` 在 `item` 嵌套场景可能被引入。

## M7「删 dto.rs 2,243 行」可行性与工作量

**可行**，且成本比预想低：

| 步骤 | 估算 |
| --- | --- |
| 32 个 DTO 迁进 `iw-domain`/`iw-core` 并加 `#[derive(TS)]`（多数本来 M1 就要写） | 0.5 人日 |
| 删掉 23 个映射函数（核心直接序列化 DTO，不再手工拼装） | 0.5 人日（主要是改 Tauri 命令签名与错误路径） |
| 删 `desktop/src/bridge/types.ts` 491 行、改 `TauriDesktopBridge.ts` 的 import | 0.5 人日 |
| 加导出 bin + CI 门禁（生成 + tsc） | 0.25 人日 |
| 修“类型暴露出来的既有不一致”（`dto.rs` 里 `String` 当枚举用、时间戳是 `String` 等） | 0.5–1 人日（不确定项） |
| **合计** | **1.5–2.5 人日**（不改变 M7 的 2.0 人周预算，属其中一小块） |

主要收益不只是少 2,000 行：枚举从 `String` 变成字面量联合后，前端漏处理一个变体、写错一个 tag，
都会在 `tsc` 阶段被拦下——这是手写 DTO 做不到的。

## 文件清单

| 路径 | 作用 |
| --- | --- |
| `Cargo.toml` | 独立 crate（空 `[workspace]`，依赖版本显式） |
| `src/lib.rs` | 10 个代表性 DTO + 导出逻辑 + 6 个映射/线格式测试 |
| `src/bin/export.rs` | `cargo run --bin export` 一键重生成 |
| `tsconfig.json` | `strict`、`noEmit`、`moduleResolution: bundler`、`target: ES2022`、`skipLibCheck` |
| `usage.ts` | 只用生成类型写的“前端用法”：全部枚举变体、可空字段、`never` 穷尽性、`CommandResult` 收窄 |
| `generated/**` | ts-rs 产物（12 文件）+ 生成的 `index.ts` |
| `README.md` | 本文件 |
