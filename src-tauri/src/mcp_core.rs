//! P2-4 MCP Core（架构 §3.5）：框架无关的纯逻辑层。
//!
//! 从 mcp.rs 原样搬运：JSON-RPC 帧/错误码、initialize 协议协商、通知 202、10 工具 schema 与分发、
//! Bearer 常量时间校验、Host/Origin 防重绑定/跨站、产物路径穿越防护、脱敏。
//! 所有 handler 返回框架无关的 `HttpReply`，由 mcp_axum.rs / mcp_hyper.rs 各自转换。
//! 语义零改动——本文件是 mcp.rs 对应逻辑的 1:1 搬运，仅供 HTTP 适配层调用。

use crate::app_state::AppState;
use base64::Engine;
use rand::RngCore;
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use subtle::ConstantTimeEq;

pub(crate) const MAX_UPLOAD_BYTES: usize = 64 * 1024 * 1024;
pub(crate) const MAX_JSON_BODY: usize = 96 * 1024 * 1024;
pub(crate) const SUPPORTED_PROTOCOL_VERSIONS: &[&str] = &["2025-03-26", "2024-11-05"];
const ALLOWED_MEDIA_EXTS: &[&str] = &[
    ".png", ".jpg", ".jpeg", ".webp", ".mp4", ".mov", ".mkv", ".wav", ".mp3", ".flac", ".m4a", ".ogg",
    ".safetensors",
];
const SEED_MODES: &[&str] = &["random", "increment", "same"];
const IMAGE_SUBMODES: &[&str] = &["standard", "inpaint"];
const VIDEO_SUBMODES: &[&str] = &["single", "multiref", "fl2va", "inpaint", "dub", "extend"];
const DIFF_MODES: &[&str] = &["auto", "on", "off"];
const SWAP_ENGINES: &[&str] = &["ref2va", "viggle_swap", "viggle_edit"];
const SWAP_DURATION_MODES: &[&str] = &["preview_5s", "full"];
const HISTORY_KINDS: &[&str] = &["", "image", "video", "swap", "upscale"];
const FORBIDDEN_OUTPUT_KEYS: &[&str] = &[
    "abs_path", "host_path", "local_path", "output_path", "file_path", "path", "cmd", "command",
    "full_cmd", "api_key", "llm_api_key", "mcp_token", "token",
    // R5-04: task params / media fields that carry host absolute paths.
    "role_image", "guide_video", "ref_image", "ref_images", "ref_items", "ref_media_ids",
    "extra_images", "extra_ref_images", "extra_media_ids", "canvas_path", "mask_path",
    "input_path", "audio_file", "dub_video", "extend_clip", "first_frame", "last_frame",
    "control_media", "shotsrefs", "out_dir", "models_dir", "spill_dir",
    "ffmpeg_path", "ffprobe_path", "tela_path",
];
pub(crate) const FIREWALL_RULE: &str = "Tela Studio MCP (LAN)";

/// 框架无关 HTTP 响应中间表示（两个 Adapter 都把它转成各自框架的 Response）。
#[derive(Debug, Clone)]
pub struct HttpReply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// 大文件产物流式响应（避免整文件读进内存）；由 Adapter 按 offset/len 分块读出。
    pub file: Option<ArtifactFile>,
}

#[derive(Debug, Clone)]
pub struct ArtifactFile {
    pub path: std::path::PathBuf,
    pub offset: u64,
    pub len: u64,
}

impl HttpReply {
    /// JSON 响应（content-type: application/json）。
    pub fn json(status: u16, body: &Value) -> Self {
        HttpReply {
            status,
            headers: vec![("content-type".to_string(), "application/json".to_string())],
            body: serde_json::to_vec(body).unwrap_or_default(),
            file: None,
        }
    }

    /// 空响应（202 通知 / 204 delete），无 body。
    pub fn empty(status: u16) -> Self {
        HttpReply { status, headers: Vec::new(), body: Vec::new(), file: None }
    }

    /// 字节响应（产物下载 + MIME）。
    pub fn bytes(status: u16, mime: &'static str, body: Vec<u8>) -> Self {
        HttpReply {
            status,
            headers: vec![("content-type".to_string(), mime.to_string())],
            body,
            file: None,
        }
    }

    /// 文件流式响应：body 为空，由 Adapter 按 offset/len 分块读取。
    pub fn file(
        status: u16,
        headers: Vec<(String, String)>,
        path: std::path::PathBuf,
        offset: u64,
        len: u64,
    ) -> Self {
        HttpReply {
            status,
            headers,
            body: Vec::new(),
            file: Some(ArtifactFile { path, offset, len }),
        }
    }
}

/// HTTP 请求头的最小投影（Adapter 从 HeaderMap / Parts.headers 填充，Core 不依赖框架头类型）。
#[derive(Debug, Clone, Default)]
pub struct McpHeaders {
    pub host: String,
    pub origin: String,
    pub authorization: String,
    pub range: String,
}

// ------------------------------------------------------------------ 工具 schema（1:1 mcp.rs）

