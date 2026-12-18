use super::args::{
    SubscriptionAddArgs, SubscriptionAddEmailArgs, SubscriptionAddMaildirArgs,
    SubscriptionAddWebpageArgs, SubscriptionAuthArgs, SubscriptionDigestAddArgs,
    SubscriptionDigestArgs, SubscriptionDigestCommand, SubscriptionDiscoverArgs,
    SubscriptionExportOpmlArgs, SubscriptionIdArgs, SubscriptionImportOpmlArgs,
    SubscriptionRemoveArgs, SubscriptionRunsArgs, SubscriptionSyncArgs, SubscriptionTestArgs,
};
use super::messages::pick;
use super::present::print_json;
use super::{parse_cloud_policy, parse_security_level, u32_arg};

use crate::contracts::success_envelope;
use inflow_core::dto::{
    CreateSubscriptionDigestInput, CreateSubscriptionInput, DeleteSubscriptionDigestInput,
    DeleteSubscriptionInput, DiscoverFeedsInput, ImportOpmlInput, ListSubscriptionDigestRunsInput,
    ListSubscriptionRunsInput, RunSubscriptionDigestInput, SubscriptionAutoPipelineMode,
    SubscriptionCredentialInput, SubscriptionDigestCadence, SubscriptionDigestDto,
    SubscriptionDigestRunDto, SubscriptionDigestScopeKind, SubscriptionDto,
    SubscriptionEmailAttachmentPolicy, SubscriptionEmailConfigDto, SubscriptionFeedConfigDto,
    SubscriptionFeedContentMode, SubscriptionFilterRulesDto, SubscriptionImapSecurity,
    SubscriptionKind, SubscriptionLocalMaildirConfigDto, SubscriptionRunDto,
    SubscriptionWebPageChangeMode, SubscriptionWebPageConfigDto, TestSubscriptionInput,
    UpdateSubscriptionDigestInput, UpdateSubscriptionInput,
};
use inflow_core::subscriptions::find_email_preset;
use inflow_core::{ErrorCode, IwCore, IwError, Locale};
use std::io::{Read, Write};
use std::path::Path;

fn parse_subscription_kind(raw: &str) -> Result<SubscriptionKind, IwError> {
    SubscriptionKind::parse(raw, "kind")
}

fn parse_content_mode(raw: &str) -> Result<SubscriptionFeedContentMode, IwError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "feed_content" | "feed" | "summary" => Ok(SubscriptionFeedContentMode::FeedContent),
        "full_article" | "full" => Ok(SubscriptionFeedContentMode::FullArticle),
        _ => Err(IwError::validation(
            "content_mode",
            "content_mode must be feed_content or full_article",
        )),
    }
}

fn parse_auto_pipeline(raw: &str) -> Result<SubscriptionAutoPipelineMode, IwError> {
    SubscriptionAutoPipelineMode::parse(raw, "auto_pipeline")
}

fn parse_imap_security(raw: &str) -> Result<SubscriptionImapSecurity, IwError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "tls" | "imaps" => Ok(SubscriptionImapSecurity::Tls),
        "start_tls" | "starttls" => Ok(SubscriptionImapSecurity::StartTls),
        "plaintext_local_only" | "plaintext" => Ok(SubscriptionImapSecurity::PlaintextLocalOnly),
        _ => Err(IwError::validation(
            "security",
            "security must be tls, start_tls, or plaintext_local_only",
        )),
    }
}

fn parse_attachment_policy(raw: &str) -> Result<SubscriptionEmailAttachmentPolicy, IwError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "ignore" => Ok(SubscriptionEmailAttachmentPolicy::Ignore),
        "save_documents" | "save" => Ok(SubscriptionEmailAttachmentPolicy::SaveDocuments),
        _ => Err(IwError::validation(
            "attachment_policy",
            "attachment_policy must be ignore or save_documents",
        )),
    }
}

fn parse_webpage_change_mode(raw: &str) -> Result<SubscriptionWebPageChangeMode, IwError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "update_in_place" | "in_place" => Ok(SubscriptionWebPageChangeMode::UpdateInPlace),
        "snapshot_per_change" | "snapshot" => Ok(SubscriptionWebPageChangeMode::SnapshotPerChange),
        _ => Err(IwError::validation(
            "change_mode",
            "change_mode must be update_in_place or snapshot_per_change",
        )),
    }
}

fn read_secret_env(var_name: &str, field: &str) -> Result<String, IwError> {
    let trimmed_var = var_name.trim();
    if trimmed_var.is_empty() {
        return Err(IwError::validation(
            field,
            "environment variable name must not be empty",
        ));
    }
    let value = std::env::var(trimmed_var).map_err(|_| {
        IwError::validation(
            field,
            format!("environment variable `{trimmed_var}` is not set"),
        )
    })?;
    let cleaned = value.trim_end_matches(['\r', '\n']).to_owned();
    if cleaned.trim().is_empty() {
        return Err(IwError::validation(
            field,
            format!("environment variable `{trimmed_var}` is empty"),
        ));
    }
    Ok(cleaned)
}

