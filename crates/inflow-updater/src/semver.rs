use std::cmp::Ordering;
use std::fmt;
use std::str::FromStr;

use crate::error::{Result, UpdaterError};

/// A pre-release dot-separated identifier per SemVer 2.0 §9 & §11.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreIdentifier {
    Numeric(u64),
    AlphaNumeric(String),
}

impl Ord for PreIdentifier {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Numeric(a), Self::Numeric(b)) => a.cmp(b),
            (Self::Numeric(_), Self::AlphaNumeric(_)) => Ordering::Less,
            (Self::AlphaNumeric(_), Self::Numeric(_)) => Ordering::Greater,
            (Self::AlphaNumeric(a), Self::AlphaNumeric(b)) => a.cmp(b),
        }
    }
}

impl PartialOrd for PreIdentifier {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for PreIdentifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Numeric(n) => write!(f, "{n}"),
            Self::AlphaNumeric(s) => f.write_str(s),
        }
    }
}

/// Strict SemVer 2.0 representation (`major.minor.patch[-pre...][+build...]`).
///
/// Build metadata is parsed and validated cleanly, then ignored during version
/// precedence comparisons per SemVer 2.0 §10.
#[derive(Debug, Clone, Eq)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre: Vec<PreIdentifier>,
    pub raw: String,
}

impl SemVer {
    /// Parse a strict SemVer string (`1.2.3`, `1.2.3-beta.1`, `1.2.3-rc.1+sha`).
    pub fn parse(input: &str) -> Result<Self> {
        let trimmed = input.trim();
        let (version_and_pre, build_opt) = match trimmed.split_once('+') {
            Some((left, build)) => (left, Some(build)),
            None => (trimmed, None),
        };
        if let Some(build) = build_opt {
            validate_build_metadata(build, trimmed)?;
        }

        let (core, pre_opt) = match version_and_pre.split_once('-') {
            Some((left, pre)) => (left, Some(pre)),
            None => (version_and_pre, None),
        };

        let mut parts = core.split('.');
        let major = parse_numeric_part(parts.next(), trimmed)?;
        let minor = parse_numeric_part(parts.next(), trimmed)?;
        let patch = parse_numeric_part(parts.next(), trimmed)?;
        if parts.next().is_some() {
            return Err(UpdaterError::InvalidVersion(trimmed.to_owned()));
        }

        let pre = match pre_opt {
            Some(pre_str) => parse_prerelease(pre_str, trimmed)?,
            None => Vec::new(),
        };

        Ok(Self {
            major,
            minor,
            patch,
            pre,
            raw: trimmed.to_owned(),
        })
    }

    /// Returns `true` if this version carries a pre-release suffix.
    pub fn is_prerelease(&self) -> bool {
        !self.pre.is_empty()
    }

    /// Returns `true` when `self` has strictly higher SemVer precedence than `other`.
    pub fn is_newer_than(&self, other: &Self) -> bool {
        self > other
    }
}

impl FromStr for SemVer {
    type Err = UpdaterError;

    fn from_str(s: &str) -> Result<Self> {
        Self::parse(s)
    }
}

impl PartialEq for SemVer {
    fn eq(&self, other: &Self) -> bool {
        self.major == other.major
            && self.minor == other.minor
            && self.patch == other.patch
            && self.pre == other.pre
    }
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> Ordering {
        match self.major.cmp(&other.major) {
            Ordering::Equal => {}
            ord => return ord,
        }
        match self.minor.cmp(&other.minor) {
            Ordering::Equal => {}
            ord => return ord,
        }
        match self.patch.cmp(&other.patch) {
            Ordering::Equal => {}
            ord => return ord,
        }
        match (self.pre.is_empty(), other.pre.is_empty()) {
            (true, true) => Ordering::Equal,
            (true, false) => Ordering::Greater,
            (false, true) => Ordering::Less,
            (false, false) => {
                for (a, b) in self.pre.iter().zip(other.pre.iter()) {
                    match a.cmp(b) {
                        Ordering::Equal => continue,
                        ord => return ord,
                    }
                }
                self.pre.len().cmp(&other.pre.len())
            }
        }
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for SemVer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.raw)
    }
}

fn parse_numeric_part(part: Option<&str>, full: &str) -> Result<u64> {
    let part = part.ok_or_else(|| UpdaterError::InvalidVersion(full.to_owned()))?;
    if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
        return Err(UpdaterError::InvalidVersion(full.to_owned()));
    }
    if part.len() > 1 && part.starts_with('0') {
        return Err(UpdaterError::InvalidVersion(full.to_owned()));
    }
    part.parse::<u64>()
        .map_err(|_| UpdaterError::InvalidVersion(full.to_owned()))
}

fn parse_prerelease(pre_str: &str, full: &str) -> Result<Vec<PreIdentifier>> {
    if pre_str.is_empty() {
        return Err(UpdaterError::InvalidVersion(full.to_owned()));
    }
    let mut identifiers = Vec::new();
    for seg in pre_str.split('.') {
        if seg.is_empty()
            || !seg
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return Err(UpdaterError::InvalidVersion(full.to_owned()));
        }
        if seg.bytes().all(|b| b.is_ascii_digit()) {
            if seg.len() > 1 && seg.starts_with('0') {
                return Err(UpdaterError::InvalidVersion(full.to_owned()));
            }
            let num = seg
                .parse::<u64>()
                .map_err(|_| UpdaterError::InvalidVersion(full.to_owned()))?;
            identifiers.push(PreIdentifier::Numeric(num));
        } else {
            identifiers.push(PreIdentifier::AlphaNumeric(seg.to_owned()));
        }
    }
    Ok(identifiers)
}

fn validate_build_metadata(build: &str, full: &str) -> Result<()> {
    if build.is_empty() {
        return Err(UpdaterError::InvalidVersion(full.to_owned()));
    }
    for seg in build.split('.') {
        if seg.is_empty()
            || !seg
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return Err(UpdaterError::InvalidVersion(full.to_owned()));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::SemVer;

    #[test]
    fn semver_ordering_matches_spec() {
        let ordered = [
            "0.1.5",
            "0.2.0-1",
            "0.2.0-alpha",
            "0.2.0-alpha.1",
            "0.2.0-alpha.beta",
            "0.2.0-beta",
            "0.2.0-beta.2",
            "0.2.0-beta.10",
            "0.2.0-rc.1",
            "0.2.0",
            "0.2.1",
        ]
        .map(|s| SemVer::parse(s).expect("valid semver"));

        for pair in ordered.windows(2) {
            assert!(
                pair[0] < pair[1] && pair[1].is_newer_than(&pair[0]),
                "expected {} < {}",
                pair[0],
                pair[1]
            );
        }
    }

    #[test]
    fn semver_ignores_build_metadata_in_precedence() {
        let a = SemVer::parse("0.2.0+build.1").unwrap();
        let b = SemVer::parse("0.2.0+build.2").unwrap();
        assert_eq!(a, b);
        assert!(!a.is_newer_than(&b));
        assert!(!b.is_newer_than(&a));
    }

    #[test]
    fn semver_rejects_invalid_strings() {
        for bad in [
            "",
            "0.1",
            "v0.1.5",
            "01.1.5",
            "0.1.5-",
            "0.1.5-alpha.01",
            "0.1.5+",
            "0.1.5.0",
        ] {
            assert!(SemVer::parse(bad).is_err(), "expected error for `{bad}`");
        }
    }
}
