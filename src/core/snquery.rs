//! SHJ 观星台「在线测试结果查询」：给个 SN，直接向服务端要结果（不扫日志目录）。
//!
//! 契约与 `shj-platform/docs/第三方对接-测试结果接口.md` 对齐：
//!   - `POST /api/auth/shj-login`   SHJ 账号登录（第三方对接推荐入口）
//!   - `POST /api/auth/mes-login`   MES 账号登录（口令在客户 MES，首次登录自动建号）
//!   - `GET  /api/client/sn-results?sn=&limit=`  按 SN 取测试结果；`found=false` = 没测过（不是错误）
//!
//! 设计口径：
//!   - 轻量网络：HTTP 用 `std::net`，HTTPS 用系统 TLS（Windows SChannel，自动信任系统/企业根证书，如新域名 https://api.heg-shj.com）。
//!   - **账号类型自动回退**：两类账号互斥（用错登录入口服务端回 400 并给出应换的接口），
//!     本模块按错误文案自动换一次入口 —— 现场只填「账号 + 口令」，不用先判断账号类型。
//!   - **离线不拦产线**：查询失败按行记 `查询失败` + 原因，是否判 FAIL 由 `offline_ok` 决定。
//!   - `SN$板卡SN` / `SN#后缀` 都按整机 SN 查（服务端 `sn_base` 归一列），本模块原样传 SN。

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// 认证入口（与用户配置的 `shj_auth_mode` 对应）
pub const AUTH_AUTO: &str = "auto";
pub const AUTH_SHJ: &str = "shj";
pub const AUTH_MES: &str = "mes";

pub const PATH_SHJ_LOGIN: &str = "/api/auth/shj-login";
pub const PATH_MES_LOGIN: &str = "/api/auth/mes-login";
pub const PATH_REFRESH: &str = "/api/auth/refresh";
/// 主查询入口（按 SN / 批次号 / 工单号，支持 `*` 通配）：返回过站记录数组
pub const PATH_COMBINED: &str = "/api/pass-query/combined";
/// 单条记录完整日志下载前缀：`{PATH_RECORD}/{id}/log`
pub const PATH_RECORD: &str = "/api/pass-query/record";

/// 数据类型：测试数据（记录数组） / 完整日志文件（逐条下载原始 .log）
pub const DATA_TEST: &str = "test_data";
pub const DATA_LOG: &str = "full_logs";

// ---------------------------------------------------------------- 错误

/// 查询错误（分类，便于上层决定「重登 / 换入口 / 只记日志」）
#[derive(Debug, Clone)]
pub enum SnError {
    /// base URL 不合法 / https 不支持
    Url(String),
    /// 网络层：连不上、超时、读写失败
    Io(String),
    /// HTTP 协议层：状态行/分块非法
    Http(String),
    /// 服务端非 2xx（含状态码与响应体，便于排障）
    Status(u16, String),
    /// JSON 解析失败
    Json(String),
}

impl std::fmt::Display for SnError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SnError::Url(m) => write!(f, "地址错误：{m}"),
            SnError::Io(m) => write!(f, "网络错误：{m}"),
            SnError::Http(m) => write!(f, "HTTP 协议错误：{m}"),
            SnError::Status(c, b) => {
                // 服务端错误体是 `{"error":"中文说明"}`：只留说明，别把整段 JSON 怼进表格
                let msg = error_field(b);
                if msg.is_empty() {
                    write!(f, "服务端返回 {c}")
                } else {
                    write!(f, "服务端返回 {c}：{msg}")
                }
            }
            SnError::Json(m) => write!(f, "JSON 解析失败：{m}"),
        }
    }
}

impl std::error::Error for SnError {}

impl SnError {
    /// 凭证问题（token 过期/无权限）—— 上层据此 refresh 或重新登录
    pub fn is_unauthorized(&self) -> bool {
        matches!(self, SnError::Status(401, _) | SnError::Status(403, _))
    }
    /// 取服务端错误体里的中文说明（`{"error":"..."}`）
    pub fn server_error(&self) -> String {
        match self {
            SnError::Status(_, b) => error_field(b),
            _ => String::new(),
        }
    }
}

pub type Result<T> = std::result::Result<T, SnError>;

fn error_field(body: &str) -> String {
    serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| v.get("error").and_then(|e| e.as_str()).map(|s| s.to_string()))
        .unwrap_or_else(|| body.trim().chars().take(200).collect())
}

/// 错误/响应文本截断（界面与 R 结论里不放整段 JSON）
fn brief(s: &str) -> String {
    let t: String = s.chars().take(200).collect();
    if s.chars().count() > 200 {
        format!("{t}…")
    } else {
        t
    }
}

// ---------------------------------------------------------------- 极简 HTTP/1.1

struct Resp {
    status: u16,
    body: Vec<u8>,
}

impl Resp {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).to_string()
    }
}

/// 把 `http://或https://host[:port]/base` 拆成 (host, port, base_path)
fn split_base(base: &str) -> Result<(String, u16, String)> {
    let b = base.trim().trim_end_matches('/');
    let (rest, default_port) = match b.strip_prefix("http://") {
        Some(r) => (r, 80u16),
        None => match b.strip_prefix("https://") {
            Some(r) => (r, 443u16),
            None => return Err(SnError::Url(format!("地址必须以 http:// 或 https:// 开头：{base}"))),
        },
    };
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], rest[i..].to_string()),
        None => (rest, String::new()),
    };
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) => (
            h.to_string(),
            p.parse::<u16>().map_err(|_| SnError::Url(format!("端口不合法：{p}")))?,
        ),
        None => (authority.to_string(), default_port),
    };
    if host.is_empty() {
        return Err(SnError::Url(format!("主机名为空：{base}")));
    }
    Ok((host, port, path))
}

/// RFC3986 query 值编码（SN 里常有 `$` `#` `+` 空格，必须编码）
pub fn encode_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(*b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[cfg(windows)]
type TlsStreamKind = schannel::tls_stream::TlsStream<TcpStream>;
// 非 Windows 暂不启用 HTTPS（占位类型保证可编译；connect_stream 会明确报错）
#[cfg(not(windows))]
type TlsStreamKind = TcpStream;

enum Conn {
    Plain(TcpStream),
    Tls(Box<TlsStreamKind>),
}

impl Read for Conn {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Conn::Plain(s) => s.read(buf),
            Conn::Tls(s) => s.read(buf),
        }
    }
}

impl Write for Conn {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            Conn::Plain(s) => s.write(buf),
            Conn::Tls(s) => s.write(buf),
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Conn::Plain(s) => s.flush(),
            Conn::Tls(s) => s.flush(),
        }
    }
}

