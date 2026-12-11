//! HTTP client tối giản, không phụ thuộc crate.
//!
//! Có ba transport cùng một trait:
//!
//! - [`TcpTransport`] nói HTTP/1.1 trực tiếp qua `TcpStream` (chỉ `http://`).
//!   Dùng cho test offline và endpoint nội bộ.
//! - [`CurlTransport`] gọi binary `curl` (mặc định). Cần curl vì TLS không có
//!   trong std; curl cũng lo HTTP/2, proxy và certificate của hệ điều hành.
//! - [`OpenSslTransport`] gọi `openssl s_client` để làm TLS khi curl hỏng
//!   (ví dụ Termux bị lệch phiên bản libcurl/libssl).
//!
//! [`detect`] trả một [`FallbackTransport`] thử lần lượt curl → openssl → TCP,
//! nên lỗi của một binary không làm chết cả harness. Mọi transport trả body
//! dạng stream để parser SSE đọc từng dòng, không đệm cả response vào RAM.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct Request {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
    /// Ghi đè timeout của transport (tool search/fetch cần giới hạn riêng).
    pub timeout: Option<Duration>,
}

impl Request {
    pub fn new(method: &str, url: &str) -> Self {
        Self {
            method: method.to_string(),
            url: url.to_string(),
            headers: Vec::new(),
            body: None,
            timeout: None,
        }
    }

    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_string(), value.to_string()));
        self
    }

    pub fn body(mut self, body: Vec<u8>) -> Self {
        self.body = Some(body);
        self
    }

    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }
}

/// Response có body stream; đọc hết bằng [`Response::read_all`].
pub struct Response {
    pub status: u16,
    pub headers: BTreeMap<String, String>,
    body: Box<dyn BufRead + Send>,
}

impl Response {
    pub fn new(
        status: u16,
        headers: BTreeMap<String, String>,
        body: Box<dyn BufRead + Send>,
    ) -> Self {
        Self {
            status,
            headers: headers
                .into_iter()
                .map(|(name, value)| (name.to_ascii_lowercase(), value))
                .collect(),
            body,
        }
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .map(String::as_str)
    }

    pub fn read_all(&mut self) -> Result<Vec<u8>, String> {
        let mut buffer = Vec::new();
        self.body
            .read_to_end(&mut buffer)
            .map_err(|err| format!("đọc body lỗi: {err}"))?;
        Ok(buffer)
    }

    /// Đọc tối đa `limit` byte; dùng cho tool mạng để không tải cả trang lớn.
    pub fn read_all_capped(&mut self, limit: usize) -> Result<Vec<u8>, String> {
        let mut buffer = Vec::new();
        let mut chunk = [0u8; 8_192];
        while buffer.len() < limit {
            let take = (limit - buffer.len()).min(chunk.len());
            match self.body.read(&mut chunk[..take]) {
                Ok(0) => break,
                Ok(read) => buffer.extend_from_slice(&chunk[..read]),
                Err(err) => return Err(format!("đọc body lỗi: {err}")),
            }
        }
        Ok(buffer)
    }

    pub fn read_text(&mut self) -> Result<String, String> {
        Ok(String::from_utf8_lossy(&self.read_all()?).into_owned())
    }

    pub fn read_line(&mut self, line: &mut String) -> Result<usize, String> {
        self.body
            .read_line(line)
            .map_err(|err| format!("đọc stream lỗi: {err}"))
    }
}

impl std::fmt::Debug for Response {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Response")
            .field("status", &self.status)
            .field("headers", &self.headers)
            .finish_non_exhaustive()
    }
}

pub trait Transport: Send + Sync {
    fn execute(&self, request: &Request) -> Result<Response, String>;
    fn name(&self) -> &'static str;

    /// Transport này có nói được scheme của `url` không (mặc định: có).
    fn supports(&self, _url: &str) -> bool {
        true
    }

    /// Có sẵn sàng để thử không. Mặc định coi như có; curl/openssl override
    /// bằng cách chạy `--version`.
    fn available(&self) -> bool {
        true
    }
}

// -- parse URL ---------------------------------------------------------

struct Url {
    scheme: String,
    authority: String,
    host: String,
    port: u16,
    path: String,
}

fn parse_url(raw: &str) -> Result<Url, String> {
    let (scheme, rest) = raw
        .split_once("://")
        .ok_or_else(|| format!("URL thiếu scheme: {raw}"))?;
    let (authority, path) = match rest.find('/') {
        Some(index) => (&rest[..index], &rest[index..]),
        None => (rest, "/"),
    };
    if authority.is_empty() {
        return Err(format!("URL thiếu host: {raw}"));
    }
    let default_port = match scheme {
        "http" => 80,
        "https" => 443,
        other => return Err(format!("scheme không hỗ trợ: {other}")),
    };
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) if port.chars().all(|ch| ch.is_ascii_digit()) => (
            host.to_string(),
            port.parse::<u16>().map_err(|_| "port không hợp lệ")?,
        ),
        _ => (authority.to_string(), default_port),
    };
    Ok(Url {
        scheme: scheme.to_string(),
        authority: authority.to_string(),
        host,
        port,
        path: path.to_string(),
    })
}

fn read_head(reader: &mut impl BufRead) -> Result<(u16, BTreeMap<String, String>), String> {
    read_head_impl(reader, false)
}

