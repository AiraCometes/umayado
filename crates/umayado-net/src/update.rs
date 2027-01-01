//! Signed in-app update checks against the GitHub release assets.
//!
//! The app fetches `SHA256SUMS`, `SHA256SUMS.sig` and `latest.json` over the
//! existing OS `curl` transport. `SHA256SUMS` is authenticated with Ed25519 and
//! `latest.json` is authenticated by its SHA-256 entry in `SHA256SUMS` before
//! its version, notes or release URL are trusted.

use std::fmt::Write as _;
use std::time::Duration;

use sha2::{Digest, Sha256};
use umayado_models::json;

use crate::signing::{TrustedKeys, embedded_trusted_keys};
use crate::transport::{TransportConfig, TransportError, fetch_small};

/// Production download base URL for the latest GitHub release assets.
pub const RELEASE_BASE_URL: &str =
    "https://github.com/AiraCometes/umayado/releases/latest/download";
/// The Windows archive asset name and its checksum entry in `SHA256SUMS`.
pub const RELEASE_ASSET_NAME: &str = "umayado-windows-x64.zip";
pub const SHA256SUMS_NAME: &str = "SHA256SUMS";
pub const SHA256SUMS_SIG_NAME: &str = "SHA256SUMS.sig";
pub const LATEST_JSON_NAME: &str = "latest.json";

const MAX_SUMS_BYTES: u64 = 64 * 1024;
const MAX_SIGNATURE_BYTES: u64 = 4 * 1024;
const MAX_LATEST_JSON_BYTES: u64 = 256 * 1024;
const UPDATE_FETCH_TIMEOUT: Duration = Duration::from_secs(10);

/// Why an update check or verification failed.
#[derive(Debug)]
pub enum UpdateError {
    NoTrustedKeys,
    InvalidPublicKey(String),
    InvalidSignatureLength {
        actual: usize,
    },
    InvalidSignature,
    InvalidSums(String),
    MissingChecksum {
        name: String,
    },
    ChecksumMismatch {
        name: String,
        expected: String,
        actual: String,
    },
    InvalidLatestJson(String),
    UnexpectedAsset {
        asset_name: String,
    },
    MalformedVersion(String),
    Transport(TransportError),
}

impl std::fmt::Display for UpdateError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoTrustedKeys => write!(formatter, "信頼する公開鍵が設定されていません"),
            Self::InvalidPublicKey(reason) => write!(formatter, "公開鍵を読めません: {reason}"),
            Self::InvalidSignatureLength { actual } => {
                write!(formatter, "署名の長さが正しくありません（{actual} バイト）")
            }
            Self::InvalidSignature => write!(formatter, "リリースの署名を確認できませんでした"),
            Self::InvalidSums(reason) => write!(formatter, "SHA256SUMS を読めません: {reason}"),
            Self::MissingChecksum { name } => {
                write!(formatter, "SHA256SUMS に {name} がありません")
            }
            Self::ChecksumMismatch {
                name,
                expected,
                actual,
            } => write!(
                formatter,
                "{name} の SHA-256 が一致しません（期待 {expected}、実際 {actual}）"
            ),
            Self::InvalidLatestJson(reason) => {
                write!(formatter, "latest.json を読めません: {reason}")
            }
            Self::UnexpectedAsset { asset_name } => {
                write!(formatter, "想定外の配布ファイル名です: {asset_name}")
            }
            Self::MalformedVersion(version) => write!(formatter, "版の表記を読めません: {version}"),
            Self::Transport(error) => write!(formatter, "{error}"),
        }
    }
}

impl std::error::Error for UpdateError {}

impl From<TransportError> for UpdateError {
    fn from(error: TransportError) -> Self {
        Self::Transport(error)
    }
}

/// A parsed `X.Y.Z` version.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

impl Version {
    /// Parses exactly three dot-separated decimal components.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let mut parts = text.split('.');
        let major = parse_component(parts.next()?)?;
        let minor = parse_component(parts.next()?)?;
        let patch = parse_component(parts.next()?)?;
        if parts.next().is_some() {
            return None;
        }
        Some(Self {
            major,
            minor,
            patch,
        })
    }

    #[must_use]
    pub fn is_newer_than(self, other: Self) -> bool {
        self > other
    }
}

fn parse_component(text: &str) -> Option<u64> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse::<u64>().ok()
}

