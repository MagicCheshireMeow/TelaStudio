//! 域 E LLM/AI（架构 §4.4 / T04）：OpenAI 兼容端点 test/models、400 参数自适应、
//! 媒体分析、H3 双 guide 路由 + 1:1 校验 + 最多 1 次纠正重试、看片写词。
//! Key 脱敏：日志/响应绝不出现完整 llm_api_key。

use crate::app_state::AppState;
use crate::config::Config;
use crate::errors::{AppError, AppResult};
use crate::process::run_capture;
use base64::Engine;
use regex::Regex;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Swap `<Picture 2..7>` 辅助参考角色说明（v0.5.2 迁移，对齐 comfy_llm.py）。
pub fn describe_extra_ref_role(role: &str) -> String {
    let cleaned = role.replace(['\r', '\n'], " ");
    let cleaned = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return "supplementary outfit/prop/scene details for <Subject 1>".to_string();
    }
    match trimmed.to_ascii_lowercase().as_str() {
        "outfit" => "outfit, clothing, and wearable styling details for <Subject 1>".to_string(),
        "prop" => "handheld or interactive prop/object details".to_string(),
        "bg" => "background environment, set, and lighting reference".to_string(),
        "symbol" => "graphic symbol, emblem, logo, or visual motif element".to_string(),
        "face" => "supplementary facial/hair identity angle for <Subject 1>".to_string(),
        "other" => "supplementary outfit/prop/scene details for <Subject 1>".to_string(),
        other => format!("supplementary reference ({})", other.chars().take(80).collect::<String>()),
    }
}

/// 格式化 `<Picture 2..>` 角色定义行（供 Swap 提示词与 LLM 规则复用）。
pub fn format_extra_ref_roles_prompt(extra_count: usize, roles: &[String]) -> Vec<String> {
    (0..extra_count)
        .map(|idx| {
            format!(
                "<Picture {}> provides {}.",
                idx + 2,
                describe_extra_ref_role(roles.get(idx).map(|s| s.as_str()).unwrap_or(""))
            )
        })
        .collect()
}

fn body_extra_ref_roles(body: &Value) -> Vec<String> {
    body.get("extra_ref_roles")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .map(|x| x.as_str().unwrap_or("").trim().to_string())
                .collect()
        })
        .unwrap_or_default()
}

fn extra_ref_roles_hint(roles: &[String]) -> String {
    let clauses: Vec<String> = roles
        .iter()
        .enumerate()
        .filter(|(_, r)| !r.trim().is_empty())
        .map(|(idx, r)| format!("<Picture {}> ({})", idx + 2, describe_extra_ref_role(r)))
        .collect();
    if clauses.is_empty() {
        String::new()
    } else {
        format!("Reference additional assets with exact roles: {}. ", clauses.join("; "))
    }
}

fn body_scene_note(body: &Value) -> String {
    body.get("swap_scene_note")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string()
}

const H3_MAX_TOKENS: u32 = 3000;
const H3_TEMPERATURE: f64 = 0.25;
const TIMEOUT_SHORT: Duration = Duration::from_secs(15);
const TIMEOUT_MEDIA: Duration = Duration::from_secs(60);
const TIMEOUT_LONG: Duration = Duration::from_secs(90);

const BASE_SECTIONS: &[&str] = &[
    "integrated_multimodal_description",
    "overall_soundscape",
    "non_diegetic_music",
];
const REF_SECTIONS: &[&str] = &[
    "subject_definitions",
    "summary",
    "retention_analysis",
    "detailed_description",
    "overall_soundscape",
    "non_diegetic_music",
];

/// LLM 配置视图（类图 LlmConfig）。
#[derive(Debug, Clone)]
pub struct LlmConfig {
    pub api_base: String,
    pub api_key: String,
    pub model: String,
}

impl From<&Config> for LlmConfig {
    fn from(cfg: &Config) -> Self {
        LlmConfig {
            api_base: cfg.llm_api_base.trim().to_string(),
            api_key: cfg.llm_api_key.trim().to_string(),
            model: cfg.llm_model.trim().to_string(),
        }
    }
}

impl LlmConfig {
    pub fn configured(&self) -> bool {
        !self.api_base.is_empty() && (!self.api_key.is_empty() || self.is_local())
    }

    pub fn is_local(&self) -> bool {
        let base = self.api_base.trim();
        if base.is_empty() {
            return false;
        }
        // 仅按 URL host 判断，避免 https://api.example.com/v1?redirect=localhost 之类误判。
        let host = reqwest::Url::parse(base)
            .ok()
            .and_then(|u| u.host_str().map(|h| h.trim_matches(['[', ']']).to_ascii_lowercase()));
        match host {
            Some(h) => {
                matches!(h.as_str(), "localhost" | "127.0.0.1" | "0.0.0.0" | "::1")
                    || h.ends_with(".local")
            }
            None => false,
        }
    }

    pub fn chat_url(&self) -> String {
        let mut url = self.api_base.trim().trim_end_matches('/').to_string();
        if !url.ends_with("/chat/completions") {
            url.push_str("/chat/completions");
        }
        url
    }

    pub fn models_url(&self) -> String {
        let mut url = self.api_base.trim().trim_end_matches('/').to_string();
        if let Some(stripped) = url.strip_suffix("/chat/completions") {
            url = stripped.to_string();
        }
        if !url.ends_with("/models") {
            url.push_str("/models");
        }
        url
    }

    fn headers(&self) -> Vec<(String, String)> {
        let mut h = vec![("Content-Type".to_string(), "application/json".to_string())];
        if !self.api_key.is_empty() {
            h.push(("Authorization".to_string(), format!("Bearer {}", self.api_key)));
        }
        h
    }
}

fn require_llm(cfg: &LlmConfig) -> AppResult<()> {
    if !cfg.configured() {
        return Err(AppError::invalid(
            "LLM 尚未配置。怎么补：在设置中填写 API 地址（如 https://api.deepseek.com/v1 或 http://localhost:11434/v1）与模型名；本地端点可留空 Key。配置完成后重试。",
        ));
    }
    Ok(())
}

fn http_client(timeout: Duration) -> AppResult<reqwest::Client> {
    reqwest::Client::builder()
        .timeout(timeout)
        .build()
        .map_err(|e| AppError::network_unavailable(format!("构建 HTTP 客户端失败: {}", e)))
}