fn read_secret_stdin(stdin: &mut dyn Read, field: &str) -> Result<String, IwError> {
    let mut raw = String::new();
    stdin.read_to_string(&mut raw).map_err(|_| {
        IwError::new(
            ErrorCode::FilesystemError,
            "failed to read secret from stdin",
        )
    })?;
    let cleaned = raw.trim_end_matches(['\r', '\n']).to_owned();
    if cleaned.trim().is_empty() {
        return Err(IwError::validation(
            field,
            "stdin secret input must not be empty",
        ));
    }
    Ok(cleaned)
}

/// Resolve an HTTP credential from environment variables or stdin without ever accepting
/// plaintext secret flags on the command line (prevents argv exposure in `ps`/process logs).
fn resolve_credential(
    auth: &SubscriptionAuthArgs,
    stdin: &mut dyn Read,
) -> Result<Option<SubscriptionCredentialInput>, IwError> {
    let has_token_env = auth.token_env.is_some();
    let has_bearer = has_token_env || auth.token_stdin;
    let has_basic = auth.username.is_some() || auth.password_env.is_some() || auth.password_stdin;

    if has_bearer && has_basic {
        return Err(IwError::validation(
            "credential",
            "cannot combine bearer token flags with HTTP Basic flags",
        ));
    }
    if has_token_env && auth.token_stdin {
        return Err(IwError::validation(
            "credential",
            "specify at most one of --token-env or --token-stdin",
        ));
    }
    if auth.header_name.is_some() && !has_bearer {
        return Err(IwError::validation(
            "header_name",
            "--header-name requires --token-env or --token-stdin",
        ));
    }
    if auth.password_env.is_some() && auth.password_stdin {
        return Err(IwError::validation(
            "credential",
            "specify at most one of --password-env or --password-stdin",
        ));
    }

    if let Some(var) = auth.token_env.as_deref() {
        let token = read_secret_env(var, "token_env")?;
        return Ok(Some(SubscriptionCredentialInput::HttpBearer {
            header_name: auth.header_name.clone(),
            token,
        }));
    }
    if auth.token_stdin {
        let token = read_secret_stdin(stdin, "token_stdin")?;
        return Ok(Some(SubscriptionCredentialInput::HttpBearer {
            header_name: auth.header_name.clone(),
            token,
        }));
    }

    if has_basic {
        let username = auth
            .username
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                IwError::validation(
                    "username",
                    "--username is required with HTTP Basic credentials",
                )
            })?
            .to_owned();
        let password = if let Some(var) = auth.password_env.as_deref() {
            read_secret_env(var, "password_env")?
        } else if auth.password_stdin {
            read_secret_stdin(stdin, "password_stdin")?
        } else {
            return Err(IwError::validation(
                "password",
                "HTTP Basic requires --password-env or --password-stdin",
            ));
        };
        return Ok(Some(SubscriptionCredentialInput::HttpBasic {
            username,
            password,
        }));
    }

    Ok(None)
}

fn default_feed_config(
    url: &str,
    content_mode: SubscriptionFeedContentMode,
    allow_private_network: bool,
    filters: SubscriptionFilterRulesDto,
) -> Result<SubscriptionFeedConfigDto, IwError> {
    let mut cfg: SubscriptionFeedConfigDto = serde_json::from_value(serde_json::json!({
        "url": url,
    }))
    .map_err(|e| IwError::validation("config", format!("invalid feed config: {e}")))?;
    cfg.content_mode = content_mode;
    cfg.allow_private_network = allow_private_network;
    cfg.filters = filters;
    Ok(cfg)
}

fn fallback_name_from_url(url: &str) -> String {
    let trimmed = url.trim();
    let without_scheme = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .unwrap_or(trimmed);
    let authority = without_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or(without_scheme)
        .trim();
    if authority.is_empty() {
        trimmed.to_owned()
    } else {
        authority.to_owned()
    }
}

fn emit_json<T: serde::Serialize>(out: &mut dyn Write, value: &T) -> Result<(), IwError> {
    let encoded = serde_json::to_value(value)
        .map_err(|_| IwError::internal("subscription response payload is not serializable"))?;
    print_json(out, &success_envelope(encoded));
    Ok(())
}

pub(super) fn handle_subscription_list(
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let subs = core.list_subscriptions()?;
    if json {
        return emit_json(out, &subs);
    }
    let locale = core.runtime_locale();
    if subs.is_empty() {
        let _ = writeln!(out, "{}", pick(locale, "暂无订阅。", "No subscriptions."));
        return Ok(());
    }
    for sub in &subs {
        print_subscription_line(sub, locale, out);
    }
    Ok(())
}

pub(super) fn handle_subscription_discover(
    args: &SubscriptionDiscoverArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
    stdin: &mut dyn Read,
) -> Result<(), IwError> {
    let credential = resolve_credential(&args.auth, stdin)?;
    let feeds = core.discover_feeds(DiscoverFeedsInput {
        url: args.url.clone(),
        allow_private_network: args.allow_private_network,
        credential,
    })?;
    if json {
        return emit_json(out, &feeds);
    }
    let locale = core.runtime_locale();
    if feeds.is_empty() {
        let _ = writeln!(
            out,
            "{}",
            pick(locale, "未发现可用订阅源。", "No feeds discovered.")
        );
        return Ok(());
    }
    for feed in &feeds {
        let _ = writeln!(
            out,
            "{}  [{}]  {}  ({})",
            feed.title,
            feed.kind.as_str(),
            feed.feed_url,
            pick(
                locale,
                &format!("{} 条示例", feed.sample_entries.len()),
                &format!("{} samples", feed.sample_entries.len())
            )
        );
    }
    Ok(())
}

