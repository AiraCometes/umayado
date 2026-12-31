//! Verifies a downloaded `.part`, then atomically installs it with its sidecar.

use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};

use crate::catalog::CatalogModel;
use crate::transport::{TransportConfig, TransportError, download_to_part};

/// What is already on disk for a catalog model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelState {
    Missing,
    Partial { downloaded: u64 },
    Installed,
}

/// Checks the content-addressed target and the `.part` file without hashing.
#[must_use]
pub fn model_state(model: &CatalogModel, models_folder: &Path) -> ModelState {
    let target = model.target_path(models_folder);
    if fs::metadata(&target)
        .is_ok_and(|metadata| metadata.is_file() && metadata.len() == model.size)
    {
        return ModelState::Installed;
    }
    let part = model.part_path(models_folder);
    match fs::metadata(&part) {
        Ok(metadata)
            if metadata.is_file() && metadata.len() > 0 && metadata.len() <= model.size =>
        {
            ModelState::Partial {
                downloaded: metadata.len(),
            }
        }
        _ => ModelState::Missing,
    }
}

/// A verified model placed under its content-addressed path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DownloadedModel {
    pub path: PathBuf,
    pub sidecar: PathBuf,
}

/// Whether this call downloaded the file or found a complete copy already.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstallOutcome {
    AlreadyInstalled,
    Downloaded(DownloadedModel),
}

/// Why a model could not be installed.
#[derive(Debug)]
pub enum DownloadError {
    Transport(TransportError),
    SizeMismatch { expected: u64, actual: u64 },
    HashMismatch { expected: String, actual: String },
    Io(io::Error),
}

impl std::fmt::Display for DownloadError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Transport(error) => write!(formatter, "{error}"),
            Self::SizeMismatch { expected, actual } => {
                write!(
                    formatter,
                    "ファイルの大きさが一致しません（期待 {expected}、実際 {actual}）"
                )
            }
            Self::HashMismatch { expected, actual } => write!(
                formatter,
                "SHA-256 が一致しません（期待 {expected}、実際 {actual}）"
            ),
            Self::Io(error) => write!(formatter, "ファイルを書き込めません: {error}"),
        }
    }
}

impl std::error::Error for DownloadError {}

impl DownloadError {
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        matches!(self, Self::Transport(TransportError::Cancelled))
    }
}

impl From<TransportError> for DownloadError {
    fn from(error: TransportError) -> Self {
        Self::Transport(error)
    }
}

impl From<io::Error> for DownloadError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// Ensures the sidecar next to a complete target exists.
///
/// # Errors
///
/// Returns file errors.
pub fn ensure_sidecar(model: &CatalogModel, models_folder: &Path) -> Result<PathBuf, io::Error> {
    let sidecar = model.sidecar_path(models_folder);
    if sidecar.is_file() {
        return Ok(sidecar);
    }
    if let Some(parent) = sidecar.parent() {
        fs::create_dir_all(parent)?;
    }
    write_atomic(&sidecar, &sidecar_json(model))?;
    Ok(sidecar)
}

/// Downloads, verifies and atomically installs `model` under `models_folder`.
///
/// `on_progress` receives the current `.part` byte count at most every poll
/// interval. A cancelled or failed download keeps `.part` so the next call can
/// resume; a size or SHA-256 mismatch deletes `.part`.
///
/// # Errors
///
/// Returns transport, verification or file errors.
pub fn fetch_model(
    model: &CatalogModel,
    models_folder: &Path,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(u64),
) -> Result<InstallOutcome, DownloadError> {
    fetch_model_with(
        model,
        models_folder,
        &TransportConfig::default(),
        cancel,
        on_progress,
    )
}

/// [`fetch_model`] with an explicit transport configuration.
///
/// # Errors
///
/// Returns transport, verification or file errors.
pub fn fetch_model_with(
    model: &CatalogModel,
    models_folder: &Path,
    config: &TransportConfig,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(u64),
) -> Result<InstallOutcome, DownloadError> {
    let url = model.download_url();
    fetch_from(model, models_folder, &url, config, cancel, on_progress)
}

