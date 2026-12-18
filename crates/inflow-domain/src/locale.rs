//! Shared locale identifiers, user preferences and BCP-47 negotiation.
//!
//! Pure, I/O-free value types used across `inflow-core`, `inflow-pipeline`,
//! `inflow-cli`, `desktop/src-tauri` and the generated TypeScript bindings
//! (see `docs/i18n-design.md` §2.2).

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::error::{IwError, Result};

/// Concrete UI/output locale supported by inflow.
///
/// The wire strings follow BCP-47 (`"zh-CN"` and `"en"`). The fallback locale
/// is [`Locale::En`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
pub enum Locale {
    /// Simplified Chinese.
    #[serde(rename = "zh-CN")]
    ZhCn,
    /// English (default fallback for unsupported system locales).
    #[default]
    #[serde(rename = "en")]
    En,
}

impl Locale {
    /// Every supported locale, in declaration order.
    pub const ALL: &'static [Self] = &[Self::ZhCn, Self::En];

    /// Compact representation for lock-free atomic storage on `IwCore`.
    #[must_use]
    pub const fn to_u8(self) -> u8 {
        match self {
            Self::En => 0,
            Self::ZhCn => 1,
        }
    }

    /// Decode a value produced by [`Self::to_u8`], falling back to [`Self::En`].
    #[must_use]
    pub const fn from_u8(raw: u8) -> Self {
        match raw {
            1 => Self::ZhCn,
            _ => Self::En,
        }
    }

    /// Canonical BCP-47 wire string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ZhCn => "zh-CN",
            Self::En => "en",
        }
    }

    /// English name used inside LLM system instructions.
    #[must_use]
    pub const fn english_name(self) -> &'static str {
        match self {
            Self::ZhCn => "Simplified Chinese",
            Self::En => "English",
        }
    }
}

impl fmt::Display for Locale {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// User-selected interface language preference stored in `<app_config_dir>/locale.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
pub enum LocalePreference {
    /// Follow the operating system / browser preferred UI language list.
    #[default]
    #[serde(rename = "system")]
    System,
    /// Force Simplified Chinese.
    #[serde(rename = "zh-CN")]
    ZhCn,
    /// Force English.
    #[serde(rename = "en")]
    En,
}

impl LocalePreference {
    /// Every accepted preference value, in declaration order.
    pub const ALL: &'static [Self] = &[Self::System, Self::ZhCn, Self::En];

    /// Canonical wire string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::ZhCn => "zh-CN",
            Self::En => "en",
        }
    }

    /// Parse a preference string (trimmed, ASCII-case-insensitive, `_` accepted).
    pub fn parse(raw: &str, field: &str) -> Result<Self> {
        let normalized = raw.trim().replace('_', "-").to_ascii_lowercase();
        match normalized.as_str() {
            "system" => Ok(Self::System),
            "zh-cn" => Ok(Self::ZhCn),
            "en" => Ok(Self::En),
            _ => Err(IwError::validation(
                field,
                format!(
                    "unsupported locale preference `{raw}`; expected one of: system, zh-CN, en"
                ),
            )
            .with_detail("allowed", vec!["system", "zh-CN", "en"])),
        }
    }
}

impl fmt::Display for LocalePreference {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Library-scoped AI/LLM output language preference stored in `app_metadata`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum AiOutputLanguage {
    /// Match the dominant language of the user query or item content, falling
    /// back to the active UI locale when neutral or absent.
    #[default]
    FollowContent,
    /// Always match the active desktop/CLI interface locale.
    FollowUi,
    /// Always emit Simplified Chinese.
    #[serde(rename = "zh-CN")]
    ZhCn,
    /// Always emit English.
    #[serde(rename = "en")]
    En,
}

impl AiOutputLanguage {
    /// Every accepted AI output language mode, in declaration order.
    pub const ALL: &'static [Self] = &[Self::FollowContent, Self::FollowUi, Self::ZhCn, Self::En];