/// Như [`read_head`] nhưng bỏ qua banner (`CONNECTED`, chứng chỉ...) mà
/// `openssl s_client` in ra trước dữ liệu HTTP.
fn read_head_skipping_banner(
    reader: &mut impl BufRead,
) -> Result<(u16, BTreeMap<String, String>), String> {
    read_head_impl(reader, true)
}

fn read_head_impl(
    reader: &mut impl BufRead,
    mut skip_banner: bool,
) -> Result<(u16, BTreeMap<String, String>), String> {
    let mut skipped = 0usize;
    loop {
        let mut line = String::new();
        if reader
            .read_line(&mut line)
            .map_err(|err| format!("đọc status line lỗi: {err}"))?
            == 0
        {
            return Err("kết nối đóng trước khi có response".to_string());
        }
        if skip_banner {
            if !line.starts_with("HTTP/") {
                skipped += line.len();
                if skipped > 64 * 1024 {
                    return Err("không thấy dòng HTTP/ trong luồng TLS".to_string());
                }
                continue;
            }
            skip_banner = false;
        }
        let status = line
            .split_whitespace()
            .nth(1)
            .and_then(|value| value.parse::<u16>().ok())
            .ok_or_else(|| format!("status line hỏng: {}", line.trim()))?;
        let mut headers = BTreeMap::new();
        loop {
            let mut line = String::new();
            if reader
                .read_line(&mut line)
                .map_err(|err| format!("đọc header lỗi: {err}"))?
                == 0
            {
                break;
            }
            let line = line.trim_end_matches(['\r', '\n']);
            if line.is_empty() {
                break;
            }
            if let Some((name, value)) = line.split_once(':') {
                headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
            }
        }
        // 100 Continue là block trung gian, đọc tiếp block thật.
        if status == 100 {
            continue;
        }
        return Ok((status, headers));
    }
}

/// Dựng phần đầu HTTP/1.1 dùng chung cho TCP và openssl.
fn request_head(request: &Request, url: &Url) -> String {
    let mut head = format!(
        "{} {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n",
        request.method, url.path, url.authority
    );
    for (name, value) in &request.headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    if let Some(body) = &request.body {
        head.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    head.push_str("\r\n");
    head
}

/// Bọc body thô thành reader đã xử lý `Transfer-Encoding: chunked` và
/// `Content-Length` (curl tự làm việc này, TCP/openssl thì không).
fn decoded_body<R>(
    status: u16,
    headers: &BTreeMap<String, String>,
    reader: R,
) -> Box<dyn BufRead + Send>
where
    R: BufRead + Send + 'static,
{
    if status == 204 || status == 304 {
        return Box::new(BufReader::new(std::io::empty()));
    }
    let chunked = headers
        .get("transfer-encoding")
        .map(|value| value.to_ascii_lowercase().contains("chunked"))
        .unwrap_or(false);
    if chunked {
        return Box::new(BufReader::new(ChunkedReader {
            inner: reader,
            remaining: 0,
            finished: false,
        }));
    }
    if let Some(length) = headers
        .get("content-length")
        .and_then(|value| value.trim().parse::<usize>().ok())
    {
        return Box::new(BufReader::new(LimitedReader {
            inner: reader,
            remaining: length,
        }));
    }
    Box::new(reader)
}

struct LimitedReader<R> {
    inner: R,
    remaining: usize,
}

impl<R: Read> Read for LimitedReader<R> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        if buffer.is_empty() || self.remaining == 0 {
            return Ok(0);
        }
        let want = buffer.len().min(self.remaining);
        let read = self.inner.read(&mut buffer[..want])?;
        self.remaining -= read;
        Ok(read)
    }
}

struct ChunkedReader<R: BufRead> {
    inner: R,
    remaining: usize,
    finished: bool,
}

impl<R: BufRead> ChunkedReader<R> {
    fn read_chunk_size(&mut self) -> std::io::Result<usize> {
        loop {
            let mut line = String::new();
            if self.inner.read_line(&mut line)? == 0 {
                return Ok(0);
            }
            let size = line.split(';').next().unwrap_or("").trim();
            if size.is_empty() {
                continue;
            }
            return usize::from_str_radix(size, 16).map_err(|_| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("chunk size hỏng: {size:?}"),
                )
            });
        }
    }

    fn read_trailers(&mut self) -> std::io::Result<()> {
        loop {
            let mut line = String::new();
            if self.inner.read_line(&mut line)? == 0 || line.trim().is_empty() {
                break;
            }
        }
        Ok(())
    }
}

impl<R: BufRead> Read for ChunkedReader<R> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        if buffer.is_empty() || self.finished {
            return Ok(0);
        }
        if self.remaining == 0 {
            let size = self.read_chunk_size()?;
            if size == 0 {
                self.read_trailers()?;
                self.finished = true;
                return Ok(0);
            }
            self.remaining = size;
        }
        let want = buffer.len().min(self.remaining);
        let read = self.inner.read(&mut buffer[..want])?;
        if read == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "chunked body kết thúc sớm",
            ));
        }
        self.remaining -= read;
        if self.remaining == 0 {
            // Mỗi chunk kết thúc bằng CRLF.
            let mut crlf = [0u8; 2];
            self.inner.read_exact(&mut crlf)?;
        }
        Ok(read)
    }
}

// -- TCP transport -----------------------------------------------------

pub struct TcpTransport {
    pub timeout: Duration,
}

impl Default for TcpTransport {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(180),
        }
    }
}

