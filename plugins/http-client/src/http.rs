//! HTTP 请求发送（reqwest）。
//!
//! 超时、鉴权（Basic/Bearer）、自定义头、请求体均在 Rust 侧处理；
//! 响应体超过 [`MAX_BODY_CAPTURE`] 截断保护，避免大响应撑爆前端。

use anyhow::{anyhow, Result};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

/// 默认超时 30s，上限 5 分钟
const DEFAULT_TIMEOUT_MS: u64 = 30_000;
const MAX_TIMEOUT_MS: u64 = 300_000;
/// 响应体捕获上限（超出截断）
const MAX_BODY_CAPTURE: usize = 2 * 1024 * 1024;
/// 自定义头数量上限，防止误构造超大请求
const MAX_HEADER_COUNT: usize = 64;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HeaderPair {
    pub key: String,
    pub value: String,
}

/// 鉴权助手：前端选择后由后端拼 Authorization 头
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AuthConfig {
    Basic { username: String, password: String },
    Bearer { token: String },
}

#[derive(Debug, Deserialize)]
pub struct SendRequestParams {
    pub method: String,
    pub url: String,
    #[serde(default)]
    pub headers: Vec<HeaderPair>,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub auth: Option<AuthConfig>,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

#[derive(Debug, Serialize)]
pub struct HttpResponse {
    pub status: u16,
    pub status_text: String,
    pub headers: Vec<HeaderPair>,
    pub body: String,
    pub body_truncated: bool,
    pub duration_ms: u64,
    pub size_bytes: usize,
}

/// RFC 7617 Basic 认证值：`Base64(user:pass)`
pub fn basic_auth_value(username: &str, password: &str) -> String {
    use base64::engine::general_purpose::STANDARD;
    format!("Basic {}", STANDARD.encode(format!("{username}:{password}")))
}

pub async fn send_request(params: SendRequestParams) -> Result<HttpResponse> {
    let method = reqwest::Method::from_bytes(params.method.trim().to_uppercase().as_bytes())
        .map_err(|_| anyhow!("无效的 HTTP 方法: {}", params.method.trim()))?;

    let url = params.url.trim();
    if url.is_empty() {
        return Err(anyhow!("URL 不能为空"));
    }
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return Err(anyhow!("仅支持 http/https 协议"));
    }
    if params.headers.len() > MAX_HEADER_COUNT {
        return Err(anyhow!("请求头数量超过上限 {MAX_HEADER_COUNT}"));
    }

    let timeout_ms = params
        .timeout_ms
        .unwrap_or(DEFAULT_TIMEOUT_MS)
        .clamp(1, MAX_TIMEOUT_MS);
    let client = reqwest::Client::builder()
        .timeout(Duration::from_millis(timeout_ms))
        .build()?;

    let mut req = client.request(method, url);
    for h in &params.headers {
        let key = h.key.trim();
        if key.is_empty() {
            continue;
        }
        req = req.header(key, h.value.as_str());
    }
    match &params.auth {
        Some(AuthConfig::Basic { username, password }) => {
            req = req.header(reqwest::header::AUTHORIZATION, basic_auth_value(username, password));
        }
        Some(AuthConfig::Bearer { token }) => {
            req = req.header(reqwest::header::AUTHORIZATION, format!("Bearer {token}"));
        }
        None => {}
    }
    // 与 curl/Postman 一致：body 非空就发送，不按方法强行剥离
    if let Some(body) = params.body {
        if !body.is_empty() {
            req = req.body(body);
        }
    }

    let start = Instant::now();
    let mut resp = req.send().await?;
    let status = resp.status();
    let status_text = status.canonical_reason().unwrap_or("").to_string();
    let headers: Vec<HeaderPair> = resp
        .headers()
        .iter()
        .map(|(k, v)| HeaderPair {
            key: k.as_str().to_string(),
            value: v.to_str().unwrap_or("").to_string(),
        })
        .collect();

    // 分块读取，超过上限即截断，不等整个响应下载完
    let mut body_bytes: Vec<u8> = Vec::new();
    let mut truncated = false;
    while let Some(chunk) = resp.chunk().await? {
        let room = MAX_BODY_CAPTURE - body_bytes.len();
        if chunk.len() > room {
            body_bytes.extend_from_slice(&chunk[..room]);
            truncated = true;
            break;
        }
        body_bytes.extend_from_slice(&chunk);
    }
    let duration_ms = start.elapsed().as_millis() as u64;

