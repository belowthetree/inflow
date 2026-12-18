//! Minimal zero-dependency bilingual message catalog and locale negotiation for `inflow-cli`.
//!
//! Precedence (highest first):
//! 1. Explicit `--lang <LOCALE>` flag (`system`, `zh-CN`, `en`, or matching BCP-47 tag);
//!    an unrecognized value exits with code 2 (`usage_error`).
//! 2. `INFOWORLD_LANG` environment variable.
//! 3. POSIX locale variables: `LC_ALL`, then `LC_MESSAGES`, then `LANG`.
//! 4. OS preferred UI languages (`inflow_core::preferred_ui_languages()`).
//! 5. Fallback to [`Locale::En`].

use std::ffi::OsString;

use clap::Command;
use inflow_core::{match_locale_tag, resolve_locale, Locale, LocalePreference};

/// Explicit CLI/CI environment override matching the desktop shell (`locale.rs`).
pub(super) const LANG_ENV: &str = "INFOWORLD_LANG";

/// Pick either the Chinese or English literal for `locale`.
#[inline]
pub(super) const fn pick<'a>(locale: Locale, zh: &'a str, en: &'a str) -> &'a str {
    match locale {
        Locale::ZhCn => zh,
        Locale::En => en,
    }
}

/// Pre-scan raw CLI arguments (before `--`) for `--lang <value>` or `--lang=<value>`
/// so `--help` and parse errors can be rendered in the requested locale.
pub(super) fn scan_lang_flag(argv: &[OsString]) -> Result<Option<String>, String> {
    let mut found = None;
    let mut index = 0;
    while index < argv.len() {
        let Some(arg) = argv[index].to_str() else {
            // Non-UTF-8 values for unrelated arguments (such as file paths) are left to clap.
            index += 1;
            continue;
        };
        if arg == "--" {
            break;
        }
        if arg == "--lang" {
            if let Some(next) = argv.get(index + 1) {
                let text = next.to_str().ok_or_else(|| {
                    "invalid value for `--lang`: expected UTF-8 (one of: system, zh-CN, en)"
                        .to_owned()
                })?;
                found = Some(text.to_owned());
                index += 2;
                continue;
            }
            // Leave missing value to clap's standard usage error.
            break;
        }
        if let Some(rest) = arg.strip_prefix("--lang=") {
            found = Some(rest.to_owned());
        }
        index += 1;
    }
    Ok(found)
}

fn match_env_locale(raw: &str) -> Option<Locale> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("system")
        || trimmed.eq_ignore_ascii_case("c")
        || trimmed.eq_ignore_ascii_case("posix")
    {
        return None;
    }
    let without_modifier = trimmed.split('@').next().unwrap_or(trimmed);
    let base = without_modifier
        .split('.')
        .next()
        .unwrap_or(without_modifier);
    if base.eq_ignore_ascii_case("c") || base.eq_ignore_ascii_case("posix") {
        return None;
    }
    match_locale_tag(base)
}

/// Pure locale resolver used by [`resolve_cli_locale`] and unit tests.
pub(super) fn resolve_cli_locale_from<S: AsRef<str>>(
    flag: Option<&str>,
    infoworld_lang: Option<&str>,
    lc_all: Option<&str>,
    lc_messages: Option<&str>,
    lang: Option<&str>,
    os_languages: &[S],
) -> Result<Locale, String> {
    if let Some(raw) = flag {
        let trimmed = raw.trim();
        if !trimmed.eq_ignore_ascii_case("system") {
            let Some(matched) = match_locale_tag(trimmed) else {
                return Err(format!(
                    "unsupported locale `{raw}`; expected one of: system, zh-CN, en"
                ));
            };
            return Ok(matched);
        }
    }
    for env_val in [infoworld_lang, lc_all, lc_messages, lang]
        .into_iter()
        .flatten()
    {
        if let Some(matched) = match_env_locale(env_val) {
            return Ok(matched);
        }
    }
    Ok(resolve_locale(LocalePreference::System, os_languages))
}

/// Resolve the active CLI locale from an optional `--lang` value, environment
/// variables, and OS preferred UI languages.
pub(super) fn resolve_cli_locale(flag: Option<&str>) -> Result<Locale, String> {
    let infoworld_lang = std::env::var(LANG_ENV).ok();
    let lc_all = std::env::var("LC_ALL").ok();
    let lc_messages = std::env::var("LC_MESSAGES").ok();
    let lang = std::env::var("LANG").ok();
    let os_languages = inflow_core::preferred_ui_languages();
    resolve_cli_locale_from(
        flag,
        infoworld_lang.as_deref(),
        lc_all.as_deref(),
        lc_messages.as_deref(),
        lang.as_deref(),
        &os_languages,
    )
}