/// POST /api/llm/test（AC-E1/E6）。
pub async fn test(state: &AppState, body: &Value) -> AppResult<Value> {
    let mut cfg = LlmConfig::from(&state.config_snapshot());
    apply_body(&mut cfg, body);
    require_llm(&cfg)?;
    let client = http_client(TIMEOUT_SHORT)?;
    let started = Instant::now();
    let model = if cfg.model.is_empty() { "deepseek-chat".to_string() } else { cfg.model.clone() };
    let payload = json!({
        "model": model,
        "messages": [{"role": "user", "content": "ping"}],
        "max_tokens": 8,
        "stream": false,
    });
    let resp = post_chat_adaptive(&client, &cfg, &payload).await?;
    if !resp.status().is_success() {
        let code = resp.status().as_u16();
        let text = resp.text().await.unwrap_or_default();
        return Err(AppError::network_unavailable(format!("LLM 端点返回 HTTP {}（{}）", code, sanitize_err(&text, &cfg.api_key))));
    }
    let latency_ms = started.elapsed().as_millis() as u64;
    Ok(json!({"ok": true, "message": "连接成功", "model": model, "latency_ms": latency_ms}))
}

/// POST /api/llm/models（AC-E1）。
pub async fn models(state: &AppState, body: &Value) -> AppResult<Value> {
    let mut cfg = LlmConfig::from(&state.config_snapshot());
    apply_body(&mut cfg, body);
    require_llm(&cfg)?;
    let client = http_client(TIMEOUT_SHORT)?;
    let mut req = client.get(&cfg.models_url());
    for (k, v) in cfg.headers() {
        req = req.header(k, v);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| AppError::network_unavailable(format!("拉取模型列表失败: {}", e)))?;
    if !resp.status().is_success() {
        return Err(AppError::network_unavailable(format!("模型列表 HTTP {}", resp.status().as_u16())));
    }
    let data: Value = resp
        .json()
        .await
        .map_err(|e| AppError::network_unavailable(format!("解析模型列表失败: {}", e)))?;
    let models = data.get("data").cloned().unwrap_or(json!([]));
    Ok(json!({"ok": true, "models": models}))
}

/// 400 参数自适应：unsupported_parameter 按 error.param 改写，每类仅重试一次。
async fn post_chat_adaptive(
    client: &reqwest::Client,
    cfg: &LlmConfig,
    payload: &Value,
) -> AppResult<reqwest::Response> {
    let mut body = payload.clone();
    // OpenAI gpt-5/o 系列：max_tokens -> max_completion_tokens。
    let url_host = cfg.api_base.to_ascii_lowercase();
    let model = body.get("model").and_then(|v| v.as_str()).unwrap_or("");
    let needs_rename = url_host.contains("api.openai.com")
        && Regex::new(r"^(?:gpt-[5-9]|o[1-9])(?:[.-]|$)").map(|r| r.is_match(model)).unwrap_or(false);
    if needs_rename {
        if let Value::Object(ref mut m) = body {
            if let Some(v) = m.remove("max_tokens") {
                m.insert("max_completion_tokens".to_string(), v);
            }
        }
    }

    let mut retried_max = false;
    let mut retried_temp = false;
    loop {
        let mut req = client.post(&cfg.chat_url());
        for (k, v) in cfg.headers() {
            req = req.header(k, v);
        }
        let resp = req
            .json(&body)
            .send()
            .await
            .map_err(|e| AppError::network_unavailable(format!("LLM 请求失败: {}", e)))?;
        if resp.status().as_u16() != 400 {
            return Ok(resp);
        }
        let err_json: Value = resp.json().await.unwrap_or(Value::Null);
        let error = &err_json["error"];
        let param = error.get("param").and_then(|v| v.as_str()).unwrap_or("");
        let message = error.get("message").and_then(|v| v.as_str()).unwrap_or("").to_ascii_lowercase();
        let code = error.get("code").and_then(|v| v.as_str()).unwrap_or("");
        if param == "max_tokens" && body.get("max_tokens").is_some() && message.contains("max_completion_tokens") && !retried_max {
            if let Value::Object(ref mut m) = body {
                if let Some(v) = m.remove("max_tokens") {
                    m.insert("max_completion_tokens".to_string(), v);
                }
            }
            retried_max = true;
            continue;
        }
        if param == "temperature" && body.get("temperature").is_some()
            && (code == "unsupported_parameter" || code == "unsupported_value" || message.contains("not supported") || message.contains("does not support"))
            && !retried_temp
        {
            if let Value::Object(ref mut m) = body {
                m.remove("temperature");
            }
            retried_temp = true;
            continue;
        }
        // 重新发一次原样请求以返回原始 400（error 已被消费，构造简化错误）。
        return Err(AppError::network_unavailable(format!("LLM 返回 400：{}", sanitize_err(&err_json.to_string(), &cfg.api_key))));
    }
}

/// 统一的 chat 文本提取（支持 content 为字符串或数组）。
async fn chat_text(client: &reqwest::Client, cfg: &LlmConfig, payload: &Value) -> AppResult<String> {
    let resp = post_chat_adaptive(client, cfg, payload).await?;
    if !resp.status().is_success() {
        let code = resp.status().as_u16();
        let text = resp.text().await.unwrap_or_default();
        return Err(AppError::network_unavailable(format!("LLM HTTP {}：{}", code, sanitize_err(&text, &cfg.api_key))));
    }
    let data: Value = resp.json().await.map_err(|e| AppError::network_unavailable(format!("解析响应失败: {}", e)))?;
    let content = data
        .get("choices")
        .and_then(|v| v.get(0))
        .and_then(|v| v.get("message"))
        .and_then(|v| v.get("content"));
    match content {
        Some(Value::String(s)) => Ok(s.clone()),
        Some(Value::Array(parts)) => {
            let text: String = parts
                .iter()
                .filter_map(|p| p.get("text").and_then(|v| v.as_str()))
                .collect::<Vec<_>>()
                .join("");
            Ok(text)
        }
        _ => Ok(String::new()),
    }
}

fn sanitize_err(text: &str, api_key: &str) -> String {
    if api_key.is_empty() {
        return text.chars().take(500).collect();
    }
    let masked = text.replace(api_key, "***");
    masked.chars().take(500).collect()
}

fn apply_body(cfg: &mut LlmConfig, body: &Value) {
    if let Some(v) = body.get("llm_api_base").and_then(|x| x.as_str()) {
        cfg.api_base = v.trim().to_string();
    }
    if let Some(v) = body.get("llm_api_key").and_then(|x| x.as_str()) {
        if !v.is_empty() {
            cfg.api_key = v.trim().to_string();
        }
    }
    if let Some(v) = body.get("llm_api_key").and_then(|x| x.as_str()) {
        if v.is_empty() {
            // 空表示沿用配置中的 Key。
        }
    }
    if let Some(v) = body.get("llm_model").and_then(|x| x.as_str()) {
        if !v.trim().is_empty() {
            cfg.model = v.trim().to_string();
        }
    }
}

// ------------------------------------------------------------------ H3 路由 / 校验