/// 工具 schema（1:1 移植 mcp_server.py:507-769，10 个）。
pub fn tool_schemas() -> Value {
    let arr = vec![
        json!({"name":"get_capabilities","description":"查询当前 Tela Studio 算力节点的脱敏硬件能力、可用模型列表与渲染队列计数。","inputSchema":{"type":"object","properties":{},"additionalProperties":false}}),
        json!({"name":"upload_media","description":"以 Base64 上传参考图、视频或音频（上限 64 MB），返回受控不透明媒体 ID（upload:<name>）。","inputSchema":{"type":"object","properties":{"filename":{"type":"string","description":"原始文件名（必须包含允许的媒体扩展名）。"},"content_base64":{"type":"string","description":"文件二进制内容的 Base64 编码字符串（解码后不得超过 64 MB）。"}},"required":["filename","content_base64"],"additionalProperties":false}}),
        json!({"name":"submit_image","description":"提交单图/多参考图生成任务到渲染队列（仅支持受控媒体 ID 与白名单生成参数）。","inputSchema":{"type":"object","properties":{"prompt":{"type":"string"},"aspect":{"type":"string"},"megapixels":{"type":"string"},"size":{"type":"string"},"checkpoint":{"type":"string"},"lora":{"type":"string"},"lora_strength":{"type":"number"},"steps":{"type":"integer"},"cfg":{"type":"number"},"seed":{"type":"integer"},"count":{"type":"integer","minimum":1,"maximum":10},"seed_mode":{"type":"string","enum":SEED_MODES},"out_name":{"type":"string"},"ref_media_ids":{"type":"array","items":{"type":"string"}},"submode":{"type":"string","enum":IMAGE_SUBMODES},"canvas_media_id":{"type":"string"},"mask_media_id":{"type":"string"},"mask_invert":{"type":"boolean"},"mask_grow":{"type":"integer","minimum":0,"maximum":128},"mask_feather":{"type":"integer","minimum":0,"maximum":128},"denoise":{"type":"number"},"diff_diffusion":{"type":"string","enum":DIFF_MODES},"facefix":{"type":"boolean"},"color_match":{"type":"string","enum":["off","reinhard"]},"refmods":{"type":"array","items":{"type":"string"}},"spectral":{"type":"string"},"gpu_limit":{"type":"integer","minimum":0,"maximum":100}},"required":["prompt"],"additionalProperties":false}}),
        json!({"name":"submit_video","description":"提交文生/图生/多视频合拍/首尾帧/局部重绘视频生成任务到渲染队列。","inputSchema":{"type":"object","properties":{"prompt":{"type":"string"},"submode":{"type":"string","enum":VIDEO_SUBMODES},"aspect":{"type":"string"},"megapixels":{"type":"string"},"size":{"type":"string"},"seconds":{"type":"number"},"checkpoint":{"type":"string"},"lora":{"type":"string"},"lora_strength":{"type":"number"},"steps":{"type":"integer"},"cfg":{"type":"number"},"seed":{"type":"integer"},"count":{"type":"integer","minimum":1,"maximum":10},"seed_mode":{"type":"string","enum":SEED_MODES},"out_name":{"type":"string"},"single_media_id":{"type":"string"},"first_media_id":{"type":"string"},"last_media_id":{"type":"string"},"ref_media_ids":{"type":"array","items":{"type":"string"}},"canvas_media_id":{"type":"string"},"mask_media_id":{"type":"string"},"mask_invert":{"type":"boolean"},"mask_grow":{"type":"integer","minimum":0,"maximum":128},"mask_feather":{"type":"integer","minimum":0,"maximum":128},"denoise":{"type":"number"},"diff_diffusion":{"type":"string","enum":DIFF_MODES},"facefix":{"type":"boolean"},"refmods":{"type":"array","items":{"type":"string"}},"window_blend":{"type":"string"},"gpu_limit":{"type":"integer","minimum":0,"maximum":100},"guidance":{"type":"string"},"slg":{"type":"string"},"refiner_residency":{"type":"string","enum":["auto","host"]},"metadata_mode":{"type":"string","enum":["embed","sidecar","none"]},"dub_video":{"type":"string"},"audio_mode":{"type":"string","enum":["generate","none","forced"]},"extend_clip":{"type":"string"},"extend_frames":{"type":"integer"},"extend_at":{"type":"integer"},"extend_no_audio":{"type":"boolean"},"extend_soft":{"type":"boolean"},"extend_anchor":{"type":"string","enum":["auto","head","tail"]},"prefix_noise_aug":{"type":"number","minimum":0,"maximum":0.5},"spectral":{"type":"string"}},"required":["prompt"],"additionalProperties":false}}),
        json!({"name":"submit_swap","description":"提交视频换人 / 视频编辑任务（需提供受控角色图 ID 或 RefMod 与驱动视频 ID）。","inputSchema":{"type":"object","properties":{"role_media_id":{"type":"string"},"video_media_id":{"type":"string"},"swap_engine":{"type":"string","enum":SWAP_ENGINES},"extra_media_ids":{"type":"array","items":{"type":"string"}},"refmods":{"type":"array","items":{"type":"string"}},"target_desc":{"type":"string"},"role_desc":{"type":"string"},"custom_prompt":{"type":"string"},"aspect":{"type":"string"},"megapixels":{"type":"string"},"size":{"type":"string"},"duration_mode":{"type":"string","enum":SWAP_DURATION_MODES},"start_sec":{"type":"number"},"seed":{"type":"integer"},"count":{"type":"integer","minimum":1,"maximum":10},"seed_mode":{"type":"string","enum":SEED_MODES},"out_name":{"type":"string"},"pins":{"type":"string"},"keyframe_until":{"type":"number"},"window_blend":{"type":"string"},"spectral":{"type":"string"},"gpu_limit":{"type":"integer","minimum":0,"maximum":100}},"required":["video_media_id"],"additionalProperties":false}}),
        json!({"name":"extract_last_frame","description":"从已完成的视频、换人或超分产物提取末帧图像。","inputSchema":{"type":"object","properties":{"output_id":{"type":"string","description":"格式必须为 video:<rel>、swap:<rel> 或 upscale:<rel>。"}},"required":["output_id"],"additionalProperties":false}}),
        json!({"name":"list_queue","description":"查看当前正在渲染与排队中的任务快照（脱敏视图）。","inputSchema":{"type":"object","properties":{},"additionalProperties":false}}),
        json!({"name":"get_task_status","description":"按 task_id 查询任务状态、进度与 output_id。","inputSchema":{"type":"object","properties":{"task_id":{"type":"string"}},"required":["task_id"],"additionalProperties":false}}),
        json!({"name":"cancel_task","description":"取消排队中或正在运行的渲染任务。","inputSchema":{"type":"object","properties":{"task_id":{"type":"string"}},"required":["task_id"],"additionalProperties":false}}),
        json!({"name":"list_history","description":"查询脱敏的历史生成任务记录（支持按类型、状态与条数过滤）。","inputSchema":{"type":"object","properties":{"kind":{"type":"string","enum":HISTORY_KINDS},"status":{"type":"string"},"limit":{"type":"integer","minimum":1,"maximum":100,"default":20}},"additionalProperties":false}}),
    ];
    Value::Array(arr)
}

pub(crate) fn tool_names() -> HashSet<&'static str> {
    [
        "get_capabilities", "upload_media", "submit_image", "submit_video", "submit_swap",
        "extract_last_frame", "list_queue", "get_task_status", "cancel_task", "list_history",
    ]
    .into_iter()
    .collect()
}

// ------------------------------------------------------------------ 鉴权 / 安全（1:1 mcp.rs）

/// 常量时间 Bearer 比较（等价 hmac.compare_digest）。
pub fn verify_bearer(auth_header: &str, expected: &str) -> bool {
    let expected = expected.trim();
    if expected.is_empty() {
        return false;
    }
    let raw = auth_header.trim();
    let mut parts = raw.splitn(2, char::is_whitespace);
    let scheme = parts.next().unwrap_or("");
    let presented = parts.next().unwrap_or("").trim();
    if !scheme.eq_ignore_ascii_case("bearer") || presented.is_empty() {
        return false;
    }
    bool::from(presented.as_bytes().ct_eq(expected.as_bytes()))
}

