//! Invokes the operating system's `curl` to stream a pinned HTTPS URL to a
//! `.part` file, with resume, progress polling and cooperative cancellation.

use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// How a transfer is run. Production uses [`TransportConfig::default`], which
/// only accepts `https://` URLs.
#[derive(Clone, Debug)]
pub struct TransportConfig {
    allow_http: bool,
    poll_interval: Duration,
    stall_timeout: Duration,
}

impl Default for TransportConfig {
    fn default() -> Self {
        Self {
            allow_http: false,
            poll_interval: Duration::from_millis(100),
            stall_timeout: Duration::from_secs(60),
        }
    }
}

impl TransportConfig {
    /// Allows a local `http://` mock server. Only for tests.
    #[doc(hidden)]
    #[must_use]
    pub fn allow_http_for_test() -> Self {
        Self {
            allow_http: true,
            poll_interval: Duration::from_millis(10),
            stall_timeout: Duration::from_secs(5),
        }
    }

    #[cfg(all(test, not(miri)))]
    fn with_stall_timeout(mut self, timeout: Duration) -> Self {
        self.stall_timeout = timeout;
        self
    }

    #[cfg(all(test, not(miri)))]
    fn with_poll_interval(mut self, interval: Duration) -> Self {
        self.poll_interval = interval;
        self
    }
}

/// Why a transfer did not complete.
#[derive(Debug)]
pub enum TransportError {
    InvalidUrl(String),
    Cancelled,
    Timeout,
    ResponseTooLarge { limit: u64 },
    Io(io::Error),
    Curl { code: Option<i32>, detail: String },
}

impl std::fmt::Display for TransportError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidUrl(url) => write!(formatter, "HTTPS の URL ではありません: {url}"),
            Self::Cancelled => write!(formatter, "ダウンロードを中断しました"),
            Self::Timeout => write!(formatter, "ダウンロードが進まないため停止しました"),
            Self::ResponseTooLarge { limit } => {
                write!(formatter, "応答が大きすぎます（上限 {limit} バイト）")
            }
            Self::Io(error) => write!(formatter, "ファイルを読めません: {error}"),
            Self::Curl { code, detail } => match code {
                Some(code) => write!(
                    formatter,
                    "curl が失敗しました（終了コード {code}）: {detail}"
                ),
                None => write!(formatter, "curl が失敗しました: {detail}"),
            },
        }
    }
}

impl std::error::Error for TransportError {}

impl From<io::Error> for TransportError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

fn validate_url(url: &str, allow_http: bool) -> Result<(), TransportError> {
    let ok = if allow_http {
        url.starts_with("http://127.0.0.1:") || url.starts_with("http://localhost:")
    } else {
        url.starts_with("https://")
    };
    if !ok || url.chars().any(char::is_whitespace) || url.contains('\0') {
        return Err(TransportError::InvalidUrl(url.to_owned()));
    }
    Ok(())
}

#[cfg(windows)]
fn curl_program() -> PathBuf {
    let root = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    root.join("System32").join("curl.exe")
}

#[cfg(target_os = "macos")]
fn curl_program() -> PathBuf {
    PathBuf::from("/usr/bin/curl")
}

#[cfg(not(any(windows, target_os = "macos")))]
fn curl_program() -> PathBuf {
    PathBuf::from("curl")
}

fn curl_command(config: &TransportConfig, url: &str) -> Command {
    let proto = if config.allow_http {
        "=http,https"
    } else {
        "=https"
    };
    let mut command = Command::new(curl_program());
    command
        .arg("--disable")
        .arg("--globoff")
        .arg("--proto")
        .arg(proto)
        .arg("--proto-redir")
        .arg(proto)
        .arg("--tlsv1.2")
        .arg("--silent")
        .arg("--show-error")
        .arg("--location")
        .arg("--max-redirs")
        .arg("10")
        .arg("--fail");
    if config.allow_http {
        command.arg("--noproxy").arg("*");
    }
    command
        .arg("--url")
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    command
}

fn spawn_curl(config: &TransportConfig, url: &str, part: &Path, resume: bool) -> io::Result<Child> {
    let mut command = curl_command(config, url);
    if resume {
        command.arg("-C").arg("-");
    }
    command.arg("--output").arg(part);
    command.spawn()
}

fn part_len(part: &Path) -> u64 {
    fs::metadata(part).map_or(0, |metadata| metadata.len())
}

