use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair, UnparsedPublicKey, ED25519};

use crate::error::{Result, UpdaterError};

/// Built-in Ed25519 public keys (Base64-encoded 32-byte raw public keys).
///
/// Keeping a slice enables zero-downtime key rotation by shipping `[new, old]`
/// during a transition release.
pub const BUILTIN_PUBLIC_KEYS: &[&str] = &[
    "aWvxyksOgXHOZs96BX61tIMC2y/esswJRxWANpZQOZA=",
];

/// Generate a fresh Ed25519 keypair as `(pkcs8_private_b64, raw_public_b64)`.
pub fn generate_keypair() -> Result<(String, String)> {
    let rng = SystemRandom::new();
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng)
        .map_err(|_| UpdaterError::SignatureInvalid("无法生成 Ed25519 密钥对".to_owned()))?;
    let pair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref())
        .map_err(|_| UpdaterError::SignatureInvalid("无法解析生成的 PKCS#8 密钥".to_owned()))?;
    let priv_b64 = STANDARD.encode(pkcs8.as_ref());
    let pub_b64 = STANDARD.encode(pair.public_key().as_ref());
    Ok((priv_b64, pub_b64))
}

/// Sign arbitrary bytes using a Base64-encoded PKCS#8 Ed25519 private key.
pub fn sign_bytes(pkcs8_b64: &str, payload: &[u8]) -> Result<String> {
    let pkcs8_bytes = STANDARD
        .decode(pkcs8_b64.trim())
        .map_err(|e| UpdaterError::SignatureInvalid(format!("签名私钥 Base64 无效：{e}")))?;
    let pair = Ed25519KeyPair::from_pkcs8(&pkcs8_bytes)
        .map_err(|e| UpdaterError::SignatureInvalid(format!("签名私钥格式无效：{e}")))?;
    let sig = pair.sign(payload);
    Ok(STANDARD.encode(sig.as_ref()))
}

/// Verify `payload` against a Base64-encoded 64-byte Ed25519 signature using any
/// valid public key from `pubkeys_b64`.
pub fn verify_bytes(payload: &[u8], sig_b64: &str, pubkeys_b64: &[&str]) -> Result<()> {
    if pubkeys_b64.is_empty() {
        return Err(UpdaterError::SignatureInvalid(
            "客户端未内置任何更新公钥".to_owned(),
        ));
    }
    let sig_bytes = STANDARD
        .decode(sig_b64.trim())
        .map_err(|e| UpdaterError::SignatureInvalid(format!("签名文件 Base64 无效：{e}")))?;
    if sig_bytes.len() != 64 {
        return Err(UpdaterError::SignatureInvalid(format!(
            "签名长度无效：期望 64 字节，实际 {} 字节",
            sig_bytes.len()
        )));
    }

    for key_b64 in pubkeys_b64 {
        let Ok(key_bytes) = STANDARD.decode(key_b64.trim()) else {
            continue;
        };
        if key_bytes.len() != 32 {
            continue;
        }
        let verifier = UnparsedPublicKey::new(&ED25519, &key_bytes);
        if verifier.verify(payload, &sig_bytes).is_ok() {
            return Ok(());
        }
    }

    Err(UpdaterError::SignatureInvalid(
        "签名与任何已信任公钥均不匹配".to_owned(),
    ))
}

#[cfg(test)]
mod tests {
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine;

    use super::{generate_keypair, sign_bytes, verify_bytes, BUILTIN_PUBLIC_KEYS};

    #[test]
    fn builtin_public_keys_are_valid_ed25519_keys() {
        assert!(!BUILTIN_PUBLIC_KEYS.is_empty());
        for key in BUILTIN_PUBLIC_KEYS {
            let bytes = STANDARD.decode(key).expect("valid base64 pubkey");
            assert_eq!(bytes.len(), 32, "Ed25519 raw public key must be 32 bytes");
        }
    }

    #[test]
    fn roundtrip_sign_verify_and_rotation() {
        let (priv_a, pub_a) = generate_keypair().unwrap();
        let (priv_b, pub_b) = generate_keypair().unwrap();
        let payload = br#"{"version":"0.1.6"}"#;

        let sig_a = sign_bytes(&priv_a, payload).unwrap();
        assert!(verify_bytes(payload, &sig_a, &[pub_a.as_str()]).is_ok());
        assert!(verify_bytes(payload, &sig_a, &[pub_b.as_str(), pub_a.as_str()]).is_ok());
        assert!(verify_bytes(payload, &sig_a, &[pub_b.as_str()]).is_err());

        let sig_b = sign_bytes(&priv_b, payload).unwrap();
        assert!(verify_bytes(payload, &sig_b, &[pub_b.as_str(), pub_a.as_str()]).is_ok());

        // Tampering payload must fail verification.
        assert!(verify_bytes(br#"{"version":"0.1.7"}"#, &sig_a, &[pub_a.as_str()]).is_err());
        assert!(verify_bytes(payload, "not-valid-base64", &[pub_a.as_str()]).is_err());
        assert!(verify_bytes(payload, &sig_a, &[]).is_err());
    }
}