/// 建立 TCP / TLS 连接：HTTPS 在 Windows 走系统 SChannel（自动信任 Windows 证书存储里的根证书/企业 CA，如 SHJ Local Dev Root CA）
fn connect_stream(host: &str, port: u16, use_tls: bool, timeout: Duration) -> Result<Conn> {
    let addr = format!("{host}:{port}");
    let sock = addr
        .to_socket_addrs()
        .map_err(|e| SnError::Io(format!("解析 {addr} 失败：{e}")))?
        .next()
        .ok_or_else(|| SnError::Io(format!("{addr} 没有可用地址")))?;
    let tcp = TcpStream::connect_timeout(&sock, timeout).map_err(|e| SnError::Io(format!("连接 {addr} 失败：{e}")))?;
    tcp.set_read_timeout(Some(timeout)).ok();
    tcp.set_write_timeout(Some(timeout)).ok();
    let _ = tcp.set_nodelay(true);
    if !use_tls {
        return Ok(Conn::Plain(tcp));
    }
    #[cfg(windows)]
    {
        use schannel::schannel_cred::{Direction, SchannelCred};
        let cred = SchannelCred::builder()
            .acquire(Direction::Outbound)
            .map_err(|e| SnError::Io(format!("初始化 TLS 凭证失败：{e}")))?;
        let mut builder = schannel::tls_stream::Builder::new();
        builder.domain(host);
        // 2026-12-28 按要求：SHJ 生产网关使用自签/私有根证书，对 heg-shj.com 域名跳过证书校验
        let lower = host.to_ascii_lowercase();
        if lower == "heg-shj.com" || lower.ends_with(".heg-shj.com") {
            builder.accept_invalid_hostnames(true);
            builder.verify_callback(|_| Ok(()));
        }
        let stream = builder
            .connect(cred, tcp)
            .map_err(|e| SnError::Io(format!("TLS 握手失败（{host}）：{e}")))?;
        return Ok(Conn::Tls(Box::new(stream)));
    }
    #[cfg(not(windows))]
    {
        let _ = tcp;
        Err(SnError::Io("当前平台暂不支持 HTTPS，请用 http:// 地址或 Windows 版".into()))
    }
}

fn request(
    base: &str,
    method: &str,
    path_and_query: &str,
    token: Option<&str>,
    json_body: Option<&str>,
    timeout: Duration,
) -> Result<Resp> {
    let b = base.trim().trim_end_matches('/');
    if !(b.starts_with("http://") || b.starts_with("https://")) {
        return Err(SnError::Url(format!("地址必须以 http:// 或 https:// 开头：{base}")));
    }
    let use_tls = b.starts_with("https://");
    let (host, port, base_path) = split_base(base)?;
    let path = format!("{base_path}{path_and_query}");
    let addr = format!("{host}:{port}");
    let mut stream = connect_stream(&host, port, use_tls, timeout)?;

    let mut req = String::with_capacity(256);
    req.push_str(&format!("{method} {path} HTTP/1.1\r\n"));
    req.push_str(&format!("Host: {addr}\r\n"));
    req.push_str("Accept: application/json\r\n");
    req.push_str("Connection: close\r\n");
    req.push_str("User-Agent: findany-snquery/1.1\r\n");
    if let Some(t) = token {
        req.push_str(&format!("Authorization: Bearer {t}\r\n"));
    }
    if let Some(body) = json_body {
        req.push_str("Content-Type: application/json; charset=utf-8\r\n");
        req.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    req.push_str("\r\n");
    if let Some(body) = json_body {
        req.push_str(body);
    }
    stream.write_all(req.as_bytes()).map_err(|e| SnError::Io(format!("发送失败：{e}")))?;
    stream.flush().ok();

    // Connection: close → 读到 EOF；少数服务端不主动关连接，容忍超时（已发的数据仍能拿到）
    let mut raw = Vec::with_capacity(4096);
    let mut buf = [0u8; 8192];
    loop {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                raw.extend_from_slice(&buf[..n]);
                if let Some((head, body)) = split_head_body(&raw) {
                    if let Some(len) = content_length(head) {
                        if body.len() >= len {
                            break;
                        }
                    }
                }
            }
            Err(e) if e.kind() == ErrorKind::ConnectionReset => break,
            Err(e) if e.kind() == ErrorKind::WouldBlock || e.kind() == ErrorKind::TimedOut => break,
            Err(e) => return Err(SnError::Io(format!("读取失败：{e}"))),
        }
    }
    if raw.is_empty() {
        return Err(SnError::Io("服务端没有返回任何数据（拒绝连接或超时）".into()));
    }
    let (head, body_bytes) = split_head_body(&raw).ok_or_else(|| SnError::Http("响应缺少头部结束标记".into()))?;
    let head_str = String::from_utf8_lossy(head);
    let mut lines = head_str.lines();
    let status_line = lines.next().unwrap_or_default();
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| SnError::Http(format!("状态行不合法：{status_line}")))?;

    let mut chunked = false;
    let mut clen: Option<usize> = None;
    for l in lines {
        let Some((k, v)) = l.split_once(':') else { continue };
        let k = k.trim().to_ascii_lowercase();
        let v = v.trim();
        match k.as_str() {
            "transfer-encoding" if v.to_ascii_lowercase().contains("chunked") => chunked = true,
            "content-length" => clen = v.parse().ok(),
            _ => {}
        }
    }
    let body = if chunked {
        decode_chunked(body_bytes)?
    } else {
        match clen {
            Some(n) if body_bytes.len() >= n => body_bytes[..n].to_vec(),
            _ => body_bytes.to_vec(),
        }
    };
    Ok(Resp { status, body })
}

/// GET 二进制下载（带进度）：返回响应体字节；用于观星台客户端更新包下载。
fn download_get<F: FnMut(u64, Option<u64>)>(full: &str, token: Option<&str>, timeout: Duration, mut on_progress: F) -> Result<Vec<u8>> {
    let (use_tls, rest) = if let Some(r) = full.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = full.strip_prefix("http://") {
        (false, r)
    } else {
        return Err(SnError::Url(format!("下载地址不合法：{full}")));
    };
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) => (h.to_string(), p.parse::<u16>().map_err(|_| SnError::Url(format!("端口不合法：{p}")))?),
        None => (authority.to_string(), if use_tls { 443 } else { 80 }),
    };
    if host.is_empty() {
        return Err(SnError::Url(format!("下载地址缺少主机名：{full}")));
    }
    let addr = format!("{host}:{port}");
    let mut stream = connect_stream(&host, port, use_tls, timeout)?;
    let mut req = String::with_capacity(320);
    req.push_str(&format!("GET {path} HTTP/1.1\r\n"));
    req.push_str(&format!("Host: {addr}\r\n"));
    req.push_str("Accept: application/octet-stream\r\n");
    req.push_str("Connection: close\r\n");
    req.push_str("User-Agent: findany-update/1.0\r\n");
    if let Some(t) = token {
        req.push_str(&format!("Authorization: Bearer {t}\r\n"));
    }
    req.push_str("\r\n");
    stream.write_all(req.as_bytes()).map_err(|e| SnError::Io(format!("发送下载请求失败：{e}")))?;
    stream.flush().ok();
    let mut raw: Vec<u8> = Vec::with_capacity(1 << 20);
    let mut buf = [0u8; 16384];
    loop {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                raw.extend_from_slice(&buf[..n]);
                if let Some((head, body)) = split_head_body(&raw) {
                    if let Some(clen) = content_length(head) {
                        let loaded = body.len().min(clen) as u64;
                        on_progress(loaded, Some(clen as u64));
                        if body.len() >= clen {
                            break;
                        }
                    } else {
                        on_progress(body.len() as u64, None);
                    }
                } else {
                    on_progress(raw.len() as u64, None);
                }
            }
            Err(e) if e.kind() == ErrorKind::ConnectionReset => break,
            Err(e) if e.kind() == ErrorKind::WouldBlock || e.kind() == ErrorKind::TimedOut => break,
            Err(e) => return Err(SnError::Io(format!("读取下载响应失败：{e}"))),
        }
    }
    if raw.is_empty() {
        return Err(SnError::Io("下载更新包：服务端没有返回任何数据".into()));
    }
    let (head, body_bytes) = split_head_body(&raw).ok_or_else(|| SnError::Http("下载响应缺少头部结束标记".into()))?;
    let head_str = String::from_utf8_lossy(head);
    let mut lines = head_str.lines();
    let status_line = lines.next().unwrap_or_default();
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| SnError::Http(format!("下载响应状态行不合法：{status_line}")))?;
    let mut chunked = false;
    let mut clen: Option<usize> = None;
    for l in lines {
        let Some((k, v)) = l.split_once(':') else { continue };
        let k = k.trim().to_ascii_lowercase();
        let v = v.trim();
        match k.as_str() {
            "transfer-encoding" if v.to_ascii_lowercase().contains("chunked") => chunked = true,
            "content-length" => clen = v.parse().ok(),
            _ => {}
        }
    }
    let body = if chunked {
        decode_chunked(body_bytes)?
    } else {
        match clen {
            Some(n) if body_bytes.len() >= n => body_bytes[..n].to_vec(),
            _ => body_bytes.to_vec(),
        }
    };
    if !(200..300).contains(&status) {
        let txt = String::from_utf8_lossy(&body).chars().take(300).collect::<String>();
        return Err(SnError::Status(status, txt));
    }
    on_progress(body.len() as u64, Some(body.len() as u64));
    Ok(body)
}

