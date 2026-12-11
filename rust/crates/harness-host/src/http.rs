//! HTTP client tối giản, không phụ thuộc crate.
//!
//! Có hai transport cùng một trait:
//!
//! - [`TcpTransport`] nói HTTP/1.1 trực tiếp qua `TcpStream` (chỉ `http://`).
//!   Dùng cho test offline và endpoint nội bộ.
//! - [`CurlTransport`] gọi binary `curl` (mặc định). Cần curl vì TLS không có
//!   trong std; curl cũng lo HTTP/2, proxy và certificate của hệ điều hành.
//!
//! Cả hai trả body dạng stream để parser SSE đọc từng dòng, không đệm cả
//! response vào RAM.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::Arc;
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
    loop {
        let mut line = String::new();
        if reader
            .read_line(&mut line)
            .map_err(|err| format!("đọc status line lỗi: {err}"))?
            == 0
        {
            return Err("kết nối đóng trước khi có response".to_string());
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
        Ok(Response::new(status, headers, Box::new(reader)))
    }
}

// -- curl transport ----------------------------------------------------

pub struct CurlTransport {
    pub program: String,
    pub timeout: Duration,
}

impl Default for CurlTransport {
    fn default() -> Self {
        Self {
            program: std::env::var("HARNESS_CURL").unwrap_or_else(|_| "curl".to_string()),
            timeout: Duration::from_secs(180),
        }
    }
}

impl CurlTransport {
    pub fn available(&self) -> bool {
        Command::new(&self.program)
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
    }

    fn build(&self, request: &Request) -> Command {
        let timeout = request.timeout.unwrap_or(self.timeout);
        let mut command = Command::new(&self.program);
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
        "curl"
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

// -- chọn transport -----------------------------------------------------

/// Transport mặc định: curl nếu có, ngược lại TCP (chỉ chạy được http://).
pub fn detect() -> (Arc<dyn Transport>, &'static str) {
    if let Ok(value) = std::env::var("HARNESS_HTTP") {
        if value == "tcp" {
            return (Arc::new(TcpTransport::default()), "tcp (HARNESS_HTTP=tcp)");
        }
    }
    let curl = CurlTransport::default();
    if curl.available() {
        return (Arc::new(curl), "curl");
    }
    (
        Arc::new(TcpTransport::default()),
        "tcp (không thấy curl, chỉ gọi được http://)",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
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
}
