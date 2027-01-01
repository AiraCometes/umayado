//! Offline Ed25519 verification of a release's `SHA256SUMS` file.
//!
//! Trusted public keys are stored as standard OpenSSH `ssh-ed25519` lines so
//! the owner can rotate keys without a custom signing tool. Signatures use the
//! OpenSSH SSHSIG format produced by `ssh-keygen -Y sign`. Verification fails
//! closed when no active key is configured.

use ed25519_dalek::{Signature, VerifyingKey};
use sha2::{Digest, Sha256, Sha512};

use crate::update::UpdateError;

/// The public key list embedded into release checks. A file with only comments
/// intentionally yields zero keys and therefore `NoTrustedKeys` on verification.
pub const SIGNING_PUBLIC_KEYS: &str = include_str!("../../../.github/release/signing.pub");

/// The OpenSSH SSHSIG namespace used for release checksums.
pub const RELEASE_SIGNATURE_NAMESPACE: &str = "umayado-release";

const SSHSIG_MAGIC: &[u8; 6] = b"SSHSIG";
const SSHSIG_VERSION: u32 = 1;
const ARMOR_BEGIN: &str = "-----BEGIN SSH SIGNATURE-----";
const ARMOR_END: &str = "-----END SSH SIGNATURE-----";
const MAX_ARMOR_BYTES: usize = 16 * 1024;
const MAX_RESERVED_BYTES: usize = 1024;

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

    /// Verifies an OpenSSH SSHSIG armored Ed25519 signature over `message`
    /// with any trusted key in the `umayado-release` namespace.
    ///
    /// # Errors
    ///
    /// Returns `NoTrustedKeys` when the list is empty, `InvalidSignatureFormat`
    /// for malformed armor or SSHSIG fields, `InvalidSignatureLength` for a
    /// wrong-size inner signature, or `InvalidSignature` when the signer key is
    /// not trusted or the signature does not match.
    pub fn verify(&self, message: &[u8], signature_armor: &[u8]) -> Result<(), UpdateError> {
        if self.keys.is_empty() {
            return Err(UpdateError::NoTrustedKeys);
        }
        let blob = decode_sshsig_armor(signature_armor)?;
        let mut reader = SshReader::new(&blob);
        if reader.read_bytes(SSHSIG_MAGIC.len())? != SSHSIG_MAGIC {
            return Err(invalid_format("unexpected SSHSIG magic"));
        }
        if reader.read_u32()? != SSHSIG_VERSION {
            return Err(invalid_format("unsupported SSHSIG version"));
        }
        let publickey = reader.read_string()?;
        let key_bytes = parse_ed25519_blob(publickey).map_err(invalid_format)?;
        let namespace = reader.read_string()?;
        if namespace != RELEASE_SIGNATURE_NAMESPACE.as_bytes() {
            return Err(invalid_format("unexpected SSHSIG namespace"));
        }
        let reserved = reader.read_string()?;
        if reserved.len() > MAX_RESERVED_BYTES {
            return Err(invalid_format("SSHSIG reserved field is too long"));
        }
        let hash_algorithm = reader.read_string()?;
        let digest = match hash_algorithm {
            b"sha512" => Sha512::digest(message).to_vec(),
            b"sha256" => Sha256::digest(message).to_vec(),
            _ => return Err(invalid_format("unsupported SSHSIG hash algorithm")),
        };
        let signature_blob = reader.read_string()?;
        if !reader.is_empty() {
            return Err(invalid_format("trailing bytes after SSHSIG signature"));
        }

        let mut inner = SshReader::new(signature_blob);
        if inner.read_string()? != b"ssh-ed25519" {
            return Err(invalid_format("unexpected signature type"));
        }
        let sig_bytes = inner.read_string()?;
        if !inner.is_empty() {
            return Err(invalid_format("trailing bytes inside SSH signature"));
        }
        if sig_bytes.len() != 64 {
            return Err(UpdateError::InvalidSignatureLength {
                actual: sig_bytes.len(),
            });
        }

        let Some(key) = self.keys.iter().find(|key| key.to_bytes() == key_bytes) else {
            return Err(UpdateError::InvalidSignature);
        };

        let mut raw = [0_u8; 64];
        raw.copy_from_slice(sig_bytes);
        let signature = Signature::from_bytes(&raw);

        let mut envelope = Vec::with_capacity(128);
        envelope.extend_from_slice(SSHSIG_MAGIC);
        push_ssh_string(&mut envelope, namespace)?;
        push_ssh_string(&mut envelope, reserved)?;
        push_ssh_string(&mut envelope, hash_algorithm)?;
        push_ssh_string(&mut envelope, &digest)?;
        if key.verify_strict(&envelope, &signature).is_ok() {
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

fn invalid_format(reason: impl Into<String>) -> UpdateError {
    UpdateError::InvalidSignatureFormat(reason.into())
}

fn decode_sshsig_armor(armor: &[u8]) -> Result<Vec<u8>, UpdateError> {
    if armor.len() > MAX_ARMOR_BYTES {
        return Err(invalid_format("SSHSIG armor is too large"));
    }
    let text = std::str::from_utf8(armor).map_err(|_| invalid_format("armor is not UTF-8"))?;
    // PROTOCOL.sshsig allows a single optional LF or CRLF after the footer.
    let body = text
        .strip_suffix("\r\n")
        .or_else(|| text.strip_suffix('\n'))
        .unwrap_or(text);
    if body.ends_with('\r') {
        return Err(invalid_format("unexpected SSHSIG armor line ending"));
    }

    let mut lines = body
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line));
    if lines.next() != Some(ARMOR_BEGIN) {
        return Err(invalid_format(
            "SSHSIG armor must start with the BEGIN marker",
        ));
    }

    let mut encoded = String::new();
    let mut saw_end = false;
    for line in lines {
        if saw_end {
            return Err(invalid_format("unexpected text after SSHSIG armor"));
        }
        if line == ARMOR_END {
            saw_end = true;
            continue;
        }
        if line.is_empty() {
            return Err(invalid_format("empty line inside SSHSIG armor"));
        }
        if !line
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/' | b'='))
        {
            return Err(invalid_format("non-base64 line inside SSHSIG armor"));
        }
        encoded.push_str(line);
    }
    if !saw_end {
        return Err(invalid_format("missing SSHSIG armor END marker"));
    }
    if encoded.is_empty() {
        return Err(invalid_format("empty SSHSIG armor body"));
    }
    decode_base64(&encoded).ok_or_else(|| invalid_format("invalid SSHSIG base64"))
}