fn split_head_body(raw: &[u8]) -> Option<(&[u8], &[u8])> {
    raw.windows(4).position(|w| w == b"\r\n\r\n").map(|i| (&raw[..i], &raw[i + 4..]))
}

fn content_length(head: &[u8]) -> Option<usize> {
    let s = String::from_utf8_lossy(head);
    for l in s.lines() {
        if let Some((k, v)) = l.split_once(':') {
            if k.trim().eq_ignore_ascii_case("content-length") {
                return v.trim().parse().ok();
            }
        }
    }
    None
}

fn decode_chunked(mut data: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let Some(pos) = data.windows(2).position(|w| w == b"\r\n") else { break };
        let line = String::from_utf8_lossy(&data[..pos]).to_string();
        let size_str = line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_str, 16).map_err(|_| SnError::Http(format!("分块长度不合法：{size_str}")))?;
        data = &data[pos + 2..];
        if size == 0 {
            break;
        }
        if data.len() < size {
            out.extend_from_slice(data);
            break;
        }
        out.extend_from_slice(&data[..size]);
        data = &data[size..];
        if data.starts_with(b"\r\n") {
            data = &data[2..];
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------- 响应结构（与服务端字段一一对应）

/// `/api/pass-query/combined` 的过站记录（一条 = 一个工站的一次测试）
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CombinedRecord {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub sn_code: String,
    #[serde(default)]
    pub station_name: String,
    #[serde(default)]
    pub test_result: String,
    #[serde(default)]
    pub test_duration_ms: Option<i64>,
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(default)]
    pub plan_version: Option<String>,
    #[serde(default)]
    pub lot_no: Option<String>,
    #[serde(default)]
    pub model_code: Option<String>,
    /// 原始日志在服务端共享目录里的相对路径（下载用 id，这个字段只做展示/排查）
    #[serde(default)]
    pub logs_url: Option<String>,
    #[serde(default)]
    pub simulated: bool,
    /// 测试平台/版本（如 `e-autotest_v1.2.2`、`hg-autotest-3.0.6`）
    #[serde(default)]
    pub test_platform: Option<String>,
    /// 测试账号（`details.legacy.worker_no`）
    #[serde(default)]
    pub test_account: Option<String>,
    #[serde(default)]
    pub account_nickname: Option<String>,
    #[serde(default)]
    pub bound_operator: Option<String>,
    #[serde(default)]
    pub bound_machine: Option<String>,
}

/// `/api/pass-query/combined` 响应里的 `shj` 段（MES 段本工具不用）
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CombinedShj {
    #[serde(default)]
    pub record_count: i64,
    #[serde(default)]
    pub total: i64,
    #[serde(default)]
    pub passed: i64,
    #[serde(default)]
    pub failed: i64,
    #[serde(default)]
    pub limit: i64,
    #[serde(default)]
    pub offset: i64,
    #[serde(default)]
    pub records: Vec<CombinedRecord>,
}

/// `/api/pass-query/combined` 完整响应（只取 `source/empty_query/shj`）
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CombinedResp {
    #[serde(default)]
    pub empty_query: bool,
    #[serde(default)]
    pub shj: Option<CombinedShj>,
}

impl CombinedResp {
    pub fn records(&self) -> &[CombinedRecord] {
        self.shj.as_ref().map(|s| s.records.as_slice()).unwrap_or(&[])
    }
    pub fn record_count(&self) -> i64 {
        self.shj.as_ref().map(|s| s.record_count).unwrap_or(0)
    }
}

/// 登录回执（只用 token 与账号信息；其余字段忽略 —— 服务端还在演进）
#[allow(dead_code)] // mes_token 等字段只做契约完整性保留（本工具不消费）
#[derive(Debug, Clone, Deserialize, Default)]
pub struct LoginInfo {
    #[serde(default)]
    pub token: String,
    #[serde(default)]
    pub user: Option<LoginUser>,
    /// MES 账号登录时服务端另发 `mes_...` 前缀 token（本工具不用，仅记录）
    #[serde(default)]
    pub mes_token: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct LoginUser {
    #[allow(dead_code)]
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub username: String,
    #[allow(dead_code)]
    #[serde(default)]
    pub roles: Vec<String>,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub account_type: String,
}

// ---------------------------------------------------------------- 客户端

/// 观星台客户端（登录一次、批量查；token 过期自动续一次）
#[derive(Debug, Clone)]
pub struct SnClient {
    base: String,
    token: Option<String>,
    timeout: Duration,
    /// 实际使用的登录入口（shj / mes），仅用于日志与排障
    login_path: String,
}

impl SnClient {
    /// `base` 形如 `http://127.0.0.1:18081`（可带前缀路径）。只校验 URL 形态，不发请求。
    pub fn new(base: &str, timeout: Duration) -> Result<Self> {
        split_base(base)?;
        Ok(Self {
            base: base.trim_end_matches('/').to_string(),
            token: None,
            timeout,
            login_path: PATH_SHJ_LOGIN.to_string(),
        })
    }

    /// 用已有登录态（「配置」界面登录一次拿到的 token）建客户端：不再重复登录
    pub fn with_token(base: &str, token: &str, timeout: Duration) -> Result<Self> {
        let mut c = Self::new(base, timeout)?;
        if token.trim().is_empty() {
            return Err(SnError::Url("登录态 token 为空".into()));
        }
        c.token = Some(token.trim().to_string());
        Ok(c)
    }

    pub fn login_path(&self) -> &str {
        &self.login_path
    }