/// Host 防 DNS rebinding + Origin 防跨站（1:1 移植 validate_host_and_origin）。
pub fn validate_host_and_origin(host_header: &str, origin_header: &str, expected_port: u16) -> Result<(), String> {
    if !(1..=65535).contains(&expected_port) {
        return Err("Invalid expected MCP port".into());
    }
    let raw = host_header.trim();
    if raw.is_empty() {
        return Err("Missing Host header".into());
    }
    if raw.chars().any(|c| matches!(c, ' ' | '\t' | '\r' | '\n' | '/' | '\\' | '@' | '?' | '#')) {
        return Err("Malformed Host header".into());
    }
    let (hostname, explicit_port) = parse_host(raw)?;
    if !is_allowed_lan_host(&hostname) {
        return Err(format!("Forbidden non-LAN Host header: {}", hostname));
    }
    if let Some(p) = explicit_port {
        if p != expected_port {
            return Err(format!("Host port mismatch: expected {}, got {}", expected_port, p));
        }
    }
    let origin = origin_header.trim();
    if !origin.is_empty() {
        let allowed = [
            format!("http://127.0.0.1:{}", expected_port),
            format!("http://localhost:{}", expected_port),
            format!("http://[::1]:{}", expected_port),
        ];
        if !allowed.iter().any(|a| a.eq_ignore_ascii_case(origin)) {
            return Err("Cross-origin browser requests are forbidden on LAN MCP".into());
        }
    }
    Ok(())
}

fn parse_host(raw: &str) -> Result<(String, Option<u16>), String> {
    let raw = raw.trim();
    if raw.starts_with('[') {
        let end = raw.find(']').ok_or("Malformed IPv6 Host header")?;
        let hostname = raw[1..end].to_string();
        let rest = &raw[end + 1..];
        let port = if rest.is_empty() {
            None
        } else {
            let p = rest.strip_prefix(':').filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit()))
                .ok_or("Invalid port in Host header")?;
            Some(p.parse::<u16>().map_err(|_| "Port out of range in Host header")?)
        };
        return Ok((hostname, port));
    }
    let colons = raw.matches(':').count();
    if colons == 1 {
        let (h, p) = raw.split_once(':').unwrap();
        let port = p.parse::<u16>().map_err(|_| "Invalid Host header")?;
        Ok((h.to_string(), Some(port)))
    } else {
        Ok((raw.to_string(), None))
    }
}

fn is_allowed_lan_host(host: &str) -> bool {
    let h = host.trim().trim_start_matches('[').trim_end_matches(']').to_ascii_lowercase();
    if h.is_empty() {
        return false;
    }
    if h == "localhost" {
        return true;
    }
    let ip: std::net::IpAddr = match h.parse() {
        Ok(v) => v,
        Err(_) => return false,
    };
    match ip {
        std::net::IpAddr::V4(v4) => {
            let o = v4.octets();
            if v4.is_loopback() || v4.is_link_local() {
                return true;
            }
            if o[0] == 10 || (o[0] == 172 && (16..=31).contains(&o[1])) || (o[0] == 192 && o[1] == 168) {
                return true;
            }
            o[0] == 100 && (64..=127).contains(&o[1])
        }
        std::net::IpAddr::V6(v6) => v6.is_loopback(),
    }
}

/// 枚举本机非 loopback / 非 APIPA LAN IPv4（UDP connect 兜底，工具链无关）。
pub fn enumerate_lan_ipv4() -> Vec<String> {
    use std::net::ToSocketAddrs;
    let mut candidates: Vec<String> = Vec::new();
    if let Ok(name) = std::env::var("COMPUTERNAME").or_else(|_| std::env::var("HOSTNAME")) {
        if let Ok(addrs) = (name.as_str(), 0u16).to_socket_addrs() {
            for a in addrs {
                if let std::net::IpAddr::V4(v4) = a.ip() {
                    if valid_lan_v4(&v4) {
                        candidates.push(v4.to_string());
                    }
                }
            }
        }
    }
    for target in ["223.5.5.5:53", "8.8.8.8:53"] {
        if let Ok(sock) = std::net::UdpSocket::bind("0.0.0.0:0") {
            if sock.connect(target).is_ok() {
                if let Ok(addr) = sock.local_addr() {
                    if let std::net::IpAddr::V4(v4) = addr.ip() {
                        if valid_lan_v4(&v4) {
                            candidates.push(v4.to_string());
                        }
                    }
                }
            }
        }
    }
    candidates.sort();
    candidates.dedup();
    candidates
}

fn valid_lan_v4(v4: &std::net::Ipv4Addr) -> bool {
    let o = v4.octets();
    if v4.is_loopback() || v4.is_link_local() || v4.is_unspecified() || v4.is_multicast() {
        return false;
    }
    o[0] == 10
        || (o[0] == 172 && (16..=31).contains(&o[1]))
        || (o[0] == 192 && o[1] == 168)
        || (o[0] == 100 && (64..=127).contains(&o[1]))
}

/// 产物路径穿越防护：仅允许 Normal/CurDir 组件，拒绝 .. / 绝对路径 / 盘符。
/// 不再用字符串 contains("..")，避免误杀 `my..video.mp4` 这类合法文件名。
pub fn is_safe_artifact_rel(path: &std::path::Path) -> bool {
    use std::path::Component;
    if path.as_os_str().is_empty() {
        return false;
    }
    for comp in path.components() {
        match comp {
            Component::Normal(_) | Component::CurDir => {}
            _ => return false,
        }
    }
    true
}

/// percent-decode 产物路径（hyper 的 uri().path() 保留原始 %XX）。
/// 非法 % 转义或解码后非 UTF-8 / 含 NUL 返回 None。
pub fn percent_decode_artifact_rest(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = (bytes[i + 1] as char).to_digit(16)?;
            let lo = (bytes[i + 2] as char).to_digit(16)?;
            let byte = ((hi << 4) | lo) as u8;
            if byte == 0 {
                return None;
            }
            out.push(byte);
            i += 3;
        } else {
            if bytes[i] == 0 {
                return None;
            }
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// 解析单段 HTTP Range；Ok(None)=无 Range，Err=非法/不可满足（返回 416）。
pub(crate) fn parse_http_range(raw: &str, total: u64) -> Result<Option<(u64, u64)>, ()> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(None);
    }
    let spec = raw
        .strip_prefix("bytes=")
        .or_else(|| raw.strip_prefix("BYTES="))
        .ok_or(())?
        .trim();
    if spec.contains(',') {
        return Err(());
    }
    let (a, b) = spec.split_once('-').ok_or(())?;
    if total == 0 {
        return Err(());
    }
    if a.is_empty() {
        let suffix: u64 = b.parse().map_err(|_| ())?;
        if suffix == 0 {
            return Err(());
        }
        let start = total.saturating_sub(suffix);
        Ok(Some((start, total - 1)))
    } else {
        let start: u64 = a.parse().map_err(|_| ())?;
        if start >= total {
            return Err(());
        }
        let end = if b.is_empty() {
            total - 1
        } else {
            b.parse::<u64>().map_err(|_| ())?.min(total - 1)
        };
        if end < start {
            return Err(());
        }
        Ok(Some((start, end)))
    }
}