/// H3Route（类图）：1:1 移植 h3_prompt_skill.py:62-150。
#[derive(Debug, Clone)]
pub struct H3Route {
    pub skill_id: String,
    pub h3_input_mode: String,
    pub h3_guide: String,
    pub expected_sections: Vec<String>,
    pub requires_alignment_line: bool,
}

impl H3Route {
    pub fn is_multiref(&self) -> bool {
        self.h3_input_mode == "Ref2VA"
    }
    fn base(mode: &str, sections: &[&str], align: bool) -> H3Route {
        H3Route {
            skill_id: "h3-prompt-writing".to_string(),
            h3_input_mode: mode.to_string(),
            h3_guide: "references/base-en.txt".to_string(),
            expected_sections: sections.iter().map(|s| s.to_string()).collect(),
            requires_alignment_line: align,
        }
    }
    fn ref_route() -> H3Route {
        H3Route {
            skill_id: "h3-prompt-writing".to_string(),
            h3_input_mode: "Ref2VA".to_string(),
            h3_guide: "references/ref-en.txt".to_string(),
            expected_sections: REF_SECTIONS.iter().map(|s| s.to_string()).collect(),
            requires_alignment_line: false,
        }
    }
}

/// 解析 H3 技能路由：T2VA/I2VA/FL2VA/L2VA→base；Ref2VA/swap+h3_6section→ref。
pub fn resolve_h3_route(
    mode: &str,
    prompt_style: &str,
    image_count: i32,
    frame_role: &str,
    has_ref_image: bool,
) -> Option<H3Route> {
    let m = mode.trim().to_ascii_lowercase();
    let style = prompt_style.trim().to_ascii_lowercase();
    let role = frame_role.trim().to_ascii_lowercase();
    let imgs = image_count.max(0);
    if m == "image" || m == "viggle_edit" {
        return None;
    }
    if m == "swap" {
        return if style == "h3_6section" { Some(H3Route::ref_route()) } else { None };
    }
    if m == "video_multiref" {
        return Some(H3Route::ref_route());
    }
    if m == "video_fl2va" {
        if imgs >= 2 {
            return Some(H3Route::base("FL2VA", BASE_SECTIONS, true));
        }
        if role == "last" {
            return Some(H3Route::base("L2VA", BASE_SECTIONS, true));
        }
        if imgs == 1 || has_ref_image || role == "first" {
            return Some(H3Route::base("I2VA", BASE_SECTIONS, true));
        }
        return Some(H3Route::base("T2VA", BASE_SECTIONS, false));
    }
    if m == "video_standard" || m == "video_base" {
        if imgs >= 1 || has_ref_image {
            return Some(H3Route::base("I2VA", BASE_SECTIONS, true));
        }
        return Some(H3Route::base("T2VA", BASE_SECTIONS, false));
    }
    None
}

/// 校验结果（类图 ValidateResult）。
#[derive(Debug, Clone)]
pub struct ValidateResult {
    pub ok: bool,
    pub errors: Vec<String>,
    pub expected_beats: i32,
    pub actual_beats: i32,
    pub retried: bool,
}

fn strip_reasoning(text: &str) -> String {
    let re = Regex::new(r"(?is)<think>.*?</think>").unwrap();
    re.replace_all(text, "").trim().to_string()
}

fn validate_sections(block: &str, sections: &[String], label: &str, errors: &mut Vec<String>) {
    let mut positions: Vec<(&str, usize)> = Vec::new();
    for sec in sections {
        let pattern = format!(r"(?m)^[ \t]*{}:", regex::escape(sec));
        let re = Regex::new(&pattern).unwrap();
        let matches: Vec<_> = re.find_iter(block).collect();
        if matches.is_empty() {
            errors.push(format!("{} 缺少章节头 '{}:'.", label, sec));
        } else {
            if matches.len() > 1 {
                errors.push(format!("{} 重复章节头 '{}:'.", label, sec));
            }
            positions.push((sec.as_str(), matches[0].start()));
        }
    }
    if positions.len() == sections.len() {
        let mut sorted = positions.clone();
        sorted.sort_by_key(|x| x.1);
        let order: Vec<&str> = sorted.iter().map(|x| x.0).collect();
        let expected: Vec<&str> = sections.iter().map(|s| s.as_str()).collect();
        if order != expected {
            errors.push(format!("{} 章节顺序错误：got {:?}, expected {:?}", label, order, expected));
        }
    }
}