/// Translate the `clap` command tree's descriptions into Chinese when `locale`
/// is [`Locale::ZhCn`]. English keeps the derive annotations verbatim.
pub(super) fn localize_command(mut cmd: Command, locale: Locale) -> Command {
    if locale != Locale::ZhCn {
        return cmd;
    }
    cmd = cmd
        .about("本地优先的个人与工作信息管家（采集、检索、RAG、Agent、MCP）。")
        .mut_arg("data_dir", |arg| {
            arg.help("数据目录（默认：$INFOWORLD_DATA_DIR 或当前用户数据目录）")
        })
        .mut_arg("json", |arg| {
            arg.help("输出稳定的 JSON 信封而非人类可读文本")
        })
        .mut_arg("lang", |arg| {
            arg.help("界面输出语言：system、zh-CN 或 en（默认按环境变量与系统语言判定）")
        })
        .mut_subcommand("add", |sub| sub.about("收入本地文件（托管副本或引用）"))
        .mut_subcommand("add-text", |sub| {
            sub.about("收入文本内容（传 '-' 从标准输入读取）")
        })
        .mut_subcommand("add-url", |sub| {
            sub.about("收入 HTTP(S) 链接（仅记录元数据，不抓取）")
        })
        .mut_subcommand("search", |sub| {
            sub.about("混合检索（全文 + 向量，RRF 融合）")
        })
        .mut_subcommand("ask", |sub| sub.about("基于本地证据回答问题并附带引用"))
        .mut_subcommand("show", |sub| sub.about("按 ID 查看单条条目详情"))
        .mut_subcommand("list", |sub| sub.about("按更新时间倒序列出条目"))
        .mut_subcommand("jobs", |sub| sub.about("列出持久化后台任务"))
        .mut_subcommand("retry", |sub| sub.about("重试失败或已取消的任务"))
        .mut_subcommand("cancel", |sub| sub.about("取消排队中或运行中的任务"))
        .mut_subcommand("process", |sub| sub.about("在前台显式执行一轮就绪任务"))
        .mut_subcommand("index", |sub| {
            sub.about("查看或重建结构化分块索引")
                .mut_subcommand("status", |s| s.about("查看当前分块索引状态"))
                .mut_subcommand("rebuild", |s| s.about("重建结构化分块与全文索引"))
                .mut_subcommand("vectors", |s| s.about("重建向量索引"))
                .mut_subcommand("pending", |s| s.about("增量补齐待向量化的分块"))
        })
        .mut_subcommand("rag", |sub| {
            sub.about("检索/模型配置与向量索引状态")
                .mut_subcommand("status", |s| s.about("查看嵌入、向量与对话模型状态"))
                .mut_subcommand("settings", |s| s.about("查看当前 RAG 配置"))
                .mut_subcommand("configure", |s| s.about("更新 RAG 配置"))
        })
        .mut_subcommand("agent", |sub| {
            sub.about("工具编排 Agent（默认仅启用只读工具）")
                .mut_subcommand("ask", |s| s.about("向 Agent 发起带工具调用的问答"))
                .mut_subcommand("audit", |s| s.about("查看 Agent 工具调用审计记录"))
        })
        .mut_subcommand("memory", |sub| {
            sub.about("长期记忆：状态、构成、条目与设置")
                .mut_subcommand("status", |s| s.about("查看长期记忆子系统状态"))
                .mut_subcommand("overview", |s| s.about("查看知识库记忆总览"))
                .mut_subcommand("composition", |s| s.about("查看条目构成分布"))
                .mut_subcommand("completeness", |s| s.about("查看解析与索引完整度"))
                .mut_subcommand("demands", |s| s.about("查看高频检索需求"))
                .mut_subcommand("find", |s| s.about("检索记忆条目"))
                .mut_subcommand("read", |s| s.about("读取单条记忆条目"))
                .mut_subcommand("settings", |s| s.about("查看长期记忆设置"))
                .mut_subcommand("update-settings", |s| s.about("更新长期记忆设置"))
                .mut_subcommand("audit", |s| s.about("查看记忆审计记录"))
                .mut_subcommand("clear-behavior", |s| s.about("清空行为事件历史"))
        })
        .mut_subcommand("entities", |sub| {
            sub.about("在流水线实体（分类、标签、叙事）中语义检索")
                .mut_subcommand("search", |s| s.about("按类型语义搜索实体"))
        })
        .mut_subcommand("models", |sub| {
            sub.about("whisper.cpp 语音模型获取与 ASR 状态")
                .mut_subcommand("status", |s| s.about("查看当前语音识别与模型状态"))
                .mut_subcommand("list", |s| s.about("列出内置语音模型规格"))
                .mut_subcommand("download", |s| s.about("下载内置语音模型"))
                .mut_subcommand("import", |s| s.about("导入本地语音模型文件"))
                .mut_subcommand("use", |s| s.about("切换当前使用的语音模型"))
        })
        .mut_subcommand("subscription", |sub| {
            sub.about("外部订阅（RSS / Atom / JSON Feed / 邮件 / 网页监控与 OPML）")
                .mut_subcommand("list", |s| s.about("列出已配置的订阅"))
                .mut_subcommand("discover", |s| s.about("从网页或 Feed URL 自动发现订阅源"))
                .mut_subcommand("test", |s| {
                    s.about("探测 Feed、网页或本地 Maildir 目录连通性")
                })
                .mut_subcommand("add", |s| s.about("新增 Feed 订阅（别名：add-feed）"))
                .mut_subcommand("add-email", |s| {
                    s.about("新增只读邮件（IMAP）订阅（应用专用密码 / 授权码）")
                })
                .mut_subcommand("add-webpage", |s| {
                    s.about("新增网页变更监控订阅（支持 CSS 选择器与变更摘要）")
                })
                .mut_subcommand("add-maildir", |s| {
                    s.about("新增严格只读本地 Maildir / .eml 邮件目录订阅")
                })
                .mut_subcommand("sync", |s| s.about("立即同步单个或全部订阅"))
                .mut_subcommand("enable", |s| {
                    s.about("启用/恢复订阅自动轮询（别名：resume）")
                })
                .mut_subcommand("disable", |s| s.about("暂停订阅自动轮询（别名：pause）"))
                .mut_subcommand("remove", |s| s.about("删除订阅（可选软删除独占条目）"))
                .mut_subcommand("runs", |s| s.about("查看订阅最近同步记录"))
                .mut_subcommand("import-opml", |s| {
                    s.about("从 OPML XML 文件导入订阅（传 '-' 从标准输入读取）")
                })
                .mut_subcommand("export-opml", |s| s.about("导出已配置订阅为 OPML 2.0 XML"))
                .mut_subcommand("digest", |s| {
                    s.about("管理 AI 定期订阅简报")
                        .mut_subcommand("list", |d| d.about("列出已配置的定期订阅简报"))
                        .mut_subcommand("add", |d| d.about("新增定期订阅简报计划"))
                        .mut_subcommand("run", |d| d.about("立即生成一期订阅简报"))
                        .mut_subcommand("enable", |d| {
                            d.about("启用/恢复简报定时生成（别名：resume）")
                        })
                        .mut_subcommand("disable", |d| d.about("暂停简报定时生成（别名：pause）"))
                        .mut_subcommand("remove", |d| {
                            d.about("删除简报计划（可选软删除生成的简报条目）")
                        })
                        .mut_subcommand("runs", |d| d.about("查看简报最近生成历史"))
                })
        })
        .mut_subcommand("mcp", |sub| {
            sub.about("MCP 服务器集成")
                .mut_subcommand("serve", |s| s.about("启动 MCP stdio 服务器"))
        });
    cmd
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_cli_locale_with_documented_precedence() {
        assert_eq!(
            resolve_cli_locale_from(
                Some("zh-CN"),
                Some("en"),
                Some("en_US.UTF-8"),
                None,
                None,
                &["en-US"]
            ),
            Ok(Locale::ZhCn)
        );
        assert_eq!(
            resolve_cli_locale_from(Some("en"), Some("zh-CN"), None, None, None, &["zh-CN"]),
            Ok(Locale::En)
        );
        assert_eq!(
            resolve_cli_locale_from(Some("system"), Some("zh-CN"), None, None, None, &["en-US"]),
            Ok(Locale::ZhCn)
        );
        assert_eq!(
            resolve_cli_locale_from(
                None,
                None,
                Some("C.UTF-8"),
                Some("zh_CN.UTF-8"),
                Some("en_US.UTF-8"),
                &["en-US"]
            ),
            Ok(Locale::ZhCn)
        );
        assert_eq!(
            resolve_cli_locale_from(
                None,
                None,
                Some("en_US.UTF-8"),
                Some("zh_CN.UTF-8"),
                None,
                &["zh-CN"]
            ),
            Ok(Locale::En)
        );
        assert_eq!(
            resolve_cli_locale_from(None, None, None, None, None, &["zh-TW"]),
            Ok(Locale::ZhCn)
        );
        assert_eq!(
            resolve_cli_locale_from(None, None, None, None, None, &["fr-FR"]),
            Ok(Locale::En)
        );
        let err = resolve_cli_locale_from(Some("fr"), None, None, None, None, &["en-US"])
            .expect_err("invalid --lang must fail");
        assert!(err.contains("system, zh-CN, en"));
    }

    #[test]
    fn scans_lang_flag_before_double_dash_only() {
        let args = |items: &[&str]| items.iter().map(OsString::from).collect::<Vec<_>>();
        assert_eq!(scan_lang_flag(&args(&["list"])), Ok(None));
        assert_eq!(
            scan_lang_flag(&args(&["--lang", "zh-CN", "list"])),
            Ok(Some("zh-CN".to_owned()))
        );
        assert_eq!(
            scan_lang_flag(&args(&["list", "--lang=en"])),
            Ok(Some("en".to_owned()))
        );
        assert_eq!(
            scan_lang_flag(&args(&["add-text", "--", "--lang", "zh-CN"])),
            Ok(None)
        );
    }
}