/// The fields trusted from `latest.json` after its checksum is verified.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseManifest {
    pub version: String,
    pub tag: String,
    pub published_at: String,
    pub release_url: String,
    pub asset_name: String,
    pub notes: String,
}

impl ReleaseManifest {
    #[must_use]
    pub fn parsed_version(&self) -> Option<Version> {
        Version::parse(&self.version)
    }
}

/// A newer, authenticated release available to the app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AvailableUpdate {
    pub manifest: ReleaseManifest,
    pub zip_sha256: String,
}

/// The result of a successful signed update check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateStatus {
    UpToDate,
    Available(AvailableUpdate),
}

/// One `SHA256SUMS` entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChecksumEntry {
    pub name: String,
    pub sha256: String,
}

/// Parses `SHA256SUMS` lines in both `<hex>  <name>` and `<hex> *<name>` form.
///
/// # Errors
///
/// Returns `InvalidSums` when any non-empty line is malformed.
pub fn parse_sha256sums(text: &str) -> Result<Vec<ChecksumEntry>, UpdateError> {
    let mut entries = Vec::new();
    for (index, raw) in text.lines().enumerate() {
        let line = raw.trim_end_matches('\r');
        if line.trim().is_empty() {
            continue;
        }
        let bytes = line.as_bytes();
        if bytes.len() < 67 {
            return Err(UpdateError::InvalidSums(format!("line {}", index + 1)));
        }
        if !bytes[..64].iter().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(UpdateError::InvalidSums(format!(
                "line {}: invalid digest",
                index + 1
            )));
        }
        if !(bytes[64] == b' ' && matches!(bytes[65], b' ' | b'*')) {
            return Err(UpdateError::InvalidSums(format!(
                "line {}: invalid separator",
                index + 1
            )));
        }
        let name = &line[66..];
        if name.is_empty() {
            return Err(UpdateError::InvalidSums(format!(
                "line {}: invalid name",
                index + 1
            )));
        }
        entries.push(ChecksumEntry {
            name: name.to_owned(),
            sha256: line[..64].to_ascii_lowercase(),
        });
    }
    Ok(entries)
}

/// Looks up a file's digest in parsed `SHA256SUMS` entries.
///
/// # Errors
///
/// Returns `MissingChecksum` when the file is not listed.
pub fn checksum_for<'a>(entries: &'a [ChecksumEntry], name: &str) -> Result<&'a str, UpdateError> {
    entries
        .iter()
        .find(|entry| entry.name == name)
        .map(|entry| entry.sha256.as_str())
        .ok_or_else(|| UpdateError::MissingChecksum {
            name: name.to_owned(),
        })
}

/// Computes the lowercase hexadecimal SHA-256 of `bytes`.
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest: [u8; 32] = Sha256::digest(bytes).into();
    let mut text = String::with_capacity(64);
    for byte in digest {
        let _ = write!(&mut text, "{byte:02x}");
    }
    text
}

/// Parses and authenticates `latest.json` against a verified `SHA256SUMS` list.
///
/// # Errors
///
/// Returns missing/mismatched checksum, malformed JSON, invalid field or
/// unexpected asset errors.
pub fn parse_verified_latest(
    sums: &[ChecksumEntry],
    latest_bytes: &[u8],
) -> Result<(ReleaseManifest, String), UpdateError> {
    let expected = checksum_for(sums, LATEST_JSON_NAME)?;
    let actual = sha256_hex(latest_bytes);
    if !actual.eq_ignore_ascii_case(expected) {
        return Err(UpdateError::ChecksumMismatch {
            name: LATEST_JSON_NAME.to_owned(),
            expected: expected.to_owned(),
            actual,
        });
    }
    let manifest = parse_latest_json(latest_bytes)?;
    let zip_sha256 = checksum_for(sums, RELEASE_ASSET_NAME)?.to_owned();
    if manifest.asset_name != RELEASE_ASSET_NAME {
        return Err(UpdateError::UnexpectedAsset {
            asset_name: manifest.asset_name,
        });
    }
    Ok((manifest, zip_sha256))
}