impl Transport for TcpTransport {
    fn name(&self) -> &'static str {
        "tcp"
    }

    fn supports(&self, url: &str) -> bool {
        url.starts_with("http://")
    }

    fn execute(&self, request: &Request) -> Result<Response, String> {
        let url = parse_url(&request.url)?;
        if url.scheme != "http" {
            return Err(format!(
                "TcpTransport chỉ nói được http://, không làm TLS cho {}; dùng CurlTransport",
                request.url
            ));
        }
        let timeout = request.timeout.unwrap_or(self.timeout);
        let address = (url.host.as_str(), url.port)
            .to_socket_addrs()
            .map_err(|err| format!("không resolve được {}: {err}", url.host))?
            .next()
            .ok_or_else(|| format!("không có địa chỉ cho {}", url.host))?;
        let mut stream = TcpStream::connect_timeout(&address, timeout)
            .map_err(|err| format!("không kết nối được {address}: {err}"))?;
        stream
            .set_read_timeout(Some(timeout))
            .and_then(|_| stream.set_write_timeout(Some(timeout)))
            .map_err(|err| format!("set timeout lỗi: {err}"))?;

        let head = request_head(request, &url);

        stream
            .write_all(head.as_bytes())
            .and_then(|_| match &request.body {
                Some(body) => stream.write_all(body),
                None => Ok(()),
            })
            .and_then(|_| stream.flush())
            .map_err(|err| format!("gửi request lỗi: {err}"))?;

        let mut reader = BufReader::new(stream);
        let (status, headers) = read_head(&mut reader)?;
        let body = decoded_body(status, &headers, reader);
        Ok(Response::new(status, headers, body))
    }
}

// -- curl transport ----------------------------------------------------

pub struct CurlTransport {
    pub program: String,
    pub timeout: Duration,
    /// Bỏ `LD_LIBRARY_PATH`/`LD_PRELOAD` khi chạy curl. Trên Android/Termux,
    /// biến này trỏ vào lib Termux có thể làm `/system/bin/curl` không link được.
    pub clean_env: bool,
}

impl Default for CurlTransport {
    fn default() -> Self {
        Self {
            program: std::env::var("HARNESS_CURL").unwrap_or_else(|_| "curl".to_string()),
            timeout: Duration::from_secs(180),
            clean_env: false,
        }
    }
}

impl CurlTransport {
    /// Bản curl chạy với môi trường linker sạch (dùng khi curl mặc định hỏng).
    pub fn clean() -> Self {
        Self {
            clean_env: true,
            ..Self::default()
        }
    }

    fn command(&self) -> Command {
        let mut command = Command::new(&self.program);
        if self.clean_env {
            command.env_remove("LD_LIBRARY_PATH");
            command.env_remove("LD_PRELOAD");
        }
        command
    }

    pub fn available(&self) -> bool {
        self.command()
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
    }

    fn build(&self, request: &Request) -> Command {
        let timeout = request.timeout.unwrap_or(self.timeout);
        let mut command = self.command();
        command
            .arg("-sS")
            .arg("--no-buffer")
            .arg("-D")
            .arg("-")
            .arg("-X")
            .arg(&request.method)
            .arg("--max-time")
            .arg(timeout.as_secs().max(1).to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (name, value) in &request.headers {
            command.arg("-H").arg(format!("{name}: {value}"));
        }
        if request.body.is_some() {
            command.arg("--data-binary").arg("@-");
        }
        command.arg(&request.url);
        command
    }
}

impl Transport for CurlTransport {
    fn name(&self) -> &'static str {
        if self.clean_env {
            "curl (sạch LD_LIBRARY_PATH)"
        } else {
            "curl"
        }
    }

    fn supports(&self, url: &str) -> bool {
        url.starts_with("http://") || url.starts_with("https://")
    }

    fn available(&self) -> bool {
        CurlTransport::available(self)
    }

    fn execute(&self, request: &Request) -> Result<Response, String> {
        let mut child = self.build(request).spawn().map_err(|err| {
            format!(
                "không chạy được `{}`: {err}. Cài curl hoặc đặt HARNESS_CURL",
                self.program
            )
        })?;
        if let Some(body) = &request.body {
            if let Some(mut stdin) = child.stdin.take() {
                stdin
                    .write_all(body)
                    .map_err(|err| format!("ghi body cho curl lỗi: {err}"))?;
            }
        } else {
            drop(child.stdin.take());
        }
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "curl không có stdout".to_string())?;
        let mut reader = BufReader::new(stdout);
        let (status, headers) = match read_head(&mut reader) {
            Ok(value) => value,
            Err(err) => return Err(curl_error(&mut child, &err)),
        };
        Ok(Response::new(
            status,
            headers,
            Box::new(CurlBody {
                reader,
                child: Some(child),
            }),
        ))
    }
}

fn curl_error(child: &mut Child, context: &str) -> String {
    let _ = child.kill();
    let mut detail = String::new();
    if let Some(mut stderr) = child.stderr.take() {
        let _ = stderr.read_to_string(&mut detail);
    }
    let _ = child.wait();
    let detail = detail.trim();
    if detail.is_empty() {
        context.to_string()
    } else {
        format!("{context}: {detail}")
    }
}

/// Giữ `curl` sống trong lúc body còn được đọc; kill khi bỏ response.
struct CurlBody {
    reader: BufReader<ChildStdout>,
    child: Option<Child>,
}