pub(super) fn handle_subscription_test(
    args: &SubscriptionTestArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
    stdin: &mut dyn Read,
) -> Result<(), IwError> {
    let kind = parse_subscription_kind(&args.kind)?;
    if kind == SubscriptionKind::EmailImap {
        return Err(IwError::validation(
            "kind",
            "use `inflow subscription add-email` for email_imap subscriptions",
        ));
    }
    let credential = resolve_credential(&args.auth, stdin)?;
    let (config, web_page_config, local_maildir_config) = match kind {
        SubscriptionKind::WebPage => {
            let web_cfg = SubscriptionWebPageConfigDto {
                url: args.url.clone(),
                css_selector: args.selector.clone(),
                allow_private_network: args.allow_private_network,
                ..SubscriptionWebPageConfigDto::default()
            };
            (None, Some(web_cfg), None)
        }
        SubscriptionKind::LocalMaildir => {
            let maildir_cfg = SubscriptionLocalMaildirConfigDto {
                root_path: args.url.clone(),
                ..SubscriptionLocalMaildirConfigDto::default()
            };
            (None, None, Some(maildir_cfg))
        }
        SubscriptionKind::RssAtom | SubscriptionKind::JsonFeed => {
            let content_mode = parse_content_mode(&args.content_mode)?;
            let feed_cfg = default_feed_config(
                &args.url,
                content_mode,
                args.allow_private_network,
                SubscriptionFilterRulesDto::default(),
            )?;
            (Some(feed_cfg), None, None)
        }
        SubscriptionKind::EmailImap => unreachable!(),
    };
    let result = core.test_subscription_connection(TestSubscriptionInput {
        kind,
        config,
        email_config: None,
        web_page_config,
        local_maildir_config,
        credential,
    })?;
    if json {
        return emit_json(out, &result);
    }
    let locale = core.runtime_locale();
    let title = result.resolved_title.as_deref().unwrap_or("-");
    let _ = writeln!(
        out,
        "{}: {} ({}, {} {}, {} ms)",
        pick(locale, "连接正常", "Connected"),
        title,
        result.resolved_kind.as_str(),
        result.sample_count,
        pick(locale, "条", "entries"),
        result.latency_ms
    );
    Ok(())
}

pub(super) fn handle_subscription_add(
    args: &SubscriptionAddArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
    stdin: &mut dyn Read,
) -> Result<(), IwError> {
    let kind = parse_subscription_kind(&args.kind)?;
    match kind {
        SubscriptionKind::EmailImap => {
            return Err(IwError::validation(
                "kind",
                "use `inflow subscription add-email` for email_imap subscriptions",
            ));
        }
        SubscriptionKind::WebPage => {
            return Err(IwError::validation(
                "kind",
                "use `inflow subscription add-webpage` for web_page subscriptions",
            ));
        }
        SubscriptionKind::LocalMaildir => {
            return Err(IwError::validation(
                "kind",
                "use `inflow subscription add-maildir` for local_maildir subscriptions",
            ));
        }
        SubscriptionKind::RssAtom | SubscriptionKind::JsonFeed => {}
    }
    let content_mode = parse_content_mode(&args.content_mode)?;
    let security_level = parse_security_level(args.security_level.as_deref())?;
    let cloud_policy = parse_cloud_policy(args.cloud_policy.as_deref())?;
    let auto_pipeline_mode = args
        .auto_pipeline
        .as_deref()
        .map(parse_auto_pipeline)
        .transpose()?;
    let poll_interval_sec = args
        .poll_interval
        .map(|v| u32_arg(v, "poll_interval"))
        .transpose()?;
    let max_items_per_sync = args
        .max_items
        .map(|v| u32_arg(v, "max_items"))
        .transpose()?;
    let credential = resolve_credential(&args.auth, stdin)?;
    let filters = SubscriptionFilterRulesDto {
        include_keywords: args.include_keywords.clone(),
        exclude_keywords: args.exclude_keywords.clone(),
        ..SubscriptionFilterRulesDto::default()
    };
    let config = default_feed_config(&args.url, content_mode, args.allow_private_network, filters)?;
    let name = args
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| fallback_name_from_url(&args.url));

    let sub = core.create_subscription(CreateSubscriptionInput {
        kind,
        name,
        config: Some(config),
        email_config: None,
        web_page_config: None,
        local_maildir_config: None,
        credential,
        poll_interval_sec,
        security_level,
        cloud_policy,
        default_category: args.category.clone(),
        default_tags: args.tags.clone(),
        auto_pipeline_mode,
        max_items_per_sync,
        enabled: args.disabled.then_some(false),
        sync_immediately: args.sync_now.then_some(true),
    })?;
    if json {
        return emit_json(out, &sub);
    }
    let locale = core.runtime_locale();
    let _ = writeln!(
        out,
        "{} {} ({})",
        pick(locale, "已添加订阅", "Added subscription"),
        sub.id,
        sub.name
    );
    Ok(())
}