/// Parses `latest.json` fields without trusting it; call [`parse_verified_latest`]
/// after authenticating `SHA256SUMS`.
///
/// # Errors
///
/// Returns `InvalidLatestJson` when the JSON shape or a field is invalid.
pub fn parse_latest_json(bytes: &[u8]) -> Result<ReleaseManifest, UpdateError> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| UpdateError::InvalidLatestJson(String::from("not UTF-8")))?;
    let value = json::parse(text)
        .ok_or_else(|| UpdateError::InvalidLatestJson(String::from("invalid JSON")))?;
    if !matches!(value, json::Value::Object(_)) {
        return Err(UpdateError::InvalidLatestJson(String::from(
            "root is not an object",
        )));
    }
    let text_field = |key: &str, allow_empty: bool| -> Result<String, UpdateError> {
        let field = value
            .get(key)
            .and_then(json::Value::as_str)
            .ok_or_else(|| UpdateError::InvalidLatestJson(format!("missing string field {key}")))?;
        if !allow_empty && field.is_empty() {
            return Err(UpdateError::InvalidLatestJson(format!("empty field {key}")));
        }
        Ok(field.to_owned())
    };
    let version = text_field("version", false)?;
    if Version::parse(&version).is_none() {
        return Err(UpdateError::MalformedVersion(version));
    }
    let tag = text_field("tag", false)?;
    let published_at = text_field("published_at", false)?;
    let release_url = text_field("release_url", false)?;
    if !release_url.starts_with("https://") {
        return Err(UpdateError::InvalidLatestJson(String::from(
            "release_url must be https://",
        )));
    }
    let asset_name = text_field("asset_name", false)?;
    let notes = text_field("notes", true)?;
    Ok(ReleaseManifest {
        version,
        tag,
        published_at,
        release_url,
        asset_name,
        notes,
    })
}

/// Verifies the release files completely offline: Ed25519 signature over
/// `SHA256SUMS`, authenticated `latest.json`, listed ZIP checksum and semver.
///
/// # Errors
///
/// Returns key, signature, checksum, manifest or version errors.
pub fn verified_update_from_bytes(
    sums_bytes: &[u8],
    signature: &[u8],
    latest_bytes: &[u8],
    trusted_keys: &TrustedKeys,
    current_version: &str,
) -> Result<UpdateStatus, UpdateError> {
    trusted_keys.verify(sums_bytes, signature)?;
    let sums_text = std::str::from_utf8(sums_bytes)
        .map_err(|_| UpdateError::InvalidSums(String::from("not UTF-8")))?;
    let sums = parse_sha256sums(sums_text)?;
    let (manifest, zip_sha256) = parse_verified_latest(&sums, latest_bytes)?;
    let current = Version::parse(current_version)
        .ok_or_else(|| UpdateError::MalformedVersion(current_version.to_owned()))?;
    let candidate = manifest
        .parsed_version()
        .ok_or_else(|| UpdateError::MalformedVersion(manifest.version.clone()))?;
    if candidate.is_newer_than(current) {
        return Ok(UpdateStatus::Available(AvailableUpdate {
            manifest,
            zip_sha256,
        }));
    }
    Ok(UpdateStatus::UpToDate)
}

fn join_url(base_url: &str, name: &str) -> String {
    format!("{}/{name}", base_url.trim_end_matches('/'))
}

/// Fetches `SHA256SUMS`, `SHA256SUMS.sig` and `latest.json` from `base_url`
/// using the OS `curl` transport, then verifies and compares versions.
///
/// # Errors
///
/// Returns transport, signature, checksum, manifest or version errors.
pub fn check_for_update(
    base_url: &str,
    current_version: &str,
    trusted_keys: &TrustedKeys,
    config: &TransportConfig,
) -> Result<UpdateStatus, UpdateError> {
    let sums = fetch_small(
        config,
        &join_url(base_url, SHA256SUMS_NAME),
        MAX_SUMS_BYTES,
        UPDATE_FETCH_TIMEOUT,
    )?;
    let signature = fetch_small(
        config,
        &join_url(base_url, SHA256SUMS_SIG_NAME),
        MAX_SIGNATURE_BYTES,
        UPDATE_FETCH_TIMEOUT,
    )?;
    let latest = fetch_small(
        config,
        &join_url(base_url, LATEST_JSON_NAME),
        MAX_LATEST_JSON_BYTES,
        UPDATE_FETCH_TIMEOUT,
    )?;
    verified_update_from_bytes(&sums, &signature, &latest, trusted_keys, current_version)
}