fn validate_alignment(beat: &str, route: &H3Route, eff_sec: f64, errors: &mut Vec<String>) {
    let normalized = beat.replace("\r\n", "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();
    let first_idx = lines.iter().position(|l| !l.trim().is_empty());
    let first_idx = match first_idx {
        Some(i) => i,
        None => {
            errors.push("Prompt 输出为空。".into());
            return;
        }
    };
    let first = lines[first_idx].trim();
    let dur = format!("{:.2}", eff_sec);
    match route.h3_input_mode.as_str() {
        "I2VA" => {
            let expected = "For the target video, at 0.00 seconds into the target video, <Picture 1> (from [Shot 1]) is fully referenced.";
            if first != expected {
                errors.push(format!("I2VA 首行必须精确为: {}", expected));
            }
        }
        "FL2VA" => {
            let dur_esc = regex::escape(&dur);
            let pat = format!(
                r"^How the reference pictures align with the target video\s+[—-]\s+Picture 1 \(from Shot 1\) aligns with the 0\.00-second mark of the target video;\s+Picture 2 \(from Shot \d+\) aligns with the {}-second mark of the target video\.$",
                dur_esc
            );
            if Regex::new(&pat).map(|r| !r.is_match(first)).unwrap_or(true) {
                errors.push(format!("FL2VA 首行须符合对齐格式（{} 秒标记 + 整数 Shot N）", dur));
            }
        }
        "L2VA" => {
            let dur_esc = regex::escape(&dur);
            let pat = format!(
                r"^How the reference pictures align with the target video\s+[—-]\s+<Picture 1> \(from \[Shot \d+\]\) aligns with the {}-second mark of the target video\.$",
                dur_esc
            );
            if Regex::new(&pat).map(|r| !r.is_match(first)).unwrap_or(true) {
                errors.push(format!("L2VA 首行须符合对齐格式（{} 秒标记 + [Shot N]）", dur));
            }
        }
        _ => {}
    }
    if first_idx + 1 >= lines.len() || !lines[first_idx + 1].trim().is_empty() {
        errors.push("对齐行后须空一行再写章节。".into());
    }
}

/// 校验 H3 输出（1:1 移植 validate_h3_prompt_output）。
pub fn validate_h3_output(raw: &str, route: &H3Route, eff_sec: f64, req_beats: i32) -> ValidateResult {
    let expected_beats = req_beats.max(1);
    let stripped = strip_reasoning(raw);
    let mut errors: Vec<String> = Vec::new();
    if stripped.is_empty() {
        return ValidateResult {
            ok: false,
            errors: vec!["模型返回空内容。".into()],
            expected_beats,
            actual_beats: 0,
            retried: false,
        };
    }
    if stripped.contains("```") {
        errors.push("输出不得包含 Markdown 代码围栏 (```).".into());
    }
    let beats: Vec<&str> = if expected_beats >= 2 {
        let parts: Vec<&str> = stripped.split("||").collect();
        if parts.len() != expected_beats as usize {
            errors.push(format!("期望 {} 个 '||' 窗口块，实际 {}.", expected_beats, parts.len()));
        } else if parts.iter().any(|p| p.trim().is_empty()) {
            errors.push("存在空的 '||' 窗口块。".into());
        }
        parts.iter().map(|p| p.trim()).collect()
    } else {
        if stripped.contains("||") {
            errors.push("单窗口提示词不得包含 '||'.".into());
        }
        vec![stripped.as_str()]
    };
    for (idx, beat) in beats.iter().enumerate() {
        if beat.is_empty() {
            continue;
        }
        let label = if expected_beats >= 2 { format!("Window {}", idx + 1) } else { "Prompt".to_string() };
        if idx == 0 && route.requires_alignment_line {
            validate_alignment(beat, route, eff_sec, &mut errors);
        }
        validate_sections(beat, &route.expected_sections, &label, &mut errors);
    }
    let actual = beats.iter().filter(|b| !b.is_empty()).count() as i32;
    ValidateResult {
        ok: errors.is_empty(),
        errors,
        expected_beats,
        actual_beats: actual,
        retried: false,
    }
}

fn build_alignment_template(route: &H3Route, eff_sec: f64) -> String {
    let dur = format!("{:.2}", eff_sec);
    match route.h3_input_mode.as_str() {
        "I2VA" => "For the target video, at 0.00 seconds into the target video, <Picture 1> (from [Shot 1]) is fully referenced.".to_string(),
        "FL2VA" => format!("How the reference pictures align with the target video — Picture 1 (from Shot 1) aligns with the 0.00-second mark of the target video; Picture 2 (from Shot N) aligns with the {}-second mark of the target video.", dur),
        "L2VA" => format!("How the reference pictures align with the target video — <Picture 1> (from [Shot N]) aligns with the {}-second mark of the target video.", dur),
        _ => String::new(),
    }
}

fn repair_instruction(errors: &[String], route: &H3Route, eff_sec: f64, beats: i32) -> String {
    let err_lines = errors.iter().map(|e| format!("- {}", e)).collect::<Vec<_>>().join("\n");
    let headers = route.expected_sections.iter().map(|s| format!("{}:", s)).collect::<Vec<_>>().join(", ");
    let align = build_alignment_template(route, eff_sec);
    let align_note = if align.is_empty() {
        String::new()
    } else {
        format!("\n首行必须精确为（后接一空行，Shot N 为整数）：\n{}\n", align)
    };
    let beat_note = if beats >= 2 {
        format!("返回恰好 {} 个以 ' || ' 分隔的顺序窗口块。", beats)
    } else {
        "返回单个块，不含 '||'.".to_string()
    };
    format!(
        "之前的 MiniMax-H3 提示词未通过严格格式校验：\n{}\n\n请用英文为 {} ({}) 重写完整提示词，严格按顺序包含章节头：{}。{}输出纯文本，不要 Markdown 代码围栏。{}",
        err_lines, route.h3_input_mode, route.h3_guide, headers, beat_note, align_note
    )
}

fn build_system_prompt(route: &H3Route, task: &str, runtime: &str, eff_sec: f64, beats: i32) -> String {
    let skill = crate::assets::skill_md();
    let guide_kind = if route.is_multiref() { "ref" } else { "base" };
    let guide = crate::assets::guide(guide_kind);
    if guide.trim().is_empty() {
        state_log_warn("内嵌 H3 guide 为空，使用精简 guide 降级");
    }
    let headers = route.expected_sections.iter().map(|s| format!("{}:", s)).collect::<Vec<_>>().join("\n");
    let align = build_alignment_template(route, eff_sec);
    let align_constraint = if align.is_empty() {
        "不要在开头添加对齐行，直接从第一个章节头开始。".to_string()
    } else {
        format!("输出开头（多窗口时为第一个窗口开头）必须以此精确首行开始，后接一个空行：\n{}\n", align)
    };
    let beats_constraint = if beats >= 2 {
        format!("输出恰好 {} 个以 ' || ' 分隔的窗口块，每块含全部章节头。", beats)
    } else {
        "输出单个连续块，不得包含 '||'.".to_string()
    };
    format!(
        "=== 官方技能上下文 ({}) ===\n[SKILL.md]\n{}\n\n[{}]\n{}\n\n=== 当前任务 ({}) ===\n{}\n\n=== Tela Studio 运行规则 ===\n{}\n\n=== 最终输出约束 ===\n模式：{}\n指南：{}\n{}\n严格顺序使用章节头：\n{}\n{}\n仅输出纯文本提示词，不要代码围栏/解释。",
        route.skill_id, skill, route.h3_guide, guide, route.h3_input_mode, task, runtime,
        route.h3_input_mode, route.h3_guide, align_constraint, headers, beats_constraint
    )
}

fn state_log_warn(msg: &str) {
    // 轻量日志：写 stderr，不阻塞；不引入新事件名。
    eprintln!("[llm] {}", msg);
}

/// 运行时规则（17k+5 / 时长 / beats / 台词）。
fn runtime_rules(eff_sec: f64, beats: i32) -> String {
    format!(
        "目标视频时长 {} 秒（按 17k+5 帧规则对齐）。{} 连续窗口，禁止重复内容，保持角色/场景一致性。\
若画面中有人物，除非用户明确要求无对白/纯音乐，默认自然加入 1–3 句简短台词；一句一镜、单镜头单说话人；\
台词统一用 (S1) says: <d>[语言] 内容</d> 格式；台词语言跟随用户 notes，保持原语言逐字输出、不翻译。",
        format!("{:.2}", eff_sec), beats.max(1)
    )
}

/// v0.5.3 PR #55：静帧 caption 语言跟随用户 notes 主导语言；无 notes 时按 UI 语言回退。
pub fn caption_language_for(notes: &str, ui_language: &str) -> &'static str {
    let han = notes
        .chars()
        .filter(|c| ('\u{4e00}'..='\u{9fff}').contains(c))
        .count();
    let latin = notes.chars().filter(|c| c.is_ascii_alphabetic()).count();
    if han > 0 || latin > 0 {
        return if han >= latin { "Simplified Chinese" } else { "English" };
    }
    let ui = ui_language.trim().to_ascii_lowercase();
    if ui.starts_with("en") {
        "English"
    } else {
        "Simplified Chinese"
    }
}