    /// Canonical wire string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FollowContent => "follow_content",
            Self::FollowUi => "follow_ui",
            Self::ZhCn => "zh-CN",
            Self::En => "en",
        }
    }

    /// Concrete output locale when the policy forces one (`FollowUi`, `ZhCn`, or `En`),
    /// or `None` when [`Self::FollowContent`] should adapt to each input.
    #[must_use]
    pub const fn fixed_locale(self, ui_locale: Locale) -> Option<Locale> {
        match self {
            Self::FollowContent => None,
            Self::FollowUi => Some(ui_locale),
            Self::ZhCn => Some(Locale::ZhCn),
            Self::En => Some(Locale::En),
        }
    }
}

impl fmt::Display for AiOutputLanguage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Map a single BCP-47 or POSIX locale tag to a supported [`Locale`].
///
/// * Empty/whitespace-only tags return `None` so callers continue scanning.
/// * `"C"` and `"POSIX"` return `Some(Locale::En)` to honor explicit POSIX
///   overrides such as `LC_ALL=C`.
/// * Any `zh` / `zh-*` primary subtag maps to `Some(Locale::ZhCn)`.
/// * Any `en` / `en-*` primary subtag maps to `Some(Locale::En)`.
/// * Unsupported tags return `None`.
#[must_use]
pub fn match_locale_tag(raw: &str) -> Option<Locale> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let without_encoding = trimmed.split(['.', '@']).next().unwrap_or("");
    let normalized = without_encoding.replace('_', "-").to_ascii_lowercase();
    if normalized.is_empty() {
        return None;
    }
    if normalized == "c" || normalized == "posix" {
        return Some(Locale::En);
    }
    let primary = normalized.split('-').next().unwrap_or("");
    match primary {
        "zh" => Some(Locale::ZhCn),
        "en" => Some(Locale::En),
        _ => None,
    }
}

/// Resolve a concrete [`Locale`] from a preference and an ordered list of
/// preferred OS/browser language tags (highest priority first).
#[must_use]
pub fn resolve_locale<S: AsRef<str>>(preference: LocalePreference, preferred_tags: &[S]) -> Locale {
    match preference {
        LocalePreference::ZhCn => Locale::ZhCn,
        LocalePreference::En => Locale::En,
        LocalePreference::System => preferred_tags
            .iter()
            .find_map(|tag| match_locale_tag(tag.as_ref()))
            .unwrap_or(Locale::En),
    }
}

/// Stable fingerprint token representing the effective AI output language policy
/// and fallback UI locale for pipeline checkpoint caching.
#[must_use]
pub const fn language_checkpoint_key(policy: AiOutputLanguage, ui_locale: Locale) -> &'static str {
    match (policy, ui_locale) {
        (AiOutputLanguage::FollowContent, Locale::ZhCn) => "follow_content:zh-CN",
        (AiOutputLanguage::FollowContent, Locale::En) => "follow_content:en",
        (AiOutputLanguage::FollowUi, Locale::ZhCn) | (AiOutputLanguage::ZhCn, _) => "zh-CN",
        (AiOutputLanguage::FollowUi, Locale::En) | (AiOutputLanguage::En, _) => "en",
    }
}

/// Infer whether `text` carries Chinese or English language content, returning
/// `None` when the text is language-neutral (digits, punctuation, code/paths).
#[must_use]
pub fn detect_text_locale(text: &str) -> Option<Locale> {
    let mut has_ascii_alpha = false;
    for ch in text.chars() {
        if matches!(
            ch,
            '\u{4E00}'..='\u{9FFF}'
                | '\u{3400}'..='\u{4DBF}'
                | '\u{F900}'..='\u{FAFF}'
                | '\u{20000}'..='\u{2A6DF}'
        ) {
            return Some(Locale::ZhCn);
        }
        if ch.is_ascii_alphabetic() {
            has_ascii_alpha = true;
        }
    }
    has_ascii_alpha.then_some(Locale::En)
}

/// Resolve the concrete locale used for deterministic fallback copy and neutral
/// query defaults under `policy` and `ui_locale`.
#[must_use]
pub fn effective_ai_locale(
    sample_text: &str,
    policy: AiOutputLanguage,
    ui_locale: Locale,
) -> Locale {
    policy
        .fixed_locale(ui_locale)
        .unwrap_or_else(|| detect_text_locale(sample_text).unwrap_or(ui_locale))
}