/// Checks the production GitHub release using the embedded public keys.
///
/// # Errors
///
/// Returns key, transport, signature, checksum, manifest or version errors.
pub fn check_production_update(
    current_version: &str,
    config: &TransportConfig,
) -> Result<UpdateStatus, UpdateError> {
    let keys = embedded_trusted_keys()?;
    check_for_update(RELEASE_BASE_URL, current_version, &keys, config)
}

#[cfg(test)]
mod tests {
    use ed25519_dalek::Signer;

    use super::*;
    use crate::signing::parse_trusted_keys;

    fn signing_fixture(seed: u8) -> (ed25519_dalek::SigningKey, String) {
        let signing = ed25519_dalek::SigningKey::from_bytes(&[seed; 32]);
        let key = signing.verifying_key().to_bytes();
        let mut blob = Vec::with_capacity(51);
        blob.extend_from_slice(&11_u32.to_be_bytes());
        blob.extend_from_slice(b"ssh-ed25519");
        blob.extend_from_slice(&32_u32.to_be_bytes());
        blob.extend_from_slice(&key);
        const TABLE: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut encoded = String::new();
        for chunk in blob.chunks(3) {
            let a = chunk[0];
            let b = chunk.get(1).copied().unwrap_or(0);
            let c = chunk.get(2).copied().unwrap_or(0);
            let n = (u32::from(a) << 16) | (u32::from(b) << 8) | u32::from(c);
            encoded.push(TABLE[((n >> 18) & 63) as usize] as char);
            encoded.push(TABLE[((n >> 12) & 63) as usize] as char);
            encoded.push(if chunk.len() > 1 {
                TABLE[((n >> 6) & 63) as usize] as char
            } else {
                '='
            });
            encoded.push(if chunk.len() > 2 {
                TABLE[(n & 63) as usize] as char
            } else {
                '='
            });
        }
        (signing, format!("ssh-ed25519 {encoded} test"))
    }

    fn latest_json(version: &str, notes: &str) -> Vec<u8> {
        format!(
            "{{\"version\":\"{version}\",\"tag\":\"v{version}\",\"published_at\":\"2026-01-01T00:00:00Z\",\"release_url\":\"https://github.com/AiraCometes/umayado/releases/tag/v{version}\",\"asset_name\":\"umayado-windows-x64.zip\",\"notes\":\"{}\"}}",
            notes.replace('\n', "\\n")
        )
        .into_bytes()
    }

    fn sums_for(latest: &[u8], zip_body: &[u8]) -> Vec<u8> {
        format!(
            "{}  latest.json\n{} *umayado-windows-x64.zip\n",
            sha256_hex(latest),
            sha256_hex(zip_body)
        )
        .into_bytes()
    }

    fn release_fixture(seed: u8, version: &str) -> (Vec<u8>, Vec<u8>, Vec<u8>, String) {
        let (signing, line) = signing_fixture(seed);
        let latest = latest_json(version, "変更点\n- 修正");
        let sums = sums_for(&latest, b"zip-bytes");
        let signature = signing.sign(&sums).to_bytes().to_vec();
        (sums, signature, latest, line)
    }