pub fn caption_language_rule(notes: &str, ui_language: &str) -> String {
    let lang = caption_language_for(notes, ui_language);
    format!(
        "[Image caption language rule] Write the final still-image caption in {} (follow the dominant language of the user's notes; when notes are empty, follow the UI language). Do not translate <Picture N> tags, proper nouns, brand names, or quoted on-screen text; keep them verbatim.",
        lang
    )
}

/// POST /api/ai-write-prompt（AC-E3/E4）。
pub async fn ai_write_prompt(state: &AppState, body: &Value) -> AppResult<Value> {
    let cfg = LlmConfig::from(&state.config_snapshot());
    require_llm(&cfg)?;
    let client = http_client(TIMEOUT_LONG)?;

    let mode = body.get("mode").and_then(|v| v.as_str()).unwrap_or("image");
    let prompt_style = body.get("prompt_style").or_else(|| body.get("image_submode")).and_then(|v| v.as_str()).unwrap_or("concise");
    let image_count = body.get("images").and_then(|v| v.as_array()).map(|a| a.len() as i32)
        .or_else(|| body.get("image_count").and_then(|v| v.as_i64()).map(|n| n as i32)).unwrap_or(0);
    let frame_role = body.get("frame_role").and_then(|v| v.as_str()).unwrap_or("");
    let has_ref = body.get("has_ref_image").and_then(|v| v.as_bool()).unwrap_or(false) || image_count > 0;
    let seconds = body.get("seconds").and_then(|v| v.as_f64()).unwrap_or(5.0);
    let beats = body.get("window_beats").and_then(|v| v.as_i64()).unwrap_or(1) as i32;
    let eff_sec = seconds;

    let route = match resolve_h3_route(mode, prompt_style, image_count, frame_role, has_ref) {
        Some(r) => r,
        None => {
            // 非 H3 视频模式（如 image）：走通用写词，不做 H3 校验；静帧 caption 语言跟随用户 notes / UI 语言。
            let notes = body.get("user_text").and_then(|v| v.as_str()).unwrap_or("");
            let ui_lang = body.get("language").and_then(|v| v.as_str()).unwrap_or("");
            let task_instr = format!("用户意图：{}\n画幅：{}", notes, body.get("aspect").and_then(|v| v.as_str()).unwrap_or(""));
            let cap_rule = if mode.eq_ignore_ascii_case("image") {
                format!("\n\n{}", caption_language_rule(notes, ui_lang))
            } else {
                String::new()
            };
            let system = format!(
                "你是专业 AI 视频/图像提示词撰写助手，输出精炼提示词，不要代码围栏。{}",
                cap_rule
            );
            let payload = json!({
                "model": if cfg.model.is_empty() { "deepseek-chat" } else { &cfg.model },
                "messages": [
                    {"role": "system", "content": system},
                    {"role": "user", "content": task_instr},
                ],
                "max_tokens": 2000, "temperature": H3_TEMPERATURE, "stream": false,
            });
            let prompt = chat_text(&client, &cfg, &payload).await?;
            return Ok(json!({"ok": true, "prompt": prompt, "mode": mode, "guide": "none", "retried": false, "h3_validation": {"ok": true}}));
        }
    };

    let task_instr = format!(
        "用户意图：{}\n画幅：{}\n附加参考：{}",
        body.get("user_text").and_then(|v| v.as_str()).unwrap_or(""),
        body.get("aspect").and_then(|v| v.as_str()).unwrap_or(""),
        body.get("other_refs").and_then(|v| v.as_array()).map(|a| a.len()).unwrap_or(0),
    );
    let system = build_system_prompt(&route, &task_instr, &runtime_rules(eff_sec, beats), eff_sec, beats);
    let payload = json!({
        "model": if cfg.model.is_empty() { "deepseek-chat" } else { &cfg.model },
        "messages": [
            {"role": "system", "content": system},
            {"role": "user", "content": "请严格按系统提示输出 MiniMax-H3 提示词。"},
        ],
        "max_tokens": H3_MAX_TOKENS, "temperature": H3_TEMPERATURE, "stream": false,
    });

    let first = chat_text(&client, &cfg, &payload).await?;
    let validation = validate_h3_output(&first, &route, eff_sec, beats);
    if validation.ok {
        return Ok(json!({"ok": true, "prompt": first, "mode": mode, "guide": route.h3_guide, "retried": false, "h3_validation": {"ok": validation.ok}}));
    }

    // 1 次纠正重试。
    let repair = repair_instruction(&validation.errors, &route, eff_sec, beats);
    let mut payload2 = payload.clone();
    if let Value::Object(ref mut m) = payload2 {
        if let Some(msgs) = m.get_mut("messages").and_then(|v| v.as_array_mut()) {
            msgs.push(json!({"role": "user", "content": repair}));
        }
    }
    let second = chat_text(&client, &cfg, &payload2).await?;
    let validation2 = validate_h3_output(&second, &route, eff_sec, beats);
    if validation2.ok {
        return Ok(json!({"ok": true, "prompt": second, "mode": mode, "guide": route.h3_guide, "retried": true, "h3_validation": {"ok": validation2.ok}}));
    }
    let raw_preview: String = second.chars().take(1200).collect();
    Err(AppError::invalid(format!(
        "H3 提示词两次生成均未通过校验（HTTP 502 等价）。错误：{}。原始输出（截断）：{}",
        validation2.errors.join("；"), raw_preview
    )))
}