    /// 查询观星台「客户端更新」：按应用（findany）+ 当前平台画像匹配当前发布包（需已登录 token）。
    pub fn get_client_version(&self, app_key: &str) -> Result<Value> {
        let os = if cfg!(target_os = "windows") { "windows" } else if cfg!(target_os = "macos") { "macos" } else { "linux" };
        let arch = match std::env::consts::ARCH {
            "x86_64" => "x86_64",
            "aarch64" => "arm64",
            "x86" => "x86",
            "loongarch64" => "loongarch",
            _ => "all",
        };
        let path = format!(
            "/api/client/version?app_key={}&os={}&arch={}&renderer=auto&chip_vendor=all",
            encode_component(app_key), encode_component(os), encode_component(arch)
        );
        let resp = request(&self.base, "GET", &path, self.token.as_deref(), None, self.timeout)?;
        let text = resp.text();
        if !(200..300).contains(&resp.status) {
            return Err(SnError::Status(resp.status, text));
        }
        serde_json::from_str(&text).map_err(|e| SnError::Json(format!("{e}：{}", brief(&text))))
    }

    /// 下载观星台发布的客户端更新包（zip 字节，带 Bearer token；回调已下载字节/总字节）。
    pub fn download_client_release<F: FnMut(u64, Option<u64>)>(&self, download_url: &str, on_progress: F) -> Result<Vec<u8>> {
        let base = self.base.trim().trim_end_matches('/');
        let u = download_url.trim();
        let full = if u.starts_with("http://") || u.starts_with("https://") {
            u.to_string()
        } else if u.starts_with('/') {
            let scheme = if base.starts_with("https://") { "https://" } else { "http://" };
            let rest = base.strip_prefix("https://").or_else(|| base.strip_prefix("http://")).unwrap_or(base);
            let authority = rest.split('/').next().unwrap_or(rest);
            format!("{scheme}{authority}{u}")
        } else {
            format!("{base}/{u}")
        };
        download_get(&full, self.token.as_deref(), self.timeout, on_progress)
    }

    pub fn account_type(&self) -> String {
        if self.login_path == PATH_MES_LOGIN {
            "mes".to_string()
        } else {
            "shj".to_string()
        }
    }

    /// 登录。`mode` = auto / shj / mes：auto 时先走 SHJ 入口，服务端提示「该账号是 MES 账号」再换 MES 入口（反之亦然）。
    pub fn login(&mut self, username: &str, password: &str, mode: &str) -> Result<LoginInfo> {
        let first = match mode {
            AUTH_MES => PATH_MES_LOGIN,
            AUTH_SHJ => PATH_SHJ_LOGIN,
            _ => PATH_SHJ_LOGIN,
        };
        match self.post_login(first, username, password) {
            Ok(info) => Ok(info),
            Err(e) => {
                // 只有「账号类型用错入口」才换一次：服务端会在文案里点名应换的接口
                let msg = e.server_error();
                let other = if msg.contains("mes-login") {
                    Some(PATH_MES_LOGIN)
                } else if msg.contains("shj-login") {
                    Some(PATH_SHJ_LOGIN)
                } else {
                    None
                };
                match other {
                    Some(p) if mode == AUTH_AUTO && p != first => self.post_login(p, username, password),
                    _ => Err(e),
                }
            }
        }
    }

    fn post_login(&mut self, path: &str, username: &str, password: &str) -> Result<LoginInfo> {
        #[derive(Serialize)]
        struct Body<'a> {
            username: &'a str,
            password: &'a str,
        }
        let body = serde_json::to_string(&Body { username, password }).map_err(|e| SnError::Json(e.to_string()))?;
        let resp = request(&self.base, "POST", path, None, Some(&body), self.timeout)?;
        let text = resp.text();
        if !(200..300).contains(&resp.status) {
            return Err(SnError::Status(resp.status, text));
        }
        let info: LoginInfo = serde_json::from_str(&text).map_err(|e| SnError::Json(format!("{e}：{}", brief(&text))))?;
        if info.token.trim().is_empty() {
            return Err(SnError::Json(format!("登录响应里没有 token：{text}")));
        }
        self.token = Some(info.token.clone());
        self.login_path = path.to_string();
        Ok(info)
    }

    /// 滑动续期（`POST /api/auth/refresh`，用当前 token 换新 token）
    pub fn refresh(&mut self) -> Result<()> {
        let token = self.token.clone().ok_or_else(|| SnError::Status(401, "尚未登录".into()))?;
        let resp = request(&self.base, "POST", PATH_REFRESH, Some(&token), Some("{}"), self.timeout)?;
        let text = resp.text();
        if !(200..300).contains(&resp.status) {
            return Err(SnError::Status(resp.status, text));
        }
        let info: LoginInfo = serde_json::from_str(&text).map_err(|e| SnError::Json(format!("{e}：{}", brief(&text))))?;
        if info.token.trim().is_empty() {
            return Err(SnError::Json(format!("续期响应里没有 token：{text}")));
        }
        self.token = Some(info.token);
        Ok(())
    }

    /// **主查询**：一个检索词（SN / 批次号 / 工单号）查过站记录数组。
    ///
    /// 服务端 `sn` 与 `order_no` 是两个参数（`order_no` 兼容工单与批次，且支持 `*` 通配），
    /// 界面只给一个检索框：先按 `sn` 查，一条都没有再按 `order_no` 查 —— 用户输什么都行。
    pub fn combined(&self, keyword: &str, limit: i64) -> Result<CombinedResp> {
        let lim = limit.clamp(1, 10_000);
        let kw = encode_component(keyword);
        let first = self.get_json::<CombinedResp>(&format!("{PATH_COMBINED}?source=shj&sn={kw}&limit={lim}"))?;
        if first.record_count() > 0 || first.empty_query {
            return Ok(first);
        }
        self.get_json::<CombinedResp>(&format!("{PATH_COMBINED}?source=shj&order_no={kw}&limit={lim}"))
    }

    fn get_json<T: serde::de::DeserializeOwned>(&self, path_and_query: &str) -> Result<T> {
        let resp = request(&self.base, "GET", path_and_query, self.token.as_deref(), None, self.timeout)?;
        let text = resp.text();
        if !(200..300).contains(&resp.status) {
            return Err(SnError::Status(resp.status, text));
        }
        serde_json::from_str(&text).map_err(|e| SnError::Json(format!("{e}：{}", brief(&text))))
    }

    /// 单条记录的创建时间（UTC RFC3339）：用于判断本次上传是「新增」还是「服务端已有」。
    pub fn record_created_at(&self, id: &str) -> Option<String> {
        let path = format!("{PATH_RECORD}/{}", encode_component(id));
        let v: Value = self.get_json(&path).ok()?;
        v.get("created_at").and_then(|x| x.as_str()).map(|s| s.to_string())
    }

    /// 下载单条记录的完整 `.log`（404 = 服务端没有存这份日志，按「缺失」记录，不是网络错误）
    pub fn record_log(&self, id: &str) -> Result<Vec<u8>> {
        let path = format!("{PATH_RECORD}/{}/log", encode_component(id));
        let resp = request(&self.base, "GET", &path, self.token.as_deref(), None, self.timeout)?;
        if !(200..300).contains(&resp.status) {
            return Err(SnError::Status(resp.status, resp.text()));
        }
        Ok(resp.body)
    }