impl Read for CurlBody {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        self.reader.read(buffer)
    }
}

impl BufRead for CurlBody {
    fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
        self.reader.fill_buf()
    }

    fn consume(&mut self, amount: usize) {
        self.reader.consume(amount)
    }
}

impl Drop for CurlBody {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

// -- openssl transport --------------------------------------------------

/// TLS bằng binary `openssl s_client`, dùng khi `curl` không chạy được
/// (ví dụ Termux bị lệch phiên bản `libcurl`/`libssl`). Chỉ nói được `https://`.
pub struct OpenSslTransport {
    pub program: String,
    pub timeout: Duration,
}

impl Default for OpenSslTransport {
    fn default() -> Self {
        Self {
            program: std::env::var("HARNESS_OPENSSL").unwrap_or_else(|_| "openssl".to_string()),
            timeout: Duration::from_secs(180),
        }
    }
}

impl OpenSslTransport {
    pub fn available(&self) -> bool {
        Command::new(&self.program)
            .env_remove("LD_LIBRARY_PATH")
            .env_remove("LD_PRELOAD")
            .arg("version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
    }

    fn build(&self, url: &Url) -> Command {
        let mut command = Command::new(&self.program);
        command
            .env_remove("LD_LIBRARY_PATH")
            .env_remove("LD_PRELOAD")
            .arg("s_client")
            .arg("-quiet")
            .arg("-verify_return_error")
            .arg("-verify_hostname")
            .arg(&url.host)
            .arg("-servername")
            .arg(&url.host)
            .arg("-connect")
            .arg(format!("{}:{}", url.host, url.port))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(cafile) = ca_file() {
            command.arg("-CAfile").arg(cafile);
        }
        command
    }
}

impl Transport for OpenSslTransport {
    fn name(&self) -> &'static str {
        "openssl"
    }

    fn supports(&self, url: &str) -> bool {
        url.starts_with("https://")
    }

    fn available(&self) -> bool {
        OpenSslTransport::available(self)
    }

    fn execute(&self, request: &Request) -> Result<Response, String> {
        let url = parse_url(&request.url)?;
        if url.scheme != "https" {
            return Err(format!(
                "OpenSslTransport chỉ nói được https://, gặp {}",
                request.url
            ));
        }
        let timeout = request.timeout.unwrap_or(self.timeout);
        let mut child = self.build(&url).spawn().map_err(|err| {
            format!(
                "không chạy được `{} s_client`: {err}. Cài openssl hoặc đặt HARNESS_OPENSSL",
                self.program
            )
        })?;
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| "openssl không có stdin".to_string())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "openssl không có stdout".to_string())?;
        let child = Arc::new(Mutex::new(child));
        // `s_client` không có --max-time; thread này kill tiến trình khi quá hạn.
        let cancel = spawn_timeout_guard(&child, timeout);

        let head = request_head(request, &url);
        let written = stdin
            .write_all(head.as_bytes())
            .and_then(|_| match &request.body {
                Some(body) => stdin.write_all(body),
                None => Ok(()),
            })
            .and_then(|_| stdin.flush());
        if let Err(err) = written {
            return Err(child_error(
                &child,
                cancel,
                &format!("ghi request cho openssl lỗi: {err}"),
            ));
        }

        let mut reader = BufReader::new(stdout);
        match read_head_skipping_banner(&mut reader) {
            Ok((status, headers)) => {
                let body = decoded_body(
                    status,
                    &headers,
                    GuardedBody {
                        reader,
                        child,
                        cancel: Some(cancel),
                        stdin: Some(stdin),
                    },
                );
                Ok(Response::new(status, headers, body))
            }
            Err(err) => Err(child_error(&child, cancel, &err)),
        }
    }
}

/// File CA để `openssl` xác thực chứng chỉ; ưu tiên biến môi trường.
fn ca_file() -> Option<String> {
    for key in ["HARNESS_CAFILE", "SSL_CERT_FILE", "CURL_CA_BUNDLE"] {
        if let Ok(path) = std::env::var(key) {
            if !path.is_empty() && std::path::Path::new(&path).is_file() {
                return Some(path);
            }
        }
    }
    // $PREFIX là chuẩn của môi trường kiểu Termux (cũng dùng được trên proot/Ubuntu
    // nếu người dùng đặt biến), nhưng không giả định Termux là môi trường duy nhất.
    if let Ok(prefix) = std::env::var("PREFIX") {
        let candidate = std::path::PathBuf::from(prefix).join("etc/tls/cert.pem");
        if candidate.is_file() {
            return Some(candidate.to_string_lossy().into_owned());
        }
    }
    const CANDIDATES: &[&str] = &[
        "/etc/ssl/certs/ca-certificates.crt",
        "/etc/pki/tls/certs/ca-bundle.crt",
        "/etc/ssl/cert.pem",
        "/etc/ssl/ca-bundle.pem",
        "/data/data/com.termux/files/usr/etc/tls/cert.pem",
        "/usr/local/share/certs/ca-root-nss.crt",
    ];
    CANDIDATES
        .iter()
        .find(|path| std::path::Path::new(path).is_file())
        .map(|path| (*path).to_string())
}