    #[test]
    fn semver_parses_compares_and_rejects_malformed() {
        let current = Version::parse("0.1.0").unwrap();
        assert!(Version::parse("0.2.0").unwrap().is_newer_than(current));
        assert!(!Version::parse("0.1.0").unwrap().is_newer_than(current));
        assert!(!Version::parse("0.0.9").unwrap().is_newer_than(current));
        for bad in [
            "",
            "1.2",
            "1.2.3.4",
            "v1.2.3",
            "1.2.x",
            "1..2",
            "1.2.3-beta",
        ] {
            assert!(Version::parse(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn sha256sums_accepts_two_space_and_star_forms_and_rejects_malformed() {
        let entries = parse_sha256sums(&format!(
            "{}  latest.json\n{} *umayado-windows-x64.zip\n\n",
            "a".repeat(64),
            "B".repeat(64)
        ))
        .unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].name, "latest.json");
        assert_eq!(entries[1].sha256, "b".repeat(64));
        for bad in [
            "short  latest.json",
            &format!("{} latest.json", "a".repeat(64)),
            &format!("{}  ", "z".repeat(64)),
            &format!("{}  latest.json", "🕴".repeat(16)),
        ] {
            assert!(matches!(
                parse_sha256sums(bad),
                Err(UpdateError::InvalidSums(_))
            ));
        }
    }

    #[test]
    fn verified_release_requires_signature_manifest_hash_and_listed_zip() {
        let (signing, line) = signing_fixture(7);
        let keys = parse_trusted_keys(&line).unwrap();
        let latest = latest_json("0.2.0", "説明");
        let sums = sums_for(&latest, b"zip");
        let sig = signing.sign(&sums).to_bytes().to_vec();
        let status = verified_update_from_bytes(&sums, &sig, &latest, &keys, "0.1.0").unwrap();
        assert!(matches!(status, UpdateStatus::Available(_)));
        if let UpdateStatus::Available(update) = status {
            assert_eq!(update.manifest.version, "0.2.0");
            assert_eq!(update.manifest.notes, "説明");
            assert_eq!(update.zip_sha256, sha256_hex(b"zip"));
        }

        // Equal and older versions are not offered.
        assert_eq!(
            verified_update_from_bytes(&sums, &sig, &latest, &keys, "0.2.0").unwrap(),
            UpdateStatus::UpToDate
        );
        assert_eq!(
            verified_update_from_bytes(&sums, &sig, &latest, &keys, "0.3.0").unwrap(),
            UpdateStatus::UpToDate
        );

        // Tampered body and wrong key are rejected.
        let mut tampered = sums.clone();
        tampered.push(b'#');
        assert!(matches!(
            verified_update_from_bytes(&tampered, &sig, &latest, &keys, "0.1.0"),
            Err(UpdateError::InvalidSignature)
        ));
        let (other, other_line) = signing_fixture(8);
        let other_keys = parse_trusted_keys(&other_line).unwrap();
        assert!(matches!(
            verified_update_from_bytes(
                &sums,
                &other.sign(&sums).to_bytes(),
                &latest,
                &keys,
                "0.1.0"
            ),
            Err(UpdateError::InvalidSignature)
        ));
        assert!(matches!(
            verified_update_from_bytes(&sums, &sig, &latest, &other_keys, "0.1.0"),
            Err(UpdateError::InvalidSignature)
        ));

        // latest.json not listed or modified fails checksum authentication.
        let missing_latest =
            format!("{}  umayado-windows-x64.zip\n", sha256_hex(b"zip")).into_bytes();
        let sig_missing = signing.sign(&missing_latest).to_bytes().to_vec();
        assert!(matches!(
            verified_update_from_bytes(&missing_latest, &sig_missing, &latest, &keys, "0.1.0"),
            Err(UpdateError::MissingChecksum { .. })
        ));
        let mut changed_latest = latest.clone();
        changed_latest.push(b' ');
        assert!(matches!(
            verified_update_from_bytes(&sums, &sig, &changed_latest, &keys, "0.1.0"),
            Err(UpdateError::ChecksumMismatch { .. })
        ));

        // Missing ZIP entry is rejected.
        let missing_zip = format!("{}  latest.json\n", sha256_hex(&latest)).into_bytes();
        let sig_zip = signing.sign(&missing_zip).to_bytes().to_vec();
        assert!(matches!(
            verified_update_from_bytes(&missing_zip, &sig_zip, &latest, &keys, "0.1.0"),
            Err(UpdateError::MissingChecksum { .. })
        ));
    }

    #[test]
    fn empty_keys_bad_signature_length_and_unexpected_asset_fail_closed() {
        let (signing, line) = signing_fixture(9);
        let keys = parse_trusted_keys(&line).unwrap();
        let latest = latest_json("0.2.0", "");
        let sums = sums_for(&latest, b"zip");
        let sig = signing.sign(&sums).to_bytes().to_vec();
        let empty = parse_trusted_keys("# no keys\n").unwrap();
        assert!(matches!(
            verified_update_from_bytes(&sums, &sig, &latest, &empty, "0.1.0"),
            Err(UpdateError::NoTrustedKeys)
        ));
        assert!(matches!(
            verified_update_from_bytes(&sums, &sig[..10], &latest, &keys, "0.1.0"),
            Err(UpdateError::InvalidSignatureLength { actual: 10 })
        ));
        let wrong_asset = String::from_utf8(latest)
            .unwrap()
            .replace("umayado-windows-x64.zip", "other.zip");
        let wrong_latest = wrong_asset.into_bytes();
        let wrong_sums = sums_for(&wrong_latest, b"zip");
        let wrong_sig = signing.sign(&wrong_sums).to_bytes().to_vec();
        assert!(matches!(
            verified_update_from_bytes(&wrong_sums, &wrong_sig, &wrong_latest, &keys, "0.1.0"),
            Err(UpdateError::UnexpectedAsset { .. })
        ));
    }

    #[test]
    fn latest_json_requires_every_field_and_https_release_url() {
        let manifest = parse_latest_json(&latest_json("0.2.0", "a\nb")).unwrap();
        assert_eq!(manifest.version, "0.2.0");
        assert_eq!(manifest.notes, "a\nb");
        for bad in [
            "{}",
            "[]",
            r#"{"version":"0.2.0"}"#,
            r#"{"version":"bad","tag":"v","published_at":"p","release_url":"https://e.test","asset_name":"a","notes":""}"#,
            r#"{"version":"0.2.0","tag":"v","published_at":"p","release_url":"http://e.test","asset_name":"a","notes":""}"#,
        ] {
            assert!(parse_latest_json(bad.as_bytes()).is_err(), "{bad}");
        }
    }

    proptest::proptest! {
        #![proptest_config(proptest::test_runner::Config {
            cases: if cfg!(miri) { 1 } else { 32 },
            failure_persistence: None,
            ..Default::default()
        })]
        #[test]
        fn arbitrary_text_parses_or_errors_without_panicking(
            text in ".*",
            bytes in proptest::collection::vec(proptest::prelude::any::<u8>(), 0..128)
        ) {
            let _ = parse_sha256sums(&text);
            let _ = parse_latest_json(&bytes);
            let _ = Version::parse(&text);
        }