/// POST /api/polish-prompt（AC-E3/E4）：H3 润色复用同一路由 + 校验重试。
pub async fn polish_prompt(state: &AppState, body: &Value) -> AppResult<Value> {
    let cfg = LlmConfig::from(&state.config_snapshot());
    require_llm(&cfg)?;
    let client = http_client(TIMEOUT_LONG)?;
    let mode = body.get("mode").and_then(|v| v.as_str()).unwrap_or("image");
    let scene_note = body_scene_note(body);
    let raw_text_owned = body.get("raw_text").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let raw_text = if raw_text_owned.is_empty() && matches!(mode, "swap" | "viggle_edit") {
        scene_note.clone()
    } else {
        raw_text_owned
    };
    if raw_text.is_empty() {
        return Err(AppError::invalid("请先输入画面或角色要点，再调用 AI 扩写"));
    }
    let role_hint = extra_ref_roles_hint(&body_extra_ref_roles(body));
    let scene_guidance = if !scene_note.is_empty() && matches!(mode, "swap" | "viggle_edit") && scene_note != raw_text {
        format!("\n\n[Scene/Action Guidance]: {}", scene_note)
    } else {
        String::new()
    };
    let user_text = format!("{}{}{}", role_hint, raw_text, scene_guidance);
    let style = body.get("prompt_style").and_then(|v| v.as_str()).unwrap_or("concise");
    // 前端历史字段 extra_ref_count 也纳入参考图数量（B-11 契约，兼容两种发送形态）。
    let images = body
        .get("image_count")
        .and_then(|v| v.as_i64())
        .or_else(|| body.get("extra_ref_count").and_then(|v| v.as_i64()))
        .unwrap_or(0) as i32;
    let role = body.get("frame_role").and_then(|v| v.as_str()).unwrap_or("");
    let has_ref = body.get("has_ref_image").and_then(|v| v.as_bool()).unwrap_or(false);
    let seconds = body.get("seconds").and_then(|v| v.as_f64()).unwrap_or(5.0);
    let beats = body.get("window_beats").and_then(|v| v.as_i64()).unwrap_or(1) as i32;

    let route_opt = resolve_h3_route(mode, style, images, role, has_ref);
    if let Some(route) = route_opt {
        let system = build_system_prompt(&route, &format!("润色并规范化以下提示词（保持原意）：\n{}", user_text), &runtime_rules(seconds, beats), seconds, beats);
        let payload = json!({
            "model": if cfg.model.is_empty() { "deepseek-chat" } else { &cfg.model },
            "messages": [{"role":"system","content":system},{"role":"user","content":"请输出规范化后的提示词。"}],
            "max_tokens": H3_MAX_TOKENS, "temperature": H3_TEMPERATURE, "stream": false,
        });
        let first = chat_text(&client, &cfg, &payload).await?;
        let v = validate_h3_output(&first, &route, seconds, beats);
        if v.ok {
            return Ok(json!({"ok": true, "prompt": first, "guide": route.h3_guide, "retried": false, "h3_validation": {"ok": v.ok}}));
        }
        let repair = repair_instruction(&v.errors, &route, seconds, beats);
        let mut p2 = payload.clone();
        if let Value::Object(ref mut m) = p2 {
            if let Some(msgs) = m.get_mut("messages").and_then(|x| x.as_array_mut()) {
                msgs.push(json!({"role":"user","content":repair}));
            }
        }
        let second = chat_text(&client, &cfg, &p2).await?;
        let v2 = validate_h3_output(&second, &route, seconds, beats);
        if v2.ok {
            return Ok(json!({"ok": true, "prompt": second, "guide": route.h3_guide, "retried": true, "h3_validation": {"ok": v2.ok}}));
        }
        return Err(AppError::invalid(format!("润色后两次校验均失败：{}", v2.errors.join("；"))));
    }
    let ui_lang = body.get("language").and_then(|v| v.as_str()).unwrap_or("");
    let cap_rule = format!(
        "\n\n{}",
        caption_language_rule(&user_text, ui_lang)
    );
    let payload = json!({
        "model": if cfg.model.is_empty() { "deepseek-chat" } else { &cfg.model },
        "messages": [{"role":"system","content": format!("你是专业提示词润色助手，仅输出润色后的提示词。静帧 caption 必须与用户输入同语言输出，禁止翻译 <Picture N> 标签、专名、品牌名与引用画面文字。{}", cap_rule)},{"role":"user","content":user_text}],
        "max_tokens": 2000, "temperature": H3_TEMPERATURE, "stream": false,
    });
    let prompt = chat_text(&client, &cfg, &payload).await?;
    Ok(json!({"ok": true, "prompt": prompt, "guide": "none", "retried": false, "h3_validation": {"ok": true}}))
}

/// POST /api/swap/watch-prompt（AC-E5）：看片写词，90s。
pub async fn watch_prompt(state: &AppState, body: &Value) -> AppResult<Value> {
    let cfg = LlmConfig::from(&state.config_snapshot());
    require_llm(&cfg)?;
    if body.get("swap_engine").and_then(|v| v.as_str()).map(|s| s.eq_ignore_ascii_case("viggle_edit")).unwrap_or(false) {
        return Err(AppError::invalid("Viggle 视频编辑模式不使用人物替换看片写词，请改用『AI 写词 / 扩写』。"));
    }
    if body.get("role_image").and_then(|v| v.as_str()).unwrap_or("").trim().is_empty() {
        return Err(AppError::invalid("请先上传目标人物参考图。"));
    }
    if body.get("guide_video").and_then(|v| v.as_str()).unwrap_or("").trim().is_empty() {
        return Err(AppError::invalid("请先上传原动作视频，看片写词需要视频画面。"));
    }
    let client = http_client(TIMEOUT_LONG)?;
    let analysis = analyze_media_inner(state, &client, &cfg, body).await?;
    let role_hint = extra_ref_roles_hint(&body_extra_ref_roles(body));
    let scene_note = body_scene_note(body);
    let scene_hint = if !scene_note.is_empty() {
        format!(" 遵循用户预写场景/动作/镜头指导：\"{}\"。", scene_note)
    } else {
        String::new()
    };
    let style = body.get("prompt_style").and_then(|v| v.as_str()).unwrap_or("h3_6section");
    let route = if style == "h3_6section" { Some(H3Route::ref_route()) } else { None };
    let payload = if let Some(ref r) = route {
        let system = build_system_prompt(
            r,
            &format!("根据以下视频分析结果生成换人提示词：\n{}{}{}", role_hint, scene_hint, analysis),
            "保持原视频构图与时长。",
            body.get("seconds").and_then(|v| v.as_f64()).unwrap_or(5.0),
            1,
        );
        json!({
            "model": if cfg.model.is_empty() { "deepseek-chat" } else { &cfg.model },
            "messages": [{"role":"system","content":system},{"role":"user","content":"请输出换人提示词。"}],
            "max_tokens": H3_MAX_TOKENS, "temperature": H3_TEMPERATURE, "stream": false,
        })
    } else {
        let hint = if !role_hint.is_empty() || !scene_hint.is_empty() {
            format!("\n\n{}{}", role_hint, scene_hint)
        } else {
            String::new()
        };
        json!({
            "model": if cfg.model.is_empty() { "deepseek-chat" } else { &cfg.model },
            "messages": [{"role":"system","content":"根据视频分析生成简洁分镜提示词。"},{"role":"user","content":format!("{}{}", analysis, hint)}],
            "max_tokens": 2000, "temperature": H3_TEMPERATURE, "stream": false,
        })
    };
    let prompt = chat_text(&client, &cfg, &payload).await?;
    // 前端 aiWatchSwapPrompt 读 res.prompt / res.meta.{char_type,is_turnaround,target_desc} /
    // res.lint_warnings。补齐这些平铺字段，同时保留 prompts/analysis/guide（零信息丢失）。
    let parsed_analysis: Value = serde_json::from_str(&analysis).unwrap_or_else(|_| json!({"text": analysis}));
    let meta = normalize_media_analysis(&parsed_analysis);
    let lint_warnings: Vec<Value> = meta
        .get("crop_warning")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| vec![json!(s)])
        .unwrap_or_default();
    Ok(json!({
        "ok": true,
        "prompts": [prompt],
        "prompt": prompt,
        "meta": meta,
        "lint_warnings": lint_warnings,
        "analysis": analysis,
        "guide": route.map(|r| r.h3_guide).unwrap_or_else(|| "none".to_string()),
    }))
}