fn spawn_timeout_guard(child: &Arc<Mutex<Child>>, timeout: Duration) -> mpsc::Sender<()> {
    let child = Arc::clone(child);
    let (cancel, wait) = mpsc::channel::<()>();
    std::thread::spawn(move || {
        if wait.recv_timeout(timeout).is_err() {
            if let Ok(mut child) = child.lock() {
                let _ = child.kill();
            }
        }
    });
    cancel
}

fn child_error(child: &Arc<Mutex<Child>>, cancel: mpsc::Sender<()>, context: &str) -> String {
    let _ = cancel.send(());
    let mut detail = String::new();
    if let Ok(mut child) = child.lock() {
        let _ = child.kill();
        if let Some(mut stderr) = child.stderr.take() {
            let _ = stderr.read_to_string(&mut detail);
        }
        let _ = child.wait();
    }
    let detail = detail.trim();
    if detail.is_empty() {
        context.to_string()
    } else {
        format!("{context}: {detail}")
    }
}

/// Giữ `openssl s_client` sống trong lúc body còn được đọc; kill khi bỏ response.
struct GuardedBody {
    reader: BufReader<ChildStdout>,
    child: Arc<Mutex<Child>>,
    cancel: Option<mpsc::Sender<()>>,
    stdin: Option<ChildStdin>,
}

impl Read for GuardedBody {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        self.reader.read(buffer)
    }
}

impl BufRead for GuardedBody {
    fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
        self.reader.fill_buf()
    }

    fn consume(&mut self, amount: usize) {
        self.reader.consume(amount);
    }
}

impl Drop for GuardedBody {
    fn drop(&mut self) {
        if let Some(cancel) = self.cancel.take() {
            let _ = cancel.send(());
        }
        drop(self.stdin.take());
        if let Ok(mut child) = self.child.lock() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

// -- fallback transport -------------------------------------------------

/// Thử lần lượt các transport; chỉ chuyển tiếp khi lỗi thuộc về transport
/// (binary hỏng/không chạy được/kết nối đóng trước response), không retry khi
/// đã nhận HTTP response.
pub struct FallbackTransport {
    transports: Vec<Arc<dyn Transport>>,
}

impl FallbackTransport {
    pub fn new(transports: Vec<Arc<dyn Transport>>) -> Self {
        Self { transports }
    }
}

impl Transport for FallbackTransport {
    fn name(&self) -> &'static str {
        "auto"
    }

    fn supports(&self, url: &str) -> bool {
        self.transports.iter().any(|transport| transport.supports(url))
    }

    fn available(&self) -> bool {
        self.transports.iter().any(|transport| transport.available())
    }

    fn execute(&self, request: &Request) -> Result<Response, String> {
        let mut errors: Vec<String> = Vec::new();
        let mut tried = 0usize;
        for transport in self
            .transports
            .iter()
            .filter(|transport| transport.supports(&request.url))
        {
            tried += 1;
            match transport.execute(request) {
                Ok(response) => return Ok(response),
                Err(err) => {
                    errors.push(format!("{}: {err}", transport.name()));
                    if !is_transport_error(&err) {
                        break;
                    }
                }
            }
        }
        if tried == 0 {
            return Err(format!(
                "không có transport nào hỗ trợ {} (chỉ hỗ trợ http:// và https://)",
                request.url
            ));
        }
        let mut message = format!("tất cả transport thất bại: {}", errors.join(" | "));
        let has_linker_error = errors.iter().any(|error| {
            error.contains("CANNOT LINK EXECUTABLE") || error.contains("cannot locate symbol")
        });
        if errors.iter().any(|error| is_transport_error(error)) {
            message.push_str("\nGợi ý: ");
            message.push_str(&repair_hint(has_linker_error));
        }
        Err(message)
    }
}

/// Lỗi này có phải do transport (binary hỏng, linker, đóng kết nối trước
/// response) — tức là có thể thử transport kế tiếp — hay do provider trả lỗi.
pub fn is_transport_error(error: &str) -> bool {
    const MARKERS: &[&str] = &[
        "CANNOT LINK EXECUTABLE",
        "cannot locate symbol",
        "error while loading shared libraries",
        "không chạy được",
        "ghi body cho curl lỗi",
        "kết nối đóng trước khi có response",
        "No such file or directory",
    ];
    MARKERS.iter().any(|marker| error.contains(marker))
}

/// Chẩn đoán một dòng cho `harness doctor` / `harness repair`.
#[derive(Debug, Clone)]
pub struct TransportReport {
    pub name: &'static str,
    pub available: bool,
    pub detail: String,
}

/// Kiểm tra các transport. `network=false` chỉ chạy `--version` (nhanh, không
/// cần mạng); `network=true` gửi request thật tới `probe_url`, nhờ đó phát hiện
/// trường hợp curl qua `--version` nhưng chết linker khi gọi HTTPS.
pub fn transport_report(network: bool, probe_url: &str) -> Vec<TransportReport> {
    let curl = CurlTransport::default();
    let curl_clean = CurlTransport::clean();
    let openssl = OpenSslTransport::default();
    let mut reports = vec![
        report_transport(&curl, network, probe_url),
        report_transport(&curl_clean, network, probe_url),
        report_transport(&openssl, network, probe_url),
    ];
    reports.push(TransportReport {
        name: "tcp",
        available: !network,
        detail: if network {
            "chỉ http:// nội bộ (không TLS)".to_string()
        } else {
            "sẵn sàng cho http://".to_string()
        },
    });
    reports
}

fn report_transport(transport: &dyn Transport, network: bool, probe_url: &str) -> TransportReport {
    if !network {
        let available = transport.available();
        return TransportReport {
            name: transport.name(),
            available,
            detail: if available {
                "sẵn sàng (--version)".to_string()
            } else {
                "không chạy được (--version)".to_string()
            },
        };
    }
    if !transport.supports(probe_url) {
        return TransportReport {
            name: transport.name(),
            available: false,
            detail: "không hỗ trợ https".to_string(),
        };
    }
    let request = Request::new("GET", probe_url).timeout(Duration::from_secs(6));
    match transport.execute(&request) {
        Ok(mut response) => {
            let status = response.status;
            let _ = response.read_all_capped(512);
            TransportReport {
                name: transport.name(),
                available: true,
                detail: format!("HTTP {status}"),
            }
        }
        Err(error) => TransportReport {
            name: transport.name(),
            available: false,
            detail: error,
        },
    }
}

/// Gợi ý sửa lỗi TLS/transport theo package manager thực có trên máy, không
/// giả định Termux hay Android.
pub fn repair_hint(linker_error: bool) -> String {
    let mut parts: Vec<String> = Vec::new();
    match package_manager() {
        Some("pkg") => parts.push(
            "`pkg install openssl curl` (pkg dùng libgnutls nên vẫn tải được dù curl hỏng); \
             nếu vẫn lỗi: `pkg upgrade`"
                .to_string(),
        ),
        Some("apt-get") => parts.push("`sudo apt-get install -y openssl curl`".to_string()),
        Some("dnf") => parts.push("`sudo dnf install -y openssl curl`".to_string()),
        Some("pacman") => parts.push("`sudo pacman -S --noconfirm openssl curl`".to_string()),
        Some("apk") => parts.push("`sudo apk add curl openssl`".to_string()),
        Some("brew") => parts.push("`brew install curl openssl`".to_string()),
        Some("winget") => parts.push("`winget install cURL.cURL` và cài OpenSSL".to_string()),
        Some("choco") => parts.push("`choco install curl openssl`".to_string()),
        _ => parts.push(
            "cài/nâng cấp curl hoặc openssl bằng package manager của hệ thống".to_string(),
        ),
    }
    if linker_error {
        parts.push(
            "lỗi linker thường do libcurl cần libssl mới hơn: nâng `openssl` trước, \
             rồi cài lại `curl`"
                .to_string(),
        );
    }
    parts.push(
        "chạy `harness repair` để tự cập nhật qua transport còn tốt, hoặc đặt \
         `HARNESS_HTTP=openssl` / `HARNESS_CURL` / `HARNESS_OPENSSL`"
            .to_string(),
    );
    parts.join("; ")
}

fn command_exists(name: &str) -> bool {
    let Some(paths) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&paths).any(|dir| {
        dir.join(name).is_file()
            || (cfg!(windows) && dir.join(format!("{name}.exe")).is_file())
    })
}