        #[test]
        fn tampering_signed_sums_is_rejected(
            seed: u8,
            suffix in proptest::collection::vec(proptest::prelude::any::<u8>(), 1..16)
        ) {
            let (sums, signature, latest, line) = release_fixture(seed, "0.9.0");
            let keys = parse_trusted_keys(&line).unwrap();
            proptest::prop_assert!(verified_update_from_bytes(&sums, &signature, &latest, &keys, "0.1.0").is_ok());
            let mut tampered = sums.clone();
            tampered.extend_from_slice(&suffix);
            proptest::prop_assert!(matches!(
                verified_update_from_bytes(&tampered, &signature, &latest, &keys, "0.1.0"),
                Err(UpdateError::InvalidSignature)
            ));
        }
    }

    #[cfg(not(miri))]
    #[test]
    fn http_transport_fetches_and_verifies_release_files_from_loopback() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::thread;
        use std::time::Duration;

        let (sums, signature, latest, line) = release_fixture(11, "0.2.0");
        let keys = parse_trusted_keys(&line).unwrap();
        let files = [
            ("/download/SHA256SUMS", sums.clone()),
            ("/download/SHA256SUMS.sig", signature.clone()),
            ("/download/latest.json", latest.clone()),
        ];
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = Arc::clone(&stop);
        let files = Arc::new(files);
        let handle = thread::spawn(move || {
            while !stop_thread.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                        let mut buffer = [0_u8; 4096];
                        let Ok(count) = stream.read(&mut buffer) else {
                            continue;
                        };
                        let request = String::from_utf8_lossy(&buffer[..count]).into_owned();
                        let path = request
                            .lines()
                            .next()
                            .and_then(|line| line.split_whitespace().nth(1))
                            .unwrap_or_default();
                        let (status, body) = files
                            .iter()
                            .find(|(name, _)| *name == path)
                            .map_or(("404 Not Found", Vec::new()), |(_, body)| {
                                ("200 OK", body.clone())
                            });
                        let head = format!(
                            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = stream.write_all(head.as_bytes());
                        let _ = stream.write_all(&body);
                        let _ = stream.flush();
                        let _ = stream.shutdown(std::net::Shutdown::Both);
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        let base = format!("http://127.0.0.1:{port}/download");
        let status = check_for_update(
            &base,
            "0.1.0",
            &keys,
            &TransportConfig::allow_http_for_test(),
        )
        .unwrap();
        assert!(matches!(status, UpdateStatus::Available(_)));
        stop.store(true, Ordering::Relaxed);
        handle.join().unwrap();
    }
}
