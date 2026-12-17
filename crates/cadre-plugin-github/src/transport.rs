//! HTTP 传输。生产用 `curl` 子进程（不引入 TLS 依赖），测试用录制的响应回放。
//!
//! 凭据只经 stdin 交给 curl 的配置（`-K -`），不出现在进程参数里。

use std::collections::BTreeMap;
use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// 一次 HTTP 请求。`path` 是相对 API 根的路径，带查询串。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Request {
    pub method: String,
    pub path: String,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub body: Option<Value>,
}

/// 一次 HTTP 响应。头名一律小写。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Response {
    pub status: u16,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub body: Value,
}

impl Response {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .map(String::as_str)
    }
}

pub trait Transport {
    /// 传输层失败（连不上、curl 不在）返回 Err；HTTP 错误码照常返回 Response。
    fn send(&mut self, base: &str, req: &Request) -> Result<Response, String>;
}

/// 用 `curl` 发请求。
pub struct CurlTransport;

fn curl_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

impl Transport for CurlTransport {
    fn send(&mut self, base: &str, req: &Request) -> Result<Response, String> {
        let mut cfg = String::new();
        cfg.push_str(&format!(
            "url = {}\n",
            curl_quote(&format!("{base}{}", req.path))
        ));
        cfg.push_str(&format!("request = {}\n", curl_quote(&req.method)));
        for (k, v) in &req.headers {
            cfg.push_str(&format!("header = {}\n", curl_quote(&format!("{k}: {v}"))));
        }
        if let Some(b) = &req.body {
            cfg.push_str("header = \"Content-Type: application/json\"\n");
            cfg.push_str(&format!("data-binary = {}\n", curl_quote(&b.to_string())));
        }
        let mut child = Command::new("curl")
            .args(["-sS", "--http1.1", "-D", "-", "-K", "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("启动 curl 失败：{e}"))?;
        child
            .stdin
            .take()
            .ok_or("拿不到 curl stdin")?
            .write_all(cfg.as_bytes())
            .map_err(|e| format!("写 curl 配置失败：{e}"))?;
        let out = child
            .wait_with_output()
            .map_err(|e| format!("等 curl 失败：{e}"))?;
        if !out.status.success() {
            return Err(format!(
                "curl 失败：{}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        parse_raw(&String::from_utf8_lossy(&out.stdout))
    }
}

/// 解析 `curl -D -` 的输出：一个或多个头块，然后是正文。跳过 1xx 头块。
pub fn parse_raw(raw: &str) -> Result<Response, String> {
    let mut rest = raw;
    loop {
        let (head, body) = rest
            .split_once("\r\n\r\n")
            .or_else(|| rest.split_once("\n\n"))
            .unwrap_or((rest, ""));
        let mut lines = head.lines();
        let status_line = lines.next().ok_or("响应为空")?;
        let status: u16 = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| format!("状态行不对：{status_line}"))?;
        if (100..200).contains(&status) {
            rest = body;
            continue;
        }
        let mut headers = BTreeMap::new();
        for l in lines {
            if let Some((k, v)) = l.split_once(':') {
                headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
            }
        }
        let body = if body.trim().is_empty() {
            Value::Null
        } else {
            serde_json::from_str(body).unwrap_or_else(|_| Value::String(body.to_string()))
        };
        return Ok(Response {
            status,
            headers,
            body,
        });
    }
}

/// 一条录制的交互。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Interaction {
    pub request: RecordedRequest,
    pub response: Response,
}

/// 录制里的请求：只按方法和路径匹配。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordedRequest {
    pub method: String,
    pub path: String,
}

/// 按顺序回放录制的响应；请求和录制对不上就报错。收到的请求记在 `seen` 里供测试断言。
pub struct ReplayTransport {
    script: Vec<Interaction>,
    next: usize,
    pub seen: Arc<Mutex<Vec<Request>>>,
    /// 设了就把收到的请求（方法、路径、正文，不含请求头）逐行追加到这个文件，
    /// 供跨进程的测试断言插件实际发了什么。
    log: Option<std::path::PathBuf>,
}

impl ReplayTransport {
    pub fn new(script: Vec<Interaction>) -> Self {
        Self {
            script,
            next: 0,
            seen: Arc::default(),
            log: None,
        }
    }

    /// 收到的请求追加写到 `path`（一行一条 JSON，不含请求头，所以没有令牌）。
    pub fn with_log(mut self, path: impl Into<std::path::PathBuf>) -> Self {
        self.log = Some(path.into());
        self
    }

    pub fn from_file(path: &str) -> Result<Self, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("读回放文件 {path}：{e}"))?;
        let script: Vec<Interaction> =
            serde_json::from_str(&text).map_err(|e| format!("回放文件 {path} 格式不对：{e}"))?;
        Ok(Self::new(script))
    }
}

impl Transport for ReplayTransport {
    fn send(&mut self, _base: &str, req: &Request) -> Result<Response, String> {
        self.seen.lock().unwrap().push(req.clone());
        if let Some(path) = &self.log {
            let line =
                serde_json::json!({ "method": req.method, "path": req.path, "body": req.body });
            let mut f = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .map_err(|e| format!("写请求日志 {}：{e}", path.display()))?;
            writeln!(f, "{line}").map_err(|e| format!("写请求日志：{e}"))?;
        }
        let Some(i) = self.script.get(self.next) else {
            return Err(format!("回放已用完，多出请求 {} {}", req.method, req.path));
        };
        if i.request.method != req.method || i.request.path != req.path {
            return Err(format!(
                "回放第 {} 条期望 {} {}，收到 {} {}",
                self.next + 1,
                i.request.method,
                i.request.path,
                req.method,
                req.path
            ));
        }
        self.next += 1;
        Ok(i.response.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_curl_output_skipping_continue() {
        let raw = "HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 201 Created\r\nETag: \"abc\"\r\nLink: <x>; rel=\"next\"\r\n\r\n{\"id\":1}";
        let r = parse_raw(raw).unwrap();
        assert_eq!(r.status, 201);
        assert_eq!(r.header("ETag"), Some("\"abc\""));
        assert_eq!(r.body["id"], 1);
    }

    #[test]
    fn quotes_curl_config_values() {
        assert_eq!(curl_quote("a\"b\\c\nd"), "\"a\\\"b\\\\c\\nd\"");
    }
}