fn package_manager() -> Option<&'static str> {
    ["pkg", "apt-get", "dnf", "pacman", "apk", "brew", "winget", "choco"]
        .iter()
        .copied()
        .find(|name| command_exists(name))
}

fn is_root() -> bool {
    Command::new("id")
        .arg("-u")
        .output()
        .ok()
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .map(|uid| uid.trim() == "0")
        .unwrap_or(false)
}

/// Lệnh sửa gói theo package manager: cài/nâng `openssl` (libssl) và `curl`.
/// Trả về danh sách (program, args) chạy lần lượt.
fn repair_commands(pm: &str) -> Vec<(String, Vec<String>)> {
    // Termux không cần root; các distro thì có thể cần sudo.
    let sudo = matches!(pm, "apt-get" | "dnf" | "pacman" | "apk")
        && !is_root()
        && command_exists("sudo");
    let mut commands: Vec<(String, Vec<String>)> = Vec::new();
    let mut push = |program: &str, args: &[&str]| {
        let mut parts: Vec<String> = Vec::new();
        if sudo {
            parts.push("sudo".to_string());
        }
        parts.push(program.to_string());
        parts.extend(args.iter().map(|arg| arg.to_string()));
        commands.push((parts[0].clone(), parts[1..].to_vec()));
    };
    match pm {
        "pkg" => {
            push("pkg", &["update", "-y"]);
            push("pkg", &["install", "-y", "openssl", "curl"]);
        }
        "apt-get" => {
            push("apt-get", &["update"]);
            push("apt-get", &["install", "-y", "openssl", "curl"]);
        }
        "dnf" => {
            push("dnf", &["makecache"]);
            push("dnf", &["install", "-y", "openssl", "curl"]);
        }
        "pacman" => {
            push("pacman", &["-Sy", "--noconfirm", "openssl", "curl"]);
        }
        "apk" => {
            push("apk", &["update"]);
            push("apk", &["add", "curl", "openssl"]);
        }
        "brew" => {
            push("brew", &["install", "curl", "openssl"]);
        }
        _ => {}
    }
    commands
}

