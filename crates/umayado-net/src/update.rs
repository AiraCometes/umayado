//! Signed in-app update checks against the GitHub release API and assets.
//!
//! The app fetches release metadata from the official GitHub Releases API.
//! When a newer version is published it fetches `SHA256SUMS` and
//! `SHA256SUMS.sig` from the release's tag download URL over the existing OS
//! `curl` transport, verifies the OpenSSH SSHSIG signature, and trusts the
//! ZIP checksum listed inside the verified file.

use std::fmt::Write as _;
use std::time::Duration;

use sha2::{Digest, Sha256};
use umayado_models::json;

use crate::signing::{TrustedKeys, embedded_trusted_keys};
use crate::transport::{TransportConfig, TransportError, fetch_small, fetch_small_with_headers};

/// Production GitHub Releases API endpoint for the latest release.
pub const RELEASE_API_URL: &str =
    "https://api.github.com/repos/AiraCometes/umayado/releases/latest";
/// Production download base URL for release assets by tag.
pub const RELEASE_DOWNLOAD_BASE_URL: &str =
    "https://github.com/AiraCometes/umayado/releases/download";
/// The Windows archive asset name and its checksum entry in `SHA256SUMS`.
pub const RELEASE_ASSET_NAME: &str = "umayado-windows-x64.zip";
pub const SHA256SUMS_NAME: &str = "SHA256SUMS";
pub const SHA256SUMS_SIG_NAME: &str = "SHA256SUMS.sig";

const PRODUCTION_RELEASE_PAGE_PREFIX: &str = "https://github.com/AiraCometes/umayado/releases/tag/";
const MAX_SUMS_BYTES: u64 = 64 * 1024;
const MAX_SIGNATURE_BYTES: u64 = 4 * 1024;
const MAX_RELEASE_JSON_BYTES: u64 = 256 * 1024;
const UPDATE_FETCH_TIMEOUT: Duration = Duration::from_secs(10);
const GITHUB_API_HEADERS: &[(&str, &str)] = &[
    ("Accept", "application/vnd.github+json"),
    ("X-GitHub-Api-Version", "2022-11-28"),
];

/// Why an update check or verification failed.
#[derive(Debug)]
pub enum UpdateError {
    NoTrustedKeys,
    InvalidPublicKey(String),
    InvalidSignatureFormat(String),
    InvalidSignatureLength { actual: usize },
    InvalidSignature,
    InvalidSums(String),
    MissingChecksum { name: String },
    InvalidReleaseJson(String),
    MalformedVersion(String),
    Transport(TransportError),
}