/// POST /api/analyze-media（AC-E5/E6）：图片直读 base64，视频 FFmpeg 抽帧。
pub async fn analyze_media(state: &AppState, body: &Value) -> AppResult<Value> {
    let cfg = LlmConfig::from(&state.config_snapshot());
    require_llm(&cfg)?;
    let client = http_client(TIMEOUT_MEDIA)?;
    let analysis = analyze_media_inner(state, &client, &cfg, body).await?;
    // 尝试解析为 JSON；非 JSON 也结构化返回。
    let parsed = serde_json::from_str::<Value>(&analysis).unwrap_or_else(|_| json!({"text": analysis}));
    // 前端 aiAnalyzeSwap 读平铺语义字段（role_desc/char_type/... 与嵌套 analysis 并存，零信息丢失）。
    // 分析内容是 LLM 自由 JSON，键名不稳；后端归一化成规范字段，避免前端猜测。
    let flat = normalize_media_analysis(&parsed);
    let mut out = flat;
    if let Value::Object(ref mut m) = out {
        m.insert("analysis".to_string(), parsed);
        m.insert("ok".to_string(), json!(true));
    }
    Ok(out)
}

/// 把 LLM 自由 JSON 分析结果归一化为前端规范的平铺字段（B-02 契约）。
/// 兼容常见别名与大小写；缺失字段给安全默认，绝不产生 undefined。
fn normalize_media_analysis(v: &Value) -> Value {
    let get = |keys: &[&str]| -> String {
        for k in keys {
            if let Some(s) = v.get(k).and_then(|x| x.as_str()) {
                if !s.trim().is_empty() {
                    return s.trim().to_string();
                }
            }
        }
        String::new()
    };
    let role_desc = get(&["role_desc", "description", "appearance", "subject_desc", "character", "subject"]);
    let target_desc = get(&["target_desc", "shot_note", "action", "motion", "scene", "summary"]);
    let char_type = get(&["char_type", "character_type", "type"]);
    let shot_note = get(&["shot_note", "target_desc", "notes", "camera"]);
    let crop_warning = get(&["crop_warning", "warning", "warnings"]);
    let is_turnaround = v
        .get("is_turnaround")
        .and_then(|x| x.as_bool())
        .or_else(|| v.get("turnaround").and_then(|x| x.as_bool()))
        .unwrap_or(false);
    json!({
        "role_desc": role_desc,
        "target_desc": target_desc,
        "char_type": char_type,
        "shot_note": shot_note,
        "crop_warning": crop_warning,
        "is_turnaround": is_turnaround,
    })
}

async fn analyze_media_inner(state: &AppState, client: &reqwest::Client, cfg: &LlmConfig, body: &Value) -> AppResult<String> {
    let role_image = body.get("role_image").and_then(|v| v.as_str()).unwrap_or("");
    let guide_video = body.get("guide_video").and_then(|v| v.as_str()).unwrap_or("");
    let extra_roles = body_extra_ref_roles(body);
    let extra_images: Vec<String> = body
        .get("extra_images")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|x| x.as_str().map(|s| s.to_string())).filter(|s| !s.trim().is_empty()).collect())
        .unwrap_or_default();
    let scene_note = body_scene_note(body);
    let mut image_parts: Vec<Value> = Vec::new();

    let push_image = |raw: &str, parts: &mut Vec<Value>| -> AppResult<()> {
        let path = resolve_media_path(&state.paths, raw)?;
        let bytes = std::fs::read(&path).map_err(AppError::Io)?;
        let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
        let mime = mime_of(&path);
        parts.push(json!({"type": "image_url", "image_url": {"url": format!("data:{};base64,{}", mime, b64)}}));
        Ok(())
    };
    if !role_image.is_empty() {
        push_image(role_image, &mut image_parts)?;
    }
    for (idx, raw) in extra_images.iter().take(6).enumerate() {
        // 辅助参考图角色说明置于对应图片之前（看片分析 prompt 契约）。
        let role_tag = extra_roles.get(idx).map(|s| s.as_str()).unwrap_or("");
        let role_txt = describe_extra_ref_role(role_tag);
        let badge = if role_tag.trim().is_empty() { String::new() } else { format!(" [{}]", role_tag.trim()) };
        image_parts.push(json!({"type": "text", "text": format!("<Picture {}>{} ({}):", idx + 2, badge, role_txt)}));
        push_image(raw, &mut image_parts)?;
    }
    if !guide_video.is_empty() {
        let path = resolve_media_path(&state.paths, guide_video)?;
        let ffmpeg = crate::paths::resolve_ffmpeg(&state.paths)
            .ok_or_else(|| AppError::ffmpeg_missing("视频抽帧分析"))?;
        let frame = extract_representative_frame(&state.paths, &ffmpeg.to_string_lossy(), &path)?;
        let bytes = tokio::fs::read(&frame).await.map_err(|e| AppError::Io(e))?;
        let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
        image_parts.push(json!({"type": "image_url", "image_url": {"url": format!("data:image/png;base64,{}", b64)}}));
    }

    let mut intro = "请分析素材内容，输出 JSON（含 subject/scene/lighting/motion 等字段）。".to_string();
    if !extra_images.is_empty() {
        intro.push_str(&extra_ref_roles_hint(&extra_roles));
    }
    if !scene_note.is_empty() {
        intro.push_str(&format!(" Pre-write scene/action/camera guidance: {}", scene_note));
    }
    let mut content: Vec<Value> = vec![json!({"type": "text", "text": intro})];
    content.extend(image_parts);
    let payload = json!({
        "model": if cfg.model.is_empty() { "deepseek-chat" } else { &cfg.model },
        "messages": [{"role":"user","content":content}],
        "max_tokens": 2000, "temperature": 0.2, "stream": false,
    });
    chat_text(client, cfg, &payload).await
}