fn fetch_from(
    model: &CatalogModel,
    models_folder: &Path,
    url: &str,
    config: &TransportConfig,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(u64),
) -> Result<InstallOutcome, DownloadError> {
    let target = model.target_path(models_folder);
    if fs::metadata(&target)
        .is_ok_and(|metadata| metadata.is_file() && metadata.len() == model.size)
    {
        ensure_sidecar(model, models_folder)?;
        return Ok(InstallOutcome::AlreadyInstalled);
    }
    let part = model.part_path(models_folder);
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    if fs::metadata(&part).is_ok_and(|metadata| metadata.len() > model.size) {
        fs::remove_file(&part)?;
    }
    if cancel.load(Ordering::Relaxed) {
        return Err(DownloadError::Transport(TransportError::Cancelled));
    }
    let downloaded = download_to_part(config, url, &part, cancel, on_progress)?;
    if downloaded != model.size {
        let _ = fs::remove_file(&part);
        return Err(DownloadError::SizeMismatch {
            expected: model.size,
            actual: downloaded,
        });
    }
    let actual = match hash_file(&part) {
        Ok(actual) => actual,
        Err(error) => {
            let _ = fs::remove_file(&part);
            return Err(DownloadError::Io(error));
        }
    };
    if !actual.eq_ignore_ascii_case(model.sha256) {
        let _ = fs::remove_file(&part);
        return Err(DownloadError::HashMismatch {
            expected: model.sha256.to_owned(),
            actual,
        });
    }
    if target.exists() {
        let _ = fs::remove_file(&target);
    }
    fs::rename(&part, &target)?;
    let sidecar = ensure_sidecar(model, models_folder)?;
    Ok(InstallOutcome::Downloaded(DownloadedModel {
        path: target,
        sidecar,
    }))
}

fn hash_file(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut hash = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        match file.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => hash.update(&buffer[..count]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
    let digest: [u8; 32] = hash.finalize().into();
    let mut text = String::with_capacity(64);
    for byte in digest {
        let _ = write!(&mut text, "{byte:02x}");
    }
    Ok(text)
}

fn json_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if ch.is_control() => {
                let _ = write!(&mut out, "\\u{:04x}", ch as u32);
            }
            ch => out.push(ch),
        }
    }
    out.push('"');
    out
}

fn sidecar_json(model: &CatalogModel) -> String {
    let id = format!("{}/{}", model.repository, model.file);
    format!(
        concat!(
            "{{\n",
            "  \"schema\": 1,\n",
            "  \"id\": {},\n",
            "  \"runtime\": \"speech-cpp\",\n",
            "  \"format\": \"gguf\",\n",
            "  \"source\": {},\n",
            "  \"license\": {},\n",
            "  \"provenance\": {{\n",
            "    \"repository\": {},\n",
            "    \"revision\": {},\n",
            "    \"file\": {},\n",
            "    \"size\": {},\n",
            "    \"sha256\": {},\n",
            "    \"url\": {},\n",
            "    \"upstream\": {}\n",
            "  }}\n",
            "}}\n"
        ),
        json_escape(&id),
        json_escape(model.upstream),
        json_escape(model.license),
        json_escape(model.repository),
        json_escape(model.revision),
        json_escape(model.file),
        model.size,
        json_escape(model.sha256),
        json_escape(&model.download_url()),
        json_escape(model.upstream),
    )
}

fn temp_sibling(path: &Path) -> PathBuf {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos());
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| String::from("sidecar"));
    path.with_file_name(format!(".{name}.tmp-{}-{nonce}", std::process::id()))
}

fn write_atomic(path: &Path, text: &str) -> io::Result<()> {
    let temp = temp_sibling(path);
    fs::write(&temp, text)?;
    match fs::rename(&temp, path) {
        Ok(()) => Ok(()),
        Err(error) => {
            let _ = fs::remove_file(&temp);
            Err(error)
        }
    }
}