pub(super) fn handle_subscription_add_email(
    args: &SubscriptionAddEmailArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
    stdin: &mut dyn Read,
) -> Result<(), IwError> {
    let preset = if let Some(raw_preset) = args.preset.as_deref() {
        let trimmed = raw_preset.trim();
        let found = find_email_preset(trimmed).ok_or_else(|| {
            IwError::validation("preset", format!("unknown email preset `{trimmed}`"))
        })?;
        Some(found)
    } else {
        None
    };

    let host = args
        .host
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| preset.map(|p| p.host.to_owned()))
        .ok_or_else(|| {
            IwError::validation("host", "specify --host or a valid --preset for email_imap")
        })?;

    let port = match args.port {
        Some(raw) => u16::try_from(raw)
            .ok()
            .filter(|&p| p >= 1)
            .ok_or_else(|| IwError::validation("port", "port must be between 1 and 65535"))?,
        None => preset.map_or(993, |p| p.port),
    };

    let security = match args.security.as_deref() {
        Some(raw) => parse_imap_security(raw)?,
        None => preset.map_or(SubscriptionImapSecurity::Tls, |p| {
            SubscriptionImapSecurity::from(p.security)
        }),
    };

    let send_imap_id = args.send_imap_id || preset.is_some_and(|p| p.send_imap_id);

    let username = args.username.trim().to_owned();
    if username.is_empty() {
        return Err(IwError::validation(
            "username",
            "--username must not be empty",
        ));
    }
    if args.password_env.is_some() && args.password_stdin {
        return Err(IwError::validation(
            "credential",
            "specify at most one of --password-env or --password-stdin",
        ));
    }
    let password = if let Some(var) = args.password_env.as_deref() {
        read_secret_env(var, "password_env")?
    } else if args.password_stdin {
        read_secret_stdin(stdin, "password_stdin")?
    } else {
        return Err(IwError::validation(
            "password",
            "email subscriptions require --password-env or --password-stdin",
        ));
    };

    let mailboxes: Vec<String> = args
        .mailboxes
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect();
    let mailboxes = if mailboxes.is_empty() {
        vec!["INBOX".to_owned()]
    } else {
        mailboxes
    };

    let lookback_days = args
        .lookback_days
        .map(|v| u32_arg(v, "lookback_days"))
        .transpose()?;
    let initial_max_items = args
        .initial_max_items
        .map(|v| u32_arg(v, "initial_max_items"))
        .transpose()?;
    let attachment_policy = parse_attachment_policy(&args.attachment_policy)?;

    let security_level = parse_security_level(args.security_level.as_deref())?;
    let cloud_policy = parse_cloud_policy(args.cloud_policy.as_deref())?;
    let auto_pipeline_mode = args
        .auto_pipeline
        .as_deref()
        .map(parse_auto_pipeline)
        .transpose()?;
    let poll_interval_sec = args
        .poll_interval
        .map(|v| u32_arg(v, "poll_interval"))
        .transpose()?;
    let max_items_per_sync = args
        .max_items
        .map(|v| u32_arg(v, "max_items"))
        .transpose()?;

    let mut email_config: SubscriptionEmailConfigDto = serde_json::from_value(serde_json::json!({
        "host": host,
    }))
    .map_err(|e| IwError::validation("email_config", format!("invalid email config: {e}")))?;
    email_config.port = port;
    email_config.security = security;
    email_config.mailboxes = mailboxes;
    email_config.allow_private_network = args.allow_private_network;
    if let Some(days) = lookback_days {
        email_config.lookback_days = days;
    }
    if let Some(max_init) = initial_max_items {
        email_config.initial_max_items = max_init;
    }
    email_config.filters = SubscriptionFilterRulesDto {
        include_keywords: args.include_keywords.clone(),
        exclude_keywords: args.exclude_keywords.clone(),
        allowed_senders: args.allowed_senders.clone(),
        blocked_senders: args.blocked_senders.clone(),
        require_list_unsubscribe: args.require_list_unsubscribe,
    };
    email_config.skip_auto_submitted = !args.no_skip_auto_submitted;
    email_config.attachment_policy = attachment_policy;
    email_config.save_inline_images = attachment_policy
        == SubscriptionEmailAttachmentPolicy::SaveDocuments
        && args.save_inline_images;
    email_config.send_imap_id = send_imap_id;
    email_config.preset_id = preset.map(|p| p.id.to_owned());

    let name = args
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("{username} ({})", email_config.host));

    let sub = core.create_subscription(CreateSubscriptionInput {
        kind: SubscriptionKind::EmailImap,
        name,
        config: None,
        email_config: Some(email_config),
        web_page_config: None,
        local_maildir_config: None,
        credential: Some(SubscriptionCredentialInput::ImapPassword { username, password }),
        poll_interval_sec,
        security_level,
        cloud_policy,
        default_category: args.category.clone(),
        default_tags: args.tags.clone(),
        auto_pipeline_mode,
        max_items_per_sync,
        enabled: args.disabled.then_some(false),
        sync_immediately: args.sync_now.then_some(true),
    })?;
    if json {
        return emit_json(out, &sub);
    }
    let locale = core.runtime_locale();
    let _ = writeln!(
        out,
        "{} {} ({})",
        pick(locale, "已添加订阅", "Added subscription"),
        sub.id,
        sub.name
    );
    Ok(())
}