    Ok(HttpResponse {
        status: status.as_u16(),
        status_text,
        headers,
        body: String::from_utf8_lossy(&body_bytes).into_owned(),
        body_truncated: truncated,
        duration_ms,
        size_bytes: body_bytes.len(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    /// 一次性 mock HTTP 服务：接受一个连接，回固定响应体，返回（地址, 原始请求读取句柄）
    fn spawn_mock(body: &'static str) -> (String, std::thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 65536];
            let n = stream.read(&mut buf).unwrap();
            let raw = String::from_utf8_lossy(&buf[..n]).to_string();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            stream.write_all(resp.as_bytes()).unwrap();
            raw
        });
        (format!("http://{addr}"), handle)
    }

    fn params(method: &str, url: String) -> SendRequestParams {
        SendRequestParams {
            method: method.to_string(),
            url,
            headers: Vec::new(),
            body: None,
            auth: None,
            timeout_ms: Some(5000),
        }
    }

    #[test]
    fn basic_auth_value_matches_rfc7617() {
        assert_eq!(basic_auth_value("user", "pass"), "Basic dXNlcjpwYXNz");
        // 密码含冒号：只分割第一个冒号
        assert_eq!(basic_auth_value("a", "b:c"), "Basic YTpiOmM=");
    }

    #[test]
    fn rejects_invalid_method() {
        let err = worktools_plugin_api::runtime::shared()
            .block_on(send_request(params("FOO??", "http://127.0.0.1/x".into())))
            .unwrap_err();
        assert!(err.to_string().contains("无效的 HTTP 方法"));
    }

    #[test]
    fn rejects_empty_url() {
        let err = worktools_plugin_api::runtime::shared()
            .block_on(send_request(params("GET", String::new())))
            .unwrap_err();
        assert!(err.to_string().contains("URL 不能为空"));
    }

    #[test]
    fn rejects_non_http_scheme() {
        let err = worktools_plugin_api::runtime::shared()
            .block_on(send_request(params("GET", "ftp://example.com/x".into())))
            .unwrap_err();
        assert!(err.to_string().contains("http/https"));
    }

    #[test]
    fn sends_headers_auth_and_body() {
        let (base, handle) = spawn_mock(r#"{"ok":true}"#);
        let p = SendRequestParams {
            method: "POST".into(),
            url: format!("{base}/echo"),
            headers: vec![HeaderPair {
                key: "X-Test".into(),
                value: "abc".into(),
            }],
            body: Some(r#"{"a":1}"#.into()),
            auth: Some(AuthConfig::Basic {
                username: "user".into(),
                password: "pass".into(),
            }),
            timeout_ms: Some(5000),
        };
        let resp = worktools_plugin_api::runtime::shared()
            .block_on(send_request(p))
            .unwrap();

        assert_eq!(resp.status, 200);
        assert_eq!(resp.status_text, "OK");
        assert_eq!(resp.body, r#"{"ok":true}"#);
        assert!(!resp.body_truncated);
        assert_eq!(resp.size_bytes, r#"{"ok":true}"#.len());
        assert!(resp
            .headers
            .iter()
            .any(|h| h.key.eq_ignore_ascii_case("content-type")
                && h.value.contains("application/json")));
        assert!(resp.duration_ms <= 5000);

        // mock 收到的原始请求：方法行、自定义头、Basic 鉴权、请求体全部到位
        let raw = handle.join().unwrap();
        assert!(raw.starts_with("POST /echo HTTP/1.1"));
        assert!(raw.to_ascii_lowercase().contains("x-test: abc"));
        assert!(raw.contains("Basic dXNlcjpwYXNz"));
        assert!(raw.contains(r#"{"a":1}"#));
    }

    #[test]
    fn bearer_token_reaches_server() {
        let (base, handle) = spawn_mock("{}");
        let p = SendRequestParams {
            auth: Some(AuthConfig::Bearer {
                token: "tok123".into(),
            }),
            ..params("GET", format!("{base}/auth"))
        };
        worktools_plugin_api::runtime::shared()
            .block_on(send_request(p))
            .unwrap();
        let raw = handle.join().unwrap();
        assert!(raw.contains("Bearer tok123"));
    }
}