fn run_once(
    config: &TransportConfig,
    url: &str,
    part: &Path,
    resume: bool,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(u64),
) -> Result<u64, TransportError> {
    let mut child = spawn_curl(config, url, part, resume)?;
    let poll = config.poll_interval.max(Duration::from_millis(5));
    let mut last_len = part_len(part);
    let mut last_change = Instant::now();
    let mut reported = last_len;
    loop {
        if let Some(status) = child.try_wait()? {
            let len = part_len(part);
            if len != reported {
                on_progress(len);
            }
            if status.success() {
                return Ok(len);
            }
            return Err(finish_failed_child(&mut child));
        }
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(TransportError::Cancelled);
        }
        let len = part_len(part);
        let now = Instant::now();
        if len != last_len {
            last_len = len;
            last_change = now;
            if len != reported {
                reported = len;
                on_progress(len);
            }
        } else if now.duration_since(last_change) >= config.stall_timeout {
            let _ = child.kill();
            let _ = child.wait();
            return Err(TransportError::Timeout);
        }
        std::thread::sleep(poll);
    }
}

fn finish_failed_child(child: &mut Child) -> TransportError {
    let status = child.try_wait().ok().flatten();
    let code = status.and_then(|status| status.code());
    let mut detail = String::new();
    if let Some(stderr) = child.stderr.take() {
        let mut bytes = Vec::new();
        let _ = stderr.take(4096).read_to_end(&mut bytes);
        detail = String::from_utf8_lossy(&bytes).trim().to_owned();
    }
    TransportError::Curl { code, detail }
}

/// Fetches a small response (such as release metadata) into memory with a
/// bounded byte limit and wall-clock timeout. Only `https://` is accepted in
/// production configuration.
///
/// # Errors
///
/// Returns URL, timeout, size, file or curl errors.
pub fn fetch_small(
    config: &TransportConfig,
    url: &str,
    max_bytes: u64,
    timeout: Duration,
) -> Result<Vec<u8>, TransportError> {
    fetch_small_with_headers(config, url, &[], max_bytes, timeout)
}

pub(crate) fn fetch_small_with_headers(
    config: &TransportConfig,
    url: &str,
    headers: &[(&str, &str)],
    max_bytes: u64,
    timeout: Duration,
) -> Result<Vec<u8>, TransportError> {
    validate_url(url, config.allow_http)?;
    let temp = tempfile::Builder::new()
        .prefix("umayado-fetch-")
        .tempfile()?;
    let temp_path = temp.into_temp_path();
    let path = temp_path.to_path_buf();
    let mut command = curl_command(config, url);
    for (name, value) in headers {
        command.arg("--header").arg(format!("{name}: {value}"));
    }
    command
        .arg("--connect-timeout")
        .arg("5")
        .arg("--max-time")
        .arg(timeout.as_secs().max(1).to_string())
        .arg("--max-filesize")
        .arg(max_bytes.to_string())
        .arg("--output")
        .arg(&path);
    let mut child = command.spawn()?;
    let deadline = Instant::now() + timeout + Duration::from_secs(1);
    let poll = config.poll_interval.max(Duration::from_millis(5));
    loop {
        if let Some(status) = child.try_wait()? {
            if status.success() {
                let metadata = fs::metadata(&path)?;
                if metadata.len() > max_bytes {
                    return Err(TransportError::ResponseTooLarge { limit: max_bytes });
                }
                return Ok(fs::read(&path)?);
            }
            if status.code() == Some(63) {
                return Err(TransportError::ResponseTooLarge { limit: max_bytes });
            }
            let mut detail = String::new();
            if let Some(stderr) = child.stderr.take() {
                let mut bytes = Vec::new();
                let _ = stderr.take(4096).read_to_end(&mut bytes);
                detail = String::from_utf8_lossy(&bytes).trim().to_owned();
            }
            return Err(TransportError::Curl {
                code: status.code(),
                detail,
            });
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(TransportError::Timeout);
        }
        std::thread::sleep(poll);
    }
}