impl std::fmt::Display for UpdateError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoTrustedKeys => write!(formatter, "信頼する公開鍵が設定されていません"),
            Self::InvalidPublicKey(reason) => write!(formatter, "公開鍵を読めません: {reason}"),
            Self::InvalidSignatureFormat(reason) => {
                write!(formatter, "署名の形式を読めません: {reason}")
            }
            Self::InvalidSignatureLength { actual } => {
                write!(formatter, "署名の長さが正しくありません（{actual} バイト）")
            }
            Self::InvalidSignature => write!(formatter, "リリースの署名を確認できませんでした"),
            Self::InvalidSums(reason) => write!(formatter, "SHA256SUMS を読めません: {reason}"),
            Self::MissingChecksum { name } => {
                write!(formatter, "SHA256SUMS に {name} がありません")
            }
            Self::InvalidReleaseJson(reason) => {
                write!(formatter, "リリース情報を読めません: {reason}")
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

/// The fields trusted from the GitHub Releases API response.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseManifest {
    pub version: String,
    pub tag: String,
    pub published_at: String,
    pub release_url: String,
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

fn invalid_release_json(reason: impl Into<String>) -> UpdateError {
    UpdateError::InvalidReleaseJson(reason.into())
}

/// Parses a GitHub Releases API isolated-release response.
///
/// # Errors
///
/// Returns `InvalidReleaseJson` for a malformed response, draft/prerelease
/// release, missing field, or non-https `html_url`, or `MalformedVersion` when
/// `tag_name` is not `vX.Y.Z`.
pub fn parse_github_release_json(bytes: &[u8]) -> Result<ReleaseManifest, UpdateError> {
    let text = std::str::from_utf8(bytes).map_err(|_| invalid_release_json("not UTF-8"))?;
    let value = json::parse(text).ok_or_else(|| invalid_release_json("invalid JSON"))?;
    if !matches!(value, json::Value::Object(_)) {
        return Err(invalid_release_json("root is not an object"));
    }
    for flag in ["draft", "prerelease"] {
        if let Some(field) = value.get(flag) {
            let enabled = field
                .as_bool()
                .ok_or_else(|| invalid_release_json(format!("{flag} must be boolean")))?;
            if enabled {
                return Err(invalid_release_json(format!("release is {flag}")));
            }
        }
    }
    let text_field = |key: &str, allow_empty: bool| -> Result<String, UpdateError> {
        let field = value
            .get(key)
            .and_then(json::Value::as_str)
            .ok_or_else(|| invalid_release_json(format!("missing string field {key}")))?;
        if !allow_empty && field.is_empty() {
            return Err(invalid_release_json(format!("empty field {key}")));
        }
        Ok(field.to_owned())
    };
    let tag = text_field("tag_name", false)?;
    let version = tag
        .strip_prefix('v')
        .ok_or_else(|| invalid_release_json("tag_name must start with v"))?;
    if Version::parse(version).is_none() {
        return Err(UpdateError::MalformedVersion(version.to_owned()));
    }
    let published_at = text_field("published_at", false)?;
    let release_url = text_field("html_url", false)?;
    if !release_url.starts_with("https://") {
        return Err(invalid_release_json("html_url must be https://"));
    }
    let notes = match value.get("body") {
        None | Some(json::Value::Null) => String::new(),
        Some(field) => field
            .as_str()
            .ok_or_else(|| invalid_release_json("body must be a string or null"))?
            .to_owned(),
    };
    Ok(ReleaseManifest {
        version: version.to_owned(),
        tag,
        published_at,
        release_url,
        notes,
    })
}

/// Verifies the release files completely offline: Ed25519 SSHSIG signature over
/// `SHA256SUMS`, listed ZIP checksum and semver.
///
/// # Errors
///
/// Returns key, signature, checksum, manifest or version errors.
pub fn verified_update_from_bytes(
    sums_bytes: &[u8],
    signature: &[u8],
    release_json_bytes: &[u8],
    trusted_keys: &TrustedKeys,
    current_version: &str,
) -> Result<UpdateStatus, UpdateError> {
    trusted_keys.verify(sums_bytes, signature)?;
    let sums_text = std::str::from_utf8(sums_bytes)
        .map_err(|_| UpdateError::InvalidSums(String::from("not UTF-8")))?;
    let sums = parse_sha256sums(sums_text)?;
    let zip_sha256 = checksum_for(&sums, RELEASE_ASSET_NAME)?.to_owned();
    let manifest = parse_github_release_json(release_json_bytes)?;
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

/// Fetches release metadata from `api_url`, then for a newer version fetches
/// and verifies `<download_base_url>/<tag>/SHA256SUMS` and `SHA256SUMS.sig`
/// using the OS `curl` transport.
///
/// # Errors
///
/// Returns transport, signature, checksum, manifest or version errors.
pub fn check_for_update(
    api_url: &str,
    download_base_url: &str,
    current_version: &str,
    trusted_keys: &TrustedKeys,
    config: &TransportConfig,
) -> Result<UpdateStatus, UpdateError> {
    let release_json = fetch_small_with_headers(
        config,
        api_url,
        GITHUB_API_HEADERS,
        MAX_RELEASE_JSON_BYTES,
        UPDATE_FETCH_TIMEOUT,
    )?;
    let manifest = parse_github_release_json(&release_json)?;
    let current = Version::parse(current_version)
        .ok_or_else(|| UpdateError::MalformedVersion(current_version.to_owned()))?;
    let candidate = manifest
        .parsed_version()
        .ok_or_else(|| UpdateError::MalformedVersion(manifest.version.clone()))?;
    if !candidate.is_newer_than(current) {
        return Ok(UpdateStatus::UpToDate);
    }
    let tag_base = join_url(download_base_url, &manifest.tag);
    let sums = fetch_small(
        config,
        &join_url(&tag_base, SHA256SUMS_NAME),
        MAX_SUMS_BYTES,
        UPDATE_FETCH_TIMEOUT,
    )?;
    let signature = fetch_small(
        config,
        &join_url(&tag_base, SHA256SUMS_SIG_NAME),
        MAX_SIGNATURE_BYTES,
        UPDATE_FETCH_TIMEOUT,
    )?;
    verified_update_from_bytes(
        &sums,
        &signature,
        &release_json,
        trusted_keys,
        current_version,
    )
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
    let status = check_for_update(
        RELEASE_API_URL,
        RELEASE_DOWNLOAD_BASE_URL,
        current_version,
        &keys,
        config,
    )?;
    if let UpdateStatus::Available(update) = &status
        && !update
            .manifest
            .release_url
            .starts_with(PRODUCTION_RELEASE_PAGE_PREFIX)
    {
        return Err(invalid_release_json(
            "html_url is not the production release page",
        ));
    }
    Ok(status)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::signing::RELEASE_SIGNATURE_NAMESPACE;
    use crate::signing::parse_trusted_keys;
    use crate::signing::test_support::{key_line, sign_sshsig};

    fn release_json(version: &str, notes: &str) -> Vec<u8> {
        format!(
            "{{\"tag_name\":\"v{version}\",\"html_url\":\"https://github.com/AiraCometes/umayado/releases/tag/v{version}\",\"published_at\":\"2026-01-01T00:00:00Z\",\"body\":\"{}\",\"draft\":false,\"prerelease\":false}}",
            notes.replace('\n', "\\n")
        )
        .into_bytes()
    }

    fn sums_for(zip_body: &[u8]) -> Vec<u8> {
        format!("{} *umayado-windows-x64.zip\n", sha256_hex(zip_body)).into_bytes()
    }

    fn release_fixture(seed: u8, version: &str) -> (Vec<u8>, Vec<u8>, Vec<u8>, String) {
        let (signing, line) = key_line(seed);
        let release = release_json(version, "変更点\n- 修正");
        let sums = sums_for(b"zip-bytes");
        let signature = sign_sshsig(&signing, RELEASE_SIGNATURE_NAMESPACE, "sha512", &sums);
        (sums, signature, release, line)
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
            "{}  SHA256SUMS\n{} *umayado-windows-x64.zip\n\n",
            "a".repeat(64),
            "B".repeat(64)
        ))
        .unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].name, "SHA256SUMS");
        assert_eq!(entries[1].sha256, "b".repeat(64));
        for bad in [
            "short  SHA256SUMS",
            &format!("{} SHA256SUMS", "a".repeat(64)),
            &format!("{}  ", "z".repeat(64)),
            &format!("{}  SHA256SUMS", "🕴".repeat(16)),
        ] {
            assert!(matches!(
                parse_sha256sums(bad),
                Err(UpdateError::InvalidSums(_))
            ));
        }
    }

    #[test]
    fn verified_release_requires_signature_listed_zip_and_newer_version() {
        let (signing, line) = key_line(7);
        let keys = parse_trusted_keys(&line).unwrap();
        let release = release_json("0.2.0", "説明");
        let sums = sums_for(b"zip");
        let sig = sign_sshsig(&signing, RELEASE_SIGNATURE_NAMESPACE, "sha512", &sums);
        let status = verified_update_from_bytes(&sums, &sig, &release, &keys, "0.1.0").unwrap();
        assert!(matches!(status, UpdateStatus::Available(_)));
        if let UpdateStatus::Available(update) = status {
            assert_eq!(update.manifest.version, "0.2.0");
            assert_eq!(update.manifest.tag, "v0.2.0");
            assert_eq!(update.manifest.notes, "説明");
            assert_eq!(update.zip_sha256, sha256_hex(b"zip"));
        }

        assert_eq!(
            verified_update_from_bytes(&sums, &sig, &release, &keys, "0.2.0").unwrap(),
            UpdateStatus::UpToDate
        );
        assert_eq!(
            verified_update_from_bytes(&sums, &sig, &release, &keys, "0.3.0").unwrap(),
            UpdateStatus::UpToDate
        );

        let mut tampered = sums.clone();
        tampered.push(b'#');
        assert!(matches!(
            verified_update_from_bytes(&tampered, &sig, &release, &keys, "0.1.0"),
            Err(UpdateError::InvalidSignature)
        ));
        let (other, other_line) = key_line(8);
        let other_sig = sign_sshsig(&other, RELEASE_SIGNATURE_NAMESPACE, "sha512", &sums);
        assert!(matches!(
            verified_update_from_bytes(&sums, &other_sig, &release, &keys, "0.1.0"),
            Err(UpdateError::InvalidSignature)
        ));
        let other_keys = parse_trusted_keys(&other_line).unwrap();
        assert!(matches!(
            verified_update_from_bytes(&sums, &sig, &release, &other_keys, "0.1.0"),
            Err(UpdateError::InvalidSignature)
        ));

        let missing_zip =
            b"0000000000000000000000000000000000000000000000000000000000000000  other.txt\n"
                .to_vec();
        let sig_missing = sign_sshsig(
            &signing,
            RELEASE_SIGNATURE_NAMESPACE,
            "sha512",
            &missing_zip,
        );
        assert!(matches!(
            verified_update_from_bytes(&missing_zip, &sig_missing, &release, &keys, "0.1.0"),
            Err(UpdateError::MissingChecksum { .. })
        ));
    }

    #[test]
    fn empty_keys_bad_signature_and_wrong_asset_fail_closed() {
        let (signing, line) = key_line(9);
        let keys = parse_trusted_keys(&line).unwrap();
        let release = release_json("0.2.0", "");
        let sums = sums_for(b"zip");
        let sig = sign_sshsig(&signing, RELEASE_SIGNATURE_NAMESPACE, "sha512", &sums);
        let empty = parse_trusted_keys("# no keys\n").unwrap();
        assert!(matches!(
            verified_update_from_bytes(&sums, &sig, &release, &empty, "0.1.0"),
            Err(UpdateError::NoTrustedKeys)
        ));
        assert!(matches!(
            verified_update_from_bytes(&sums, b"not armor", &release, &keys, "0.1.0"),
            Err(UpdateError::InvalidSignatureFormat(_))
        ));
        let other_asset_sums =
            b"0000000000000000000000000000000000000000000000000000000000000000  other.zip\n"
                .to_vec();
        let other_asset_sig = sign_sshsig(
            &signing,
            RELEASE_SIGNATURE_NAMESPACE,
            "sha512",
            &other_asset_sums,
        );
        assert!(matches!(
            verified_update_from_bytes(
                &other_asset_sums,
                &other_asset_sig,
                &release,
                &keys,
                "0.1.0"
            ),
            Err(UpdateError::MissingChecksum { .. })
        ));
    }

    #[test]
    fn github_release_json_validates_tag_flags_body_and_https_url() {
        let manifest = parse_github_release_json(&release_json("0.2.0", "a\nb")).unwrap();
        assert_eq!(manifest.version, "0.2.0");
        assert_eq!(manifest.tag, "v0.2.0");
        assert_eq!(manifest.notes, "a\nb");

        let null_body = br#"{"tag_name":"v0.2.0","html_url":"https://github.com/AiraCometes/umayado/releases/tag/v0.2.0","published_at":"2026-01-01T00:00:00Z","body":null,"draft":false,"prerelease":false}"#;
        assert_eq!(parse_github_release_json(null_body).unwrap().notes, "");
        let missing_body = br#"{"tag_name":"v0.2.0","html_url":"https://github.com/AiraCometes/umayado/releases/tag/v0.2.0","published_at":"2026-01-01T00:00:00Z"}"#;
        assert_eq!(parse_github_release_json(missing_body).unwrap().notes, "");
        for bad in [
            "{}",
            "[]",
            r#"{"tag_name":"v0.2.0","html_url":"https://e.test","published_at":"p","draft":true}"#,
            r#"{"tag_name":"v0.2.0","html_url":"https://e.test","published_at":"p","prerelease":true}"#,
            r#"{"tag_name":"0.2.0","html_url":"https://e.test","published_at":"p"}"#,
            r#"{"tag_name":"vbad","html_url":"https://e.test","published_at":"p"}"#,
            r#"{"tag_name":"v0.2.0","html_url":"http://e.test","published_at":"p"}"#,
            r#"{"tag_name":"v0.2.0","html_url":"https://e.test","published_at":""}"#,
            r#"{"tag_name":"v0.2.0","html_url":"https://e.test","published_at":"p","body":42}"#,
        ] {
            assert!(parse_github_release_json(bad.as_bytes()).is_err(), "{bad}");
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
            let _ = parse_github_release_json(&bytes);
            let _ = Version::parse(&text);
            if let Ok(keys) = embedded_trusted_keys() {
                let _ = keys.verify(&bytes, &bytes);
            }
        }

        #[test]
        fn tampering_signed_sums_is_rejected(
            seed: u8,
            suffix in proptest::collection::vec(proptest::prelude::any::<u8>(), 1..16)
        ) {
            let (sums, signature, release, line) = release_fixture(seed, "0.9.0");
            let keys = parse_trusted_keys(&line).unwrap();
            proptest::prop_assert!(
                verified_update_from_bytes(&sums, &signature, &release, &keys, "0.1.0").is_ok()
            );
            let mut tampered = sums.clone();
            tampered.extend_from_slice(&suffix);
            proptest::prop_assert!(matches!(
                verified_update_from_bytes(&tampered, &signature, &release, &keys, "0.1.0"),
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

        fn start_server(
            files: Vec<(String, Vec<u8>)>,
        ) -> (String, Arc<AtomicBool>, thread::JoinHandle<()>) {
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
                                .find(|(name, _)| name == path)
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
            (format!("http://127.0.0.1:{port}"), stop, handle)
        }

        let (sums, signature, release, line) = release_fixture(11, "0.2.0");
        let keys = parse_trusted_keys(&line).unwrap();
        let files = vec![
            ("/releases/latest".to_owned(), release.clone()),
            ("/v0.2.0/SHA256SUMS".to_owned(), sums),
            ("/v0.2.0/SHA256SUMS.sig".to_owned(), signature),
        ];
        let (base, stop, handle) = start_server(files);
        let status = check_for_update(
            &format!("{base}/releases/latest"),
            &base,
            "0.1.0",
            &keys,
            &TransportConfig::allow_http_for_test(),
        )
        .unwrap();
        assert!(matches!(status, UpdateStatus::Available(_)));
        stop.store(true, Ordering::Relaxed);
        handle.join().unwrap();

        // Up-to-date releases return before fetching SHA256SUMS, so a server
        // that serves only the release JSON must still succeed.
        let (base, stop, handle) = start_server(vec![("/releases/latest".to_owned(), release)]);
        let status = check_for_update(
            &format!("{base}/releases/latest"),
            &base,
            "0.2.0",
            &keys,
            &TransportConfig::allow_http_for_test(),
        )
        .unwrap();
        assert_eq!(status, UpdateStatus::UpToDate);
        stop.store(true, Ordering::Relaxed);
        handle.join().unwrap();
    }
}