/// Tự sửa lệch phiên bản `libcurl`/`libssl` khi không transport nào chạy được.
/// Chỉ chạy khi người dùng gọi `harness repair`; có thể đổi bằng
/// `HARNESS_REPAIR_CMD` (ví dụ để dùng lệnh riêng của môi trường).
pub fn repair_packages() -> Result<String, String> {
    if let Ok(custom) = std::env::var("HARNESS_REPAIR_CMD") {
        let custom = custom.trim().to_string();
        if !custom.is_empty() {
            let status = if cfg!(windows) {
                Command::new("cmd").arg("/C").arg(&custom).status()
            } else {
                Command::new("sh").arg("-c").arg(&custom).status()
            }
            .map_err(|err| format!("không chạy được HARNESS_REPAIR_CMD: {err}"))?;
            if !status.success() {
                return Err(format!(
                    "HARNESS_REPAIR_CMD thất bại (exit {:?})",
                    status.code()
                ));
            }
            return Ok(custom);
        }
    }
    let pm = package_manager().ok_or_else(|| {
        "không tìm thấy package manager; cài `openssl` và `curl` thủ công".to_string()
    })?;
    let commands = repair_commands(pm);
    if commands.is_empty() {
        return Err(format!(
            "chưa hỗ trợ tự sửa gói bằng {pm}; cài `openssl` và `curl` thủ công"
        ));
    }
    let mut ran: Vec<String> = Vec::new();
    // Bước đầu của pkg/apt-get/dnf/apk là cập nhật chỉ mục gói; lỗi mạng tạm
    // thời không nên chặn bước cài, vì có thể vẫn dùng chỉ mục đã có.
    let index_step_optional = matches!(pm, "pkg" | "apt-get" | "dnf" | "apk");
    for (position, (program, args)) in commands.into_iter().enumerate() {
        let label = format!("{program} {}", args.join(" "));
        eprintln!("[repair] chạy: {label}");
        let status = Command::new(&program)
            .args(&args)
            .status()
            .map_err(|err| format!("không chạy được `{program}`: {err}"))?;
        ran.push(label.clone());
        if !status.success() {
            if position == 0 && index_step_optional {
                eprintln!("[repair] bỏ qua lỗi cập nhật chỉ mục gói, thử bước tiếp theo");
                continue;
            }
            return Err(format!(
                "`{label}` thất bại (exit {:?}); đã chạy: {}",
                status.code(),
                ran.join(" && ")
            ));
        }
    }
    Ok(ran.join(" && "))
}

// -- chọn transport -----------------------------------------------------

