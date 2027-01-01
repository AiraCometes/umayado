//! Offline Ed25519 verification of a release's `SHA256SUMS` file.
//!
//! Trusted public keys are stored as standard OpenSSH `ssh-ed25519` lines so
//! the owner can rotate keys without a custom signing tool. Verification fails
//! closed when no active key is configured.

use ed25519_dalek::{Signature, VerifyingKey};

use crate::update::UpdateError;

/// The public key list embedded into release checks. A file with only comments
/// intentionally yields zero keys and therefore `NoTrustedKeys` on verification.
pub const SIGNING_PUBLIC_KEYS: &str = include_str!("../../../.github/release/signing.pub");

/// Parsed trusted Ed25519 public keys. An empty set is valid to parse but never
/// verifies a signature.
#[derive(Clone, Debug, Default)]
pub struct TrustedKeys {
    keys: Vec<VerifyingKey>,
}

impl TrustedKeys {
    /// Number of active keys in the list.
    #[must_use]
    pub fn len(&self) -> usize {
        self.keys.len()
    }

    /// Whether the list has no active keys.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    /// Verifies a raw 64-byte Ed25519 signature over `message` with any key.
    ///
    /// # Errors
    ///
    /// Returns `NoTrustedKeys` when the list is empty, `InvalidSignatureLength`
    /// for a wrong-size signature, or `InvalidSignature` when no key matches.
    pub fn verify(&self, message: &[u8], signature: &[u8]) -> Result<(), UpdateError> {
        if self.keys.is_empty() {
            return Err(UpdateError::NoTrustedKeys);
        }
        if signature.len() != 64 {
            return Err(UpdateError::InvalidSignatureLength {
                actual: signature.len(),
            });
        }
        let mut bytes = [0_u8; 64];
        bytes.copy_from_slice(signature);
        let signature = Signature::from_bytes(&bytes);
        if self
            .keys
            .iter()
            .any(|key| key.verify_strict(message, &signature).is_ok())
        {
            return Ok(());
        }
        Err(UpdateError::InvalidSignature)
    }
}

/// Parses `ssh-ed25519 <base64> [comment]` lines, ignoring blank lines and
/// lines that start with `#`.
///
/// # Errors
///
/// Returns `InvalidPublicKey` for an unknown key type, malformed base64, wrong
/// SSH wire lengths, or a key that is not a valid Ed25519 point.
pub fn parse_trusted_keys(text: &str) -> Result<TrustedKeys, UpdateError> {
    let mut keys = Vec::new();
    for (index, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut fields = line.split_whitespace();
        let kind = fields.next().unwrap_or_default();
        if kind != "ssh-ed25519" {
            return Err(UpdateError::InvalidPublicKey(format!(
                "line {}: expected ssh-ed25519",
                index + 1
            )));
        }
        let encoded = fields.next().ok_or_else(|| {
            UpdateError::InvalidPublicKey(format!("line {}: missing key material", index + 1))
        })?;
        let blob = decode_base64(encoded).ok_or_else(|| {
            UpdateError::InvalidPublicKey(format!("line {}: invalid base64", index + 1))
        })?;
        let key_bytes = parse_ed25519_blob(&blob).map_err(|reason| {
            UpdateError::InvalidPublicKey(format!("line {}: {reason}", index + 1))
        })?;
        let key = VerifyingKey::from_bytes(&key_bytes).map_err(|_| {
            UpdateError::InvalidPublicKey(format!("line {}: invalid Ed25519 point", index + 1))
        })?;
        keys.push(key);
    }
    Ok(TrustedKeys { keys })
}

/// Parses the built-in `.github/release/signing.pub` key list.
///
/// # Errors
///
/// Returns the same parse errors as [`parse_trusted_keys`].
pub fn embedded_trusted_keys() -> Result<TrustedKeys, UpdateError> {
    parse_trusted_keys(SIGNING_PUBLIC_KEYS)
}