fn resolve_media_path(paths: &crate::paths::AppPaths, raw: &str) -> AppResult<PathBuf> {
    let name = raw.trim_start_matches("upload:").trim_start_matches('/');
    let name = std::path::Path::new(name).file_name().and_then(|n| n.to_str()).unwrap_or(name);
    let path = crate::paths::AppPaths::safe_join(&paths.upload_dir, name)?;
    if !path.is_file() {
        return Err(AppError::NotFound(format!("找不到媒体文件: {}", name)));
    }
    Ok(path)
}

fn mime_of(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase().as_str() {
        "png" => "image/png", "jpg" | "jpeg" => "image/jpeg", "webp" => "image/webp", _ => "image/png",
    }
}

fn extract_representative_frame(paths: &crate::paths::AppPaths, ffmpeg: &str, video: &Path) -> AppResult<PathBuf> {
    let stem = video.file_stem().and_then(|s| s.to_str()).unwrap_or("frame");
    let out = paths.output_dir.join("uploads").join(format!("{}_analysis.png", stem));
    let args = vec![
        "-y".into(), "-hide_banner".into(), "-loglevel".into(), "error".into(),
        "-ss".into(), "1".into(), "-i".into(), video.to_string_lossy().to_string(),
        "-frames:v".into(), "1".into(), out.to_string_lossy().to_string(),
    ];
    let env: HashMap<String, String> = HashMap::new();
    let (code, _, stderr) = run_capture(ffmpeg, &args, &env)?;
    if code != 0 || !out.is_file() {
        return Err(AppError::Engine(format!("抽帧失败: {}", String::from_utf8_lossy(stderr.as_bytes()))));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn llm_urls() {
        let cfg = LlmConfig {
            api_base: "https://api.deepseek.com/v1/".into(),
            api_key: "sk-x".into(),
            model: "deepseek-chat".into(),
        };
        assert_eq!(cfg.chat_url(), "https://api.deepseek.com/v1/chat/completions");
        assert_eq!(cfg.models_url(), "https://api.deepseek.com/v1/models");
        assert!(cfg.configured());
    }

    #[test]
    fn local_no_key_allowed() {
        let cfg = LlmConfig {
            api_base: "http://localhost:11434/v1".into(),
            api_key: String::new(),
            model: "qwen".into(),
        };
        assert!(cfg.is_local());
        assert!(cfg.configured());
    }

    #[test]
    fn caption_language_follows_notes_then_ui() {
        assert_eq!(caption_language_for("一只戴红围巾的猫", "en"), "Simplified Chinese");
        assert_eq!(caption_language_for("a cat with a red scarf", "zh-CN"), "English");
        assert_eq!(caption_language_for("红围巾 cat cinematic portrait", "en-US"), "English");
        assert_eq!(caption_language_for("", "en-US"), "English");
        assert_eq!(caption_language_for("   ", "zh-TW"), "Simplified Chinese");
        let rule = caption_language_rule("一只猫", "en");
        assert!(rule.contains("Simplified Chinese"));
        assert!(rule.contains("Do not translate <Picture N>"), "rule={}", rule);
    }

    #[test]
    fn h3_route_mapping() {
        let r = resolve_h3_route("video_multiref", "concise", 0, "", false).unwrap();
        assert_eq!(r.h3_input_mode, "Ref2VA");
        assert!(r.h3_guide.contains("ref-en"));
        assert!(r.is_multiref());
        let b = resolve_h3_route("video_standard", "concise", 0, "", false).unwrap();
        assert_eq!(b.h3_input_mode, "T2VA");
        assert!(b.h3_guide.contains("base-en"));
        let i = resolve_h3_route("video_fl2va", "concise", 2, "", false).unwrap();
        assert_eq!(i.h3_input_mode, "FL2VA");
        assert!(resolve_h3_route("image", "concise", 0, "", false).is_none());
        let swap = resolve_h3_route("swap", "h3_6section", 0, "", false).unwrap();
        assert_eq!(swap.h3_input_mode, "Ref2VA");
        assert!(resolve_h3_route("swap", "concise", 0, "", false).is_none());
    }

    #[test]
    fn h3_validation_detects_missing_sections() {
        let route = H3Route::base("T2VA", BASE_SECTIONS, false);
        let bad = "just some free text without headers";
        let v = validate_h3_output(bad, &route, 5.0, 1);
        assert!(!v.ok);
        assert!(v.errors.iter().any(|e| e.contains("缺少章节头")));
        let good = "integrated_multimodal_description:\nA scene\noverall_soundscape:\nsoft\nnon_diegetic_music:\npiano";
        let v2 = validate_h3_output(good, &route, 5.0, 1);
        assert!(v2.ok, "errors: {:?}", v2.errors);
    }

    #[test]
    fn normalize_media_analysis_contract() {
        // B-02 契约：自由 LLM JSON → 前端规范平铺字段，缺失给安全默认，绝不 undefined。
        let raw = json!({"description": "a woman in red dress", "character_type": "realistic", "turnaround": true});
        let flat = normalize_media_analysis(&raw);
        assert_eq!(flat["role_desc"], "a woman in red dress");
        assert_eq!(flat["char_type"], "realistic");
        assert_eq!(flat["is_turnaround"], true);
        assert_eq!(flat["target_desc"], ""); // 缺失字段安全默认
        assert_eq!(flat["crop_warning"], "");

        let empty = normalize_media_analysis(&json!({"text": "free form"}));
        assert_eq!(empty["role_desc"], "");
        assert_eq!(empty["is_turnaround"], false);
    }

    #[test]
    fn swap_extra_ref_roles_mapping_and_clause_format() {
        assert_eq!(describe_extra_ref_role("outfit"), "outfit, clothing, and wearable styling details for <Subject 1>");
        assert_eq!(describe_extra_ref_role("  PROP "), "handheld or interactive prop/object details");
        assert_eq!(describe_extra_ref_role("bg"), "background environment, set, and lighting reference");
        assert_eq!(describe_extra_ref_role("symbol"), "graphic symbol, emblem, logo, or visual motif element");
        assert_eq!(describe_extra_ref_role("face"), "supplementary facial/hair identity angle for <Subject 1>");
        assert_eq!(describe_extra_ref_role(""), "supplementary outfit/prop/scene details for <Subject 1>");
        assert_eq!(describe_extra_ref_role("custom rose"), "supplementary reference (custom rose)");
        let lines = format_extra_ref_roles_prompt(3, &["outfit".into(), "".into(), "custom rose".into()]);
        assert_eq!(lines.len(), 3);
        assert!(lines[0].starts_with("<Picture 2> provides outfit"));
        assert!(lines[1].starts_with("<Picture 3> provides supplementary outfit/prop/scene"));
        assert_eq!(lines[2], "<Picture 4> provides supplementary reference (custom rose).");
    }
}