/// Transport mặc định: thử curl, rồi openssl, rồi TCP (chỉ `http://`).
/// `HARNESS_HTTP=tcp|curl|openssl` ép dùng đúng một transport.
pub fn detect() -> (Arc<dyn Transport>, &'static str) {
    if let Ok(value) = std::env::var("HARNESS_HTTP") {
        match value.as_str() {
            "tcp" => return (Arc::new(TcpTransport::default()), "tcp (HARNESS_HTTP=tcp)"),
            "curl" => {
                return (
                    Arc::new(CurlTransport::default()),
                    "curl (HARNESS_HTTP=curl)",
                )
            }
            "openssl" => {
                return (
                    Arc::new(OpenSslTransport::default()),
                    "openssl (HARNESS_HTTP=openssl)",
                )
            }
            _ => {}
        }
    }

    let curl = CurlTransport::default();
    let curl_clean = CurlTransport::clean();
    let openssl = OpenSslTransport::default();
    let has_curl = curl.available();
    let has_curl_clean = curl_clean.available();
    let has_openssl = openssl.available();

    // Luôn đưa vào chuỗi, kể cả khi `--version` lỗi: quyết định đúng phải dựa
    // trên request thật, vì curl có thể qua `--version` nhưng hỏng khi gọi.
    let transports: Vec<Arc<dyn Transport>> = vec![
        Arc::new(curl),
        Arc::new(curl_clean),
        Arc::new(openssl),
        Arc::new(TcpTransport::default()),
    ];

    let name = match (has_curl || has_curl_clean, has_openssl) {
        (true, true) => "auto (curl → openssl → tcp)",
        (true, false) => "auto (curl → tcp)",
        (false, true) => "auto (openssl → tcp)",
        (false, false) => "auto (thử curl/openssl khi gọi)",
    };
    (Arc::new(FallbackTransport::new(transports)), name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::net::TcpListener;
    use std::sync::Arc;
    use std::thread;

    /// Server một lần: ghi response cố định rồi đóng.
    fn serve_once(response: &'static str) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut request_line = String::new();
                let _ = reader.read_line(&mut request_line);
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() {
                        break;
                    }
                }
                let _ = stream.write_all(response.as_bytes());
                let _ = stream.flush();
            }
        });
        format!("http://{address}/v1/chat")
    }

    #[test]
    fn tcp_reads_status_headers_body() {
        let url = serve_once(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{}",
        );
        let transport = TcpTransport::default();
        let mut response = transport
            .execute(&Request::new("GET", &url))
            .unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.header("content-type"), Some("application/json"));
        assert_eq!(response.read_text().unwrap(), "{}");
    }

    #[test]
    fn parse_url_defaults() {
        let url = parse_url("https://ai-gateway.kilo.ai/api/v1").unwrap();
        assert_eq!(url.host, "ai-gateway.kilo.ai");
        assert_eq!(url.port, 443);
        assert_eq!(url.path, "/api/v1");
        let url = parse_url("http://127.0.0.1:8080/x?y=1").unwrap();
        assert_eq!(url.port, 8080);
        assert_eq!(url.path, "/x?y=1");
    }

    #[test]
    fn tcp_rejects_https() {
        let transport = TcpTransport::default();
        let error = transport
            .execute(&Request::new("GET", "https://example.invalid/"))
            .unwrap_err();
        assert!(error.contains("CurlTransport"), "{error}");
    }

    #[test]
    fn skips_openssl_banner_before_http() {
        let raw = b"CONNECTED(00000003)\nverify error:num=0\n---\nHTTP/1.1 200 OK\r\nX-Test: yes\r\n\r\nhello";
        let mut reader = BufReader::new(&raw[..]);
        let (status, headers) = read_head_skipping_banner(&mut reader).unwrap();
        assert_eq!(status, 200);
        assert_eq!(headers.get("x-test").map(String::as_str), Some("yes"));
        let mut body = String::new();
        reader.read_to_string(&mut body).unwrap();
        assert_eq!(body, "hello");
    }

    #[test]
    fn decodes_chunked_body() {
        let raw = b"4\r\nWiki\r\n5\r\npedia\r\n0\r\n\r\n";
        let headers = BTreeMap::from([(
            "transfer-encoding".to_string(),
            "chunked".to_string(),
        )]);
        let mut body = decoded_body(200, &headers, BufReader::new(&raw[..]));
        let mut text = String::new();
        body.read_to_string(&mut text).unwrap();
        assert_eq!(text, "Wikipedia");
    }

    #[test]
    fn decodes_chunked_sse_lines() {
        let raw = b"d\r\ndata: hello\n\n\r\n0\r\n\r\n";
        let headers = BTreeMap::from([(
            "transfer-encoding".to_string(),
            "chunked; charset=utf-8".to_string(),
        )]);
        let mut body = decoded_body(200, &headers, BufReader::new(&raw[..]));
        let mut line = String::new();
        body.read_line(&mut line).unwrap();
        assert_eq!(line, "data: hello\n");
        line.clear();
        body.read_line(&mut line).unwrap();
        assert_eq!(line, "\n");
    }

    #[test]
    fn limits_content_length_body() {
        let raw = b"helloEXTRA";
        let headers = BTreeMap::from([("content-length".to_string(), "5".to_string())]);
        let mut body = decoded_body(200, &headers, BufReader::new(&raw[..]));
        let mut text = String::new();
        body.read_to_string(&mut text).unwrap();
        assert_eq!(text, "hello");
    }

    struct FailingTransport {
        name: &'static str,
        error: &'static str,
        https_only: bool,
    }

    impl Transport for FailingTransport {
        fn name(&self) -> &'static str {
            self.name
        }

        fn supports(&self, url: &str) -> bool {
            !self.https_only || url.starts_with("https://")
        }

        fn execute(&self, _request: &Request) -> Result<Response, String> {
            Err(self.error.to_string())
        }
    }

    struct FixedTransport;

    impl Transport for FixedTransport {
        fn name(&self) -> &'static str {
            "fixed"
        }

        fn execute(&self, _request: &Request) -> Result<Response, String> {
            Ok(Response::new(
                200,
                BTreeMap::new(),
                Box::new(std::io::Cursor::new(b"ok".to_vec())),
            ))
        }
    }

    #[test]
    fn fallback_retries_broken_transport() {
        let fallback = FallbackTransport::new(vec![
            Arc::new(FailingTransport {
                name: "curl",
                error: "CANNOT LINK EXECUTABLE \"curl\": cannot locate symbol",
                https_only: true,
            }),
            Arc::new(FixedTransport),
        ]);
        let mut response = fallback
            .execute(&Request::new("GET", "https://example.invalid/"))
            .unwrap();
        assert_eq!(response.read_text().unwrap(), "ok");
    }

    #[test]
    fn fallback_does_not_retry_real_error() {
        let fallback = FallbackTransport::new(vec![
            Arc::new(FailingTransport {
                name: "curl",
                error: "provider từ chối request",
                https_only: true,
            }),
            Arc::new(FixedTransport),
        ]);
        let error = fallback
            .execute(&Request::new("GET", "https://example.invalid/"))
            .unwrap_err();
        assert!(error.contains("provider từ chối request"), "{error}");
        assert!(!error.contains("fixed"), "{error}");
    }

    #[test]
    fn fallback_skips_transport_for_other_scheme() {
        let fallback = FallbackTransport::new(vec![Arc::new(TcpTransport::default())]);
        let error = fallback
            .execute(&Request::new("GET", "https://example.invalid/"))
            .unwrap_err();
        assert!(error.contains("không có transport nào hỗ trợ"), "{error}");
    }

    #[test]
    fn repair_commands_install_openssl_before_curl() {
        let commands = repair_commands("pkg");
        assert!(commands.len() >= 2, "pkg cần update rồi install");
        assert_eq!(commands[0].0, "pkg");
        let install = commands.last().unwrap();
        assert_eq!(install.0, "pkg");
        let args = install.1.join(" ");
        let openssl = args.find("openssl").expect("phải cài openssl");
        let curl = args.find("curl").expect("phải cài curl");
        assert!(openssl < curl, "openssl phải trước curl: {args}");
        assert!(commands.iter().any(|(program, _)| program == "pkg"));
        assert!(repair_commands("winget").is_empty());
    }

    #[test]
    fn repair_hint_mentions_repair_openssl_and_libssl() {
        let hint = repair_hint(true);
        assert!(hint.contains("harness repair"), "{hint}");
        assert!(hint.contains("openssl"), "{hint}");
        assert!(hint.contains("libssl") || hint.contains("package manager"), "{hint}");
    }
}