    /// token 过期（401/403）时续一次；续不上就重新登录一次。
    fn recover_auth(&mut self, username: &str, password: &str, mode: &str) -> Result<()> {
        if self.refresh().is_ok() {
            return Ok(());
        }
        self.login(username, password, mode).map(|_| ())
    }
}

// ---------------------------------------------------------------- SN 清单解析

/// 把界面上的多行 SN 文本拆成去重清单：换行 / 逗号 / 分号 / 制表符 / 空格都算分隔符。
/// 空行与重复项丢弃（重复查同一个 SN 只会浪费往返）；大小写不折叠（SN 大小写有意义）。
pub fn parse_sn_list(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for unit in text.split(|c: char| c == '\n' || c == '\r' || c == ',' || c == ';' || c == '\t' || c == ' ') {
        let s = unit.trim();
        if s.is_empty() {
            continue;
        }
        if !out.iter().any(|x| x == s) {
            out.push(s.to_string());
        }
    }
    out
}

// ---------------------------------------------------------------- 查询执行

/// 一次在线检索的全部参数（由 `SearchConfig` 的 `[shj]` 段组装）
#[derive(Debug, Clone)]
pub struct SnQueryCfg {
    pub base_url: String,
    pub username: String,
    pub password: String,
    /// auto / shj / mes
    pub auth_mode: String,
    /// 「配置」界面登录一次拿到的 token：有就直接用登录态，不再重复登录
    pub token: Option<String>,
    /// 检索词（SN / 批次号 / 工单号；支持 `*` 通配），一行一个或多个逗号分隔
    pub keywords: Vec<String>,
    /// 测试平台过滤（空=全部；按 `test_platform` 子串匹配，如 `e-autotest`、`hg-autotest`）
    pub platform: String,
    /// 工站过滤（空=全部；精确匹配 `station_name`，如 `IFT`）
    pub station: String,
    /// 数据类型：`test_data` 测试数据 / `full_logs` 完整日志文件
    pub data_type: String,
    /// 完整日志下载的落地根目录（`test_data` 时不用）
    pub out_dir: String,
    /// 每次查询最多取多少条记录（1..=10000）
    pub limit: i64,
    pub timeout_sec: f64,
}

impl SnQueryCfg {
    pub fn from_cfg(cfg: &crate::core::config::SearchConfig) -> Self {
        Self {
            base_url: cfg.shj_base_url.trim().to_string(),
            username: cfg.shj_username.trim().to_string(),
            password: cfg.shj_password.clone(),
            auth_mode: cfg.shj_auth_mode.clone(),
            token: None,
            keywords: parse_sn_list(&cfg.shj_sn_list),
            platform: cfg.shj_platform.trim().to_string(),
            station: cfg.shj_station.trim().to_string(),
            data_type: cfg.shj_data_type.clone(),
            out_dir: cfg.out_dir.clone(),
            limit: cfg.shj_limit.clamp(1, 10_000),
            timeout_sec: cfg.shj_timeout_sec,
        }
    }
    /// 是否要下载完整日志
    pub fn wants_logs(&self) -> bool {
        self.data_type == DATA_LOG
    }
}

/// 查询结论汇总（界面统计条与 R<...>R 结论共用这一份）
#[derive(Debug, Clone, Default)]
pub struct SnOutcome {
    /// 检索词个数
    pub keywords: usize,
    /// 命中的过站记录条数
    pub records: usize,
    /// 命中的 SN 台数（去重）
    pub sns: usize,
    /// 通过 / 未通过（按记录的结果统计）
    pub passed: usize,
    pub failed: usize,
    /// 一个检索词都没查到记录（正常结论，不是错误）
    pub missing: usize,
    /// 查询失败（网络/权限/协议）
    pub errors: usize,
    /// 完整日志：下载成功 / 服务端缺失
    pub logs_ok: usize,
    pub logs_missing: usize,
    /// 服务端报告的总记录数（跨检索词取最大）：大于本次取回条数说明被 limit 截断
    pub server_total: i64,
    /// 产物批次目录（完整日志落地处；测试数据为导出目录）
    pub batch_dir: String,
    /// 第一条失败原因（登录失败/地址不可用/查询报错）：界面与 R 结论直接显示，
    /// 不再只报「查询失败 1」让人猜
    pub error_note: String,
    pub elapsed: f64,
    pub cancelled: bool,
}

/// 一行的结论（界面「结论」列）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnState {
    Record,
    NotFound,
    Error,
}

impl SnState {
    pub fn as_str(&self) -> &'static str {
        match self {
            SnState::Record => "已过站",
            SnState::NotFound => "未找到",
            SnState::Error => "查询失败",
        }
    }
}

/// 一条过站记录 → 表格 / Excel 的一行（行结构与其它模式一致：Map）。
///
/// `rel_path` 是行索引键（`upsert_filter_row` 按它 O(1) 定位）：有记录 id 用 id
/// （同一条记录重复查只更新一行），没有 id（未找到 / 查询失败）用「检索词#序号」。
pub fn record_row(idx: usize, keyword: &str, rec: &CombinedRecord, log_file: &str, note: &str) -> Map<String, Value> {
    let mut m = Map::new();
    let put = |m: &mut Map<String, Value>, k: &str, v: String| {
        m.insert(k.to_string(), Value::String(v));
    };
    let key = if rec.id.trim().is_empty() { format!("{keyword}#{idx}") } else { rec.id.clone() };
    put(&mut m, "idx", (idx + 1).to_string());
    put(&mut m, "rel_path", key);
    put(&mut m, "keyword", keyword.to_string());
    put(&mut m, "sn", rec.sn_code.clone());
    put(&mut m, "state", SnState::Record.as_str().to_string());
    put(&mut m, "result", result_label(&rec.test_result));
    put(&mut m, "station", rec.station_name.clone());
    put(&mut m, "platform", rec.test_platform.clone().unwrap_or_default());
    put(&mut m, "lot_no", rec.lot_no.clone().unwrap_or_default());
    // combined 的汇总行不返回工单号（doc §3.1：需要工单请查单条完整结果），这里留空
    put(&mut m, "order_no", String::new());
    put(&mut m, "model_code", rec.model_code.clone().unwrap_or_default());
    put(&mut m, "plan_version", rec.plan_version.clone().unwrap_or_default());
    let acct = rec.test_account.clone().unwrap_or_default();
    let nick = rec.account_nickname.clone().unwrap_or_default();
    put(
        &mut m,
        "test_account",
        if nick.is_empty() { acct } else { format!("{acct}（{nick}）") },
    );
    put(&mut m, "bound_operator", rec.bound_operator.clone().unwrap_or_default());
    put(&mut m, "duration_s", fmt_secs(rec.test_duration_ms));
    put(&mut m, "test_at", fmt_time(rec.created_at.as_deref()));
    put(&mut m, "record_id", rec.id.clone());
    put(&mut m, "simulated", if rec.simulated { "模拟".into() } else { String::new() });
    put(&mut m, "log_file", log_file.to_string());
    put(&mut m, "logs_url", rec.logs_url.clone().unwrap_or_default());
    put(&mut m, "error", note.to_string());
    m
}