/// 产物 MIME（按扩展名）。
pub fn mime_from_artifact_path(path: &std::path::Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase().as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "bmp" => "image/bmp",
        "avif" => "image/avif",
        "tif" | "tiff" => "image/tiff",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "mkv" => "video/x-matroska",
        "avi" => "video/x-msvideo",
        "m4v" => "video/x-m4v",
        "wav" => "audio/wav",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "flac" => "audio/flac",
        "ogg" => "audio/ogg",
        "json" => "application/json",
        "txt" | "log" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

// ------------------------------------------------------------------ Core handlers

/// 统一鉴权检查：Host/Origin 防重绑定 + Bearer 常量时间校验。命中返回拒绝响应。
pub fn enforce_guard(app: &AppState, port: u16, headers: &McpHeaders) -> Option<HttpReply> {
    if let Err(reason) = validate_host_and_origin(&headers.host, &headers.origin, port) {
        return Some(HttpReply::json(403, &json!({"detail": reason})));
    }
    let expected = app.mcp.read().map(|m| m.token_snapshot()).unwrap_or_default();
    if !verify_bearer(&headers.authorization, &expected) {
        let mut resp = HttpReply::json(401, &json!({"detail": "Unauthorized: valid Bearer token required"}));
        resp.headers.push(("www-authenticate".to_string(), "Bearer".to_string()));
        return Some(resp);
    }
    None
}

/// POST /mcp 核心：鉴权 + 限位 + JSON-RPC 帧解析 + 分发。
pub async fn mcp_post_core(app: &AppState, port: u16, headers: &McpHeaders, body: &[u8]) -> HttpReply {
    if let Some(denied) = enforce_guard(app, port, headers) {
        return denied;
    }
    if body.len() > MAX_JSON_BODY {
        return HttpReply::json(413, &json!({"detail": "Request body too large"}));
    }
    let payload: Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(_) => return jsonrpc_error(&Value::Null, -32700, "Parse error: invalid JSON"),
    };
    if !payload.is_object() {
        return jsonrpc_error(&Value::Null, -32600, "Invalid Request: payload must be an object");
    }
    if let Some(ver) = payload.get("jsonrpc").and_then(|v| v.as_str()) {
        if ver != "2.0" {
            return jsonrpc_error(payload.get("id").unwrap_or(&Value::Null), -32600, "jsonrpc must be '2.0'");
        }
    }
    let method = payload.get("method").and_then(|v| v.as_str()).unwrap_or("");
    if method.is_empty() {
        return jsonrpc_error(payload.get("id").unwrap_or(&Value::Null), -32600, "missing method");
    }
    let req_id = payload.get("id").cloned().unwrap_or(Value::Null);
    let has_id = payload.get("id").map(|v| !v.is_null()).unwrap_or(false);
    let params = payload.get("params").cloned().unwrap_or(Value::Null);

    // 通知（无 id）。
    if method == "notifications/initialized" || method.starts_with("notifications/") {
        if !has_id {
            return HttpReply::empty(202);
        }
        return jsonrpc_ok(&req_id, &json!({}));
    }
    if method == "initialize" {
        let req_ver = params.get("protocolVersion").and_then(|v| v.as_str()).unwrap_or("").trim();
        let chosen = if SUPPORTED_PROTOCOL_VERSIONS.contains(&req_ver) {
            req_ver
        } else {
            SUPPORTED_PROTOCOL_VERSIONS[0]
        };
        return jsonrpc_ok(&req_id, &json!({
            "protocolVersion": chosen,
            "capabilities": {"tools": {"listChanged": false}},
            "serverInfo": {"name": "tela-studio-mcp", "version": crate::build_version::BUILD_VERSION},
        }));
    }
    if method == "ping" {
        return jsonrpc_ok(&req_id, &json!({}));
    }
    if method == "tools/list" {
        return jsonrpc_ok(&req_id, &json!({"tools": tool_schemas()}));
    }
    if method == "tools/call" {
        if !params.is_object() {
            return jsonrpc_error(&req_id, -32602, "Invalid params: expected object");
        }
        let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
        if name.is_empty() || !tool_names().contains(name) {
            return jsonrpc_error(&req_id, -32602, &format!("Unknown tool: {}", name));
        }
        let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
        if !args.is_object() {
            return jsonrpc_error(&req_id, -32602, "Invalid params: arguments must be an object");
        }
        return match dispatch_tool(app, name, &args).await {
            Ok(result) => jsonrpc_ok(&req_id, &json!({
                "content": [{"type": "text", "text": serde_json::to_string(&result).unwrap_or_default()}],
                "isError": false,
            })),
            Err(detail) => jsonrpc_ok(&req_id, &json!({
                "content": [{"type": "text", "text": detail}],
                "isError": true,
            })),
        };
    }
    jsonrpc_error(&req_id, -32601, &format!("Method not found: {}", method))
}

/// DELETE /mcp 核心：鉴权后 204 No Content。
pub fn mcp_delete_core(app: &AppState, port: u16, headers: &McpHeaders) -> HttpReply {
    if let Some(denied) = enforce_guard(app, port, headers) {
        return denied;
    }
    HttpReply::empty(204)
}

/// GET /health 核心。
pub fn health_core() -> HttpReply {
    HttpReply::json(200, &json!({"ok": true, "service": "tela-mcp"}))
}