pub(super) fn handle_subscription_add_webpage(
    args: &SubscriptionAddWebpageArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
    stdin: &mut dyn Read,
) -> Result<(), IwError> {
    let change_mode = parse_webpage_change_mode(&args.change_mode)?;
    let security_level = parse_security_level(args.security_level.as_deref())?;
    let cloud_policy = parse_cloud_policy(args.cloud_policy.as_deref())?;
    let auto_pipeline_mode = args
        .auto_pipeline
        .as_deref()
        .map(parse_auto_pipeline)
        .transpose()?;
    let poll_interval_sec = args
        .poll_interval
        .map(|v| u32_arg(v, "poll_interval"))
        .transpose()?;
    let min_change_chars = args
        .min_change_chars
        .map(|v| u32_arg(v, "min_change_chars"))
        .transpose()?
        .unwrap_or(SubscriptionWebPageConfigDto::default().min_change_chars);
    let credential = resolve_credential(&args.auth, stdin)?;
    let web_cfg = SubscriptionWebPageConfigDto {
        url: args.url.clone(),
        css_selector: args.selector.clone(),
        exclude_selectors: args.exclude_selectors.clone(),
        allow_private_network: args.allow_private_network,
        change_mode,
        include_diff: !args.no_diff,
        min_change_chars,
        filters: SubscriptionFilterRulesDto {
            include_keywords: args.include_keywords.clone(),
            exclude_keywords: args.exclude_keywords.clone(),
            ..SubscriptionFilterRulesDto::default()
        },
    };
    let name = args
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| fallback_name_from_url(&args.url));

    let sub = core.create_subscription(CreateSubscriptionInput {
        kind: SubscriptionKind::WebPage,
        name,
        config: None,
        email_config: None,
        web_page_config: Some(web_cfg),
        local_maildir_config: None,
        credential,
        poll_interval_sec,
        security_level,
        cloud_policy,
        default_category: args.category.clone(),
        default_tags: args.tags.clone(),
        auto_pipeline_mode,
        max_items_per_sync: None,
        enabled: args.disabled.then_some(false),
        sync_immediately: args.sync_now.then_some(true),
    })?;
    if json {
        return emit_json(out, &sub);
    }
    let locale = core.runtime_locale();
    let _ = writeln!(
        out,
        "{} {} ({})",
        pick(locale, "已添加订阅", "Added subscription"),
        sub.id,
        sub.name
    );
    Ok(())
}

pub(super) fn handle_subscription_add_maildir(
    args: &SubscriptionAddMaildirArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let attachment_policy = parse_attachment_policy(&args.attachment_policy)?;
    let security_level = parse_security_level(args.security_level.as_deref())?;
    let cloud_policy = parse_cloud_policy(args.cloud_policy.as_deref())?;
    let auto_pipeline_mode = args
        .auto_pipeline
        .as_deref()
        .map(parse_auto_pipeline)
        .transpose()?;
    let poll_interval_sec = args
        .poll_interval
        .map(|v| u32_arg(v, "poll_interval"))
        .transpose()?;
    let max_items_per_sync = args
        .max_items
        .map(|v| u32_arg(v, "max_items"))
        .transpose()?;

    let mut cfg = SubscriptionLocalMaildirConfigDto {
        root_path: args.path.clone(),
        include_subfolders: !args.no_subfolders,
        attachment_policy,
        save_inline_images: attachment_policy == SubscriptionEmailAttachmentPolicy::SaveDocuments
            && args.save_inline_images,
        skip_auto_submitted: !args.no_skip_auto_submitted,
        filters: SubscriptionFilterRulesDto {
            include_keywords: args.include_keywords.clone(),
            exclude_keywords: args.exclude_keywords.clone(),
            allowed_senders: args.allowed_senders.clone(),
            blocked_senders: args.blocked_senders.clone(),
            require_list_unsubscribe: args.require_list_unsubscribe,
        },
        ..SubscriptionLocalMaildirConfigDto::default()
    };
    if let Some(days) = args.lookback_days {
        cfg.lookback_days = u32_arg(days, "lookback_days")?;
    }
    if let Some(initial_max) = args.initial_max_items {
        cfg.initial_max_items = u32_arg(initial_max, "initial_max_items")?;
    }

    let name = args
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| {
            Path::new(args.path.trim())
                .file_name()
                .and_then(|s| s.to_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Local Maildir")
                .to_owned()
        });

    let sub = core.create_subscription(CreateSubscriptionInput {
        kind: SubscriptionKind::LocalMaildir,
        name,
        config: None,
        email_config: None,
        web_page_config: None,
        local_maildir_config: Some(cfg),
        credential: None,
        poll_interval_sec,
        security_level,
        cloud_policy,
        default_category: args.category.clone(),
        default_tags: args.tags.clone(),
        auto_pipeline_mode,
        max_items_per_sync,
        enabled: args.disabled.then_some(false),
        sync_immediately: args.sync_now.then_some(true),
    })?;
    if json {
        return emit_json(out, &sub);
    }
    let locale = core.runtime_locale();
    let _ = writeln!(
        out,
        "{} {} ({})",
        pick(locale, "已添加订阅", "Added subscription"),
        sub.id,
        sub.name
    );
    Ok(())
}