/// 未找到 / 查询失败的一行（没有记录可展示，但检索词要留在表里，方便核对）
pub fn plain_row(idx: usize, keyword: &str, state: SnState, note: &str) -> Map<String, Value> {
    let mut m = Map::new();
    let put = |m: &mut Map<String, Value>, k: &str, v: String| {
        m.insert(k.to_string(), Value::String(v));
    };
    put(&mut m, "idx", (idx + 1).to_string());
    put(&mut m, "rel_path", format!("{keyword}#{idx}"));
    put(&mut m, "keyword", keyword.to_string());
    put(&mut m, "sn", String::new());
    put(&mut m, "state", state.as_str().to_string());
    put(&mut m, "error", note.to_string());
    m
}

/// 记录结果 → 人看的判定
fn result_label(r: &str) -> String {
    match r.trim().to_ascii_lowercase().as_str() {
        "pass" | "passed" => "通过".to_string(),
        "fail" | "failed" => "未通过".to_string(),
        "pending" => "待定".to_string(),
        "aborted" => "中止".to_string(),
        "" => String::new(),
        other => other.to_string(),
    }
}

/// 时间：服务端给带偏移的 RFC3339（明细 +08:00，聚合 +00:00）→ 统一显示成本机时间。
/// 解析失败就原样保留（宁可显示原串，也不要把真实时间吞成空）。
fn fmt_time(s: Option<&str>) -> String {
    let Some(s) = s.map(str::trim).filter(|s| !s.is_empty()) else { return String::new() };
    match chrono::DateTime::parse_from_rfc3339(s) {
        Ok(dt) => dt.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M:%S").to_string(),
        Err(_) => s.to_string(),
    }
}

fn fmt_secs(ms: Option<i64>) -> String {
    match ms {
        Some(v) if v >= 0 => format!("{:.1}", v as f64 / 1000.0),
        _ => String::new(),
    }
}

/// 表格 / Excel 的列定义（表头 → 字段名）。**界面表与 Excel 用同一张表**，改列只改这一处。
pub fn sn_cols() -> Vec<(&'static str, &'static str)> {
    vec![
        ("序号", "idx"),
        ("检索词", "keyword"),
        ("SN", "sn"),
        ("结论", "state"),
        ("结果", "result"),
        ("工站", "station"),
        ("平台", "platform"),
        ("批次", "lot_no"),
        ("工单", "order_no"),
        ("机型", "model_code"),
        ("方案版本", "plan_version"),
        ("测试账号", "test_account"),
        ("授权操作员", "bound_operator"),
        ("耗时(秒)", "duration_s"),
        ("测试时间", "test_at"),
        ("记录ID", "record_id"),
        ("模拟", "simulated"),
        ("日志文件", "log_file"),
        ("说明", "error"),
    ]
}