/// GET /artifacts/{kind}/{rel} 核心：Bearer + 路径穿越防护 + MIME。
pub async fn artifacts_core(app: &AppState, port: u16, headers: &McpHeaders, rest: &str) -> HttpReply {
    if let Some(denied) = enforce_guard(app, port, headers) {
        return denied;
    }
    let rest = rest.trim_start_matches('/');
    let mut segs = rest.splitn(2, '/');
    let kind = segs.next().unwrap_or("");
    let rel = segs.next().unwrap_or("");
    let kind_lower = kind.to_ascii_lowercase();
    const ALLOWED_KINDS: &[&str] = &["images", "videos", "swaps", "upscales", "uploads",
        "image", "video", "swap", "upscale", "upload"];
    let folder = match kind_lower.as_str() {
        "image" => "images", "video" => "videos", "swap" => "swaps", "upscale" => "upscales",
        "upload" => "uploads",
        k if ALLOWED_KINDS.contains(&k) => k,
        _ => return HttpReply::json(400, &json!({"detail": "invalid artifact kind"})),
    };
    if rel.is_empty() {
        return HttpReply::json(400, &json!({"detail": "missing artifact rel path"}));
    }
    let rel_path = std::path::Path::new(rel);
    if !is_safe_artifact_rel(rel_path) {
        return HttpReply::json(403, &json!({"detail": "path traversal denied"}));
    }
    let base = app.paths.output_dir.join(folder);
    let target = match crate::paths::AppPaths::safe_join(&base, rel) {
        Ok(p) => p,
        Err(_) => return HttpReply::json(403, &json!({"detail": "invalid path"})),
    };
    // 防 symlink/junction 逃逸：canonicalize 后必须仍在产物目录内。
    let meta = match tokio::fs::metadata(&target).await {
        Ok(m) if m.is_file() => m,
        _ => return HttpReply::json(404, &json!({"detail": "artifact not found"})),
    };
    let base_canon = match tokio::fs::canonicalize(&base).await {
        Ok(p) => p,
        Err(_) => return HttpReply::json(404, &json!({"detail": "artifact not found"})),
    };
    let target_canon = match tokio::fs::canonicalize(&target).await {
        Ok(p) => p,
        Err(_) => return HttpReply::json(404, &json!({"detail": "artifact not found"})),
    };
    if !crate::paths::is_within_dir(&target_canon, &base_canon) {
        return HttpReply::json(403, &json!({"detail": "path traversal denied"}));
    }
    let total = meta.len();
    let mime = mime_from_artifact_path(&target_canon);
    let range = match parse_http_range(&headers.range, total) {
        Ok(r) => r,
        Err(()) => {
            let mut resp = HttpReply::json(416, &json!({"detail": "range not satisfiable"}));
            resp.headers
                .push(("content-range".to_string(), format!("bytes */{}", total)));
            return resp;
        }
    };
    let (status, start, len) = match range {
        Some((start, end)) => (206u16, start, end.saturating_sub(start) + 1),
        None => (200u16, 0u64, total),
    };
    let mut resp_headers = vec![
        ("content-type".to_string(), mime.to_string()),
        ("content-length".to_string(), len.to_string()),
        ("accept-ranges".to_string(), "bytes".to_string()),
    ];
    if status == 206 {
        resp_headers.push((
            "content-range".to_string(),
            format!("bytes {}-{}/{}", start, start + len.saturating_sub(1), total),
        ));
    }
    HttpReply::file(status, resp_headers, target_canon, start, len)
}