#[cfg(test)]
mod pure_tests {
    use super::*;

    #[test]
    fn json_escape_quotes_special_characters() {
        assert_eq!(json_escape("plain"), "\"plain\"");
        assert_eq!(json_escape("a\"b\\c"), "\"a\\\"b\\\\c\"");
        assert_eq!(json_escape("line\nbreak\ttab"), "\"line\\nbreak\\ttab\"");
        assert_eq!(json_escape("\u{0001}"), "\"\\u0001\"");
    }

    #[test]
    fn sidecar_json_carries_the_schema_and_provenance() {
        let model = CatalogModel {
            slug: "test",
            label: "Test",
            file: "test.gguf",
            repository: "owner/repo",
            revision: "0123456789abcdef0123456789abcdef01234567",
            size: 42,
            sha256: "0000000000000000000000000000000000000000000000000000000000000000",
            license: "MIT",
            upstream: "https://example.test/upstream",
            task: crate::catalog::ModelTask::Recognition,
            required: false,
        };
        let json = sidecar_json(&model);
        assert!(json.contains("\"schema\": 1"));
        assert!(json.contains("\"id\": \"owner/repo/test.gguf\""));
        assert!(json.contains("\"size\": 42"));
        assert!(json.contains("https://huggingface.co/owner/repo/resolve/0123456789abcdef0123456789abcdef01234567/test.gguf"));
    }
}