pub(super) fn handle_subscription_sync(
    args: &SubscriptionSyncArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let locale = core.runtime_locale();
    match (args.all, args.id.as_deref()) {
        (true, Some(_)) => Err(IwError::validation(
            "id",
            "cannot pass a subscription ID together with --all",
        )),
        (false, None) => Err(IwError::validation(
            "id",
            "specify a subscription ID or pass --all",
        )),
        (true, None) => {
            let result = core.sync_all_subscriptions()?;
            if json {
                return emit_json(out, &result);
            }
            let _ = writeln!(
                out,
                "{}: {} {}, {} {}",
                pick(locale, "全部同步完成", "Synced all"),
                result.total_ingested,
                pick(locale, "条新收入", "ingested"),
                result.failed_count,
                pick(locale, "个失败", "failed")
            );
            Ok(())
        }
        (false, Some(id)) => {
            let result = core.sync_subscription_now(id)?;
            if json {
                return emit_json(out, &result);
            }
            let _ = writeln!(
                out,
                "{} {}: {} {}, {} {}",
                pick(locale, "同步完成", "Synced"),
                result.subscription.id,
                result.run.ingested_count,
                pick(locale, "条新收入", "ingested"),
                result.run.deduped_count,
                pick(locale, "条去重", "deduped")
            );
            Ok(())
        }
    }
}

pub(super) fn handle_subscription_set_enabled(
    args: &SubscriptionIdArgs,
    enabled: bool,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let updated = core.update_subscription(UpdateSubscriptionInput {
        id: args.id.clone(),
        enabled: Some(enabled),
        ..UpdateSubscriptionInput::default()
    })?;
    if json {
        return emit_json(out, &updated);
    }
    let locale = core.runtime_locale();
    let action = if enabled {
        pick(locale, "已启用", "Enabled")
    } else {
        pick(locale, "已暂停", "Paused")
    };
    let _ = writeln!(out, "{action} {} ({})", updated.id, updated.name);
    Ok(())
}

pub(super) fn handle_subscription_remove(
    args: &SubscriptionRemoveArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let removed = core.delete_subscription(DeleteSubscriptionInput {
        id: args.id.clone(),
        delete_ingested_items: args.delete_items,
    })?;
    if json {
        return emit_json(out, &removed);
    }
    let locale = core.runtime_locale();
    let _ = writeln!(
        out,
        "{} {} ({} {}, {} {})",
        pick(locale, "已删除订阅", "Removed subscription"),
        removed.id,
        removed.deleted_exclusive_items,
        pick(locale, "条独占已软删除", "exclusive removed"),
        removed.retained_shared_items,
        pick(locale, "条共享保留", "shared retained")
    );
    Ok(())
}

pub(super) fn handle_subscription_runs(
    args: &SubscriptionRunsArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let limit = args.limit.map(|v| u32_arg(v, "limit")).transpose()?;
    let offset = args.offset.map(|v| u32_arg(v, "offset")).transpose()?;
    let runs = core.list_subscription_runs(ListSubscriptionRunsInput {
        subscription_id: args.id.clone(),
        limit,
        offset,
    })?;
    if json {
        return emit_json(out, &runs);
    }
    let locale = core.runtime_locale();
    if runs.is_empty() {
        let _ = writeln!(out, "{}", pick(locale, "暂无运行记录。", "No runs."));
        return Ok(());
    }
    for run in &runs {
        print_run_line(run, locale, out);
    }
    Ok(())
}

pub(super) fn handle_subscription_import_opml(
    args: &SubscriptionImportOpmlArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
    stdin: &mut dyn Read,
) -> Result<(), IwError> {
    let opml_xml = if args.path == "-" {
        let mut buf = String::new();
        stdin.read_to_string(&mut buf).map_err(|_| {
            IwError::new(ErrorCode::FilesystemError, "failed to read OPML from stdin")
        })?;
        buf
    } else {
        std::fs::read_to_string(&args.path).map_err(|err| {
            let code = if err.kind() == std::io::ErrorKind::NotFound {
                ErrorCode::ValidationError
            } else {
                ErrorCode::FilesystemError
            };
            IwError::new(code, "failed to read OPML file")
        })?
    };

    let default_content_mode = args
        .content_mode
        .as_deref()
        .map(parse_content_mode)
        .transpose()?;
    let poll_interval_sec = args
        .poll_interval
        .map(|v| u32_arg(v, "poll_interval"))
        .transpose()?;
    let security_level = parse_security_level(args.security_level.as_deref())?;
    let cloud_policy = parse_cloud_policy(args.cloud_policy.as_deref())?;
    let auto_pipeline_mode = args
        .auto_pipeline
        .as_deref()
        .map(parse_auto_pipeline)
        .transpose()?;

    let result = core.import_opml(ImportOpmlInput {
        opml_xml,
        allow_private_network: args.allow_private_network,
        default_content_mode,
        poll_interval_sec,
        security_level,
        cloud_policy,
        auto_pipeline_mode,
    })?;
    if json {
        return emit_json(out, &result);
    }
    let locale = core.runtime_locale();
    let _ = writeln!(
        out,
        "{}: {} {}, {} {}",
        pick(locale, "OPML 导入完成", "OPML imported"),
        result.created_count,
        pick(locale, "个新增", "created"),
        result.skipped_duplicate_count,
        pick(locale, "个重复跳过", "duplicates skipped")
    );
    Ok(())
}