pub fn jsonrpc_ok(id: &Value, result: &Value) -> HttpReply {
    HttpReply::json(200, &json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

pub fn jsonrpc_error(id: &Value, code: i32, message: &str) -> HttpReply {
    HttpReply::json(200, &json!({
        "jsonrpc": "2.0", "id": id,
        "error": {"code": code, "message": message},
    }))
}

// ------------------------------------------------------------------ 工具分发（1:1 mcp.rs）

fn looks_like_local_abs_path(s: &str) -> bool {
    let t = s.trim();
    let b = t.as_bytes();
    (b.len() >= 3
        && b[0].is_ascii_alphabetic()
        && b[1] == b':'
        && (b[2] == b'\\' || b[2] == b'/'))
        || t.starts_with("\\\\")
        || t.starts_with("//?/")
}

pub fn sanitize_output(v: &Value) -> Value {
    match v {
        Value::Object(map) => {
            let mut out = Map::new();
            for (k, val) in map {
                if FORBIDDEN_OUTPUT_KEYS.contains(&k.to_ascii_lowercase().as_str()) {
                    continue;
                }
                if let Some(s) = val.as_str() {
                    if looks_like_local_abs_path(s) {
                        continue;
                    }
                }
                if let Some(arr) = val.as_array() {
                    let cleaned: Vec<Value> = arr
                        .iter()
                        .filter(|x| !x.as_str().map(looks_like_local_abs_path).unwrap_or(false))
                        .map(sanitize_output)
                        .collect();
                    out.insert(k.clone(), Value::Array(cleaned));
                    continue;
                }
                out.insert(k.clone(), sanitize_output(val));
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(
            arr.iter()
                .filter(|x| !x.as_str().map(looks_like_local_abs_path).unwrap_or(false))
                .map(sanitize_output)
                .collect(),
        ),
        Value::String(s) if looks_like_local_abs_path(s) => Value::String(String::new()),
        _ => v.clone(),
    }
}

pub fn reject_unexpected(args: &Map<String, Value>, tool: &str) -> Result<(), String> {
    if args.contains_key("extra_args") {
        return Err(format!("{} 禁止传递 extra_args 参数", tool));
    }
    let allowed: HashSet<String> = tool_schemas()
        .as_array()
        .and_then(|a| a.iter().find(|t| t["name"].as_str() == Some(tool)))
        .and_then(|t| t["inputSchema"]["properties"].as_object())
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default();
    let unknown: Vec<&str> = args.keys().filter(|k| !allowed.contains(*k)).map(|s| s.as_str()).collect();
    if !unknown.is_empty() {
        return Err(format!("{} 包含不支持的参数：{}", tool, unknown.join(", ")));
    }
    Ok(())
}

fn require_str(args: &Map<String, Value>, key: &str, max_len: usize) -> Result<String, String> {
    let v = args.get(key).and_then(|x| x.as_str()).ok_or_else(|| format!("缺少必填字符串参数：{}", key))?;
    let v = v.trim();
    if v.is_empty() || v.contains('\0') {
        return Err(format!("参数 {} 非法", key));
    }
    if v.len() > max_len {
        return Err(format!("参数 {} 超出最大长度限制（{}）", key, max_len));
    }
    Ok(v.to_string())
}

pub(crate) async fn dispatch_tool(app: &AppState, name: &str, args: &Value) -> Result<Value, String> {
    let map = args.as_object().ok_or("工具参数必须为 JSON 对象")?;
    match name {
        "get_capabilities" => {
            reject_unexpected(map, name)?;
            // P0-2：阻塞探测（GPU/doctor）移到阻塞池，避免占用 MCP async worker。
            let caps = crate::hw::get_hw_async(app).await.map_err(|e| e.detail())?;
            Ok(sanitize_output(&caps))
        }
        "upload_media" => tool_upload_media(app, map),
        "submit_image" => tool_submit(app, "image", map).await,
        "submit_video" => tool_submit(app, "video", map).await,
        "submit_swap" => tool_submit(app, "swap", map).await,
        "extract_last_frame" => tool_extract_last_frame(app, map),
        "list_queue" => {
            reject_unexpected(map, name)?;
            Ok(sanitize_output(&app.queue.snapshot()))
        }
        "get_task_status" => {
            reject_unexpected(map, name)?;
            let id = require_str(map, "task_id", 128)?;
            task_status(app, &id)
        }
        "cancel_task" => {
            reject_unexpected(map, name)?;
            let id = require_str(map, "task_id", 128)?;
            let is_active = app.queue.active_public().and_then(|v| v["id"].as_str().map(|s| s == id).or(Some(false))).unwrap_or(false);
            let is_pending = app.queue.snapshot()["pending"]
                .as_array()
                .map(|a| a.iter().any(|x| x["id"].as_str() == Some(id.as_str())))
                .unwrap_or(false);
            if is_active {
                let _ = crate::task::cancel_task(app).map_err(|e| e.detail())?;
                Ok(json!({"ok": true, "task_id": id, "cancelled": true, "scope": "active"}))
            } else if is_pending {
                match app.queue.remove_pending(&id) {
                    Some(_) => Ok(json!({"ok": true, "task_id": id, "cancelled": true, "scope": "pending"})),
                    None => Err(format!("任务不存在：{}", id)),
                }
            } else {
                Err(format!("任务不存在或已结束：{}", id))
            }
        }
        "list_history" => {
            reject_unexpected(map, name)?;
            if let Some(kind) = map.get("kind").and_then(|v| v.as_str()) {
                if !kind.is_empty() && !HISTORY_KINDS.contains(&kind) {
                    return Err("参数 kind 非法".into());
                }
            }
            let limit = map.get("limit").and_then(|v| v.as_i64()).unwrap_or(20).clamp(1, 100) as usize;
            let kind = map.get("kind").and_then(|v| v.as_str()).filter(|s| !s.is_empty());
            let status = map.get("status").and_then(|v| v.as_str()).filter(|s| !s.is_empty());
            // 先按 kind+status 过滤再截断 limit，避免历史前 N 条都是其它状态时返回空。
            let items = app.queue.history().list_filtered(kind, status, limit);
            Ok(sanitize_output(&json!({"items": items, "count": items.len()})))
        }
        _ => Err(format!("Unknown tool: {}", name)),
    }
}

fn tool_upload_media(app: &AppState, map: &Map<String, Value>) -> Result<Value, String> {
    reject_unexpected(map, "upload_media")?;
    let filename = require_str(map, "filename", 256)?;
    let ext = std::path::Path::new(&filename)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| format!(".{}", e.to_ascii_lowercase()))
        .unwrap_or_default();
    if !ALLOWED_MEDIA_EXTS.contains(&ext.as_str()) {
        return Err(format!("不支持的媒体扩展名：{}", ext));
    }
    const MAX_UPLOAD_B64_LEN: usize = ((MAX_UPLOAD_BYTES + 2) / 3) * 4;
    let b64 = require_str(map, "content_base64", MAX_UPLOAD_B64_LEN)?;
    // B08/P2-5：先按 base64 长度上限预检，再解码，避免超限请求先放大内存。
    if b64.len() > MAX_UPLOAD_B64_LEN {
        return Err("媒体文件超过 64MB 上限".into());
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(b64.as_bytes())
        .map_err(|e| format!("Base64 解码失败：{}", e))?;
    if bytes.len() > MAX_UPLOAD_BYTES {
        return Err("媒体文件超过 64MB 上限".into());
    }
    let result = crate::media::handle_upload(&app.paths, &bytes, &filename).map_err(|e| e.detail())?;
    Ok(json!({
        "media_id": format!("upload:{}", result.filename),
        "filename": result.filename,
        "media_type": result.media_type,
        "sha256": result.sha256,
        "size": bytes.len(),
    }))
}

fn resolve_media_id_value(app: &AppState, key: &str, val: &str) -> Result<String, String> {
    let name = val.strip_prefix("upload:").unwrap_or(val);
    if name.is_empty()
        || name == "."
        || name.contains('/')
        || name.contains('\\')
        || name.contains(':')
        || name.contains("..")
    {
        return Err(format!("参数 {} 只接受受控媒体 ID（upload:name）", key));
    }
    let path = app.paths.upload_dir.join(name);
    if !path.is_file() {
        return Err(format!("找不到受控媒体：{}", val));
    }
    Ok(path.to_string_lossy().to_string())
}

fn move_media_scalar(app: &AppState, params: &mut Map<String, Value>, from: &str, to: &str) -> Result<(), String> {
    let Some(v) = params.remove(from) else { return Ok(()) };
    let raw = v.as_str().ok_or_else(|| format!("参数 {} 必须为字符串媒体 ID", from))?;
    let resolved = resolve_media_id_value(app, from, raw)?;
    params.insert(to.to_string(), json!(resolved));
    Ok(())
}

fn move_media_array(app: &AppState, params: &mut Map<String, Value>, from: &str, to: &str) -> Result<(), String> {
    let Some(v) = params.remove(from) else { return Ok(()) };
    let arr = v.as_array().ok_or_else(|| format!("参数 {} 必须为字符串媒体 ID 数组", from))?;
    if arr.len() > 100 {
        return Err(format!("参数 {} 数量过多（上限 100）", from));
    }
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let raw = item.as_str().ok_or_else(|| format!("参数 {} 数组元素必须为字符串", from))?;
        out.push(json!(resolve_media_id_value(app, from, raw)?));
    }
    params.insert(to.to_string(), Value::Array(out));
    Ok(())
}

/// 把 MCP 对外字段名归一化为引擎/argv 内部字段名，并把受控媒体 ID 解析为白名单路径。
/// 独立成纯函数（只依赖 AppState.paths），便于单测覆盖 schema 与 argv 的字段契约。
fn normalize_submit_params(app: &AppState, kind: &str, map: &Map<String, Value>) -> Result<Map<String, Value>, String> {
    let mut params = map.clone();
    if let Some(count) = params.remove("count") {
        params.insert("batch_count".to_string(), count);
    }
    if let Some(mode) = params.remove("seed_mode") {
        params.insert("batch_seed_mode".to_string(), mode);
    }
    if let Some(sub) = params.remove("submode") {
        let target = if kind == "image" { "image_submode" } else { "video_submode" };
        params.insert(target.to_string(), sub);
    }
    match kind {
        "image" => {
            move_media_array(app, &mut params, "ref_media_ids", "ref_images")?;
            move_media_scalar(app, &mut params, "canvas_media_id", "canvas_path")?;
            move_media_scalar(app, &mut params, "mask_media_id", "mask_path")?;
        }
        "video" => {
            move_media_scalar(app, &mut params, "single_media_id", "ref_image")?;
            move_media_scalar(app, &mut params, "first_media_id", "first_frame")?;
            move_media_scalar(app, &mut params, "last_media_id", "last_frame")?;
            move_media_array(app, &mut params, "ref_media_ids", "ref_items")?;
            move_media_scalar(app, &mut params, "canvas_media_id", "canvas_path")?;
            move_media_scalar(app, &mut params, "mask_media_id", "mask_path")?;
        }
        "swap" => {
            move_media_scalar(app, &mut params, "role_media_id", "role_image")?;
            move_media_scalar(app, &mut params, "video_media_id", "guide_video")?;
            move_media_array(app, &mut params, "extra_media_ids", "extra_ref_images")?;
        }
        _ => {}
    }
    for key in ["dub_video", "extend_clip"] {
        move_media_scalar(app, &mut params, key, key)?;
    }
    Ok(params)
}

async fn tool_submit(app: &AppState, kind: &str, map: &Map<String, Value>) -> Result<Value, String> {
    reject_unexpected(map, &format!("submit_{}", kind))?;
    let required = if kind == "swap" { "video_media_id" } else { "prompt" };
    let _ = require_str(map, required, 20000)?;
    for (key, allowed) in [
        ("seed_mode", SEED_MODES),
        ("submode", if kind == "image" { IMAGE_SUBMODES } else { VIDEO_SUBMODES }),
        ("diff_diffusion", DIFF_MODES),
        ("swap_engine", SWAP_ENGINES),
        ("duration_mode", SWAP_DURATION_MODES),
    ] {
        if let Some(v) = map.get(key).and_then(|x| x.as_str()) {
            if !allowed.contains(&v.to_ascii_lowercase().as_str()) {
                return Err(format!("参数 {} 仅允许：{}", key, allowed.join(", ")));
            }
        }
    }
    if let Some(count) = map.get("count").and_then(|v| v.as_i64()) {
        if !(1..=10).contains(&count) {
            return Err("参数 count 必须在 1~10 之间".into());
        }
    }
    if let Some(sec) = map.get("seconds").and_then(|v| v.as_f64()) {
        if !(1.0..=600.0).contains(&sec) {
            return Err("参数 seconds 必须在 1~600 之间".into());
        }
    }
    if let Some(a) = map.get("extend_anchor").and_then(|v| v.as_str()) {
        if !["auto", "head", "tail"].contains(&a.to_ascii_lowercase().as_str()) {
            return Err("参数 extend_anchor 仅允许：auto, head, tail".into());
        }
    }
    if let Some(aug) = map.get("prefix_noise_aug") {
        match aug.as_f64() {
            Some(v) if v.is_finite() && (0.0..=0.5).contains(&v) => {}
            _ => return Err("参数 prefix_noise_aug 必须在 0~0.5 之间".into()),
        }
    }
    let params = normalize_submit_params(app, kind, map)?;
    let body = Value::Object(params);
    let queued = crate::task::enqueue_generate(app, kind, &body)
        .await
        .map_err(|e| e.detail())?;
    Ok(sanitize_output(&queued))
}

fn tool_extract_last_frame(app: &AppState, map: &Map<String, Value>) -> Result<Value, String> {
    reject_unexpected(map, "extract_last_frame")?;
    let output_id = require_str(map, "output_id", 512)?;
    let (kind, rel) = output_id.split_once(':').ok_or("output_id 格式必须为 video:/swap:/upscale:<rel>")?;
    let kind = kind.to_ascii_lowercase();
    if !["video", "swap", "upscale"].contains(&kind.as_str()) {
        return Err("output_id 前缀必须为 video:/swap:/upscale:".into());
    }
    let rel = rel.trim_start_matches('/');
    let result = crate::media::extract_last_frame(&app.paths, &kind, rel).map_err(|e| e.detail())?;
    Ok(sanitize_output(&result))
}

fn task_status(app: &AppState, task_id: &str) -> Result<Value, String> {
    if let Some(active) = app.queue.active_public() {
        if active["id"].as_str() == Some(task_id) {
            return Ok(sanitize_output(&active));
        }
    }
    let snap = app.queue.snapshot();
    if let Some(t) = snap["pending"].as_array().and_then(|a| a.iter().find(|x| x["id"].as_str() == Some(task_id))) {
        return Ok(sanitize_output(t));
    }
    if let Some(t) = app.queue.history().get(task_id) {
        return Ok(sanitize_output(&t));
    }
    Err(format!("任务不存在：{}", task_id))
}

pub(crate) fn generate_token() -> String {
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

#[cfg(test)]
mod v0521_schema_tests {
    use super::*;
    use serde_json::Map;

    #[test]
    fn video_submodes_include_dub_and_extend() {
        assert!(VIDEO_SUBMODES.contains(&"dub"));
        assert!(VIDEO_SUBMODES.contains(&"extend"));
    }

    #[test]
    fn submit_video_schema_exposes_new_fields() {
        let schemas = tool_schemas();
        let sv = schemas.as_array().unwrap().iter().find(|t| t["name"] == "submit_video").unwrap();
        let props = sv["inputSchema"]["properties"].as_object().unwrap();
        for key in ["guidance", "slg", "refiner_residency", "metadata_mode", "dub_video",
                    "audio_mode", "extend_clip", "extend_frames", "extend_at", "extend_no_audio", "extend_soft",
                    "extend_anchor", "prefix_noise_aug", "spectral"] {
            assert!(props.contains_key(key), "submit_video schema 缺字段: {}", key);
        }
        // submode enum 含 dub/extend
        let submodes = props["submode"]["enum"].as_array().unwrap();
        assert!(submodes.iter().any(|v| v.as_str() == Some("dub")));
        assert!(submodes.iter().any(|v| v.as_str() == Some("extend")));
    }

    #[test]
    fn normalize_submit_maps_schema_fields_to_argv_keys() {
        let root = std::env::temp_dir().join(format!(
            "tela_mcp_norm_{}_{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos()
        ));
        let up = root.join("outputs").join("uploads");
        std::fs::create_dir_all(&up).unwrap();
        for f in ["a.png", "b.png", "canvas.png", "mask.png", "role.png", "guide.mp4", "dub.mp4", "extend.mp4"] {
            std::fs::write(up.join(f), b"x").unwrap();
        }
        let state = AppState::new(crate::paths::AppPaths::from_root(root.clone()));

        // image: submode + ref 数组 + canvas/mask -> 内部字段
        let mut img = Map::new();
        img.insert("prompt".into(), json!("p"));
        img.insert("submode".into(), json!("inpaint"));
        img.insert("ref_media_ids".into(), json!(["upload:a.png", "upload:b.png"]));
        img.insert("canvas_media_id".into(), json!("upload:canvas.png"));
        img.insert("mask_media_id".into(), json!("upload:mask.png"));
        img.insert("count".into(), json!(2));
        img.insert("seed_mode".into(), json!("fixed"));
        let out = normalize_submit_params(&state, "image", &img).unwrap();
        assert_eq!(out["image_submode"], "inpaint");
        assert!(!out.contains_key("submode"));
        assert_eq!(out["ref_images"].as_array().unwrap().len(), 2);
        assert_eq!(out["canvas_path"], up.join("canvas.png").to_string_lossy().as_ref());
        assert_eq!(out["mask_path"], up.join("mask.png").to_string_lossy().as_ref());
        assert_eq!(out["batch_count"], 2);
        assert_eq!(out["batch_seed_mode"], "fixed");
        assert!(!out.contains_key("ref_media_ids"));

        // video: single/first/last/ref/canvas/mask + submode
        let mut vid = Map::new();
        vid.insert("prompt".into(), json!("p"));
        vid.insert("submode".into(), json!("fl2va"));
        vid.insert("single_media_id".into(), json!("upload:a.png"));
        vid.insert("first_media_id".into(), json!("upload:b.png"));
        vid.insert("last_media_id".into(), json!("upload:canvas.png"));
        vid.insert("ref_media_ids".into(), json!(["upload:mask.png"]));
        vid.insert("dub_video".into(), json!("upload:dub.mp4"));
        vid.insert("extend_clip".into(), json!("upload:extend.mp4"));
        let out = normalize_submit_params(&state, "video", &vid).unwrap();
        assert_eq!(out["video_submode"], "fl2va");
        assert_eq!(out["ref_image"], up.join("a.png").to_string_lossy().as_ref());
        assert_eq!(out["first_frame"], up.join("b.png").to_string_lossy().as_ref());
        assert_eq!(out["last_frame"], up.join("canvas.png").to_string_lossy().as_ref());
        assert_eq!(out["ref_items"][0], up.join("mask.png").to_string_lossy().as_ref());
        assert_eq!(out["dub_video"], up.join("dub.mp4").to_string_lossy().as_ref());
        assert_eq!(out["extend_clip"], up.join("extend.mp4").to_string_lossy().as_ref());
        assert!(!out.contains_key("single_media_id"));

        // swap: role/video/extra -> role_image/guide_video/extra_ref_images
        let mut sw = Map::new();
        sw.insert("role_media_id".into(), json!("upload:role.png"));
        sw.insert("video_media_id".into(), json!("upload:guide.mp4"));
        sw.insert("extra_media_ids".into(), json!(["upload:a.png", "upload:b.png"]));
        let out = normalize_submit_params(&state, "swap", &sw).unwrap();
        assert_eq!(out["role_image"], up.join("role.png").to_string_lossy().as_ref());
        assert_eq!(out["guide_video"], up.join("guide.mp4").to_string_lossy().as_ref());
        assert_eq!(out["extra_ref_images"].as_array().unwrap().len(), 2);
        assert!(!out.contains_key("video_media_id"));

        // 非受控路径/不存在文件均拒绝
        let mut bad = Map::new();
        bad.insert("role_media_id".into(), json!("upload:../secret.png"));
        assert!(normalize_submit_params(&state, "swap", &bad).is_err());
        let mut bad2 = Map::new();
        bad2.insert("ref_media_ids".into(), json!(["upload:missing.png"]));
        assert!(normalize_submit_params(&state, "image", &bad2).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn reject_unexpected_accepts_new_fields() {
        // R4：Q2 透传——新字段不得被 reject_unexpected 拒绝。
        let mut args = Map::new();
        args.insert("prompt".to_string(), json!("test"));
        args.insert("guidance".to_string(), json!("7.5"));
        args.insert("slg".to_string(), json!("3.0"));
        args.insert("refiner_residency".to_string(), json!("host"));
        args.insert("metadata_mode".to_string(), json!("sidecar"));
        args.insert("dub_video".to_string(), json!("upload:a.mp4"));
        args.insert("extend_frames".to_string(), json!(90));
        args.insert("extend_anchor".to_string(), json!("tail"));
        args.insert("prefix_noise_aug".to_string(), json!(0.08));
        args.insert("spectral".to_string(), json!("on"));
        assert!(reject_unexpected(&args, "submit_video").is_ok(), "新字段须被 schema 接受");
        // 未知字段仍拒绝（防回归）。
        args.insert("evil_field".to_string(), json!(1));
        assert!(reject_unexpected(&args, "submit_video").is_err(), "未知字段仍须拒绝");
    }
}

#[cfg(test)]
mod r5_sanitize_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn sanitize_output_drops_path_params_and_inline_abs_paths() {
        let out = sanitize_output(&json!({
            "id": "t1",
            "path": "C:\\Users\\alice\\cache\\a.mp4",
            "url": "http://tela-output.localhost/videos/a.mp4",
            "params": {
                "prompt": "keep me",
                "role_image": "C:\\Users\\alice\\role.png",
                "guide_video": "/outputs/uploads/guide.mp4",
                "ref_items": ["C:\\Users\\alice\\a.png", "uploads\\ok.png"],
                "canvas_path": "D:/out/canvas.png",
                "first_frame": "upload:first.png",
                "window_frames": 141,
                "mystery": "E:\\secret\\notes.txt",
                "safe_list": ["ok", "C:\\secret\\x.txt", 3]
            }
        }));
        assert!(out.get("path").is_none(), "direct path must be removed");
        assert_eq!(out["url"], "http://tela-output.localhost/videos/a.mp4");
        let p = out["params"].as_object().expect("params object");
        assert_eq!(p["prompt"], "keep me");
        assert_eq!(p["window_frames"], 141);
        for k in ["role_image", "guide_video", "ref_items", "canvas_path", "first_frame", "mystery"] {
            assert!(!p.contains_key(k), "forbidden key leaked: {k}");
        }
        let safe_list = p["safe_list"].as_array().expect("safe_list");
        assert_eq!(safe_list, &vec![json!("ok"), json!(3)]);
    }
}
#[cfg(test)]
mod artifact_mime_tests {
    use super::*;

    #[test]
    fn artifact_mime_covers_gallery_and_audio_formats() {
        assert_eq!(mime_from_artifact_path(std::path::Path::new("x.mkv")), "video/x-matroska");
        assert_eq!(mime_from_artifact_path(std::path::Path::new("x.webm")), "video/webm");
        assert_eq!(mime_from_artifact_path(std::path::Path::new("x.flac")), "audio/flac");
        assert_eq!(mime_from_artifact_path(std::path::Path::new("x.m4a")), "audio/mp4");
        assert_eq!(mime_from_artifact_path(std::path::Path::new("x.ogg")), "audio/ogg");
        assert_eq!(mime_from_artifact_path(std::path::Path::new("x.bin")), "application/octet-stream");
    }
}