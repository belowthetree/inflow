//! Rustls-backed TCP transport for read-only IMAP4rev1 email subscriptions,
//! reusing the unified SSRF / DNS-pinning policy from [`crate::webpage`].

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use inflow_domain::{ErrorCode, IwError, Result};
use inflow_subscriptions::{
    FetchNetworkPolicy, ImapConnectOutcome, ImapConnectRequest, ImapSecurity, ImapTransport,
};
use rustls_pki_types::ServerName;

const IMAP_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const IMAP_IO_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_STARTTLS_LINE_BYTES: usize = 8 * 1024;

/// Production IMAP transport supporting implicit TLS, `STARTTLS`, and localhost-only
/// plaintext test servers using `rustls` + `ring` (zero OpenSSL).
#[derive(Debug, Clone, Default)]
pub struct RustlsImapTransport;

impl RustlsImapTransport {
    #[must_use]
    pub const fn new() -> Self {
        Self
    }
}

impl ImapTransport for RustlsImapTransport {
    fn connect(&self, req: &ImapConnectRequest) -> Result<ImapConnectOutcome> {
        crate::webpage::install_crypto_provider();
        let addrs = crate::webpage::resolve_and_validate_tcp_target(
            &req.host,
            req.port,
            req.network_policy,
        )?;

        if req.security == ImapSecurity::PlaintextLocalOnly {
            if req.network_policy != FetchNetworkPolicy::AllowPrivateNoMetadata
                || addrs.iter().any(|addr| !addr.ip().is_loopback())
            {
                return Err(IwError::security_violation(
                    "plaintext IMAP is permitted only for loopback addresses with allowPrivateNetwork enabled",
                ));
            }
            let tcp = connect_tcp_pinned(&addrs)?;
            return Ok(ImapConnectOutcome {
                stream: Box::new(tcp),
                greeting_consumed: false,
            });
        }

        let tls_config = shared_tls_client_config()?;
        let server_name = ServerName::try_from(req.host.clone()).map_err(|_| {
            IwError::validation("emailConfig.host", "invalid TLS server name for IMAP host")
        })?;
        let mut tcp = connect_tcp_pinned(&addrs)?;

        let mut greeting_consumed = false;
        if req.security == ImapSecurity::StartTls {
            let greeting = read_crlf_line_unbuffered(&mut tcp)?;
            let g_trim = greeting.trim_start();
            if g_trim.starts_with("* BYE") || g_trim.starts_with("* BAD") {
                return Err(IwError::new(
                    ErrorCode::SubscriptionSyncError,
                    "IMAP server rejected connection before STARTTLS",
                ));
            }
            if !g_trim.starts_with("* OK") && !g_trim.starts_with("* PREAUTH") {
                return Err(IwError::new(
                    ErrorCode::SubscriptionSyncError,
                    "unexpected IMAP server greeting before STARTTLS",
                ));
            }
            greeting_consumed = true;

            tcp.write_all(b"A0000 STARTTLS\r\n")
                .and_then(|()| tcp.flush())
                .map_err(|_| {
                    IwError::new(
                        ErrorCode::SubscriptionSyncError,
                        "failed writing IMAP STARTTLS command",
                    )
                })?;

            loop {
                let line = read_crlf_line_unbuffered(&mut tcp)?;
                if let Some(rest) = line.trim_start().strip_prefix("A0000 ") {
                    let status = rest.split_whitespace().next().unwrap_or("");
                    if status.eq_ignore_ascii_case("OK") {
                        break;
                    }
                    return Err(IwError::new(
                        ErrorCode::SubscriptionSyncError,
                        "IMAP server refused STARTTLS upgrade",
                    ));
                }
            }
        }

        let conn = rustls::ClientConnection::new(tls_config, server_name).map_err(|_| {
            IwError::new(
                ErrorCode::SubscriptionSyncError,
                "failed initializing TLS client session for IMAP server",
            )
        })?;
        let mut tls_stream = rustls::StreamOwned::new(conn, tcp);
        // Complete the TLS handshake eagerly so cert/ALPN failures report during connect.
        tls_stream
            .conn
            .complete_io(&mut tls_stream.sock)
            .map_err(|_| {
                IwError::new(
                    ErrorCode::SubscriptionSyncError,
                    "TLS handshake failed while connecting to IMAP server",
                )
            })?;

        Ok(ImapConnectOutcome {
            stream: Box::new(tls_stream),
            greeting_consumed,
        })
    }
}

fn connect_tcp_pinned(addrs: &[SocketAddr]) -> Result<TcpStream> {
    let mut last_err = None;
    for addr in addrs {
        match TcpStream::connect_timeout(addr, IMAP_CONNECT_TIMEOUT) {
            Ok(stream) => {
                let _ = stream.set_read_timeout(Some(IMAP_IO_TIMEOUT));
                let _ = stream.set_write_timeout(Some(IMAP_IO_TIMEOUT));
                return Ok(stream);
            }
            Err(err) => {
                last_err = Some(err);
            }
        }
    }
    let detail = last_err
        .map(|e| e.kind().to_string())
        .unwrap_or_else(|| "unreachable".to_owned());
    Err(IwError::new(
        ErrorCode::SubscriptionSyncError,
        format!("cannot connect to IMAP server ({detail})"),
    ))
}

/// Read a single CRLF line one byte at a time so zero post-`STARTTLS` TLS bytes are
/// buffered away inside a dropped `BufReader`.
fn read_crlf_line_unbuffered(stream: &mut TcpStream) -> Result<String> {
    let mut buf = Vec::with_capacity(256);
    let mut byte = [0u8; 1];
    loop {
        let n = stream.read(&mut byte).map_err(|_| {
            IwError::new(
                ErrorCode::SubscriptionSyncError,
                "failed reading IMAP STARTTLS negotiation line",
            )
        })?;
        if n == 0 {
            return Err(IwError::new(
                ErrorCode::SubscriptionSyncError,
                "IMAP connection closed during STARTTLS negotiation",
            ));
        }
        buf.push(byte[0]);
        if byte[0] == b'\n' {
            break;
        }
        if buf.len() > MAX_STARTTLS_LINE_BYTES {
            return Err(IwError::new(
                ErrorCode::InputTooLarge,
                "IMAP server greeting exceeded maximum allowed size",
            ));
        }
    }
    while matches!(buf.last(), Some(b'\n' | b'\r')) {
        buf.pop();
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

fn shared_tls_client_config() -> Result<Arc<rustls::ClientConfig>> {
    static TLS_CFG: OnceLock<std::result::Result<Arc<rustls::ClientConfig>, String>> =
        OnceLock::new();
    let res = TLS_CFG.get_or_init(|| {
        let mut root_store = rustls::RootCertStore::empty();
        let native = rustls_native_certs::load_native_certs();
        if !native.certs.is_empty() {
            root_store.add_parsable_certificates(native.certs);
        }
        root_store
            .add_parsable_certificates(webpki_root_certs::TLS_SERVER_ROOT_CERTS.iter().cloned());

        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let cfg = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| format!("invalid TLS protocol versions: {e}"))?
            .with_root_certificates(root_store)
            .with_no_client_auth();
        Ok(Arc::new(cfg))
    });
    res.clone()
        .map_err(|msg| IwError::new(ErrorCode::SubscriptionSyncError, msg))
}