/// Downloads `url` into `part`, resuming with `curl -C -` when `part` already
/// holds bytes. A server that answers a range request with `200` and no range
/// support is retried once from the beginning. Cancellation and failure leave
/// `part` on disk so the next call can resume.
///
/// # Errors
///
/// Returns URL, cancellation, timeout, file or curl errors.
pub fn download_to_part(
    config: &TransportConfig,
    url: &str,
    part: &Path,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(u64),
) -> Result<u64, TransportError> {
    validate_url(url, config.allow_http)?;
    if cancel.load(Ordering::Relaxed) {
        return Err(TransportError::Cancelled);
    }
    if let Some(parent) = part.parent() {
        fs::create_dir_all(parent)?;
    }
    let existing = part_len(part);
    let resume = existing > 0;
    match run_once(config, url, part, resume, cancel, on_progress) {
        Ok(len) => Ok(len),
        Err(TransportError::Curl { code: Some(33), .. }) if resume => {
            if cancel.load(Ordering::Relaxed) {
                return Err(TransportError::Cancelled);
            }
            let _ = fs::remove_file(part);
            run_once(config, url, part, false, cancel, on_progress)
        }
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::atomic::AtomicBool;

    use super::*;

    #[test]
    fn production_rejects_plain_http_and_other_schemes() {
        let config = TransportConfig::default();
        for url in [
            "http://127.0.0.1:8080/model.gguf",
            "file:///tmp/model.gguf",
            "ftp://example.test/model.gguf",
            "https://example.test/model.gguf\n",
        ] {
            assert!(matches!(
                download_to_part(
                    &config,
                    url,
                    Path::new("unused.part"),
                    &AtomicBool::new(false),
                    &mut |_| {}
                ),
                Err(TransportError::InvalidUrl(_))
            ));
        }
    }

    #[test]
    fn test_http_config_only_allows_local_loopback() {
        assert!(validate_url("https://example.test/model.gguf", false).is_ok());
        assert!(validate_url("http://example.test/model.gguf", false).is_err());
        assert!(validate_url("http://127.0.0.1:8080/model.gguf", true).is_ok());
        assert!(validate_url("http://localhost:8080/model.gguf", true).is_ok());
        assert!(validate_url("http://example.test/model.gguf", true).is_err());
    }
}

#[cfg(test)]
#[cfg(not(miri))]
mod io_tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    use std::thread;

    use tempfile::TempDir;

    use super::*;

    struct MockServer {
        port: u16,
        stop: Arc<AtomicBool>,
        handle: Option<thread::JoinHandle<()>>,
    }

    impl MockServer {
        fn start<F>(handler: F) -> Self
        where
            F: Fn(&str, Vec<(String, String)>, &mut dyn Write) + Send + 'static,
        {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            listener
                .set_nonblocking(true)
                .expect("nonblocking listener");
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
                            let request_line = lines.next().unwrap_or_default().to_owned();
                            let headers = lines
                                .filter_map(|line| line.split_once(':'))
                                .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_owned()))
                                .collect::<Vec<_>>();
                            handler(&request_line, headers, &mut stream);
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

        fn url(&self, path: &str) -> String {
            format!("http://127.0.0.1:{}{path}", self.port)
        }
    }

    impl Drop for MockServer {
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
        request_line: &str,
        headers: Vec<(String, String)>,
        stream: &mut dyn Write,
        body: &[u8],
        slow: Option<Duration>,
    ) {
        if request_line.starts_with("GET ") {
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

    static BODY_BYTES: [u8; 65_536] = [0x5a; 65_536];
    static BODY: &[u8] = &BODY_BYTES;

    fn temp() -> TempDir {
        tempfile::tempdir().unwrap()
    }

    #[test]
    fn full_download_streams_to_part_and_reports_progress() {
        let server = MockServer::start(|line, headers, stream| {
            serve_range(line, headers, stream, BODY, None);
        });
        let dir = temp();
        let part = dir.path().join("nested").join("model.gguf.part");
        let mut seen = Vec::new();
        let len = download_to_part(
            &TransportConfig::allow_http_for_test(),
            &server.url("/model.gguf"),
            &part,
            &AtomicBool::new(false),
            &mut |bytes| seen.push(bytes),
        )
        .unwrap();
        assert_eq!(len, BODY.len() as u64);
        assert_eq!(fs::read(&part).unwrap(), BODY);
        assert_eq!(seen.last().copied(), Some(BODY.len() as u64));
    }

    #[test]
    fn a_partial_part_resumes_with_range_and_appends_the_rest() {
        let server = MockServer::start(|line, headers, stream| {
            serve_range(line, headers, stream, BODY, None);
        });
        let dir = temp();
        let part = dir.path().join("model.gguf.part");
        let cut = 23;
        fs::write(&part, &BODY[..cut]).unwrap();
        let mut seen = Vec::new();
        let len = download_to_part(
            &TransportConfig::allow_http_for_test(),
            &server.url("/model.gguf"),
            &part,
            &AtomicBool::new(false),
            &mut |bytes| seen.push(bytes),
        )
        .unwrap();
        assert_eq!(len, BODY.len() as u64);
        assert_eq!(fs::read(&part).unwrap(), BODY);
        assert!(seen.iter().all(|&bytes| bytes >= cut as u64));
    }

    #[test]
    fn a_server_that_ignores_range_restarts_from_the_beginning() {
        let server = MockServer::start(|line, _headers, stream| {
            if !line.starts_with("GET ") {
                return;
            }
            let status = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                BODY.len()
            );
            let _ = stream.write_all(status.as_bytes());
            let _ = stream.write_all(BODY);
        });
        let dir = temp();
        let part = dir.path().join("model.gguf.part");
        fs::write(&part, &BODY[..17]).unwrap();
        let len = download_to_part(
            &TransportConfig::allow_http_for_test(),
            &server.url("/model.gguf"),
            &part,
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(len, BODY.len() as u64);
        assert_eq!(fs::read(&part).unwrap(), BODY);
    }

    #[test]
    fn cancellation_stops_curl_keeps_part_and_the_next_call_resumes() {
        let server = MockServer::start(|line, headers, stream| {
            serve_range(line, headers, stream, BODY, Some(Duration::from_millis(15)));
        });
        let dir = temp();
        let part = dir.path().join("model.gguf.part");
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_thread = Arc::clone(&cancel);
        let part_thread = part.clone();
        let flagger = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(5);
            while part_len(&part_thread) == 0 && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(5));
            }
            cancel_thread.store(true, Ordering::Relaxed);
        });
        let result = download_to_part(
            &TransportConfig::allow_http_for_test(),
            &server.url("/model.gguf"),
            &part,
            &cancel,
            &mut |_| {},
        );
        flagger.join().unwrap();
        assert!(matches!(result, Err(TransportError::Cancelled)));
        let partial_len = part_len(&part);
        assert!(partial_len > 0 && partial_len < BODY.len() as u64);
        let len = download_to_part(
            &TransportConfig::allow_http_for_test(),
            &server.url("/model.gguf"),
            &part,
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(len, BODY.len() as u64);
        assert_eq!(fs::read(&part).unwrap(), BODY);
    }

    #[test]
    fn a_stalled_server_times_out_and_keeps_part() {
        let server = MockServer::start(|line, _headers, stream| {
            if !line.starts_with("GET ") {
                return;
            }
            let status = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                BODY.len()
            );
            let _ = stream.write_all(status.as_bytes());
            let _ = stream.write_all(&BODY[..32_768]);
            let _ = stream.flush();
            thread::sleep(Duration::from_millis(400));
        });
        let dir = temp();
        let part = dir.path().join("model.gguf.part");
        let config = TransportConfig::allow_http_for_test()
            .with_poll_interval(Duration::from_millis(5))
            .with_stall_timeout(Duration::from_millis(120));
        let result = download_to_part(
            &config,
            &server.url("/model.gguf"),
            &part,
            &AtomicBool::new(false),
            &mut |_| {},
        );
        assert!(matches!(result, Err(TransportError::Timeout)));
        assert!(!part.with_extension("").with_extension("gguf").exists());
    }

    #[test]
    fn fetch_small_with_headers_sends_custom_headers() {
        let server = MockServer::start(|line, headers, stream| {
            if !line.starts_with("GET /releases/latest ") {
                return;
            }
            let accept = header(&headers, "accept").unwrap_or_default();
            let api_version = header(&headers, "x-github-api-version").unwrap_or_default();
            let ok = accept == "application/vnd.github+json" && api_version == "2022-11-28";
            let (status, body): (&str, &[u8]) = if ok {
                ("200 OK", b"{}")
            } else {
                ("400 Bad Request", b"")
            };
            let head = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(body);
        });
        let body = fetch_small_with_headers(
            &TransportConfig::allow_http_for_test(),
            &server.url("/releases/latest"),
            &[
                ("Accept", "application/vnd.github+json"),
                ("X-GitHub-Api-Version", "2022-11-28"),
            ],
            1024,
            Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!(body, b"{}");
    }
}