#[cfg(test)]
#[cfg(not(miri))]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    use std::thread;
    use std::time::Duration;

    use tempfile::TempDir;
    use umayado_models::Catalog;

    use super::*;
    use crate::catalog::{ModelTask, PINNED_MODELS};

    fn fixture_gguf() -> Vec<u8> {
        let mut bytes = b"GGUF\x03\0\0\0".to_vec();
        bytes.extend(0_u64.to_le_bytes());
        bytes.extend(7_u64.to_le_bytes());
        for (key, value) in [
            ("general.organization", "org"),
            ("general.name", "test"),
            ("general.version", "v1"),
            ("speech.task", "recognition"),
            ("general.license", "MIT"),
            ("general.source.url", "https://example.test/header"),
            (
                "general.source.repo_url",
                "https://example.test/header-repo",
            ),
        ] {
            bytes.extend((key.len() as u64).to_le_bytes());
            bytes.extend(key.as_bytes());
            bytes.extend(8_u32.to_le_bytes());
            bytes.extend((value.len() as u64).to_le_bytes());
            bytes.extend(value.as_bytes());
        }
        bytes.resize(65_536, 0x5a);
        bytes
    }

    fn test_model(body: &[u8]) -> (CatalogModel, String) {
        let digest = {
            let mut hash = Sha256::new();
            hash.update(body);
            let bytes: [u8; 32] = hash.finalize().into();
            let mut text = String::new();
            for byte in bytes {
                let _ = write!(&mut text, "{byte:02x}");
            }
            text
        };
        let model = CatalogModel {
            slug: "test",
            label: "Test",
            file: "test.gguf",
            repository: "test-owner/test-repo",
            revision: "0123456789abcdef0123456789abcdef01234567",
            size: body.len() as u64,
            sha256: Box::leak(digest.clone().into_boxed_str()),
            license: "MIT",
            upstream: "https://example.test/upstream",
            task: ModelTask::Recognition,
            required: true,
        };
        (model, digest)
    }

    struct Server {
        port: u16,
        stop: Arc<AtomicBool>,
        handle: Option<thread::JoinHandle<()>>,
    }

    impl Server {
        fn start<F>(handler: F) -> Self
        where
            F: Fn(&str, Vec<(String, String)>, &mut dyn Write) + Send + 'static,
        {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            listener.set_nonblocking(true).unwrap();
            let stop = Arc::new(AtomicBool::new(false));
            let stop_thread = Arc::clone(&stop);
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
                            let mut lines = request.lines();
                            let line = lines.next().unwrap_or_default().to_owned();
                            let headers = lines
                                .filter_map(|line| line.split_once(':'))
                                .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_owned()))
                                .collect::<Vec<_>>();
                            handler(&line, headers, &mut stream);
                            let _ = stream.flush();
                            let _ = stream.shutdown(std::net::Shutdown::Both);
                        }
                        Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(5));
                        }
                        Err(_) => break,
                    }
                }
            });
            Self {
                port,
                stop,
                handle: Some(handle),
            }
        }

        fn url(&self) -> String {
            format!("http://127.0.0.1:{}/test.gguf", self.port)
        }
    }

    impl Drop for Server {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }
    }

    fn header(headers: &[(String, String)], name: &str) -> Option<String> {
        headers
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.clone())
    }

    fn serve_range(
        line: &str,
        headers: Vec<(String, String)>,
        stream: &mut dyn Write,
        body: &[u8],
        slow: Option<Duration>,
    ) {
        if !line.starts_with("GET ") {
            return;
        }
        if let Some(range) = header(&headers, "range") {
            let start = range
                .strip_prefix("bytes=")
                .and_then(|value| value.strip_suffix('-'))
                .and_then(|value| value.parse::<usize>().ok())
                .unwrap_or(0);
            if start < body.len() {
                let slice = &body[start..];
                let status = format!(
                    "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {start}-{}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len() - 1,
                    body.len(),
                    slice.len()
                );
                let _ = stream.write_all(status.as_bytes());
                write_body(stream, slice, slow);
                return;
            }
            let _ = stream.write_all(
                format!(
                    "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    body.len()
                )
                .as_bytes(),
            );
            return;
        }
        let status = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all(status.as_bytes());
        write_body(stream, body, slow);
    }

    fn write_body(stream: &mut dyn Write, body: &[u8], slow: Option<Duration>) {
        if let Some(delay) = slow {
            for chunk in body.chunks(512) {
                if stream.write_all(chunk).is_err() {
                    return;
                }
                let _ = stream.flush();
                thread::sleep(delay);
            }
        } else {
            let _ = stream.write_all(body);
        }
    }

    fn temp() -> TempDir {
        tempfile::tempdir().unwrap()
    }

    #[test]
    fn a_200_download_installs_and_writes_the_schema_one_sidecar() {
        let body = fixture_gguf();
        let (model, digest) = test_model(&body);
        let served: Arc<Vec<u8>> = Arc::new(body);
        let served_thread = Arc::clone(&served);
        let server = Server::start(move |line, headers, stream| {
            serve_range(line, headers, stream, &served_thread, None);
        });
        let dir = temp();
        let server_url = server.url();
        let outcome = fetch_from(
            &model,
            dir.path(),
            &server_url,
            &TransportConfig::allow_http_for_test(),
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .unwrap();
        assert!(matches!(outcome, InstallOutcome::Downloaded(_)));
        assert_eq!(fs::read(model.target_path(dir.path())).unwrap(), *served);
        assert!(!model.part_path(dir.path()).exists());
        let sidecar_path = model.sidecar_path(dir.path());
        let sidecar = fs::read_to_string(&sidecar_path).unwrap();
        assert!(sidecar.contains("\"schema\": 1"));
        assert!(sidecar.contains("\"runtime\": \"speech-cpp\""));
        assert!(sidecar.contains("\"format\": \"gguf\""));
        assert!(sidecar.contains("\"license\": \"MIT\""));
        assert!(sidecar.contains("https://example.test/upstream"));
        assert!(sidecar.contains(&digest));
        assert!(sidecar.contains("\"provenance\""));
        let leftovers: Vec<_> = fs::read_dir(sidecar_path.parent().unwrap())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().contains(".tmp-"))
            .collect();
        assert!(leftovers.is_empty());
        assert_eq!(model_state(&model, dir.path()), ModelState::Installed);
    }

    #[test]
    fn a_206_resume_verifies_and_leaves_no_part() {
        let body = fixture_gguf();
        let (model, _) = test_model(&body);
        let served: Arc<Vec<u8>> = Arc::new(body);
        let served_thread = Arc::clone(&served);
        let server = Server::start(move |line, headers, stream| {
            serve_range(line, headers, stream, &served_thread, None);
        });
        let dir = temp();
        let part = model.part_path(dir.path());
        fs::create_dir_all(part.parent().unwrap()).unwrap();
        fs::write(&part, &served[..12]).unwrap();
        assert_eq!(
            model_state(&model, dir.path()),
            ModelState::Partial { downloaded: 12 }
        );
        let server_url = server.url();
        fetch_from(
            &model,
            dir.path(),
            &server_url,
            &TransportConfig::allow_http_for_test(),
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(fs::read(model.target_path(dir.path())).unwrap(), *served);
        assert!(!part.exists());
        assert!(model.sidecar_path(dir.path()).is_file());
    }

    #[test]
    fn a_sha256_mismatch_deletes_the_part() {
        let body = fixture_gguf();
        let (model, _) = test_model(&body);
        let wrong = CatalogModel {
            sha256: "0000000000000000000000000000000000000000000000000000000000000000",
            ..model
        };
        let served: Arc<Vec<u8>> = Arc::new(body);
        let served_thread = Arc::clone(&served);
        let server = Server::start(move |line, headers, stream| {
            serve_range(line, headers, stream, &served_thread, None);
        });
        let dir = temp();
        let server_url = server.url();
        let error = fetch_from(
            &wrong,
            dir.path(),
            &server_url,
            &TransportConfig::allow_http_for_test(),
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .expect_err("hash mismatch must be refused");
        assert!(matches!(error, DownloadError::HashMismatch { .. }));
        assert!(!wrong.part_path(dir.path()).exists());
        assert!(!wrong.target_path(dir.path()).exists());
    }

    #[test]
    fn a_size_mismatch_deletes_the_part() {
        let body = fixture_gguf();
        let (model, _) = test_model(&body);
        let wrong = CatalogModel {
            size: model.size + 1,
            ..model
        };
        let served: Arc<Vec<u8>> = Arc::new(body);
        let served_thread = Arc::clone(&served);
        let server = Server::start(move |line, headers, stream| {
            serve_range(line, headers, stream, &served_thread, None);
        });
        let dir = temp();
        let server_url = server.url();
        let error = fetch_from(
            &wrong,
            dir.path(),
            &server_url,
            &TransportConfig::allow_http_for_test(),
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .expect_err("size mismatch must be refused");
        assert!(matches!(error, DownloadError::SizeMismatch { .. }));
        assert!(!wrong.part_path(dir.path()).exists());
        assert!(!wrong.target_path(dir.path()).exists());
    }

    #[test]
    fn cancellation_keeps_the_part_and_a_later_resume_verifies() {
        let body = fixture_gguf();
        let (model, _) = test_model(&body);
        let served: Arc<Vec<u8>> = Arc::new(body);
        let served_thread = Arc::clone(&served);
        let server = Server::start(move |line, headers, stream| {
            serve_range(
                line,
                headers,
                stream,
                &served_thread,
                Some(Duration::from_millis(8)),
            );
        });
        let dir = temp();
        let part = model.part_path(dir.path());
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_thread = Arc::clone(&cancel);
        let part_thread = part.clone();
        let flagger = thread::spawn(move || {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while fs::metadata(&part_thread).map_or(0, |m| m.len()) == 0
                && std::time::Instant::now() < deadline
            {
                thread::sleep(Duration::from_millis(5));
            }
            cancel_thread.store(true, Ordering::Relaxed);
        });
        let server_url = server.url();
        let result = fetch_from(
            &model,
            dir.path(),
            &server_url,
            &TransportConfig::allow_http_for_test(),
            &cancel,
            &mut |_| {},
        );
        flagger.join().unwrap();
        assert!(matches!(
            result,
            Err(DownloadError::Transport(TransportError::Cancelled))
        ));
        let partial = fs::metadata(&part).unwrap().len();
        assert!(partial > 0 && partial < model.size);
        assert_eq!(
            model_state(&model, dir.path()),
            ModelState::Partial {
                downloaded: partial
            }
        );
        fetch_from(
            &model,
            dir.path(),
            &server_url,
            &TransportConfig::allow_http_for_test(),
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(fs::read(model.target_path(dir.path())).unwrap(), *served);
        assert!(!part.exists());
        assert!(model.sidecar_path(dir.path()).is_file());
    }

    #[test]
    fn catalog_scan_reads_the_downloaded_sidecar() {
        let body = fixture_gguf();
        let (model, digest) = test_model(&body);
        let served: Arc<Vec<u8>> = Arc::new(body);
        let served_thread = Arc::clone(&served);
        let server = Server::start(move |line, headers, stream| {
            serve_range(line, headers, stream, &served_thread, None);
        });
        let dir = temp();
        let server_url = server.url();
        fetch_from(
            &model,
            dir.path(),
            &server_url,
            &TransportConfig::allow_http_for_test(),
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .unwrap();
        let catalog = Catalog::scan(dir.path()).unwrap();
        assert_eq!(catalog.models.len(), 1);
        let entry = &catalog.models[0];
        let attribution = entry.attribution();
        assert_eq!(attribution.license.as_deref(), Some("MIT"));
        assert_eq!(
            attribution.source_url.as_deref(),
            Some("https://example.test/upstream")
        );
        assert_eq!(
            attribution.repo_url.as_deref(),
            Some("https://example.test/header-repo")
        );
        assert_eq!(attribution.runtime, "speech-cpp");
        assert_eq!(attribution.format, "gguf");
        let raw = fs::read_to_string(model.sidecar_path(dir.path())).unwrap();
        assert!(raw.contains("test-owner/test-repo/test.gguf"));
        assert!(raw.contains(&digest));
        assert!(entry.id().contains("test"));
    }

    #[test]
    fn catalog_scan_keeps_the_downloaded_sidecar_bound_when_a_sibling_gguf_exists() {
        let body = fixture_gguf();
        let (model, _) = test_model(&body);
        let served: Arc<Vec<u8>> = Arc::new(body);
        let served_thread = Arc::clone(&served);
        let server = Server::start(move |line, headers, stream| {
            serve_range(line, headers, stream, &served_thread, None);
        });
        let dir = temp();
        let server_url = server.url();
        fetch_from(
            &model,
            dir.path(),
            &server_url,
            &TransportConfig::allow_http_for_test(),
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .unwrap();
        let target = model.target_path(dir.path());
        let sibling = target.with_file_name("other.gguf");
        fs::write(&sibling, fixture_gguf()).unwrap();
        let catalog = Catalog::scan(dir.path()).unwrap();
        assert_eq!(catalog.models.len(), 2);
        let downloaded = catalog
            .models
            .iter()
            .find(|entry| entry.path() == target)
            .unwrap();
        let attribution = downloaded.attribution();
        assert_eq!(attribution.license.as_deref(), Some("MIT"));
        assert_eq!(
            attribution.source_url.as_deref(),
            Some("https://example.test/upstream")
        );
        assert_eq!(attribution.runtime, "speech-cpp");
        assert_eq!(attribution.format, "gguf");
        let other = catalog
            .models
            .iter()
            .find(|entry| entry.path() == sibling)
            .unwrap();
        let other_attribution = other.attribution();
        assert_eq!(
            other_attribution.source_url.as_deref(),
            Some("https://example.test/header")
        );
        assert_eq!(other_attribution.runtime, "speech-cpp");
        assert_eq!(other_attribution.format, "gguf");
    }

    #[test]
    fn catalog_entries_target_the_content_addressed_layout() {
        let dir = temp();
        for model in PINNED_MODELS {
            assert_eq!(model_state(model, dir.path()), ModelState::Missing);
            assert!(
                model
                    .sidecar_path(dir.path())
                    .ends_with(format!("{}.json", model.sha256))
            );
        }
    }
}