/// 跑一轮在线查询（同步；GUI 的 worker 与 `--auto` 共用这一处）。
///
/// - `on_log`：人看的进度/告警
/// - `on_progress`：(已完成, 总数, 当前 SN, 当前状态)
/// - `on_item`：每查完一台回调一行（界面即时出表；无窗口模式也用它落产物）
///
/// 登录失败直接返回 `errors=sns.len()` 的结论（不逐台重试：口令错重试只会放大失败次数）。
pub fn run(
    cfg: &SnQueryCfg,
    cancel: &AtomicBool,
    on_log: &dyn Fn(&str, &str),
    on_progress: &dyn Fn(usize, usize, &str, &str),
    on_item: &mut dyn FnMut(&Map<String, Value>),
) -> SnOutcome {
    let t0 = Instant::now();
    let mut out = SnOutcome { keywords: cfg.keywords.len(), ..Default::default() };
    if cfg.keywords.is_empty() {
        on_log("err", "检索词为空：在左侧输入 SN / 批次号 / 工单号（逗号或换行分隔，支持 * 通配）");
        out.error_note = "检索词为空".into();
        out.elapsed = round2(t0.elapsed().as_secs_f64());
        return out;
    }
    let timeout = Duration::from_secs_f64(cfg.timeout_sec.max(0.5));
    // 「配置」界面登录过就直接用登录态（不再重复登录）；没登录态才走账号口令
    let has_session = cfg.token.as_deref().map(|t| !t.trim().is_empty()).unwrap_or(false);
    let mut client = match if has_session {
        SnClient::with_token(&cfg.base_url, cfg.token.as_deref().unwrap_or(""), timeout)
    } else {
        SnClient::new(&cfg.base_url, timeout)
    } {
        Ok(c) => c,
        Err(e) => {
            on_log("err", &format!("SHJ 地址不可用：{e}"));
            out.error_note = format!("SHJ 地址不可用：{e}");
            out.errors = cfg.keywords.len();
            for (i, kw) in cfg.keywords.iter().enumerate() {
                on_item(&plain_row(i, kw, SnState::Error, &out.error_note));
            }
            out.elapsed = round2(t0.elapsed().as_secs_f64());
            return out;
        }
    };
    // 完整日志：先建批次目录（建不出来也继续查，只是这一轮不落文件）
    let log_dir = if cfg.wants_logs() {
        match crate::core::exporter::make_batch_dir(&cfg.out_dir) {
            Ok(b) => {
                let d = std::path::Path::new(&b.path).join("logs");
                let _ = std::fs::create_dir_all(&d);
                out.batch_dir = b.path.clone();
                on_log("info", &format!("完整日志落地目录：{}", d.display()));
                Some(d)
            }
            Err(e) => {
                on_log("warn", &format!("创建日志目录失败（{e}）：本轮只查不落文件"));
                None
            }
        }
    } else {
        None
    };
    // 登录：账号类型用错入口时 SDK 会自动换一次（auto 模式）；已有登录态则跳过
    if has_session {
        on_log("info", &format!("使用「配置」里已登录的 SHJ 会话：{}（账号 {}）", cfg.base_url, cfg.username));
    } else {
        on_log("info", &format!("登录 SHJ：{}（账号 {}）…", cfg.base_url, cfg.username));
    }
    match if has_session {
        Ok(crate::core::snquery::LoginInfo::default())
    } else {
        client.login(&cfg.username, &cfg.password, &cfg.auth_mode)
    } {
        Ok(info) => {
            // 账号类型以「实际走通的登录入口」为准（auto 模式可能换过入口）；
            // 服务端返回的 user.account_type 只作为兜底展示。
            let at = {
                let from_client = client.account_type();
                if from_client.is_empty() {
                    info.user
                        .as_ref()
                        .map(|u| {
                            if u.account_type.is_empty() {
                                u.source.clone()
                            } else {
                                u.account_type.clone()
                            }
                        })
                        .unwrap_or_default()
                } else {
                    from_client
                }
            };
            on_log(
                "ok",
                &format!(
                    "{}：{}（账号类型 {}，登录入口 {}）",
                    if has_session { "登录态有效" } else { "登录成功" },
                    info.user.as_ref().map(|u| u.username.clone()).unwrap_or_else(|| cfg.username.clone()),
                    if at.is_empty() { "未知".into() } else { at },
                    client.login_path()
                ),
            );
        }
        Err(e) => {
            on_log("err", &format!("登录失败：{e}"));
            out.error_note = format!("登录失败：{e}");
            out.errors = cfg.keywords.len();
            // 每个检索词都落一行「查询失败」，省得表格空白让人以为「搜不到」
            for (i, kw) in cfg.keywords.iter().enumerate() {
                on_item(&plain_row(i, kw, SnState::Error, &out.error_note));
            }
            out.elapsed = round2(t0.elapsed().as_secs_f64());
            return out;
        }
    }

    let mut seen_sns: Vec<String> = Vec::new();
    let mut row_idx = 0usize;
    // 同一个记录 id 可能被多个检索词命中（例如 SN 与批次都能查到同一条）：只下一次日志
    let mut log_paths: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    for (i, kw) in cfg.keywords.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            out.cancelled = true;
            on_log("warn", &format!("已取消：完成 {}/{}，其余未查询", i, cfg.keywords.len()));
            break;
        }
        on_progress(i, cfg.keywords.len(), kw, "查询中…");
        let mut got = client.combined(kw, cfg.limit);
        // token 过期：续一次再查（不重试 403 —— 那要管理员去配权限）
        if let Err(e) = &got {
            if e.is_unauthorized() {
                let why = e.to_string();
                on_log("warn", &format!("{kw}：{why}，尝试续期/重登…"));
                match client.recover_auth(&cfg.username, &cfg.password, &cfg.auth_mode) {
                    Ok(()) => got = client.combined(kw, cfg.limit),
                    Err(e2) => on_log("err", &format!("{kw}：续期失败（{e2}），按查询失败记录")),
                }
            }
        }
        match &got {
            Ok(resp) => {
                out.server_total = out.server_total.max(resp.shj.as_ref().map(|s| s.total).unwrap_or(0));
                let mut kept = 0usize;
                for rec in resp.records() {
                    if !cfg.station.is_empty() && rec.station_name != cfg.station {
                        continue;
                    }
                    let platform = rec.test_platform.clone().unwrap_or_default();
                    if !cfg.platform.is_empty()
                        && !platform.to_ascii_lowercase().contains(&cfg.platform.to_ascii_lowercase())
                    {
                        continue;
                    }
                    kept += 1;
                    out.records += 1;
                    if rec.test_result.eq_ignore_ascii_case("pass") {
                        out.passed += 1;
                    } else {
                        out.failed += 1;
                    }
                    if !seen_sns.iter().any(|s| s == &rec.sn_code) {
                        seen_sns.push(rec.sn_code.clone());
                    }
                    // 完整日志：逐条下原始 .log（404=服务端没存这份，按缺失记，不算查询失败）
                    let mut log_file = String::new();
                    let mut note = String::new();
                    if cfg.wants_logs() {
                        if let Some(p) = log_paths.get(&rec.id) {
                            log_file = p.clone();
                            on_item(&record_row(row_idx, kw, rec, &log_file, &note));
                            row_idx += 1;
                            continue;
                        }
                        match client.record_log(&rec.id) {
                            Ok(bytes) => {
                                out.logs_ok += 1;
                                if let Some(dir) = &log_dir {
                                    let name = format!(
                                        "{}_{}_{}.log",
                                        sanitize(&rec.sn_code),
                                        sanitize(&rec.station_name),
                                        rec.id.chars().take(8).collect::<String>()
                                    );
                                    let p = dir.join(&name);
                                    match std::fs::write(&p, &bytes) {
                                        Ok(_) => {
                                            log_file = p.to_string_lossy().to_string();
                                            log_paths.insert(rec.id.clone(), log_file.clone());
                                        }
                                        Err(e) => note = format!("日志写盘失败：{e}"),
                                    }
                                }
                            }
                            Err(SnError::Status(404, _)) => {
                                out.logs_missing += 1;
                                note = "服务端没有存这份日志".into();
                            }
                            Err(e) => {
                                out.logs_missing += 1;
                                note = format!("日志下载失败：{e}");
                            }
                        }
                    }
                    on_item(&record_row(row_idx, kw, rec, &log_file, &note));
                    row_idx += 1;
                }
                if kept == 0 {
                    out.missing += 1;
                    let why = if resp.records().is_empty() {
                        "平台没有匹配记录（没测过 / 批次不存在）"
                    } else {
                        "有记录，但被工站 / 平台筛选条件过滤掉了"
                    };
                    on_item(&plain_row(row_idx, kw, SnState::NotFound, why));
                    row_idx += 1;
                    on_log("info", &format!("{kw}：{why}"));
                } else {
                    on_log("ok", &format!("{kw}：命中 {kept} 条过站记录"));
                }
            }
            Err(e) => {
                out.errors += 1;
                if out.error_note.is_empty() {
                    out.error_note = e.to_string();
                }
                on_item(&plain_row(row_idx, kw, SnState::Error, &e.to_string()));
                row_idx += 1;
                on_log("err", &format!("{kw}：查询失败（{e}）"));
            }
        }
        on_progress(i + 1, cfg.keywords.len(), kw, if got.is_ok() { "完成" } else { "失败" });
    }
    out.sns = seen_sns.len();
    out.elapsed = round2(t0.elapsed().as_secs_f64());
    out
}

/// 结论（R<...>R 与界面收尾共用）：`ok` = 无查询失败 且 至少一台已测；
/// `offline_ok=true` 时「查询失败」不判 FAIL（断网只记日志、不拦产线）。
pub fn verdict(out: &SnOutcome, offline_ok: bool) -> (String, bool) {
    let logs = if out.logs_ok + out.logs_missing > 0 {
        format!("，日志 下载 {} / 缺失 {}", out.logs_ok, out.logs_missing)
    } else {
        String::new()
    };
    // 失败原因直接进结论（否则只有「查询失败 1」，看不出是登录错、地址错还是权限错）
    let err_note = if out.errors > 0 && !out.error_note.is_empty() {
        format!("（{}）", brief(&out.error_note))
    } else {
        String::new()
    };
    let content = format!(
        "在线检索 {} 个词：记录 {} 条（通过 {} / 未通过 {}），涉及 SN {} 台，未找到 {}，查询失败 {}{}{}{}，耗时 {}s{}",
        out.keywords,
        out.records,
        out.passed,
        out.failed,
        out.sns,
        out.missing,
        out.errors,
        err_note,
        // 服务端总数大于取回条数 = 被「最多记录数」截断，直接提示怎么全取
        if out.server_total > out.records as i64 {
            format!(
                "（平台共 {} 条，本次取 {} 条；调大「最多记录数」可全取）",
                out.server_total, out.records
            )
        } else {
            String::new()
        },
        logs,
        out.elapsed,
        if out.cancelled { "，已取消" } else { "" }
    );
    let ok = if out.keywords == 0 {
        false
    } else if out.errors > 0 {
        offline_ok
    } else {
        out.records > 0
    };
    (content, ok)
}

/// 文件名清洗（完整日志落地用）
fn sanitize(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
            o.push(c);
        } else {
            o.push('_');
        }
    }
    if o.is_empty() {
        "x".to_string()
    } else {
        o
    }
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

// ---------------------------------------------------------------- 后台执行（GUI 用）