pub(super) fn handle_subscription_export_opml(
    args: &SubscriptionExportOpmlArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let exported = core.export_opml()?;
    if let Some(output_path) = args.output.as_deref() {
        std::fs::write(output_path, exported.opml_xml.as_bytes())
            .map_err(|_| IwError::new(ErrorCode::FilesystemError, "failed to write OPML file"))?;
    }
    if json {
        return emit_json(out, &exported);
    }
    if args.output.is_some() {
        let locale = core.runtime_locale();
        let _ = writeln!(
            out,
            "{} ({} {})",
            pick(locale, "已导出 OPML", "Exported OPML"),
            exported.exported_count,
            pick(locale, "个订阅", "subscriptions")
        );
    } else {
        let _ = writeln!(out, "{}", exported.opml_xml);
    }
    Ok(())
}

fn print_subscription_line(sub: &SubscriptionDto, locale: Locale, out: &mut dyn Write) {
    let endpoint = if let Some(ref cfg) = sub.config {
        cfg.url.clone()
    } else if let Some(ref email) = sub.email_config {
        format!(
            "imap://{}:{} [{}]",
            email.host,
            email.port,
            email.mailboxes.join(",")
        )
    } else {
        "-".to_owned()
    };
    let _ = writeln!(
        out,
        "{}  [{}|{}]  {}  ({}/{})  {}",
        sub.id,
        sub.kind.as_str(),
        sub.status.as_str(),
        sub.name,
        sub.security_level.as_str(),
        sub.cloud_policy.as_str(),
        endpoint
    );
    let _ = writeln!(
        out,
        "  {}: {}  {}: {}",
        pick(locale, "已收入", "ingested"),
        sub.ingested_count,
        pick(locale, "周期(秒)", "interval(s)"),
        sub.poll_interval_sec
    );
}

fn print_run_line(run: &SubscriptionRunDto, locale: Locale, out: &mut dyn Write) {
    let _ = writeln!(
        out,
        "{}  [{}|{}]  {}: {} {}={} {}={} {}={}",
        run.started_at,
        run.trigger.as_str(),
        run.status.as_str(),
        pick(locale, "统计", "counts"),
        run.fetched_count,
        pick(locale, "收入", "in"),
        run.ingested_count,
        pick(locale, "去重", "dedup"),
        run.deduped_count,
        pick(locale, "过滤", "flt"),
        run.filtered_count
    );
    if let Some(msg) = run.error_message.as_deref() {
        let _ = writeln!(out, "  {}: {}", pick(locale, "错误", "error"), msg);
    }
}

fn parse_digest_scope_kind(raw: &str) -> Result<SubscriptionDigestScopeKind, IwError> {
    SubscriptionDigestScopeKind::parse(raw, "scope")
}

fn parse_digest_cadence(raw: &str) -> Result<SubscriptionDigestCadence, IwError> {
    SubscriptionDigestCadence::parse(raw, "cadence")
}

pub(super) fn handle_subscription_digest(
    args: &SubscriptionDigestArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    match &args.command {
        SubscriptionDigestCommand::List => {
            let digests = core.list_subscription_digests()?;
            if json {
                return emit_json(out, &digests);
            }
            let locale = core.runtime_locale();
            if digests.is_empty() {
                let _ = writeln!(
                    out,
                    "{}",
                    pick(
                        locale,
                        "尚未配置任何定期订阅简报。",
                        "No subscription digests configured."
                    )
                );
                return Ok(());
            }
            for digest in &digests {
                print_digest_line(digest, locale, out);
            }
            Ok(())
        }
        SubscriptionDigestCommand::Add(add_args) => {
            handle_digest_add(add_args.as_ref(), core, json, out)
        }
        SubscriptionDigestCommand::Run(run_args) => {
            let lookback_hours = run_args
                .lookback_hours
                .map(|v| u32_arg(v, "lookback_hours"))
                .transpose()?;
            let result = core.run_subscription_digest_now(RunSubscriptionDigestInput {
                digest_id: run_args.id.clone(),
                lookback_hours,
            })?;
            if json {
                return emit_json(out, &result);
            }
            let locale = core.runtime_locale();
            let _ = writeln!(
                out,
                "{} {}  [{}|{}]  {}: {}/{}",
                pick(locale, "简报执行完成", "Digest run finished"),
                result.digest.id,
                result.run.status.as_str(),
                result.run.generation_mode.as_str(),
                pick(locale, "引用/来源", "cited/sources"),
                result.run.cited_item_count,
                result.run.source_item_count
            );
            if let Some(item_id) = result.digest_item_id.as_deref() {
                let _ = writeln!(
                    out,
                    "  {}: {item_id}",
                    pick(locale, "简报条目", "digest item")
                );
            }
            Ok(())
        }
        SubscriptionDigestCommand::Enable(id_args) => {
            handle_digest_set_enabled(&id_args.id, true, core, json, out)
        }
        SubscriptionDigestCommand::Disable(id_args) => {
            handle_digest_set_enabled(&id_args.id, false, core, json, out)
        }
        SubscriptionDigestCommand::Remove(remove_args) => {
            let removed = core.delete_subscription_digest(DeleteSubscriptionDigestInput {
                id: remove_args.id.clone(),
                delete_generated_items: remove_args.delete_generated_items,
            })?;
            if json {
                return emit_json(out, &removed);
            }
            let locale = core.runtime_locale();
            let _ = writeln!(
                out,
                "{} {} ({} {})",
                pick(locale, "已删除简报计划", "Removed digest"),
                removed.id,
                removed.deleted_digest_items,
                pick(locale, "篇简报已软删除", "generated items soft-deleted")
            );
            Ok(())
        }
        SubscriptionDigestCommand::Runs(runs_args) => {
            let limit = runs_args.limit.map(|v| u32_arg(v, "limit")).transpose()?;
            let offset = runs_args.offset.map(|v| u32_arg(v, "offset")).transpose()?;
            let runs = core.list_subscription_digest_runs(ListSubscriptionDigestRunsInput {
                digest_id: runs_args.id.clone(),
                limit,
                offset,
            })?;
            if json {
                return emit_json(out, &runs);
            }
            let locale = core.runtime_locale();
            if runs.is_empty() {
                let _ = writeln!(
                    out,
                    "{}",
                    pick(locale, "暂无简报生成记录。", "No digest runs.")
                );
                return Ok(());
            }
            for run in &runs {
                print_digest_run_line(run, locale, out);
            }
            Ok(())
        }
    }
}

