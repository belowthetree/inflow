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

pub type Result<T> = std::result::Result<T, UpdaterError>;