/// worker 与 UI 共享的实时进度（Atomic：界面每帧读，不受事件通道堆积影响）
#[derive(Debug, Default)]
pub struct SnHandle {
    pub cancel: AtomicBool,
    pub done: AtomicUsize,
    pub total: AtomicUsize,
    /// 当前 SN 与状态（带锁：字符串没法塞进 Atomic）
    pub now: Mutex<(String, String)>,
}

impl SnHandle {
    /// (已完成, 总数, 当前 SN, 当前状态)
    pub fn progress(&self) -> (usize, usize, String, String) {
        let (sn, st) = self.now.lock().map(|g| g.clone()).unwrap_or_default();
        (self.done.load(Ordering::Relaxed), self.total.load(Ordering::Relaxed), sn, st)
    }
}

/// worker 事件（有界通道背压：UI 卡住时 worker 停下等，不会把几万行堆在内存里）
pub enum SnEvent {
    Log(String, String),
    Progress,
    /// 一台查完 → 一行结果（Map 与表格/导出同一份结构）
    Item(Map<String, Value>),
    Done(SnOutcome),
}

/// 起后台线程跑一轮在线查询。返回共享句柄（取消 / 实时进度）。
pub fn spawn(cfg: SnQueryCfg, tx: SyncSender<SnEvent>) -> Arc<SnHandle> {
    let handle = Arc::new(SnHandle::default());
    handle.total.store(cfg.keywords.len(), Ordering::Relaxed);
    let h = Arc::clone(&handle);
    std::thread::spawn(move || {
        let tx_log = tx.clone();
        let tx_prog = tx.clone();
        let tx_item = tx.clone();
        let on_log = move |lvl: &str, msg: &str| {
            let _ = tx_log.send(SnEvent::Log(lvl.to_string(), msg.to_string()));
        };
        let h_prog = Arc::clone(&h);
        let on_progress = move |done: usize, total: usize, sn: &str, st: &str| {
            h_prog.done.store(done, Ordering::Relaxed);
            h_prog.total.store(total, Ordering::Relaxed);
            if let Ok(mut g) = h_prog.now.lock() {
                *g = (sn.to_string(), st.to_string());
            }
            let _ = tx_prog.send(SnEvent::Progress);
        };
        let mut on_item = |row: &Map<String, Value>| {
            let _ = tx_item.send(SnEvent::Item(row.clone()));
        };
        let out = run(&cfg, &h.cancel, &on_log, &on_progress, &mut on_item);
        let _ = tx.send(SnEvent::Done(out));
    });
    handle
}

// ---------------------------------------------------------------- 测试

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_and_encode() {
        assert_eq!(split_base("http://127.0.0.1:18081").unwrap(), ("127.0.0.1".into(), 18081, "".into()));
        assert_eq!(split_base("http://gw/shj").unwrap(), ("gw".into(), 80, "/shj".into()));
        assert_eq!(split_base("https://api.heg-shj.com").unwrap(), ("api.heg-shj.com".into(), 443, "".into()));
        assert_eq!(split_base("https://api.heg-shj.com/shj/").unwrap(), ("api.heg-shj.com".into(), 443, "/shj".into()));
        assert!(split_base("ftp://h").is_err());
        assert_eq!(encode_component("A$B#C D"), "A%24B%23C%20D");
    }

    #[test]
    fn chunked_decode_works() {
        let raw = b"5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n";
        assert_eq!(decode_chunked(raw).unwrap(), b"hello world".to_vec());
    }

    #[test]
    fn sn_list_parses_and_dedupes() {
        let got = parse_sn_list("SN-A\nSN-B, SN-C;SN-A\t\n  SN-D  ");
        assert_eq!(got, vec!["SN-A", "SN-B", "SN-C", "SN-D"]);
        assert!(parse_sn_list("  \n\n").is_empty());
    }

    #[test]
    fn not_found_is_normal() {
        let row = plain_row(0, "NOPE", SnState::NotFound, "平台没有匹配记录");
        assert_eq!(row.get("state").unwrap(), "未找到");
        assert_eq!(row.get("rel_path").unwrap(), "NOPE#0");
    }

    #[test]
    fn found_row_maps_summary() {
        // /api/pass-query/combined 的 shj 段（doc §3.1 响应样例）
        let json = r#"{"source":"shj","empty_query":false,"shj":{"record_count":1,"total":1,"passed":1,"failed":0,
          "records":[{"id":"rec-1","sn_code":"SN-1","station_name":"FFT","test_result":"pass",
            "test_duration_ms":1500,"created_at":"2026-07-25T08:05:12+00:00",
            "plan_version":"LEGACY::FFT::v1","lot_no":"LOT-1","model_code":"X1",
            "test_platform":"e-autotest_v1.2.2","test_account":"cd","account_nickname":"陈工"}]}}"#;
        let r: CombinedResp = serde_json::from_str(json).unwrap();
        assert_eq!(r.record_count(), 1);
        let row = record_row(4, "LOT-1", &r.records()[0], "D:/out/logs/a.log", "");
        assert_eq!(row.get("state").unwrap(), "已过站");
        assert_eq!(row.get("result").unwrap(), "通过");
        assert_eq!(row.get("station").unwrap(), "FFT");
        assert_eq!(row.get("platform").unwrap(), "e-autotest_v1.2.2");
        assert_eq!(row.get("lot_no").unwrap(), "LOT-1");
        assert_eq!(row.get("duration_s").unwrap(), "1.5");
        assert_eq!(row.get("rel_path").unwrap(), "rec-1");
        assert!(row.get("test_at").unwrap().as_str().unwrap().contains("2026-07-25"));
    }

    #[test]
    fn verdict_rules() {
        let mut o = SnOutcome { keywords: 2, records: 3, sns: 2, passed: 3, elapsed: 0.3, ..Default::default() };
        assert!(verdict(&o, false).1);
        o.errors = 1;
        assert!(!verdict(&o, false).1);
        assert!(verdict(&o, true).1);
        let empty = SnOutcome::default();
        assert!(!verdict(&empty, true).1);
    }

    /// 真实服务端会给 `account_nickname: null` 之类的空值：不能因此整段解析失败
    /// （曾经因为 String 解析 null 报「JSON 解析失败」，把正常批次查成了「查询失败」）
    #[test]
    fn combined_null_fields_are_tolerated() {
        let json = r#"{"source":"shj","empty_query":false,"shj":{"record_count":1,"total":1,"passed":1,"failed":0,
          "records":[{"id":"r1","sn_code":"SN-1","station_name":"FFT","test_result":"pass",
            "test_duration_ms":51340,"created_at":"2026-12-14T16:35:56.701432+00:00",
            "plan_version":"OA3::findany","lot_no":"LOT-1","model_code":"MT71I2GSF",
            "logs_url":"/LOT/FFT/a.log","simulated":false,
            "test_platform":"oa3-log","test_account":"worker",
            "account_nickname":null,"bound_operator":"","bound_machine":""}]}}"#;
        let r: CombinedResp = serde_json::from_str(json).unwrap();
        assert_eq!(r.record_count(), 1);
        let row = record_row(0, "HEG-1", &r.records()[0], "", "");
        assert_eq!(row.get("platform").unwrap(), "oa3-log");
        assert_eq!(row.get("test_account").unwrap(), "worker");
        assert_eq!(row.get("rel_path").unwrap(), "r1");
    }
}
