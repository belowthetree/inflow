use thiserror::Error;

/// Updater error variants with clear diagnostics across check, verify, download, and install phases.
#[derive(Debug, Error)]
pub enum UpdaterError {
    #[error("无效的语义版本号 `{0}`")]
    InvalidVersion(String),

    #[error("更新清单格式无效：{0}")]
    InvalidManifest(String),

    #[error("更新清单 Ed25519 签名校验失败：{0}")]
    SignatureInvalid(String),

    #[error("不受信任的更新地址：{0}")]
    UntrustedUrl(String),

    #[error("网络请求失败：{0}")]
    Network(String),

    #[error("服务器返回异常 HTTP 状态码：{status}（{context}）")]
    HttpStatus { status: u16, context: String },

    #[error("下载文件 SHA-256 校验失败：期望 {expected}，实际 {actual}")]
    HashMismatch { expected: String, actual: String },

    #[error("下载文件大小不匹配：期望 {expected} 字节，实际 {actual} 字节")]
    SizeMismatch { expected: u64, actual: u64 },

    #[error("更新下载已取消")]
    Cancelled,

    #[error("便携包校验或解压失败：{0}")]
    PortableArchiveInvalid(String),

    #[error("macOS 应用包校验或解压失败：{0}")]
    MacosBundleInvalid(String),

    #[error("当前安装形态不支持应用内更新：{0}")]
    UnsupportedInstallKind(String),

    #[error("文件读写失败：{0}")]
    Io(#[from] std::io::Error),
}

fn is_path_traversal_message(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    message.contains("穿越")
        || message.contains("..")
        || lower.contains("zip-slip")
        || lower.contains("zip slip")
}

impl UpdaterError {
    /// Stable, machine-readable updater error code for localized desktop UI mapping.
    #[must_use]
    pub fn error_code(&self) -> &'static str {
        match self {
            Self::InvalidVersion(_) => "invalid_semver",
            Self::InvalidManifest(_) => "manifest_invalid",
            Self::SignatureInvalid(_) => "signature_invalid",
            Self::UntrustedUrl(_) => "untrusted_url",
            Self::Network(_) => "network_error",
            Self::HttpStatus { .. } => "http_status",
            Self::HashMismatch { .. } => "sha256_mismatch",
            Self::SizeMismatch { .. } => "size_mismatch",
            Self::Cancelled => "cancelled",
            Self::PortableArchiveInvalid(msg) | Self::MacosBundleInvalid(msg) => {
                if is_path_traversal_message(msg) {
                    "zip_slip"
                } else {
                    "archive_invalid"
                }
            }
            Self::UnsupportedInstallKind(_) => "unsupported_install_kind",
            Self::Io(_) => "io_error",
        }
    }

    /// HTTP status code when this error originated from a non-success response.
    #[must_use]
    pub const fn http_status(&self) -> Option<u16> {
        match self {
            Self::HttpStatus { status, .. } => Some(*status),
            _ => None,
        }
    }
}

pub type Result<T> = std::result::Result<T, UpdaterError>;

#[cfg(test)]
mod tests {
    use super::UpdaterError;

    #[test]
    fn maps_every_variant_to_stable_error_code() {
        assert_eq!(
            UpdaterError::InvalidVersion("x".into()).error_code(),
            "invalid_semver"
        );
        assert_eq!(
            UpdaterError::InvalidManifest("x".into()).error_code(),
            "manifest_invalid"
        );
        assert_eq!(
            UpdaterError::SignatureInvalid("x".into()).error_code(),
            "signature_invalid"
        );
        assert_eq!(
            UpdaterError::UntrustedUrl("x".into()).error_code(),
            "untrusted_url"
        );
        assert_eq!(
            UpdaterError::Network("x".into()).error_code(),
            "network_error"
        );
        let http = UpdaterError::HttpStatus {
            status: 503,
            context: "manifest".into(),
        };
        assert_eq!(http.error_code(), "http_status");
        assert_eq!(http.http_status(), Some(503));
        assert_eq!(
            UpdaterError::HashMismatch {
                expected: "a".into(),
                actual: "b".into()
            }
            .error_code(),
            "sha256_mismatch"
        );
        assert_eq!(
            UpdaterError::SizeMismatch {
                expected: 1,
                actual: 2
            }
            .error_code(),
            "size_mismatch"
        );
        assert_eq!(UpdaterError::Cancelled.error_code(), "cancelled");
        assert_eq!(
            UpdaterError::PortableArchiveInvalid("检测到非法压缩路径（Zip-Slip）：../a".into())
                .error_code(),
            "zip_slip"
        );
        assert_eq!(
            UpdaterError::MacosBundleInvalid("归档包含路径穿越或空段：../a".into()).error_code(),
            "zip_slip"
        );
        assert_eq!(
            UpdaterError::PortableArchiveInvalid("无法读取便携包 ZIP".into()).error_code(),
            "archive_invalid"
        );
        assert_eq!(
            UpdaterError::UnsupportedInstallKind("dev".into()).error_code(),
            "unsupported_install_kind"
        );
        assert_eq!(
            UpdaterError::Io(std::io::Error::other("disk")).error_code(),
            "io_error"
        );
    }
}