fn push_ssh_string(out: &mut Vec<u8>, value: &[u8]) -> Result<(), UpdateError> {
    let len = u32::try_from(value.len()).map_err(|_| invalid_format("SSH string is too long"))?;
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(value);
    Ok(())
}

struct SshReader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> SshReader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, at: 0 }
    }

    fn is_empty(&self) -> bool {
        self.at == self.bytes.len()
    }

    fn read_bytes(&mut self, len: usize) -> Result<&'a [u8], UpdateError> {
        let end = self
            .at
            .checked_add(len)
            .ok_or_else(|| invalid_format("SSH length overflow"))?;
        if end > self.bytes.len() {
            return Err(invalid_format("truncated SSH data"));
        }
        let slice = &self.bytes[self.at..end];
        self.at = end;
        Ok(slice)
    }

    fn read_u32(&mut self) -> Result<u32, UpdateError> {
        let bytes = self.read_bytes(4)?;
        Ok(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn read_string(&mut self) -> Result<&'a [u8], UpdateError> {
        let len = self.read_u32()? as usize;
        self.read_bytes(len)
    }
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
pub(crate) mod test_support {
    use ed25519_dalek::{Signer, SigningKey};
    use sha2::{Digest, Sha256, Sha512};

    use super::push_ssh_string;

    pub(crate) fn key_line(seed: u8) -> (SigningKey, String) {
        let signing = SigningKey::from_bytes(&[seed; 32]);
        let key = signing.verifying_key().to_bytes();
        let line = openssh_line(&key);
        (signing, line)
    }

    pub(crate) fn openssh_line(key: &[u8; 32]) -> String {
        let mut blob = Vec::with_capacity(51);
        blob.extend_from_slice(&11_u32.to_be_bytes());
        blob.extend_from_slice(b"ssh-ed25519");
        blob.extend_from_slice(&32_u32.to_be_bytes());
        blob.extend_from_slice(key);
        format!("ssh-ed25519 {} test@umayado", encode_base64(&blob))
    }

    pub(crate) fn encode_base64(bytes: &[u8]) -> String {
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

    pub(crate) fn armor_base64(blob: &[u8]) -> Vec<u8> {
        let encoded = encode_base64(blob);
        let mut armor = String::from("-----BEGIN SSH SIGNATURE-----\n");
        for chunk in encoded.as_bytes().chunks(70) {
            armor.push_str(std::str::from_utf8(chunk).unwrap_or_default());
            armor.push('\n');
        }
        armor.push_str("-----END SSH SIGNATURE-----\n");
        armor.into_bytes()
    }

    pub(crate) fn sshsig_blob_from_parts(
        publickey: &[u8],
        namespace: &[u8],
        reserved: &[u8],
        hash_algorithm: &[u8],
        signature_blob: &[u8],
    ) -> Vec<u8> {
        let mut blob = Vec::new();
        blob.extend_from_slice(b"SSHSIG");
        blob.extend_from_slice(&1_u32.to_be_bytes());
        for field in [
            publickey,
            namespace,
            reserved,
            hash_algorithm,
            signature_blob,
        ] {
            push_ssh_string(&mut blob, field).unwrap();
        }
        blob
    }

    pub(crate) fn build_sshsig_blob(
        signing: &SigningKey,
        namespace: &str,
        hash_algorithm: &str,
        reserved: &[u8],
        message: &[u8],
    ) -> Vec<u8> {
        let key = signing.verifying_key().to_bytes();
        let mut publickey = Vec::with_capacity(51);
        publickey.extend_from_slice(&11_u32.to_be_bytes());
        publickey.extend_from_slice(b"ssh-ed25519");
        publickey.extend_from_slice(&32_u32.to_be_bytes());
        publickey.extend_from_slice(&key);

        let digest = match hash_algorithm {
            "sha256" => Sha256::digest(message).to_vec(),
            _ => Sha512::digest(message).to_vec(),
        };
        let mut envelope = Vec::new();
        envelope.extend_from_slice(b"SSHSIG");
        for field in [
            namespace.as_bytes(),
            reserved,
            hash_algorithm.as_bytes(),
            &digest,
        ] {
            push_ssh_string(&mut envelope, field).unwrap();
        }
        let signature = signing.sign(&envelope);

        let mut signature_blob = Vec::new();
        push_ssh_string(&mut signature_blob, b"ssh-ed25519").unwrap();
        push_ssh_string(&mut signature_blob, &signature.to_bytes()).unwrap();

        sshsig_blob_from_parts(
            &publickey,
            namespace.as_bytes(),
            reserved,
            hash_algorithm.as_bytes(),
            &signature_blob,
        )
    }

    pub(crate) fn sign_sshsig(
        signing: &SigningKey,
        namespace: &str,
        hash_algorithm: &str,
        message: &[u8],
    ) -> Vec<u8> {
        armor_base64(&build_sshsig_blob(
            signing,
            namespace,
            hash_algorithm,
            b"",
            message,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::{
        armor_base64, build_sshsig_blob, key_line, sign_sshsig, sshsig_blob_from_parts,
    };
    use super::*;
    use crate::update::UpdateError;

    #[test]
    fn embedded_signing_keys_parse_and_reject_forged_signature() {
        let keys = embedded_trusted_keys().unwrap();
        assert_eq!(keys.len(), 1);
        let (other, _) = key_line(200);
        let forged = sign_sshsig(&other, RELEASE_SIGNATURE_NAMESPACE, "sha512", b"sums");
        let error = keys.verify(b"sums", &forged).unwrap_err();
        assert!(matches!(error, UpdateError::InvalidSignature));
        let error = keys.verify(b"sums", b"not armor").unwrap_err();
        assert!(matches!(error, UpdateError::InvalidSignatureFormat(_)));
    }

    #[test]
    fn commented_template_has_no_keys_and_fails_closed() {
        let keys =
            parse_trusted_keys("# Active keys:\n# ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAI...\n")
                .unwrap();
        assert_eq!(keys.len(), 0);
        assert!(keys.is_empty());
        let error = keys.verify(b"sums", b"not armor").unwrap_err();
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
        let message = b"0123456789abcdef  umayado-windows-x64.zip\n";
        let keys = parse_trusted_keys(&format!("{line_a}\n{line_b}\n")).unwrap();
        let sha512 = sign_sshsig(&primary, RELEASE_SIGNATURE_NAMESPACE, "sha512", message);
        let sha256 = sign_sshsig(&rotated, RELEASE_SIGNATURE_NAMESPACE, "sha256", message);
        assert!(keys.verify(message, &sha512).is_ok());
        assert!(keys.verify(message, &sha256).is_ok());
    }

    #[test]
    fn preserves_reserved_field_verbatim_and_accepts_sha256() {
        let (signing, line) = key_line(10);
        let keys = parse_trusted_keys(&line).unwrap();
        let message = b"sums";
        let blob = build_sshsig_blob(
            &signing,
            RELEASE_SIGNATURE_NAMESPACE,
            "sha256",
            b"reserved-v1",
            message,
        );
        assert!(keys.verify(message, &armor_base64(&blob)).is_ok());
    }

    #[test]
    fn rejects_wrong_key_tampered_body_and_malformed_sshsig() {
        let (primary, line_a) = key_line(5);
        let (_other, line_b) = key_line(6);
        let message = b"hash  umayado-windows-x64.zip\n";
        let signature = sign_sshsig(&primary, RELEASE_SIGNATURE_NAMESPACE, "sha512", message);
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
            keys.verify(
                message,
                &b"-----BEGIN SSH SIGNATURE-----\nAAAA\n-----END SSH SIGNATURE-----\n"[..]
            ),
            Err(UpdateError::InvalidSignatureFormat(_))
        ));
        assert!(matches!(
            parse_trusted_keys("ssh-rsa AAAA comment"),
            Err(UpdateError::InvalidPublicKey(_))
        ));
        assert!(matches!(
            parse_trusted_keys("ssh-ed25519 !!!"),
            Err(UpdateError::InvalidPublicKey(_))
        ));
    }

    #[test]
    fn rejects_armor_garbage_wrong_namespace_bad_hash_and_trailing_bytes() {
        let (signing, line) = key_line(12);
        let keys = parse_trusted_keys(&line).unwrap();
        let message = b"sums";

        let valid = sign_sshsig(&signing, RELEASE_SIGNATURE_NAMESPACE, "sha512", message);
        let valid_text = String::from_utf8(valid.clone()).unwrap();
        let garbage_before = format!("garbage\n{valid_text}");
        let garbage_after = format!("{valid_text}garbage\n");
        let missing_end = valid_text.replace(ARMOR_END, "not the end");
        for bad in [garbage_before, garbage_after, missing_end] {
            assert!(matches!(
                keys.verify(message, bad.as_bytes()),
                Err(UpdateError::InvalidSignatureFormat(_))
            ));
        }

        let wrong_namespace = sign_sshsig(&signing, "other-namespace", "sha512", message);
        assert!(matches!(
            keys.verify(message, &wrong_namespace),
            Err(UpdateError::InvalidSignatureFormat(_))
        ));

        let blob = build_sshsig_blob(
            &signing,
            RELEASE_SIGNATURE_NAMESPACE,
            "sha512",
            b"",
            message,
        );
        let mut with_trailing = blob.clone();
        with_trailing.push(0);
        assert!(matches!(
            keys.verify(message, &armor_base64(&with_trailing)),
            Err(UpdateError::InvalidSignatureFormat(_))
        ));

        let unknown_hash =
            build_sshsig_blob(&signing, RELEASE_SIGNATURE_NAMESPACE, "sha1", b"", message);
        assert!(matches!(
            keys.verify(message, &armor_base64(&unknown_hash)),
            Err(UpdateError::InvalidSignatureFormat(_))
        ));

        let publickey = &blob[14..65];
        let mut short_sig = Vec::new();
        push_ssh_string(&mut short_sig, b"ssh-ed25519").unwrap();
        push_ssh_string(&mut short_sig, &[0_u8; 63]).unwrap();
        let short_blob = sshsig_blob_from_parts(
            publickey,
            RELEASE_SIGNATURE_NAMESPACE.as_bytes(),
            b"",
            b"sha512",
            &short_sig,
        );
        assert!(matches!(
            keys.verify(message, &armor_base64(&short_blob)),
            Err(UpdateError::InvalidSignatureLength { actual: 63 })
        ));

        let mut inner_trailing = Vec::new();
        push_ssh_string(&mut inner_trailing, b"ssh-ed25519").unwrap();
        push_ssh_string(&mut inner_trailing, &[0_u8; 64]).unwrap();
        inner_trailing.push(1);
        let inner_trailing_blob = sshsig_blob_from_parts(
            publickey,
            RELEASE_SIGNATURE_NAMESPACE.as_bytes(),
            b"",
            b"sha512",
            &inner_trailing,
        );
        assert!(matches!(
            keys.verify(message, &armor_base64(&inner_trailing_blob)),
            Err(UpdateError::InvalidSignatureFormat(_))
        ));
    }

    #[test]
    fn enforces_strict_sshsig_armor_framing() {
        let (signing, line) = key_line(13);
        let keys = parse_trusted_keys(&line).unwrap();
        let message = b"sums";
        let valid = sign_sshsig(&signing, RELEASE_SIGNATURE_NAMESPACE, "sha512", message);
        let valid_text = String::from_utf8(valid).unwrap();
        assert!(valid_text.starts_with("-----BEGIN SSH SIGNATURE-----\n"));
        assert!(valid_text.ends_with("-----END SSH SIGNATURE-----\n"));

        let without_newline = valid_text
            .strip_suffix('\n')
            .expect("armor should end with a newline");
        let crlf = valid_text.replace('\n', "\r\n");
        let crlf_without_newline = crlf
            .strip_suffix("\r\n")
            .expect("CRLF armor should end with CRLF");
        for accepted in [
            valid_text.as_str(),
            without_newline,
            crlf.as_str(),
            crlf_without_newline,
        ] {
            assert!(keys.verify(message, accepted.as_bytes()).is_ok());
        }

        let empty_body = "-----BEGIN SSH SIGNATURE-----\n-----END SSH SIGNATURE-----\n";
        let non_base64_body =
            valid_text.replacen(ARMOR_END, "!!!!\n-----END SSH SIGNATURE-----", 1);
        let blank_line_in_body = valid_text.replacen(
            "-----BEGIN SSH SIGNATURE-----\n",
            "-----BEGIN SSH SIGNATURE-----\n\n",
            1,
        );
        let rejected = [
            format!("\n{valid_text}"),
            format!("  \n{valid_text}"),
            format!(" {valid_text}"),
            blank_line_in_body,
            format!("{valid_text}\n"),
            format!("{valid_text}  \n"),
            format!("{valid_text}  "),
            empty_body.to_owned(),
            non_base64_body,
        ];
        for bad in rejected {
            assert!(
                matches!(
                    keys.verify(message, bad.as_bytes()),
                    Err(UpdateError::InvalidSignatureFormat(_))
                ),
                "armor should be rejected: {bad:?}"
            );
        }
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
            let signature = sign_sshsig(&signing, RELEASE_SIGNATURE_NAMESPACE, "sha512", &message);
            proptest::prop_assert!(keys.verify(&message, &signature).is_ok());
            let mut tampered = message.clone();
            tampered.push(0_u8);
            proptest::prop_assert!(matches!(
                keys.verify(&tampered, &signature),
                Err(UpdateError::InvalidSignature)
            ));
        }

        #[test]
        fn arbitrary_armor_never_panics(bytes in proptest::collection::vec(proptest::prelude::any::<u8>(), 0..512)) {
            let (_, line) = key_line(1);
            let keys = parse_trusted_keys(&line).unwrap();
            let _ = keys.verify(b"sums", &bytes);
        }
    }

    #[cfg(not(miri))]
    #[test]
    fn real_ssh_keygen_sshsig_interoperates_with_rust_verifier() {
        use std::fs;
        use std::process::Command;

        let dir = tempfile::tempdir().unwrap();
        let key_path = dir.path().join("id_ed25519");
        let key_str = key_path.to_str().unwrap();
        let status = Command::new("ssh-keygen")
            .args([
                "-q",
                "-t",
                "ed25519",
                "-N",
                "",
                "-C",
                "real-interop",
                "-f",
                key_str,
            ])
            .status()
            .expect("ssh-keygen must be available");
        assert!(status.success());

        let pub_text = fs::read_to_string(format!("{key_str}.pub")).unwrap();
        let keys = parse_trusted_keys(&pub_text).unwrap();
        let message = b"0123  umayado-windows-x64.zip\n";
        let sums_path = dir.path().join("SHA256SUMS");
        fs::write(&sums_path, message).unwrap();

        let sign_with = |name: &str, source: &[u8], namespace: &str, key: &str| {
            let path = dir.path().join(name);
            fs::write(&path, source).unwrap();
            let status = Command::new("ssh-keygen")
                .args(["-Y", "sign", "-f", key, "-n", namespace])
                .arg(&path)
                .status()
                .expect("ssh-keygen -Y sign must run");
            assert!(status.success());
            let mut sig_name = path.into_os_string();
            sig_name.push(".sig");
            fs::read(std::path::PathBuf::from(sig_name)).unwrap()
        };

        let signature = sign_with("SHA256SUMS", message, RELEASE_SIGNATURE_NAMESPACE, key_str);
        assert!(keys.verify(message, &signature).is_ok());
        assert!(matches!(
            keys.verify(b"tampered", &signature),
            Err(UpdateError::InvalidSignature)
        ));

        let wrong_namespace = sign_with("wrong-name", message, "other-namespace", key_str);
        assert!(matches!(
            keys.verify(message, &wrong_namespace),
            Err(UpdateError::InvalidSignatureFormat(_))
        ));

        let other_key = dir.path().join("id_ed25519_other");
        let other_str = other_key.to_str().unwrap();
        let status = Command::new("ssh-keygen")
            .args([
                "-q",
                "-t",
                "ed25519",
                "-N",
                "",
                "-C",
                "other-key",
                "-f",
                other_str,
            ])
            .status()
            .expect("ssh-keygen must generate a second key");
        assert!(status.success());
        let wrong_key = sign_with(
            "wrong-key-message",
            message,
            RELEASE_SIGNATURE_NAMESPACE,
            other_str,
        );
        assert!(matches!(
            keys.verify(message, &wrong_key),
            Err(UpdateError::InvalidSignature)
        ));
    }
}