/// Target surface whose LLM system prompt needs output-language guidance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiPromptTarget {
    AgentAnswer,
    DesktopAgentAnswer,
    RagAnswer,
    Classification,
    Narrative,
    FolderSynthesis,
    SubscriptionDigest,
}

/// Return the output-language instruction snippet injected into LLM prompts.
#[must_use]
pub const fn ai_language_instruction(
    policy: AiOutputLanguage,
    ui_locale: Locale,
    target: AiPromptTarget,
) -> &'static str {
    let fixed = policy.fixed_locale(ui_locale);
    match (target, fixed, ui_locale) {
        (AiPromptTarget::AgentAnswer, None, Locale::ZhCn) => {
            "Reply in the same language as the user's question (if language-neutral, use Simplified Chinese)."
        }
        (AiPromptTarget::AgentAnswer, None, Locale::En) => {
            "Reply in the same language as the user's question (if language-neutral, use English)."
        }
        (AiPromptTarget::AgentAnswer, Some(Locale::ZhCn), _) => {
            "Always reply in Simplified Chinese, regardless of the language of the user's question or retrieved items. Keep INSUFFICIENT_EVIDENCE, item_id, entry_id, and tool names unchanged."
        }
        (AiPromptTarget::AgentAnswer, Some(Locale::En), _) => {
            "Always reply in English, regardless of the language of the user's question or retrieved items. Keep INSUFFICIENT_EVIDENCE, item_id, entry_id, and tool names unchanged."
        }

        (AiPromptTarget::DesktopAgentAnswer, None, Locale::ZhCn) => {
            "Reply in the same language as the user's question (if language-neutral, use Simplified Chinese), and use the same language for user-facing ui_present fields (title, summary, reason, followups)."
        }
        (AiPromptTarget::DesktopAgentAnswer, None, Locale::En) => {
            "Reply in the same language as the user's question (if language-neutral, use English), and use the same language for user-facing ui_present fields (title, summary, reason, followups)."
        }
        (AiPromptTarget::DesktopAgentAnswer, Some(Locale::ZhCn), _) => {
            "Always reply in Simplified Chinese and write all user-facing ui_present fields (title, summary, reason, followups) in Simplified Chinese, while keeping INSUFFICIENT_EVIDENCE, item_id, entry_id, and tool names unchanged."
        }
        (AiPromptTarget::DesktopAgentAnswer, Some(Locale::En), _) => {
            "Always reply in English and write all user-facing ui_present fields (title, summary, reason, followups) in English, while keeping INSUFFICIENT_EVIDENCE, item_id, entry_id, and tool names unchanged."
        }

        (AiPromptTarget::RagAnswer, None, Locale::ZhCn) => {
            "Answer in the same language as the user's question (if language-neutral, use Simplified Chinese). Keep INSUFFICIENT_EVIDENCE unchanged when evidence is insufficient."
        }
        (AiPromptTarget::RagAnswer, None, Locale::En) => {
            "Answer in the same language as the user's question (if language-neutral, use English). Keep INSUFFICIENT_EVIDENCE unchanged when evidence is insufficient."
        }
        (AiPromptTarget::RagAnswer, Some(Locale::ZhCn), _) => {
            "Always answer in Simplified Chinese, regardless of the language of the user's question or context blocks. Keep INSUFFICIENT_EVIDENCE unchanged when evidence is insufficient."
        }
        (AiPromptTarget::RagAnswer, Some(Locale::En), _) => {
            "Always answer in English, regardless of the language of the user's question or context blocks. Keep INSUFFICIENT_EVIDENCE unchanged when evidence is insufficient."
        }

        (AiPromptTarget::Classification, None, Locale::ZhCn) => {
            "Write category, tags, rationale, and summary in the dominant language of the item's title and body (if the item is language-neutral, use Simplified Chinese)."
        }
        (AiPromptTarget::Classification, None, Locale::En) => {
            "Write category, tags, rationale, and summary in the dominant language of the item's title and body (if the item is language-neutral, use English)."
        }
        (AiPromptTarget::Classification, Some(Locale::ZhCn), _) => {
            "Write category, tags, rationale, and summary in Simplified Chinese."
        }
        (AiPromptTarget::Classification, Some(Locale::En), _) => {
            "Write category, tags, rationale, and summary in English."
        }

        (AiPromptTarget::Narrative, None, Locale::ZhCn) => {
            "Write title, purpose, and summary in the dominant language of the items (if the items are language-neutral, use Simplified Chinese). Keep purpose_key in lowercase ASCII snake_case and keep item_ids unchanged."
        }
        (AiPromptTarget::Narrative, None, Locale::En) => {
            "Write title, purpose, and summary in the dominant language of the items (if the items are language-neutral, use English). Keep purpose_key in lowercase ASCII snake_case and keep item_ids unchanged."
        }
        (AiPromptTarget::Narrative, Some(Locale::ZhCn), _) => {
            "Write title, purpose, and summary in Simplified Chinese. Keep purpose_key in lowercase ASCII snake_case and keep item_ids unchanged."
        }
        (AiPromptTarget::Narrative, Some(Locale::En), _) => {
            "Write title, purpose, and summary in English. Keep purpose_key in lowercase ASCII snake_case and keep item_ids unchanged."
        }

        (AiPromptTarget::FolderSynthesis, None, Locale::ZhCn) => {
            "Write overview, purpose, structureNotes[].role, keyFindings, and recommendedFiles[].reason in the dominant language of the folder's contents and filenames (if the folder is language-neutral, use Simplified Chinese). Keep all relative path values unchanged."
        }
        (AiPromptTarget::FolderSynthesis, None, Locale::En) => {
            "Write overview, purpose, structureNotes[].role, keyFindings, and recommendedFiles[].reason in the dominant language of the folder's contents and filenames (if the folder is language-neutral, use English). Keep all relative path values unchanged."
        }
        (AiPromptTarget::FolderSynthesis, Some(Locale::ZhCn), _) => {
            "Write overview, purpose, structureNotes[].role, keyFindings, and recommendedFiles[].reason in Simplified Chinese. Keep all relative path values unchanged."
        }
        (AiPromptTarget::FolderSynthesis, Some(Locale::En), _) => {
            "Write overview, purpose, structureNotes[].role, keyFindings, and recommendedFiles[].reason in English. Keep all relative path values unchanged."
        }

        (AiPromptTarget::SubscriptionDigest, None, Locale::ZhCn) => {
            "Write the digest title, overview, highlights, and key takeaways in the dominant language of the summarized items (if mixed or language-neutral, use Simplified Chinese). Keep numeric citation markers like [1] unchanged."
        }
        (AiPromptTarget::SubscriptionDigest, None, Locale::En) => {
            "Write the digest title, overview, highlights, and key takeaways in the dominant language of the summarized items (if mixed or language-neutral, use English). Keep numeric citation markers like [1] unchanged."
        }
        (AiPromptTarget::SubscriptionDigest, Some(Locale::ZhCn), _) => {
            "Write the digest title, overview, highlights, and key takeaways in Simplified Chinese, regardless of the language of the source items. Keep numeric citation markers like [1] unchanged."
        }
        (AiPromptTarget::SubscriptionDigest, Some(Locale::En), _) => {
            "Write the digest title, overview, highlights, and key takeaways in English, regardless of the language of the source items. Keep numeric citation markers like [1] unchanged."
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn match_locale_tag_normalizes_bcp47_and_posix_forms() {
        for tag in [
            "zh",
            "zh-CN",
            "zh_CN",
            "zh_CN.UTF-8",
            "ZH-HANS-SG",
            "zh-TW",
            "zh-HK",
            " zh-Hant-MO ",
        ] {
            assert_eq!(match_locale_tag(tag), Some(Locale::ZhCn), "tag={tag}");
        }
        for tag in [
            "en",
            "en-US",
            "en_GB.UTF-8",
            "en_US@euro",
            "C",
            "POSIX",
            "C.UTF-8",
        ] {
            assert_eq!(match_locale_tag(tag), Some(Locale::En), "tag={tag}");
        }
        for tag in ["", "   ", "ja-JP", "fr-FR", "de", ".UTF-8", "ko-KR"] {
            assert_eq!(match_locale_tag(tag), None, "tag={tag}");
        }
    }

    #[test]
    fn resolve_locale_honors_preference_and_ordered_fallback() {
        assert_eq!(
            resolve_locale(LocalePreference::ZhCn, &["en-US"]),
            Locale::ZhCn
        );
        assert_eq!(resolve_locale(LocalePreference::En, &["zh-CN"]), Locale::En);
        assert_eq!(
            resolve_locale(LocalePreference::System, &["en-US", "zh-Hans-CN"]),
            Locale::En
        );
        assert_eq!(
            resolve_locale(LocalePreference::System, &["ja-JP", "zh-TW"]),
            Locale::ZhCn
        );
        assert_eq!(
            resolve_locale(LocalePreference::System, &["", "zh_CN.UTF-8"]),
            Locale::ZhCn
        );
        assert_eq!(
            resolve_locale(LocalePreference::System, &["C", "zh_CN.UTF-8"]),
            Locale::En
        );
        assert_eq!(
            resolve_locale(LocalePreference::System, &["fr-FR", "de-DE"]),
            Locale::En
        );
        let empty: [&str; 0] = [];
        assert_eq!(resolve_locale(LocalePreference::System, &empty), Locale::En);
    }

    #[test]
    fn locale_atomic_round_trip_and_wire_serde() {
        assert_eq!(Locale::from_u8(Locale::En.to_u8()), Locale::En);
        assert_eq!(Locale::from_u8(Locale::ZhCn.to_u8()), Locale::ZhCn);
        assert_eq!(Locale::from_u8(99), Locale::En);

        assert_eq!(serde_json::to_string(&Locale::ZhCn).unwrap(), "\"zh-CN\"");
        assert_eq!(serde_json::to_string(&Locale::En).unwrap(), "\"en\"");
        assert_eq!(
            serde_json::to_string(&LocalePreference::System).unwrap(),
            "\"system\""
        );
        assert_eq!(
            serde_json::to_string(&AiOutputLanguage::FollowContent).unwrap(),
            "\"follow_content\""
        );
        assert_eq!(
            serde_json::to_string(&AiOutputLanguage::FollowUi).unwrap(),
            "\"follow_ui\""
        );
        assert_eq!(
            serde_json::to_string(&AiOutputLanguage::ZhCn).unwrap(),
            "\"zh-CN\""
        );
        assert_eq!(
            serde_json::to_string(&AiOutputLanguage::En).unwrap(),
            "\"en\""
        );
    }

    #[test]
    fn parse_preference_validates_strictly() {
        assert_eq!(
            LocalePreference::parse(" system ", "lang").unwrap(),
            LocalePreference::System
        );
        assert_eq!(
            LocalePreference::parse("ZH_cn", "lang").unwrap(),
            LocalePreference::ZhCn
        );
        assert_eq!(
            LocalePreference::parse("EN", "lang").unwrap(),
            LocalePreference::En
        );
        let err = LocalePreference::parse("ja", "lang").unwrap_err();
        assert_eq!(err.code().as_str(), "validation_error");
    }

    #[test]
    fn ai_language_helpers_cover_all_policies_and_fallbacks() {
        assert_eq!(Locale::ZhCn.english_name(), "Simplified Chinese");
        assert_eq!(Locale::En.english_name(), "English");

        assert_eq!(
            AiOutputLanguage::FollowContent.fixed_locale(Locale::ZhCn),
            None
        );
        assert_eq!(
            AiOutputLanguage::FollowContent.fixed_locale(Locale::En),
            None
        );
        assert_eq!(
            AiOutputLanguage::FollowUi.fixed_locale(Locale::ZhCn),
            Some(Locale::ZhCn)
        );
        assert_eq!(
            AiOutputLanguage::FollowUi.fixed_locale(Locale::En),
            Some(Locale::En)
        );
        assert_eq!(
            AiOutputLanguage::ZhCn.fixed_locale(Locale::En),
            Some(Locale::ZhCn)
        );
        assert_eq!(
            AiOutputLanguage::En.fixed_locale(Locale::ZhCn),
            Some(Locale::En)
        );

        assert_eq!(
            language_checkpoint_key(AiOutputLanguage::FollowContent, Locale::ZhCn),
            "follow_content:zh-CN"
        );
        assert_eq!(
            language_checkpoint_key(AiOutputLanguage::FollowContent, Locale::En),
            "follow_content:en"
        );
        assert_eq!(
            language_checkpoint_key(AiOutputLanguage::FollowUi, Locale::ZhCn),
            "zh-CN"
        );
        assert_eq!(
            language_checkpoint_key(AiOutputLanguage::FollowUi, Locale::En),
            "en"
        );
        assert_eq!(
            language_checkpoint_key(AiOutputLanguage::ZhCn, Locale::En),
            "zh-CN"
        );
        assert_eq!(
            language_checkpoint_key(AiOutputLanguage::En, Locale::ZhCn),
            "en"
        );

        assert_eq!(
            detect_text_locale("PDF 怎么转 Markdown"),
            Some(Locale::ZhCn)
        );
        assert_eq!(detect_text_locale("Project roadmap 2026"), Some(Locale::En));
        assert_eq!(detect_text_locale("2026-12-16 12345"), None);

        assert_eq!(
            effective_ai_locale(
                "Project roadmap",
                AiOutputLanguage::FollowContent,
                Locale::ZhCn
            ),
            Locale::En
        );
        assert_eq!(
            effective_ai_locale("项目路线图", AiOutputLanguage::FollowContent, Locale::En),
            Locale::ZhCn
        );
        assert_eq!(
            effective_ai_locale("12345", AiOutputLanguage::FollowContent, Locale::ZhCn),
            Locale::ZhCn
        );
        assert_eq!(
            effective_ai_locale("12345", AiOutputLanguage::FollowContent, Locale::En),
            Locale::En
        );
        assert_eq!(
            effective_ai_locale("中文提问", AiOutputLanguage::En, Locale::ZhCn),
            Locale::En
        );
        assert_eq!(
            effective_ai_locale("English question", AiOutputLanguage::FollowUi, Locale::ZhCn),
            Locale::ZhCn
        );

        for target in [
            AiPromptTarget::AgentAnswer,
            AiPromptTarget::DesktopAgentAnswer,
            AiPromptTarget::RagAnswer,
            AiPromptTarget::Classification,
            AiPromptTarget::Narrative,
            AiPromptTarget::FolderSynthesis,
            AiPromptTarget::SubscriptionDigest,
        ] {
            let zh = ai_language_instruction(AiOutputLanguage::ZhCn, Locale::En, target);
            let en = ai_language_instruction(AiOutputLanguage::En, Locale::ZhCn, target);
            let follow_ui_zh =
                ai_language_instruction(AiOutputLanguage::FollowUi, Locale::ZhCn, target);
            let follow_ui_en =
                ai_language_instruction(AiOutputLanguage::FollowUi, Locale::En, target);
            let follow_content_zh =
                ai_language_instruction(AiOutputLanguage::FollowContent, Locale::ZhCn, target);
            let follow_content_en =
                ai_language_instruction(AiOutputLanguage::FollowContent, Locale::En, target);

            assert!(zh.contains("Simplified Chinese"), "{target:?}: {zh}");
            assert!(en.contains("English"), "{target:?}: {en}");
            assert_eq!(follow_ui_zh, zh);
            assert_eq!(follow_ui_en, en);
            assert!(
                follow_content_zh.contains("Simplified Chinese"),
                "{target:?}: {follow_content_zh}"
            );
            assert!(
                follow_content_en.contains("English"),
                "{target:?}: {follow_content_en}"
            );
            assert_ne!(follow_content_zh, zh);
            assert_ne!(follow_content_en, en);
        }
    }
}