fn handle_digest_add(
    args: &SubscriptionDigestAddArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let scope_kind = parse_digest_scope_kind(&args.scope)?;
    let cadence = parse_digest_cadence(&args.cadence)?;
    let max_source_items = args
        .max_items
        .map(|v| u32_arg(v, "max_items"))
        .transpose()?;
    let security_level = parse_security_level(args.security_level.as_deref())?;
    let cloud_policy = parse_cloud_policy(args.cloud_policy.as_deref())?;

    let created = core.create_subscription_digest(CreateSubscriptionDigestInput {
        name: args.name.clone(),
        scope_kind,
        scope_subscription_ids: args.subscription_ids.clone(),
        scope_value: args.scope_value.clone(),
        cadence,
        schedule_hour: args.hour,
        schedule_minute: args.minute,
        schedule_weekday: args.weekday,
        tz_offset_minutes: args.tz_offset,
        max_source_items,
        skip_when_empty: Some(!args.no_skip_empty),
        custom_prompt: args.prompt.clone(),
        security_level,
        cloud_policy,
        output_category: args.category.clone(),
        output_tags: args.tags.clone(),
        enabled: Some(!args.disabled),
        run_immediately: Some(args.run_now),
    })?;
    if json {
        return emit_json(out, &created);
    }
    let locale = core.runtime_locale();
    let _ = writeln!(
        out,
        "{}: {} ({})",
        pick(locale, "已创建简报计划", "Created digest"),
        created.id,
        created.name
    );
    if let Some(msg) = created.last_error_message.as_deref() {
        let _ = writeln!(
            out,
            "{}: {}",
            pick(locale, "首次立即生成失败", "Initial run failed"),
            msg
        );
    }
    Ok(())
}

fn handle_digest_set_enabled(
    id: &str,
    enabled: bool,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let updated = core.update_subscription_digest(UpdateSubscriptionDigestInput {
        id: id.to_owned(),
        enabled: Some(enabled),
        ..UpdateSubscriptionDigestInput::default()
    })?;
    if json {
        return emit_json(out, &updated);
    }
    let locale = core.runtime_locale();
    let action = if enabled {
        pick(locale, "已启用简报", "Enabled digest")
    } else {
        pick(locale, "已暂停简报", "Paused digest")
    };
    let _ = writeln!(out, "{action} {} ({})", updated.id, updated.name);
    Ok(())
}

fn print_digest_line(digest: &SubscriptionDigestDto, locale: Locale, out: &mut dyn Write) {
    let state = if digest.enabled {
        pick(locale, "启用", "enabled")
    } else {
        pick(locale, "暂停", "paused")
    };
    let _ = writeln!(
        out,
        "{}  [{}|{}|{}]  {}  ({}/{})  {:02}:{:02}",
        digest.id,
        digest.cadence.as_str(),
        digest.scope_kind.as_str(),
        state,
        digest.name,
        digest.security_level.as_str(),
        digest.cloud_policy.as_str(),
        digest.schedule_hour,
        digest.schedule_minute,
    );
}

fn print_digest_run_line(run: &SubscriptionDigestRunDto, locale: Locale, out: &mut dyn Write) {
    let _ = writeln!(
        out,
        "{}  [{}|{}|{}]  {}: {}  {}: {}",
        run.started_at,
        run.trigger.as_str(),
        run.status.as_str(),
        run.generation_mode.as_str(),
        pick(locale, "来源", "sources"),
        run.source_item_count,
        pick(locale, "引用", "cited"),
        run.cited_item_count
    );
    if let Some(item_id) = run.digest_item_id.as_deref() {
        let _ = writeln!(out, "  {}: {item_id}", pick(locale, "简报", "item"));
    }
    if let Some(msg) = run.error_message.as_deref() {
        let _ = writeln!(out, "  {}: {}", pick(locale, "错误", "error"), msg);
    }
}