fn parse_ed25519_blob(blob: &[u8]) -> Result<[u8; 32], &'static str> {
    if blob.len() != 51 {
        return Err("unexpected SSH key length");
    }
    if read_u32(blob, 0) != 11 || &blob[4..15] != b"ssh-ed25519" {
        return Err("unexpected SSH key type");
    }
    if read_u32(blob, 15) != 32 {
        return Err("unexpected Ed25519 key length");
    }
    let mut key = [0_u8; 32];
    key.copy_from_slice(&blob[19..51]);
    Ok(key)
}

fn read_u32(bytes: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

fn decode_base64(text: &str) -> Option<Vec<u8>> {
    if text.is_empty() || text.len() % 4 != 0 {
        return None;
    }
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let chunks = bytes.len() / 4;
    for (chunk_index, chunk) in bytes.chunks(4).enumerate() {
        let chunk = [chunk[0], chunk[1], chunk[2], chunk[3]];
        let last = chunk_index + 1 == chunks;
        let mut values = [0_u8; 4];
        let mut padding = 0_usize;
        for (index, &byte) in chunk.iter().enumerate() {
            values[index] = match byte {
                b'A'..=b'Z' => byte - b'A',
                b'a'..=b'z' => byte - b'a' + 26,
                b'0'..=b'9' => byte - b'0' + 52,
                b'+' => 62,
                b'/' => 63,
                b'=' => {
                    if !last || index < 2 || padding > 0 && index != 3 {
                        return None;
                    }
                    if index == 2 && chunk[3] != b'=' {
                        return None;
                    }
                    padding += 1;
                    0
                }
                _ => return None,
            };
        }
        let combined = (u32::from(values[0]) << 18)
            | (u32::from(values[1]) << 12)
            | (u32::from(values[2]) << 6)
            | u32::from(values[3]);
        out.push((combined >> 16) as u8);
        if padding < 2 {
            out.push((combined >> 8) as u8);
        }
        if padding < 1 {
            out.push(combined as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use ed25519_dalek::{Signer, SigningKey};

    use super::*;
    use crate::update::UpdateError;

    fn key_line(seed: u8) -> (SigningKey, String) {
        let signing = SigningKey::from_bytes(&[seed; 32]);
        let key = signing.verifying_key().to_bytes();
        let line = openssh_line(&key);
        (signing, line)
    }

    fn openssh_line(key: &[u8; 32]) -> String {
        let mut blob = Vec::with_capacity(51);
        blob.extend_from_slice(&11_u32.to_be_bytes());
        blob.extend_from_slice(b"ssh-ed25519");
        blob.extend_from_slice(&32_u32.to_be_bytes());
        blob.extend_from_slice(key);
        format!("ssh-ed25519 {} test@umayado", encode_base64(&blob))
    }

    fn encode_base64(bytes: &[u8]) -> String {
        const TABLE: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for chunk in bytes.chunks(3) {
            let a = chunk[0];
            let b = chunk.get(1).copied().unwrap_or(0);
            let c = chunk.get(2).copied().unwrap_or(0);
            let n = (u32::from(a) << 16) | (u32::from(b) << 8) | u32::from(c);
            out.push(TABLE[((n >> 18) & 63) as usize] as char);
            out.push(TABLE[((n >> 12) & 63) as usize] as char);
            out.push(if chunk.len() > 1 {
                TABLE[((n >> 6) & 63) as usize] as char
            } else {
                '='
            });
            out.push(if chunk.len() > 2 {
                TABLE[(n & 63) as usize] as char
            } else {
                '='
            });
        }
        out
    }

    fn sign(key: &SigningKey, message: &[u8]) -> Vec<u8> {
        key.sign(message).to_bytes().to_vec()
    }

    #[test]
    fn embedded_signing_keys_parse_and_reject_forged_signature() {
        let keys = embedded_trusted_keys().unwrap();
        assert!(!keys.is_empty());
        let error = keys.verify(b"sums", &[0_u8; 64]).unwrap_err();
        assert!(matches!(error, UpdateError::InvalidSignature));
    }

    #[test]
    fn commented_template_has_no_keys_and_fails_closed() {
        let keys =
            parse_trusted_keys("# Active keys:\n# ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAI...\n")
                .unwrap();
        assert_eq!(keys.len(), 0);
        assert!(keys.is_empty());
        let error = keys.verify(b"sums", &[0_u8; 64]).unwrap_err();
        assert!(matches!(error, UpdateError::NoTrustedKeys));
    }

    #[test]
    fn parses_active_key_lines_and_skips_comments_and_blanks() {
        let (_, line_a) = key_line(1);
        let (_, line_b) = key_line(2);
        let text = format!("# comment\n\n{line_a}\n# ssh-ed25519 fake\n{line_b}\n");
        let keys = parse_trusted_keys(&text).unwrap();
        assert_eq!(keys.len(), 2);
    }

    #[test]
    fn verifies_with_primary_and_rotated_second_key() {
        let (primary, line_a) = key_line(3);
        let (rotated, line_b) = key_line(4);
        let message = b"0123456789abcdef  latest.json\n";
        let keys = parse_trusted_keys(&format!("{line_a}\n{line_b}\n")).unwrap();
        assert!(keys.verify(message, &sign(&primary, message)).is_ok());
        assert!(keys.verify(message, &sign(&rotated, message)).is_ok());
    }

    #[test]
    fn rejects_wrong_key_tampered_body_bad_length_and_unknown_keys() {
        let (primary, line_a) = key_line(5);
        let (other, line_b) = key_line(6);
        let message = b"hash  umayado-windows-x64.zip\n";
        let signature = sign(&primary, message);
        let keys = parse_trusted_keys(&line_a).unwrap();
        let other_keys = parse_trusted_keys(&line_b).unwrap();
        assert!(matches!(
            other_keys.verify(message, &signature),
            Err(UpdateError::InvalidSignature)
        ));
        assert!(matches!(
            keys.verify(&[message.as_slice(), b"x"].concat(), &signature),
            Err(UpdateError::InvalidSignature)
        ));
        assert!(matches!(
            keys.verify(message, &signature[..63]),
            Err(UpdateError::InvalidSignatureLength { actual: 63 })
        ));
        assert!(matches!(
            parse_trusted_keys("ssh-rsa AAAA comment"),
            Err(UpdateError::InvalidPublicKey(_))
        ));
        assert!(matches!(
            parse_trusted_keys("ssh-ed25519 !!!"),
            Err(UpdateError::InvalidPublicKey(_))
        ));
        let _ = sign(&other, message);
    }

    #[test]
    fn base64_padding_rules_are_strict() {
        assert_eq!(decode_base64("YQ=="), Some(b"a".to_vec()));
        assert_eq!(decode_base64("YWI="), Some(b"ab".to_vec()));
        assert_eq!(decode_base64("YWJj"), Some(b"abc".to_vec()));
        assert_eq!(decode_base64("YQ="), None);
        assert_eq!(decode_base64("Y==="), None);
        assert_eq!(decode_base64("YQ==YQ=="), None);
        assert_eq!(decode_base64("YQ!="), None);
    }

    proptest::proptest! {
        #![proptest_config(proptest::test_runner::Config {
            cases: if cfg!(miri) { 1 } else { 24 },
            failure_persistence: None,
            ..Default::default()
        })]
        #[test]
        fn arbitrary_message_verifies_and_tamper_fails(
            seed: u8,
            message in proptest::collection::vec(proptest::prelude::any::<u8>(), 0..64)
        ) {
            let (signing, line) = key_line(seed);
            let keys = parse_trusted_keys(&line).unwrap();
            let signature = sign(&signing, &message);
            proptest::prop_assert!(keys.verify(&message, &signature).is_ok());
            let mut tampered = message.clone();
            tampered.push(0_u8);
            proptest::prop_assert!(matches!(
                keys.verify(&tampered, &signature),
                Err(UpdateError::InvalidSignature)
            ));
        }
    }
}
