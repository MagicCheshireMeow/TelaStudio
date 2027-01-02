//! 参数构造编译层。
//!
//! 将前端扁平 payload（100+ 字段）按任务类型编译为 tela 命令行参数。
//! engine.rs 的 `build_tela_argv` 作为分发入口调用本模块；缺失或默认值字段会被跳过。
//!
//! 主要能力：
//! - 四类任务分派（image/video/swap/upscale）；
//! - latent refine 三模式（split/refine/upscale_only）、步数公式与互斥校验；
//! - aspect + MP 分辨率解析（32 对齐）；
//! - Storyboard 全局/逐镜参考图 -> `--ref`；
//! - `--device N` 设备选择与显存策略链。

use crate::errors::{AppError, AppResult};
use serde_json::{json, Value};
use std::path::Path;

/// 任务类型（编译分派）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskKind {
    Image,
    Video,
    Swap,
    Upscale,
}

impl TaskKind {
    pub fn parse(s: &str) -> AppResult<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "image" => Ok(TaskKind::Image),
            "video" => Ok(TaskKind::Video),
            "swap" => Ok(TaskKind::Swap),
            "upscale" => Ok(TaskKind::Upscale),
            other => Err(AppError::invalid(format!("未知任务类型: {}", other))),
        }
    }

    /// tela 顶层子命令名：所有生成/超分任务统一走 `render`（模式由参数决定，
    /// 真实 tela CLI 不存在 image/video/ref2va/upscale 子命令）。
    pub fn subcommand(&self) -> &'static str {
        match self {
            TaskKind::Image | TaskKind::Video | TaskKind::Swap | TaskKind::Upscale => "render",
        }
    }
}

/// 32 像素对齐（向上取整）。
pub fn align32(v: f64) -> u32 {
    ((v / 32.0).ceil() as u32).max(1) * 32
}

/// aspect 字符串 -> 宽高比（比值 >0）。
fn aspect_ratio(aspect: &str) -> f64 {
    match aspect.trim() {
        "16:9" => 16.0 / 9.0,
        "9:16" => 9.0 / 16.0,
        "1:1" => 1.0,
        "4:3" => 4.0 / 3.0,
        "3:4" => 3.0 / 4.0,
        "21:9" => 21.0 / 9.0,
        "2:3" => 2.0 / 3.0,
        _ => 16.0 / 9.0,
    }
}

/// aspect + MP -> 32 对齐 W×H（P1-04 AC①）。
/// 自定义 width/height 均 >0 时优先（AC②）。mp 越界返回 warn 标记（AC③由调用方生成 conflict）。
pub fn resolve_size(params: &Value) -> (u32, u32) {
    let w = params.get("width").and_then(|v| v.as_f64()).unwrap_or(0.0);
    let h = params.get("height").and_then(|v| v.as_f64()).unwrap_or(0.0);
    if w > 0.0 && h > 0.0 {
        return (align32(w), align32(h));
    }
    let aspect = params
        .get("aspect")
        .or_else(|| params.get("video_aspect"))
        .and_then(|v| v.as_str())
        .unwrap_or("16:9");
    let mp = params
        .get("mp")
        .or_else(|| params.get("megapixels"))
        .and_then(value_f64)
        .unwrap_or(1.0);
    let ratio = aspect_ratio(aspect);
    let area = mp.max(0.1) * 1_000_000.0;
    let h0 = (area / ratio).sqrt();
    let w0 = h0 * ratio;
    (align32(w0), align32(h0))
}

/// MP 是否越界（L3 warn，0.4~2.0）。
pub fn mp_out_of_range(params: &Value) -> bool {
    let mp = params
        .get("mp")
        .or_else(|| params.get("megapixels"))
        .and_then(|v| v.as_f64());
    match mp {
        Some(m) => m < 0.4 || m > 2.0,
        None => false,
    }
}

/// latent refine 步数公式（架构 §3.3.3 / Q5 完整公式）。
/// - base = knots 段数-1（若 >=1）> eff_steps（若 >0）> max(1, default_total_steps or 8)
/// - stage2 = max(min(base,4), ceil(base*denoise))
pub fn refine_steps(params: &Value) -> (u32, u32, f64) {
    let knots_str = params.get("knots").and_then(|v| v.as_str()).unwrap_or("");
    let k_steps = if knots_str.trim().is_empty() {
        0u32
    } else {
        // knots 形如 "0,3,6,10"（逗号/空格分隔），段数 = 元素数 - 1。
        let n = knots_str.split(|c: char| c == ',' || c.is_whitespace()).filter(|s| !s.is_empty()).count();
        n.saturating_sub(1) as u32
    };
    let eff_steps = params.get("steps").and_then(|v| v.as_i64()).unwrap_or(0).max(0) as u32;
    let default_steps = params.get("default_total_steps").and_then(|v| v.as_i64()).unwrap_or(8).max(1) as u32;
    let base = if k_steps >= 1 {
        k_steps
    } else if eff_steps > 0 {
        eff_steps
    } else {
        default_steps
    };
    let raw_dn = params.get("latent_upscaler_denoise").and_then(|v| v.as_f64()).unwrap_or(0.45);
    let dn = if (0.0..=1.0).contains(&raw_dn) { raw_dn } else { 0.45 };
    let stage2 = base.min(4).max((base as f64 * dn).ceil() as u32);
    (base, stage2, dn)
}

/// latent refine 模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefineMode {
    Off,
    Split,
    Refine,
    UpscaleOnly,
}

impl RefineMode {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "split" => RefineMode::Split,
            "refine" => RefineMode::Refine,
            "upscale_only" | "upscaleonly" => RefineMode::UpscaleOnly,
            _ => RefineMode::Off,
        }
    }
}

/// split + use_window 硬互斥冲突（BASE-10 AC②）。
pub fn latent_split_window_conflict(params: &Value) -> Option<Value> {
    let mode = RefineMode::parse(params.get("latent_upscaler").and_then(|v| v.as_str()).unwrap_or("off"));
    let use_window = params.get("use_window").and_then(|v| v.as_bool()).unwrap_or(false);
    if mode == RefineMode::Split && use_window {
        Some(json!({
            "id": "latent_upscaler_split_window_mutex",
            "layer": "L3",
            "severity": "error",
            "message": "split 与分窗不可同时启用",
            "fix_patch": {"latent_upscaler": "refine", "use_window": false},
            "fix_label": "一键切换 refine",
            "hard": true,
        }))
    } else {
        None
    }
}

/// latent_upscaler_meta（BASE-10 AC③回传）。
pub fn latent_meta(params: &Value) -> Value {
    let raw = params.get("latent_upscaler").and_then(|v| v.as_str()).unwrap_or("off");
    let mode = RefineMode::parse(raw);
    if mode == RefineMode::Off {
        return json!({"mode": "off", "scale": 1, "steps": 0, "refine_base_steps": 0, "refine_stage2_steps": 0});
    }
    let (base, stage2, dn) = refine_steps(params);
    let (w, h) = resolve_size(params);
    json!({
        "mode": raw,
        "scale": params.get("latent_scale").and_then(|v| v.as_f64()).unwrap_or(2.0),
        "size": format!("{}x{}", w, h),
        "s1": 1,
        "s2": 2,
        "refine_base_steps": base,
        "refine_stage2_steps": stage2,
        "denoise": dn,
    })
}

/// 收集参考图路径（BASE-09）：全局 shotsRefs + 逐镜 shots[].ref[]，去重，≤9 校验。
pub fn collect_shot_refs(params: &Value) -> Vec<String> {
    let mut refs: Vec<String> = Vec::new();
    if let Some(arr) = params.get("shotsRefs").and_then(|v| v.as_array()) {
        for v in arr.iter().filter_map(|x| x.as_str()) {
            if !v.trim().is_empty() && !refs.iter().any(|r| r == v) {
                refs.push(v.to_string());
            }
        }
    }
    if let Some(shots) = params.get("shots").and_then(|v| v.as_array()) {
        for shot in shots {
            if let Some(arr) = shot.get("ref").and_then(|v| v.as_array()) {
                for v in arr.iter().filter_map(|x| x.as_str()) {
                    if !v.trim().is_empty() && !refs.iter().any(|r| r == v) {
                        refs.push(v.to_string());
                    }
                }
            }
        }
    }
    refs.truncate(9);
    refs
}

// ===== v0.5.0 迁移：tela v0.5.21 新参数编译辅助（严格对照上游源码） =====

/// guidance 关闭词（off/none/linear 视为未启用，对齐 specs_features.py:2210）。
fn guidance_is_off(v: &str) -> bool {
    matches!(v.trim().to_ascii_lowercase().as_str(), "" | "off" | "none" | "linear")
}

/// slg 关闭词（off/none 视为未启用，对齐 specs_features.py:2212）。
fn slg_is_off(v: &str) -> bool {
    matches!(v.trim().to_ascii_lowercase().as_str(), "" | "off" | "none")
}

/// 校验 `--spectral fixed:<schedule>` 语法（对齐 tela v0.5.23 `spectral::parse_items`）：
/// 逗号分隔项 `HxW@step` 或 `scale@step`，按 step 排序后不得重复、不得缩小、必须从 step 0 开始。
fn validate_spectral_schedule(spec: &str) -> Result<(), String> {
    #[derive(Clone)]
    struct Item {
        step: i64,
        is_scale: bool,
        scale: f64,
        h: i64,
        w: i64,
    }
    let mut items: Vec<Item> = Vec::new();
    for raw in spec.split(',') {
        let item = raw.trim();
        if item.is_empty() {
            return Err("schedule: empty item".to_string());
        }
        let Some((size_text, step_text)) = item.split_once('@') else {
            return Err(format!("schedule: item '{}' is missing '@step'", item));
        };
        let parse_i = |s: &str| -> Result<i64, String> {
            s.trim()
                .parse::<i64>()
                .map_err(|_| format!("schedule: invalid number '{}' in '{}'", s.trim(), item))
        };
        let step = parse_i(step_text)?;
        if step < 0 {
            return Err(format!("schedule: step out of range in '{}'", item));
        }
        let size_text = size_text.trim();
        let parsed = if let Some((h_t, w_t)) = size_text.split_once('x') {
            let h = parse_i(h_t)?;
            let w = parse_i(w_t)?;
            if h <= 0 || w <= 0 || h % 2 != 0 || w % 2 != 0 {
                return Err(format!("schedule: size must be positive and even in '{}'", item));
            }
            Item { step, is_scale: false, scale: 0.0, h, w }
        } else {
            let scale = size_text
                .parse::<f64>()
                .map_err(|_| format!("schedule: invalid scale '{}' in '{}'", size_text, item))?;
            if !(scale.is_finite() && scale > 0.0 && scale <= 1.0) {
                return Err(format!("schedule: scale in '{}' must be in (0, 1]", item));
            }
            Item { step, is_scale: true, scale, h: 0, w: 0 }
        };
        items.push(parsed);
    }
    items.sort_by_key(|it| it.step);
    for i in 1..items.len() {
        if items[i].step == items[i - 1].step {
            return Err(format!("schedule: duplicate step {}", items[i].step));
        }
        let shrinks = if items[i].is_scale == items[i - 1].is_scale {
            if items[i].is_scale {
                items[i].scale < items[i - 1].scale
            } else {
                items[i].h < items[i - 1].h || items[i].w < items[i - 1].w
            }
        } else {
            false
        };
        if shrinks {
            return Err(format!("schedule: sizes must not shrink at step {}", items[i].step));
        }
    }
    if items.first().map(|it| it.step) != Some(0) {
        return Err("schedule: the schedule must start at step 0".to_string());
    }
    Ok(())
}

/// 解析 `--spectral` 取值（对齐 tela v0.5.24+ `apply_spectral`）：
/// `off | on|speed[:<delta>[:<min_scale>]] | fixed:<schedule>`。
/// v0.5.24 新增 `speed`（快速模式）；`fixed:` 保留兼容 v0.5.23 旧语法。
/// `Ok(None)` = 关闭（不输出 flag）；`Ok(Some(spec))` = 传给引擎的规范串；`Err` = 校验错误。
fn parse_spectral_spec(raw: &str) -> Result<Option<String>, String> {
    let spec = raw.trim();
    if spec.is_empty() || spec.eq_ignore_ascii_case("off") {
        return Ok(None);
    }
    let (head_raw, rest, has_colon) = match spec.find(':') {
        Some(i) => (&spec[..i], &spec[i + 1..], true),
        None => (spec, "", false),
    };
    let head = head_raw.trim().to_ascii_lowercase();
    match head.as_str() {
        "off" => Err("wanted off, on|speed[:<delta>[:<min_scale>]], or fixed:<schedule>".to_string()),
        mode @ ("on" | "speed") => {
            if has_colon && rest.trim().is_empty() {
                return Err(format!("wanted {}[:<delta>[:<min_scale>]]", mode));
            }
            let parts: Vec<&str> = if has_colon { rest.split(':').collect() } else { Vec::new() };
            if parts.len() > 2 {
                return Err(format!("wanted {}[:<delta>[:<min_scale>]]", mode));
            }
            if let Some(p) = parts.first() {
                let t = p.trim();
                let delta = t
                    .parse::<f64>()
                    .map_err(|_| format!("delta must be a number, got '{}'", t))?;
                if !(delta.is_finite() && delta > 0.0 && delta < 1.0) {
                    return Err("delta must be in (0, 1)".to_string());
                }
            }
            if let Some(p) = parts.get(1) {
                let t = p.trim();
                let min_scale = t
                    .parse::<f64>()
                    .map_err(|_| format!("min_scale must be a number, got '{}'", t))?;
                if !(min_scale.is_finite() && (min_scale == 0.0 || (min_scale > 0.0 && min_scale <= 1.0))) {
                    return Err("min_scale must be 0 (auto) or in (0, 1]".to_string());
                }
            }
            let mut out = String::from(mode);
            if parts.len() == 1 {
                out.push(':');
                out.push_str(parts[0].trim());
            } else if parts.len() == 2 {
                out.push(':');
                out.push_str(parts[0].trim());
                out.push(':');
                out.push_str(parts[1].trim());
            }
            Ok(Some(out))
        }
        "fixed" => {
            let sched = if has_colon { rest.trim() } else { "" };
            if sched.is_empty() {
                return Err(
                    "wanted fixed:<schedule>, e.g. fixed:0.65@0,1.0@2 or fixed:30x52@0,46x80@2"
                        .to_string(),
                );
            }
            validate_spectral_schedule(sched)?;
            Ok(Some(format!("fixed:{}", sched)))
        }
        _ => Err("wanted off, on|speed[:<delta>[:<min_scale>]], or fixed:<schedule>".to_string()),
    }
}

/// 组装一条 conflict（统一 id/layer/severity/hard/message/fix_label/fix_patch 七字段）。
fn v0521_conflict(
    id: &str,
    layer: &str,
    severity: &str,
    hard: bool,
    message: String,
    fix_label: &str,
    fix_patch: Value,
) -> Value {
    json!({
        "id": id,
        "layer": layer,
        "severity": severity,
        "hard": hard,
        "message": message,
        "fix_label": fix_label,
        "fix_patch": fix_patch,
    })
}

/// 格式化 `--extend <spec>`（上游 `_build_extend_cli_spec` 顺序，specs_features.py:2143-2164）：
/// clip → `:<frames>` → `:at=<idx>` → `:head|:tail` → `:no-audio` → `:soft`，顺序不可调换。
pub fn build_extend_spec(clip: &str, params: &Value) -> String {
    let clip = clip.trim();
    if clip.is_empty() {
        return String::new();
    }
    let mut spec = clip.to_string();
    let frames = params.get("extend_frames").and_then(|v| v.as_i64()).unwrap_or(0);
    if frames > 0 {
        spec.push_str(&format!(":{}", frames));
    }
    if let Some(at) = params.get("extend_at").and_then(|v| v.as_i64()) {
        spec.push_str(&format!(":at={}", at));
    }
    let anchor = params
        .get("extend_anchor")
        .and_then(|v| v.as_str())
        .unwrap_or("auto")
        .trim()
        .to_ascii_lowercase();
    if anchor == "head" || anchor == "tail" {
        spec.push_str(&format!(":{}", anchor));
    }
    if params.get("extend_no_audio").and_then(|v| v.as_bool()).unwrap_or(false) {
        spec.push_str(":no-audio");
    }
    if params.get("extend_soft").and_then(|v| v.as_bool()).unwrap_or(false) {
        spec.push_str(":soft");
    }
    spec
}

/// Parse optional `prefix_noise_aug`: None = absent/disabled; Some(v)=valid >0; Err=out of range.
fn path_param_present(params: &Value, keys: &[&str]) -> bool {
    keys.iter().any(|k| !param_str(params, k).trim().is_empty())
}

pub fn parse_prefix_noise_aug(params: &Value) -> Result<Option<f64>, ()> {
    let raw = match params.get("prefix_noise_aug") {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::String(s)) if s.trim().is_empty() => return Ok(None),
        Some(v) => v,
    };
    match value_f64(raw) {
        Some(v) if (0.0..=0.5).contains(&v) => Ok(if v > 0.0 { Some(v) } else { None }),
        _ => Err(()),
    }
}

/// dub 子模式判定：`video_submode=="dub"` 或 `dub_video` 非空（对齐 pipelines.py:383）。
pub fn is_dub_active(params: &Value) -> bool {
    let submode = params.get("video_submode").and_then(|v| v.as_str()).unwrap_or("");
    let dub_path = params.get("dub_video").and_then(|v| v.as_str()).unwrap_or("").trim();
    submode.eq_ignore_ascii_case("dub") || !dub_path.is_empty()
}

/// extend 子模式判定：`video_submode=="extend"` 或 `extend_clip` 非空。
pub fn is_extend_active(params: &Value) -> bool {
    let submode = params.get("video_submode").and_then(|v| v.as_str()).unwrap_or("");
    let clip = params.get("extend_clip").and_then(|v| v.as_str()).unwrap_or("").trim();
    submode.eq_ignore_ascii_case("extend") || !clip.is_empty()
}

/// 参数是否处于「启用」态（非空/非 off/none）。
fn param_active(params: &Value, key: &str) -> bool {
    params
        .get(key)
        .and_then(|v| v.as_str())
        .map(|s| {
            let s = s.trim().to_ascii_lowercase();
            !s.is_empty() && s != "off" && s != "none"
        })
        .unwrap_or(false)
}

fn is_latent_upscaler_active(params: &Value) -> bool {
    param_active(params, "latent_upscaler")
}

fn is_plain_upscaler_active(params: &Value) -> bool {
    param_active(params, "upscaler")
}

fn is_controlnet_active(params: &Value) -> bool {
    param_active(params, "controlnet")
        || params.get("control_media").and_then(|v| v.as_str()).map(|s| !s.trim().is_empty()).unwrap_or(false)
}

fn is_dwd_active(params: &Value) -> bool {
    params.get("dwd_adapter").and_then(|v| v.as_str()).map(|s| !s.trim().is_empty()).unwrap_or(false)
}

/// 检测 extra_args 中是否含 `--from`（用于 R1 逻辑；当前仅白名单透传）。
fn has_from_extra(params: &Value) -> bool {
    params
        .get("extra_args")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().any(|x| x.as_str().map(|s| s == "--from").unwrap_or(false)))
        .unwrap_or(false)
}

/// compile_with_caps 内新增的 v0.5.22 辅助函数。
fn normalize_preview_mode(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "taeh3_12" | "taeh3_24" | "linear" | "off" => raw.trim().to_ascii_lowercase(),
        _ => "auto".to_string(),
    }
}

fn scan_catalog_entry<'a>(scan: Option<&'a Value>, id: &str) -> Option<&'a Value> {
    scan?
        .get("catalog")?
        .as_array()?
        .iter()
        .find(|e| e.get("id").and_then(|v| v.as_str()) == Some(id))
}

fn scan_catalog_installed(scan: Option<&Value>, id: &str) -> bool {
    scan_catalog_entry(scan, id)
        .and_then(|e| e.get("installed"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

fn scan_entry_abs_path(entry: &Value) -> String {
    entry
        .get("abs_path")
        .or_else(|| entry.get("path"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string()
}

/// 解析统一 `--preview <value>`（对齐 specs_features.py resolve_preview_cli_value）。
fn resolve_preview_cli_value(params: &Value, caps: &crate::hw::TelaCaps, is_image: bool) -> String {
    let raw_pm = params
        .get("_preview_mode")
        .or_else(|| params.get("preview_mode"))
        .and_then(|v| v.as_str())
        .unwrap_or("auto");
    let pm = normalize_preview_mode(raw_pm);
    if !caps.preview_taeh3 {
        return if pm == "off" { "off".to_string() } else { "on".to_string() };
    }
    let scan = params.get("_scan").or_else(|| params.get("scan"));
    let has_tae = scan
        .and_then(|s| s.get("has_preview_taeh3"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let tae_path = scan
        .and_then(|s| s.get("preview_taeh3_path"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .replace('\\', "/");
    let tae_fallback = scan
        .and_then(|s| s.get("preview_taeh3_from_fallback"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let tae_base = if has_tae && tae_fallback && !tae_path.is_empty() {
        tae_path
    } else {
        "on".to_string()
    };
    match pm.as_str() {
        "off" => "off".to_string(),
        "linear" => "linear".to_string(),
        "taeh3_24" => {
            if is_image { tae_base } else { format!("{}:fps=24", tae_base) }
        }
        "taeh3_12" => {
            if is_image { tae_base } else { format!("{}:fps=12", tae_base) }
        }
        _ => {
            if has_tae {
                if is_image { tae_base } else { format!("{}:fps=12", tae_base) }
            } else {
                "linear".to_string()
            }
        }
    }
}

/// 编译结果（供 engine.rs 组装 preview 结构与 task.rs 执行）。
#[derive(Debug, Clone)]
pub struct CompileResult {
    pub argv: Vec<String>,
    pub cmd_display: String,
    pub subcommand: String,
    pub latent_meta: Value,
    pub shot_refs: Vec<String>,
    pub conflicts: Vec<Value>,
}

// ===== 运行期辅助：字段解析 / 尺寸表 / 模型规格 / 预算与修饰符构建 =====

/// 兼容数字与字符串数字（如 mp="1.5"、crf="16"）。
fn value_f64(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => {
            let t = s.trim().trim_end_matches("mp").trim_end_matches("MP").trim();
            t.parse::<f64>().ok()
        }
        _ => None,
    }
}

fn param_f64(params: &Value, key: &str) -> Option<f64> {
    params.get(key).and_then(value_f64)
}

fn param_str<'a>(params: &'a Value, key: &str) -> &'a str {
    params.get(key).and_then(|v| v.as_str()).unwrap_or("").trim()
}

fn round_up32(v: u32) -> u32 {
    (((v + 31) / 32).max(1)) * 32
}

fn parse_wh(s: &str) -> Option<(u32, u32)> {
    let t = s.trim();
    let (w_s, h_s) = t.split_once(['x', 'X'])?;
    let w: u32 = w_s.trim().parse().ok()?;
    let h: u32 = h_s.trim().parse().ok()?;
    if w == 0 || h == 0 {
        return None;
    }
    Some((round_up32(w), round_up32(h)))
}

fn video_size_lookup(aspect: &str, mp: &str) -> Option<&'static str> {
    const KEYS: &[(&str, f64)] = &[
        ("0.1", 0.1),
        ("0.38", 0.38),
        ("0.4", 0.4),
        ("0.5", 0.5),
        ("0.57", 0.57),
        ("0.7", 0.7),
        ("0.98", 0.98),
        ("1.5", 1.5),
        ("2.0", 2.0),
    ];
    let mp_num = mp.trim().trim_end_matches("mp").trim_end_matches("MP").parse::<f64>().ok()?;
    let key = KEYS
        .iter()
        .find(|(_, v)| (v - mp_num).abs() < 1e-6)
        .map(|(k, _)| *k)?;
    let asp = match aspect.trim() {
        "16:9" => "16:9",
        "21:9" => "21:9",
        "9:16" => "9:16",
        "4:3" => "4:3",
        "3:4" => "3:4",
        "1:1" => "1:1",
        _ => return None,
    };
    let table: &[(&str, &str)] = match (key, asp) {
        ("0.1", "16:9") => &[("16:9", "448x256")],
        ("0.1", "21:9") => &[("21:9", "512x224")],
        ("0.1", "9:16") => &[("9:16", "256x448")],
        ("0.1", "4:3") => &[("4:3", "384x288")],
        ("0.1", "3:4") => &[("3:4", "288x384")],
        ("0.1", "1:1") => &[("1:1", "320x320")],
        ("0.38", "16:9") => &[("16:9", "832x480")],
        ("0.38", "21:9") => &[("21:9", "928x416")],
        ("0.38", "9:16") => &[("9:16", "480x832")],
        ("0.38", "4:3") => &[("4:3", "704x544")],
        ("0.38", "3:4") => &[("3:4", "544x704")],
        ("0.38", "1:1") => &[("1:1", "608x608")],
        ("0.4", "16:9") => &[("16:9", "832x480")],
        ("0.4", "21:9") => &[("21:9", "960x416")],
        ("0.4", "9:16") => &[("9:16", "480x832")],
        ("0.4", "4:3") => &[("4:3", "736x544")],
        ("0.4", "3:4") => &[("3:4", "544x736")],
        ("0.4", "1:1") => &[("1:1", "640x640")],
        ("0.5", "16:9") => &[("16:9", "928x544")],
        ("0.5", "21:9") => &[("21:9", "1088x448")],
        ("0.5", "9:16") => &[("9:16", "544x928")],
        ("0.5", "4:3") => &[("4:3", "832x608")],
        ("0.5", "3:4") => &[("3:4", "608x832")],
        ("0.5", "1:1") => &[("1:1", "704x704")],
        ("0.57", "16:9") => &[("16:9", "1024x576")],
        ("0.57", "21:9") => &[("21:9", "1120x480")],
        ("0.57", "9:16") => &[("9:16", "576x1024")],
        ("0.57", "4:3") => &[("4:3", "864x640")],
        ("0.57", "3:4") => &[("3:4", "640x864")],
        ("0.57", "1:1") => &[("1:1", "768x768")],
        ("0.7", "16:9") => &[("16:9", "1120x640")],
        ("0.7", "21:9") => &[("21:9", "1280x544")],
        ("0.7", "9:16") => &[("9:16", "640x1120")],
        ("0.7", "4:3") => &[("4:3", "960x736")],
        ("0.7", "3:4") => &[("3:4", "736x960")],
        ("0.7", "1:1") => &[("1:1", "832x832")],
        ("0.98", "16:9") => &[("16:9", "1312x736")],
        ("0.98", "21:9") => &[("21:9", "1504x640")],
        ("0.98", "9:16") => &[("9:16", "736x1312")],
        ("0.98", "4:3") => &[("4:3", "1152x864")],
        ("0.98", "3:4") => &[("3:4", "864x1152")],
        ("0.98", "1:1") => &[("1:1", "992x992")],
        ("1.5", "16:9") => &[("16:9", "1632x928")],
        ("1.5", "21:9") => &[("21:9", "1856x800")],
        ("1.5", "9:16") => &[("9:16", "928x1632")],
        ("1.5", "4:3") => &[("4:3", "1408x1056")],
        ("1.5", "3:4") => &[("3:4", "1056x1408")],
        ("1.5", "1:1") => &[("1:1", "1216x1216")],
        ("2.0", "16:9") => &[("16:9", "1888x1056")],
        ("2.0", "21:9") => &[("21:9", "2144x928")],
        ("2.0", "9:16") => &[("9:16", "1056x1888")],
        ("2.0", "4:3") => &[("4:3", "1632x1216")],
        ("2.0", "3:4") => &[("3:4", "1216x1632")],
        ("2.0", "1:1") => &[("1:1", "1408x1408")],
        _ => return None,
    };
    table.iter().find(|(a, _)| *a == asp).map(|(_, v)| *v)
}

/// 图片分辨率阶梯：1/2/4/6/8/12/16MP × 6 纵横比 = 42 档（全部 32 像素对齐，v0.5.3）。
const IMAGE_SIZE_TABLE: &[(&str, &str, &str)] = &[
    ("9:16", "1mp", "736x1312"), ("9:16", "2mp", "1088x1920"), ("9:16", "4mp", "1536x2720"),
    ("9:16", "6mp", "1856x3296"), ("9:16", "8mp", "2144x3808"), ("9:16", "12mp", "2592x4608"),
    ("9:16", "16mp", "3072x5440"),
    ("3:4", "1mp", "864x1152"), ("3:4", "2mp", "1248x1664"), ("3:4", "4mp", "1728x2304"),
    ("3:4", "6mp", "2112x2816"), ("3:4", "8mp", "2432x3264"), ("3:4", "12mp", "3008x4000"),
    ("3:4", "16mp", "3456x4608"),
    ("4:3", "1mp", "1152x864"), ("4:3", "2mp", "1664x1248"), ("4:3", "4mp", "2304x1728"),
    ("4:3", "6mp", "2816x2112"), ("4:3", "8mp", "3264x2432"), ("4:3", "12mp", "4000x3008"),
    ("4:3", "16mp", "4608x3456"),
    ("16:9", "1mp", "1312x736"), ("16:9", "2mp", "1920x1088"), ("16:9", "4mp", "2560x1440"),
    ("16:9", "6mp", "3296x1856"), ("16:9", "8mp", "3840x2176"), ("16:9", "12mp", "4608x2592"),
    ("16:9", "16mp", "5120x2880"),
    ("21:9", "1mp", "1536x672"), ("21:9", "2mp", "2176x928"), ("21:9", "4mp", "3040x1312"),
    ("21:9", "6mp", "3744x1600"), ("21:9", "8mp", "4320x1856"), ("21:9", "12mp", "5280x2272"),
    ("21:9", "16mp", "6112x2624"),
    ("1:1", "1mp", "1024x1024"), ("1:1", "2mp", "1408x1408"), ("1:1", "4mp", "2048x2048"),
    ("1:1", "6mp", "2464x2464"), ("1:1", "8mp", "2816x2816"), ("1:1", "12mp", "3456x3456"),
    ("1:1", "16mp", "4096x4096"),
];

fn normalize_image_mp(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().trim_end_matches("mp") {
        "1" => Some("1mp"),
        "2" => Some("2mp"),
        "4" => Some("4mp"),
        "6" => Some("6mp"),
        "8" => Some("8mp"),
        "12" => Some("12mp"),
        "16" => Some("16mp"),
        _ => None,
    }
}

fn normalize_image_aspect(raw: &str) -> Option<&'static str> {
    match raw.trim() {
        "9:16" => Some("9:16"),
        "3:4" => Some("3:4"),
        "4:3" => Some("4:3"),
        "16:9" => Some("16:9"),
        "21:9" => Some("21:9"),
        "1:1" => Some("1:1"),
        _ => None,
    }
}

fn image_size_lookup(aspect: &str, mp_key: &str) -> Option<&'static str> {
    let a = normalize_image_aspect(aspect)?;
    let m = normalize_image_mp(mp_key)?;
    IMAGE_SIZE_TABLE
        .iter()
        .find(|(ta, tm, _)| *ta == a && *tm == m)
        .map(|(_, _, v)| *v)
}

/// 图片 source（跟随参考图）布局结果（供编译与渲染后 Lanczos 回缩共用）。
#[derive(Debug, Clone)]
pub struct ImageSourcePlan {
    pub source_path: String,
    pub source_w: u32,
    pub source_h: u32,
    pub render_w: u32,
    pub render_h: u32,
    pub resize_back: bool,
}

fn image_source_requested(params: &Value) -> (bool, bool) {
    let aspect = params
        .get("aspect")
        .or_else(|| params.get("image_aspect"))
        .and_then(|v| v.as_str())
        .unwrap_or("9:16")
        .trim();
    let mp = match params.get("megapixels").or_else(|| params.get("mp")) {
        Some(Value::String(s)) => s.trim().to_ascii_lowercase(),
        Some(Value::Number(n)) => format!("{}mp", n.as_f64().unwrap_or(4.0)),
        _ => String::new(),
    };
    (aspect.eq_ignore_ascii_case("source"), mp == "source")
}

fn image_source_path(params: &Value) -> String {
    for key in ["canvas_path", "canvas"] {
        let raw = param_str(params, key);
        if !raw.is_empty() {
            let (path, _) = split_ref_modifiers(raw);
            if !path.is_empty() {
                return path;
            }
        }
    }
    if let Some(arr) = params.get("ref_images").and_then(|v| v.as_array()) {
        for it in arr {
            if let Some(s) = it.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                let (path, _) = split_ref_modifiers(s);
                if !path.is_empty() {
                    return path;
                }
            }
        }
    }
    let one = param_str(params, "ref_image");
    if !one.is_empty() {
        let (path, _) = split_ref_modifiers(one);
        if !path.is_empty() {
            return path;
        }
    }
    String::new()
}

fn nearest32(v: f64) -> u32 {
    (((v / 32.0).round().max(1.0)) * 32.0) as u32
}

/// 把任意原图尺寸映射到近似 32 像素网格（长边由短边与比例推导），例 295x413 → 320x448。
fn grid_size_for_source(w: u32, h: u32) -> (u32, u32) {
    let wf = w.max(1) as f64;
    let hf = h.max(1) as f64;
    let swapped = wf > hf;
    let (short, long) = if swapped { (hf, wf) } else { (wf, hf) };
    let ratio = long / short;
    let mut s32 = (((short / 32.0).ceil() as u32).max(8)) * 32;
    let long_for = |s: u32| -> u32 { ((((s as f64 * ratio) / 32.0).round().max(8.0)) as u32) * 32 };
    let mut l32 = long_for(s32);
    while s32 > 256 && (l32 > 6144 || (s32 as u64 * l32 as u64) > 16_800_000) {
        s32 -= 32;
        l32 = long_for(s32).min(6144);
    }
    l32 = l32.min(6144).max(256);
    let (rw, rh) = if swapped { (l32, s32) } else { (s32, l32) };
    (rw.max(256), rh.max(256))
}

fn size_for_ratio_area(ratio: f64, area: f64) -> (u32, u32) {
    let ratio = if ratio.is_finite() && ratio > 0.0 { ratio } else { 9.0 / 16.0 };
    let w = (area * ratio).sqrt();
    let h = w / ratio;
    let mut w32 = nearest32(w).clamp(256, 6144);
    let mut h32 = nearest32(h).clamp(256, 6144);
    while (w32 as u64 * h32 as u64) > 16_800_000 && (w32 > 256 || h32 > 256) {
        w32 = w32.saturating_sub(32).max(256);
        h32 = h32.saturating_sub(32).max(256);
    }
    (w32, h32)
}

fn aspect_label_for_ratio(ratio: f64) -> Option<&'static str> {
    const CANDIDATES: &[(&str, f64)] = &[
        ("16:9", 16.0 / 9.0),
        ("9:16", 9.0 / 16.0),
        ("21:9", 21.0 / 9.0),
        ("9:21", 9.0 / 21.0),
        ("4:3", 4.0 / 3.0),
        ("3:4", 3.0 / 4.0),
        ("1:1", 1.0),
    ];
    CANDIDATES
        .iter()
        .find(|(_, r)| ((ratio - r) / r).abs() < 0.012)
        .and_then(|(label, _)| normalize_image_aspect(label))
}

/// 解析图片最终渲染尺寸 + source 跟随计划 + 是否缺少参考图。
fn resolve_image_layout(params: &Value) -> (String, Option<ImageSourcePlan>, bool) {
    let aspect = params
        .get("aspect")
        .or_else(|| params.get("image_aspect"))
        .and_then(|v| v.as_str())
        .unwrap_or("9:16")
        .trim()
        .to_string();
    let mp_str = match params.get("megapixels").or_else(|| params.get("mp")) {
        Some(Value::String(s)) => s.trim().to_ascii_lowercase(),
        Some(Value::Number(n)) => format!("{}mp", n.as_f64().unwrap_or(4.0)),
        _ => "4mp".to_string(),
    };
    let custom_sz = params.get("size").and_then(|v| v.as_str()).and_then(parse_wh);
    if aspect.eq_ignore_ascii_case("custom") || mp_str.eq_ignore_ascii_case("custom") {
        if let Some((w, h)) = custom_sz {
            return (format!("{}x{}", w, h), None, false);
        }
        return ("1536x2720".to_string(), None, false);
    }
    let (aspect_src, mp_src) = image_source_requested(params);
    if aspect_src || mp_src {
        let path = image_source_path(params);
        if path.is_empty() {
            return ("1536x2720".to_string(), None, true);
        }
        let (sw, sh) = crate::gallery::probe_image_dimensions(std::path::Path::new(&path));
        if sw <= 0 || sh <= 0 {
            return ("1536x2720".to_string(), None, true);
        }
        let sw_u = sw as u32;
        let sh_u = sh as u32;
        let (rw, rh, resize_back) = match (aspect_src, mp_src) {
            (true, true) => {
                let (w, h) = grid_size_for_source(sw_u, sh_u);
                (w, h, w != sw_u || h != sh_u)
            }
            (true, false) => {
                let ratio = sw_u as f64 / sh_u as f64;
                if let Some(label) = aspect_label_for_ratio(ratio) {
                    if let Some(hit) = image_size_lookup(label, &mp_str) {
                        if let Some((w, h)) = parse_wh(hit) {
                            return (
                                format!("{}x{}", w, h),
                                Some(ImageSourcePlan {
                                    source_path: path,
                                    source_w: sw_u,
                                    source_h: sh_u,
                                    render_w: w,
                                    render_h: h,
                                    resize_back: false,
                                }),
                                false,
                            );
                        }
                    }
                }
                let mp_num = normalize_image_mp(&mp_str)
                    .and_then(|k| k.trim_end_matches("mp").parse::<f64>().ok())
                    .unwrap_or(4.0);
                let (w, h) = size_for_ratio_area(ratio, mp_num * 1_000_000.0);
                (w, h, false)
            }
            (false, true) => {
                let ratio = match normalize_image_aspect(&aspect).unwrap_or("9:16") {
                    "16:9" => 16.0 / 9.0,
                    "9:16" => 9.0 / 16.0,
                    "4:3" => 4.0 / 3.0,
                    "3:4" => 3.0 / 4.0,
                    "21:9" => 21.0 / 9.0,
                    _ => 1.0,
                };
                let (w, h) = size_for_ratio_area(ratio, sw_u as f64 * sh_u as f64);
                (w, h, false)
            }
            _ => unreachable!(),
        };
        let size = format!("{}x{}", rw, rh);
        let plan = ImageSourcePlan {
            source_path: path,
            source_w: sw_u,
            source_h: sh_u,
            render_w: rw,
            render_h: rh,
            resize_back,
        };
        return (size, Some(plan), false);
    }
    if let Some(hit) = image_size_lookup(&aspect, &mp_str) {
        return (hit.to_string(), None, false);
    }
    if let Some((w, h)) = custom_sz {
        return (format!("{}x{}", w, h), None, false);
    }
    let (w, h) = resolve_size(params);
    (format!("{}x{}", w, h), None, false)
}

/// 从已编译 argv 解析实际步数描述（`--knots` 段数 / `--steps` 数值 / 自动步，v0.5.3 PR #57）。
pub fn step_desc_from_argv(argv: &[String]) -> String {
    for i in 0..argv.len() {
        if argv[i] == "--knots" {
            if let Some(v) = argv.get(i + 1) {
                let n = v
                    .split(|c: char| c == ',' || c.is_whitespace())
                    .filter(|s| !s.is_empty())
                    .count();
                if n >= 2 {
                    return format!("{}步(Sigmas)", n - 1);
                }
            }
        }
        if argv[i] == "--steps" {
            if let Some(v) = argv.get(i + 1) {
                if let Ok(n) = v.trim().parse::<i64>() {
                    if n > 0 {
                        return format!("{}步", n);
                    }
                }
            }
        }
    }
    "自动步".to_string()
}

/// 从请求参数解析步数描述（用于任务标题/无 argv 场景）。
pub fn step_desc_from_params(params: &Value) -> String {
    let knots = param_str(params, "knots");
    if !knots.is_empty() {
        let n = knots
            .split(|c: char| c == ',' || c.is_whitespace())
            .filter(|s| !s.is_empty())
            .count();
        if n >= 2 {
            return format!("{}步(Sigmas)", n - 1);
        }
    }
    let steps = param_f64(params, "steps").unwrap_or(0.0).round() as i64;
    if steps > 0 {
        return format!("{}步", steps);
    }
    "自动步".to_string()
}

/// 供 task.rs 使用的 source 跟随计划（仅当 aspect/mp 选择 source 且参考图可读时返回）。
pub fn image_source_plan(params: &Value) -> Option<ImageSourcePlan> {
    let (_, plan, _) = resolve_image_layout(params);
    plan
}

fn resolve_video_size(params: &Value) -> String {
    let aspect = params
        .get("aspect")
        .or_else(|| params.get("video_aspect"))
        .and_then(|v| v.as_str())
        .unwrap_or("16:9")
        .trim();
    let custom_sz = params.get("size").and_then(|v| v.as_str()).and_then(parse_wh);
    let mp_binding = params.get("mp").or_else(|| params.get("megapixels"));
    let mp_str = match mp_binding {
        Some(Value::String(s)) => s.trim().trim_end_matches("mp").trim_end_matches("MP").to_string(),
        Some(Value::Number(n)) => n.as_f64().map(|v| format!("{}", v)).unwrap_or_else(|| "0.98".into()),
        _ => "0.98".to_string(),
    };
    if aspect.eq_ignore_ascii_case("custom") || mp_str.eq_ignore_ascii_case("custom") {
        if let Some((w, h)) = custom_sz {
            return format!("{}x{}", w, h);
        }
        return "1312x736".to_string();
    }
    if let Some(hit) = video_size_lookup(aspect, &mp_str) {
        return hit.to_string();
    }
    if let Some((w, h)) = custom_sz {
        return format!("{}x{}", w, h);
    }
    "1312x736".to_string()
}

fn path_ext_lower(p: &str) -> String {
    std::path::Path::new(p)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}

fn is_audio_path(p: &str) -> bool {
    matches!(path_ext_lower(p).as_str(), "wav" | "mp3" | "flac" | "ogg" | "m4a" | "aac" | "opus")
}

fn is_video_path(p: &str) -> bool {
    matches!(path_ext_lower(p).as_str(), "mp4" | "mov" | "mkv" | "webm" | "avi" | "m4v")
}

/// 识别参考项后缀（`:match` / `:max` / `:0.92mp` / `:w...` / `:prompt`），避免把 Windows 盘符冒号当分隔。
fn split_ref_modifiers(raw: &str) -> (String, Vec<String>) {
    let raw = raw.trim();
    if raw.is_empty() {
        return (String::new(), Vec::new());
    }
    let drive = raw.len() >= 2 && raw.as_bytes()[1] == b':';
    let start = if drive { 2 } else { 0 };
    let Some(rel_colon) = raw[start..].find(':') else {
        return (raw.to_string(), Vec::new());
    };
    let colon = start + rel_colon;
    let tail = &raw[colon + 1..];
    let mods: Vec<&str> = tail.split(':').filter(|s| !s.is_empty()).collect();
    let is_mod = |m: &str| -> bool {
        let low = m.to_ascii_lowercase();
        if matches!(low.as_str(), "match" | "max" | "prompt" | "invert") {
            return true;
        }
        if low.starts_with('w') && low[1..].chars().all(|c| c.is_ascii_digit() || c == '-' || c == ',') {
            return true;
        }
        if let Some(num) = low.strip_suffix("mp") {
            return num.parse::<f64>().is_ok();
        }
        false
    };
    if !mods.is_empty() && mods.iter().all(|m| is_mod(m)) {
        (raw[..colon].to_string(), mods.iter().map(|s| s.to_string()).collect())
    } else {
        (raw.to_string(), Vec::new())
    }
}

/// 格式化参考项列表：音频只留裸路径；图片按上游默认追加 :0.92mp / :0.5mp（已有后缀不覆盖）。
fn format_ref_specs(
    raw_items: &[String],
    default_img_mp: &str,
    conflicts: &mut Vec<Value>,
    id_prefix: &str,
) -> Vec<String> {
    let mut out = Vec::new();
    for raw in raw_items {
        let s = raw.trim();
        if s.is_empty() {
            continue;
        }
        let (path, mods) = split_ref_modifiers(s);
        if path.is_empty() {
            continue;
        }
        if is_audio_path(&path) {
            out.push(path);
            continue;
        }
        if mods.iter().any(|m| matches!(m.to_ascii_lowercase().as_str(), "match" | "max")) && is_video_path(&path) {
            conflicts.push(v0521_conflict(
                &format!("{}_match_max_image_only", id_prefix),
                "L3",
                "error",
                true,
                "自适应分辨率后缀 `:match`/`:max` 仅适用于图片参考，视频参考请使用固定分辨率或像素上限。".to_string(),
                "移除自适应后缀",
                json!({}),
            ));
        }
        let has_size = mods.iter().any(|m| {
            let low = m.to_ascii_lowercase();
            matches!(low.as_str(), "match" | "max") || low.strip_suffix("mp").map(|n| n.parse::<f64>().is_ok()).unwrap_or(false)
        });
        let mut spec = path;
        if !is_video_path(&spec) && !has_size && !default_img_mp.is_empty() {
            spec.push(':');
            spec.push_str(default_img_mp);
        }
        for m in mods {
            spec.push(':');
            spec.push_str(&m);
        }
        out.push(spec);
    }
    out
}

fn scan_catalog_installed_entry<'a>(scan: &'a Value, id: &str) -> Option<&'a Value> {
    let e = scan_catalog_entry(Some(scan), id)?;
    if e.get("installed").and_then(|v| v.as_bool()) == Some(true) {
        Some(e)
    } else {
        None
    }
}

/// 仅当模型位于 fallback 根或嵌套子目录时给出显式路径（顶层主目录交给 tela 自动解析）。
fn catalog_entry_needs_explicit_spec(entry: &Value) -> bool {
    let from_fb = entry.get("from_fallback").and_then(|v| v.as_bool()).unwrap_or(false);
    let matched = entry.get("matched_file").and_then(|v| v.as_str()).unwrap_or("");
    let fname = entry.get("filename").and_then(|v| v.as_str()).unwrap_or("");
    let nested = matched.contains('/') || matched.contains('\\') || fname.contains('/') || fname.contains('\\');
    from_fb || nested
}

fn catalog_vae_nested_cli(scan: &Value, ids: &[&str]) -> String {
    for id in ids {
        if let Some(e) = scan_catalog_installed_entry(scan, id) {
            if catalog_entry_needs_explicit_spec(e) {
                let spec = model_cli_spec(e);
                if !spec.is_empty() {
                    return spec;
                }
            }
            return String::new();
        }
    }
    String::new()
}

fn resolve_image_vae_cli(params: &Value, scan: &Value) -> String {
    let raw = params
        .get("image_vae")
        .or_else(|| params.get("vae"))
        .and_then(|v| v.as_str())
        .unwrap_or("auto")
        .trim();
    let avail = scan_array(Some(scan), "available_image_vaes");
    if raw.is_empty() || raw.eq_ignore_ascii_case("auto") {
        if let Some(first) = avail.first() {
            if catalog_entry_needs_explicit_spec(first) {
                let spec = model_cli_spec(first);
                if !spec.is_empty() {
                    return spec;
                }
            }
        }
        return "auto".to_string();
    }
    if let Some(entry) = avail.iter().find(|e| {
        let fn_l = e.get("filename").and_then(|v| v.as_str()).unwrap_or("").to_ascii_lowercase();
        raw.to_ascii_lowercase() == fn_l
    }) {
        let spec = model_cli_spec(entry);
        if !spec.is_empty() {
            return spec;
        }
    }
    raw.to_string()
}

fn text_quant_compat_precisions_v2(eff_tq: &str) -> &'static [&'static str] {
    match eff_tq {
        "nvfp4" | "nvfp4a8" => &["nvfp4", "nvfp4_awq"],
        "int4" | "w4a8" => &["w4a8", "int4"],
        "w4a16" | "int8" => &["int8", "w8a8"],
        "bf16" => &["bf16"],
        _ => &[],
    }
}

fn resolve_text_encoder_cli(params: &Value, scan: &Value, eff_tq: &str) -> String {
    let explicit = params
        .get("text_encoder")
        .or_else(|| params.get("te"))
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto"));
    let tes = scan_array(Some(scan), "available_text_encoders");
    if let Some(ex) = explicit {
        if let Some(entry) = tes.iter().find(|e| {
            let fn_l = e.get("filename").and_then(|v| v.as_str()).unwrap_or("").to_ascii_lowercase();
            ex.to_ascii_lowercase() == fn_l
        }) {
            let spec = model_cli_spec(entry);
            if !spec.is_empty() {
                return spec;
            }
        }
        return ex;
    }
    if eff_tq != "auto" {
        let compat = text_quant_compat_precisions_v2(eff_tq);
        if let Some(entry) = tes.iter().find(|te| {
            let prec = te.get("precision").and_then(|v| v.as_str()).unwrap_or("").to_ascii_lowercase();
            compat.contains(&prec.as_str())
        }) {
            let spec = model_cli_spec(entry);
            if !spec.is_empty() {
                return spec;
            }
        }
    }
    if let Some(top) = tes.first() {
        if catalog_entry_needs_explicit_spec(top) {
            let spec = model_cli_spec(top);
            if !spec.is_empty() {
                return spec;
            }
        }
    }
    String::new()
}

fn resolve_dit_quant(params: &Value, resolved_ckpt: &str, gpu_cc: i32) -> String {
    let raw = params
        .get("dit_quant")
        .and_then(|v| v.as_str())
        .unwrap_or("auto")
        .trim()
        .to_ascii_lowercase();
    let ckpt_low = resolved_ckpt.to_ascii_lowercase();
    let is_nvfp4 = ckpt_low.contains("nvfp4");
    let is_int4 = ckpt_low.contains("int4");
    let is_bf16 = ckpt_low.contains("bf16");
    let dq = if raw.is_empty() || raw == "auto" {
        if is_nvfp4 {
            "nvfp4".to_string()
        } else if is_int4 {
            "w4a8".to_string()
        } else if is_bf16 {
            "bf16".to_string()
        } else {
            "int8".to_string()
        }
    } else if raw == "int4" {
        "w4a8".to_string()
    } else if raw == "w4a4" && gpu_cc >= 90 {
        if is_nvfp4 && gpu_cc >= 120 { "nvfp4".to_string() } else { "w4a8".to_string() }
    } else {
        raw
    };
    match dq.as_str() {
        "bf16" | "int8" | "w4a4" | "w4a8" | "nvfp4" | "nvfp4a8" => dq,
        _ => {
            if is_nvfp4 { "nvfp4".to_string() }
            else if is_int4 { "w4a8".to_string() }
            else if is_bf16 { "bf16".to_string() }
            else { "int8".to_string() }
        }
    }
}

fn resolve_attn_quant(params: &Value, gpu_cc: i32) -> Option<String> {
    let raw = params
        .get("attn_quant")
        .and_then(|v| v.as_str())
        .unwrap_or("auto")
        .trim()
        .to_ascii_lowercase();
    match raw.as_str() {
        "fp4" if gpu_cc == 0 || gpu_cc >= 120 => Some("fp4".to_string()),
        "fp8" if gpu_cc == 0 || gpu_cc >= 89 => Some("fp8".to_string()),
        "int8" => Some("int8".to_string()),
        _ => None,
    }
}

fn resolve_cuda_graph(params: &Value) -> String {
    let raw = match params.get("cuda_graph") {
        Some(Value::Bool(true)) => "on".to_string(),
        Some(Value::Bool(false)) => "off".to_string(),
        Some(Value::String(s)) => s.trim().to_ascii_lowercase(),
        _ => "auto".to_string(),
    };
    match raw.as_str() {
        "on" | "off" | "auto" => raw,
        _ => "auto".to_string(),
    }
}

fn fmt_g(v: f64) -> String {
    if (v.fract()).abs() < 1e-9 {
        format!("{}", v as i64)
    } else {
        let t = format!("{:.3}", v);
        t.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

fn format_shift_spec(params: &Value) -> Result<Option<String>, String> {
    let raw = params.get("shift").and_then(|v| v.as_str()).unwrap_or("").trim();
    if raw.is_empty() || raw.eq_ignore_ascii_case("auto") || raw == "0" {
        return Ok(None);
    }
    if let Some((a, b)) = raw.split_once('/') {
        let av = a.trim().parse::<f64>().ok();
        let bv = b.trim().parse::<f64>().ok();
        match (av, bv) {
            (Some(x), Some(y)) if x > 0.0 && y > 0.0 && x.is_finite() && y.is_finite() => {
                Ok(Some(format!("{}/{}", fmt_g(x), fmt_g(y))))
            }
            _ => Err(format!("shift 值无效：`{}`（需要 正数/正数，如 3/1 或 6/3）", raw)),
        }
    } else {
        match raw.parse::<f64>() {
            Ok(x) if x > 0.0 && x.is_finite() => Ok(Some(format!("{}/3", fmt_g(x)))),
            _ => Err(format!("shift 值无效：`{}`（需要正数，如 3）", raw)),
        }
    }
}

fn format_vram_flag(gb: f64, min_gb: f64) -> String {
    let floor_gb = if min_gb <= 3.05 { 3.0 } else { 4.0 };
    let val = gb.max(floor_gb);
    if (val - val.round()).abs() < 0.05 {
        format!("{}gb", val.round() as i64)
    } else {
        let mb = ((floor_gb * 1024.0).round() as i64).max(((val * 1024.0) / 100.0).floor() as i64 * 100);
        format!("{}mb", mb)
    }
}

fn compute_safe_vram_gb(total: f64) -> f64 {
    if total <= 0.0 {
        return 0.0;
    }
    let (reserve, pad) = if total >= 28.0 {
        (3.2, 0.8)
    } else if total >= 20.0 {
        (2.8, 0.8)
    } else if total >= 14.0 {
        (2.2, 0.8)
    } else if total >= 9.5 {
        (1.8, 0.6)
    } else if total > 7.0 {
        (1.2, 0.5)
    } else {
        (1.1, 0.4)
    };
    let idle_avail = (total - reserve).max(3.5);
    ((idle_avail - pad).max(3.5) * 10.0).round() / 10.0
}

/// 上游 evaluate_vram/_compute_streaming_budget + hardware_doctor.compute_vram_budget_flags 的简化等价。
/// `h3_tail=true` 时附加 H3 专用 `--qkv-chunk auto` / 小显存 `--preload-codecs off`；
/// 独立超分（SeedVR2/RelayVSR）不接受这些 H3 选项，必须传 false。
/// 返回 (flags, budget_gb)。
fn vram_policy_flags(params: &Value, tela_ver: &str, h3_tail: bool) -> (Vec<String>, f64) {
    let total = params
        .get("_vram_total_gb")
        .and_then(|v| v.as_f64())
        .or_else(|| params.get("vram_total_gb").and_then(|v| v.as_f64()))
        .unwrap_or(0.0);
    let policy = params
        .get("_vram_policy")
        .or_else(|| params.get("vram_policy"))
        .and_then(|v| v.as_str())
        .unwrap_or("auto")
        .trim()
        .to_ascii_lowercase();
    let mode = params
        .get("_vram_budget_mode")
        .or_else(|| params.get("vram_budget_mode"))
        .and_then(|v| v.as_str())
        .unwrap_or("recommended")
        .trim()
        .to_ascii_lowercase();
    let custom_gb = params
        .get("_vram_budget_custom_gb")
        .or_else(|| params.get("vram_budget_custom_gb"))
        .and_then(value_f64)
        .unwrap_or(0.0);
    let min_custom = if crate::hw_probe::version_at_least(tela_ver, (0, 5, 7)) { 3.0 } else { 4.0 };
    let safe = compute_safe_vram_gb(total);

    let presets = |total: f64| -> (f64, f64, f64) {
        if total <= 0.0 {
            return (12.0, 6.0, 16.0);
        }
        if total <= 7.0 {
            let rec = if safe >= 4.4 { 4.5 } else if safe >= 4.1 { 4.2 } else if min_custom <= 3.0 { 3.5 } else { 4.0 };
            let low = if min_custom <= 3.0 { 3.0 } else { 4.0 };
            let high = (total - 0.8).min(5.0);
            (rec, low, high)
        } else if total <= 9.0 {
            let rec = if safe >= 5.9 { 6.0 } else { 5.0 };
            let low = 4.5;
            let high = (total - 1.2).min(6.8);
            (rec, low, high)
        } else if total <= 11.0 {
            let rec = if safe > 0.0 { (safe.floor()).clamp(6.0, 8.0) } else { 7.0 };
            let low = 5.5;
            let high = (total - 1.5).min(8.5);
            (rec, low, high)
        } else if total <= 13.5 {
            let rec = if safe > 0.0 { ((safe - 0.5).floor()).clamp(7.0, 9.0) } else { 9.0 };
            let low = 6.5;
            let high = (total - 1.5).min(10.5);
            (rec, low, high)
        } else if total <= 17.5 {
            let rec = if safe > 0.0 { (safe - 0.5).floor().clamp(10.0, 12.0) } else { 12.0 };
            let low = 8.0;
            let high = (total - 2.0).min(14.0);
            (rec, low, high)
        } else if total <= 27.5 {
            let rec = ((safe - 2.0).floor()).clamp(12.0, (total - 6.0).max(12.0));
            let low = (rec * 0.67).round().max(10.0);
            let high = (rec + 1.0).max((total - 3.0).floor());
            (rec, low, high)
        } else {
            let rec = ((safe - 3.0).floor()).clamp(16.0, (total - 7.0).max(16.0));
            let low = (rec * 0.75).round().max(12.0);
            let high = (rec + 2.0).max((total - 4.5).floor());
            (rec, low, high)
        }
    };
    let (rec, low, high) = presets(total);
    let high_gb = high.max(rec);
    let max_custom = high_gb.max(total - if total <= 13.5 { 0.5 } else { 1.3 });

    let mut budget = String::new();
    // 显式 vram_budget_gb（若有）
    if let Some(explicit) = params.get("vram_budget_gb").and_then(value_f64) {
        if explicit >= min_custom {
            budget = format_vram_flag(explicit.min(max_custom.max(explicit)), min_custom);
        }
    } else if mode == "custom" && custom_gb >= min_custom {
        let gb = if total > 0.0 { custom_gb.clamp(min_custom, max_custom.max(min_custom)) } else { custom_gb.max(min_custom) };
        budget = format_vram_flag(gb, min_custom);
    } else if mode == "low" {
        let low_gb = low.max(min_custom).min(rec).max(min_custom);
        budget = format_vram_flag(low_gb, min_custom);
    } else if mode == "high" {
        if total > 0.0 && total <= 13.5 {
            budget = format_vram_flag(high_gb, min_custom);
        }
    } else if policy == "low_vram" && (mode == "recommended" || mode.is_empty()) {
        if total > 0.0 {
            budget = if total <= 7.0 { "4600mb".to_string() } else { "6gb".to_string() };
        }
    } else if total > 0.0 && total <= 13.5 {
        budget = format_vram_flag(rec.max(min_custom), min_custom);
    }

    let small_gpu = policy == "low_vram" || (total > 0.0 && total <= 13.5);
    let mut flags = Vec::new();
    if !budget.is_empty() {
        flags.push("--vram-budget".to_string());
        flags.push(budget.clone());
    }
    if h3_tail {
        flags.push("--qkv-chunk".to_string());
        flags.push("auto".to_string());
        if small_gpu {
            flags.push("--preload-codecs".to_string());
            flags.push("off".to_string());
        }
    }
    if let Some(lim) = {
        match params.get("gpu_limit") {
            Some(Value::Number(n)) => n.as_i64().map(|v| v as i32),
            Some(Value::String(s)) => s.trim().trim_end_matches('%').parse::<i32>().ok(),
            _ => None,
        }
    } {
        if (10..=100).contains(&lim) {
            flags.push("--gpu-limit".to_string());
            flags.push(format!("{}%", lim));
        }
    }
    if let Some(dir) = params.get("_spill_dir").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()) {
        flags.push("--spill-dir".to_string());
        flags.push(dir.to_string());
    }
    let ram_mode = params
        .get("_ram_budget_mode")
        .or_else(|| params.get("ram_budget_mode"))
        .and_then(|v| v.as_str())
        .unwrap_or("auto");
    let ram_gb = params
        .get("_ram_budget_custom_gb")
        .or_else(|| params.get("ram_budget_custom_gb"))
        .and_then(value_f64)
        .unwrap_or(0.0);
    if ram_mode.eq_ignore_ascii_case("custom") && ram_gb >= 4.0 {
        let flag = if (ram_gb - ram_gb.round()).abs() < 0.05 {
            format!("{}gb", ram_gb.round() as i64)
        } else {
            format!("{}mb", ((ram_gb * 1024.0).floor() / 100.0).max(4096.0) as i64 * 100)
        };
        flags.push("--ram-budget".to_string());
        flags.push(flag);
    }
    let budget_gb = if budget.ends_with("gb") {
        budget.trim_end_matches("gb").parse::<f64>().unwrap_or(0.0)
    } else if budget.ends_with("mb") {
        budget.trim_end_matches("mb").parse::<f64>().unwrap_or(0.0) / 1024.0
    } else {
        0.0
    };
    (flags, budget_gb)
}

/// 构建 `--upscaler <spec>`（RelayVSR / SeedVR2）。返回 (spec, family)。
fn build_upscaler_spec(
    params: &Value,
    scan: &Value,
    tela_ver: &str,
    is_standalone: bool,
    conflicts: &mut Vec<Value>,
    id_prefix: &str,
) -> (String, String) {
    let raw = param_str(params, "upscaler").to_string();
    let low = raw.to_ascii_lowercase();
    if raw.is_empty() || low == "off" || low == "none" {
        return (String::new(), String::new());
    }
    if !crate::hw_probe::version_at_least(tela_ver, (0, 5, 19)) {
        conflicts.push(v0521_conflict(
            &format!("{}upscaler_requires_0519", id_prefix),
            "L0",
            "error",
            true,
            format!("内置超分 (`--upscaler`) 需 tela v0.5.19+（当前为 tela {}），请先升级 tela/bin/tela.exe。", if tela_ver.is_empty() { "未知" } else { tela_ver }),
            "关闭超分",
            json!({"upscaler": "off"}),
        ));
    }
    let is_relay = low.contains("relayvsr");
    let fam = if is_relay { "relayvsr" } else { "seedvr2" };
    let sc_in = param_f64(params, "scale").filter(|v| *v > 0.0).unwrap_or(2.0);
    let mut want_x4 = is_relay
        && (low.contains("x4") || low.contains("_4x") || (low == "relayvsr" && (sc_in - 4.0).abs() < 1e-3));
    let ups = scan_array(Some(scan), "available_upscalers");
    let up_family = |e: &Value| -> String {
        e.get("upscaler_family")
            .or_else(|| e.get("family"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_ascii_lowercase()
    };
    let up_scale = |e: &Value| -> i32 {
        e.get("scale_factor")
            .and_then(|v| v.as_i64())
            .map(|x| x as i32)
            .unwrap_or_else(|| {
                let f = e.get("filename").and_then(|v| v.as_str()).unwrap_or("").to_ascii_lowercase();
                if f.contains("x4") || f.contains("_4x") { 4 } else { 2 }
            })
    };
    let mut matched: Option<&Value> = None;
    for u in &ups {
        let fn_l = u.get("filename").and_then(|v| v.as_str()).unwrap_or("").to_ascii_lowercase();
        if !fn_l.is_empty() && (low == fn_l || low == std::path::Path::new(&fn_l).file_name().and_then(|s| s.to_str()).unwrap_or("")) {
            matched = Some(u);
            break;
        }
    }
    if let Some(m) = matched {
        if up_family(m) == "relayvsr" && up_scale(m) == 4 {
            want_x4 = true;
        }
    }
    if matched.is_none() {
        for u in &ups {
            let uf = up_family(u);
            let uv = u.get("variant").and_then(|v| v.as_str()).unwrap_or("").to_ascii_lowercase();
            let us = up_scale(u);
            if is_relay && uf == "relayvsr" {
                if want_x4 && us == 4 {
                    matched = Some(u);
                    break;
                }
                if !want_x4 && us == 2 {
                    matched = Some(u);
                    break;
                }
            } else if !is_relay && uf == "seedvr2" {
                let want_v = if low.contains("7b") { "7b" } else if low.contains("3b") { "3b" } else { "" };
                if want_v.is_empty() || uv == want_v {
                    matched = Some(u);
                    break;
                }
            }
        }
    }
    let mut valid = true;
    let base_token = if let Some(m) = matched {
        let spec = model_cli_spec(m);
        if spec.is_empty() { raw.replace('\\', "/") } else { spec.replace('\\', "/") }
    } else {
        let file_ok = std::path::Path::new(&raw).is_file();
        if file_ok {
            raw.replace('\\', "/")
        } else {
            valid = false;
            if matches!(low.as_str(), "relayvsr" | "relayvsr-x2" | "seedvr2" | "seedvr2-3b" | "seedvr2-7b") {
                if want_x4 { "relayvsr-x4".to_string() } else { low.clone() }
            } else {
                raw.replace('\\', "/")
            }
        }
    };
    if !valid {
        conflicts.push(v0521_conflict(
            &format!("{}upscaler_ckpt_missing", id_prefix),
            "L1",
            "error",
            true,
            "未检测到所选超分模型权重，请先在「模型管家」下载配套超分包。".to_string(),
            if is_standalone { "" } else { "关闭超分" },
            if is_standalone { json!({}) } else { json!({"upscaler": "off"}) },
        ));
        return (String::new(), fam.to_string());
    }
    let mut parts: Vec<String> = vec![base_token.clone()];
    if is_relay {
        if want_x4 && !crate::hw_probe::version_at_least(tela_ver, (0, 5, 20)) {
            conflicts.push(v0521_conflict(
                &format!("{}relayvsr_x4_requires_0520", id_prefix),
                "L0",
                "error",
                true,
                format!("RelayVSR ×4 超分权重需 tela v0.5.20+（当前为 tela {}）。", if tela_ver.is_empty() { "未知" } else { tela_ver }),
                "改用 RelayVSR ×2",
                json!({"upscaler": "relayvsr-x2", "scale": 2.0}),
            ));
        }
        if !want_x4 && (sc_in - 2.0).abs() > 1e-3 {
            conflicts.push(v0521_conflict(
                &format!("{}relayvsr_scale_x2_only", id_prefix),
                "L3",
                "warn",
                false,
                "RelayVSR ×2 权重固定为 2× 放大，已自动对齐为 x2。".to_string(),
                "倍率对齐 2×",
                json!({"scale": 2.0, "upscaler_scale": 2.0}),
            ));
        }
    } else {
        if sc_in <= 0.0 || sc_in > 8.0 {
            conflicts.push(v0521_conflict(
                &format!("{}upscaler_scale_range", id_prefix),
                "L3",
                "error",
                true,
                "SeedVR2 超分倍率必须在 (0, 8] 范围内。".to_string(),
                "设为 2×",
                json!({"scale": 2.0, "upscaler_scale": 2.0}),
            ));
        } else if (sc_in - 2.0).abs() > 1e-3 {
            parts.push(format!("x{}", fmt_g(sc_in)));
        }
    }
    let q_low = param_str_or(params, "quant", "int8").to_ascii_lowercase();
    if q_low == "bf16" {
        let prequant = matched
            .map(|m| {
                m.get("precision").and_then(|v| v.as_str()).unwrap_or("").eq_ignore_ascii_case("int8")
                    || m.get("supports_bf16_optout").and_then(|v| v.as_bool()) == Some(false)
            })
            .unwrap_or_else(|| base_token.to_ascii_lowercase().contains("int8"));
        if prequant {
            conflicts.push(v0521_conflict(
                &format!("{}upscaler_prequant_no_bf16", id_prefix),
                "L3",
                "error",
                true,
                "预压制 INT8 超分权重不支持 `:quant=bf16` 回退。".to_string(),
                "切回 INT8",
                json!({"quant": "int8", "upscaler_quant": "int8"}),
            ));
        } else {
            parts.push("quant=bf16".to_string());
        }
    }
    let vae_ids: &[&str] = if is_relay {
        if want_x4 { &["relayvsr_x4_vae"] } else { &["relayvsr_x2_vae"] }
    } else {
        &["seedvr2_ema_vae"]
    };
    let vae_cli = catalog_vae_nested_cli(scan, vae_ids);
    if !vae_cli.is_empty() {
        parts.push(format!("vae={}", vae_cli.replace('\\', "/")));
    }
    if is_relay {
        let det = param_f64(params, "detail").unwrap_or(1.0).clamp(0.0, 1.0);
        if (det - 1.0).abs() > 1e-3 {
            parts.push(format!("detail={}", fmt_g(det)));
        }
        let iv = param_f64(params, "interval").unwrap_or(15.0).round() as i64;
        if iv >= 1 && iv != 15 {
            parts.push(format!("interval={}", iv));
        }
    } else {
        let cf = param_str_or(params, "color_fix", "lab").to_ascii_lowercase();
        if matches!(cf.as_str(), "wavelet" | "adain" | "off") {
            parts.push(format!("color-fix={}", cf));
        }
        let bs = param_f64(params, "batch_size").unwrap_or(0.0).round() as i64;
        if bs > 0 {
            let mut bval = bs.max(1);
            if (bval - 1) % 4 != 0 {
                bval = ((bval - 1) / 4 + 1) * 4 + 1;
            }
            parts.push(format!("batch={}", bval));
        }
        let ov = param_f64(params, "overlap").map(|v| v.round() as i64).unwrap_or(2);
        if ov != 2 {
            parts.push(format!("overlap={}", ov.max(0)));
        }
        let t_val = param_f64(params, "tile").map(|v| v.round() as i64).unwrap_or(0);
        if t_val != 0 {
            let mut t = t_val.max(64);
            if t % 16 != 0 {
                t = ((t_val.max(1) + 15) / 16) * 16;
                t = t.max(64);
            }
            parts.push(format!("tile={}", t));
            let tov = param_f64(params, "tile_overlap").map(|v| v.round() as i64).unwrap_or(64);
            let tov = if tov < 0 || tov % 8 != 0 { ((tov / 8) * 8).max(0) } else { tov };
            parts.push(format!("tile-overlap={}", tov));
        }
        let ns = param_f64(params, "noise").unwrap_or(1.0);
        if (ns - 1.0).abs() > 1e-3 {
            parts.push(format!("noise={}", fmt_g(ns.clamp(0.0, 2.0))));
        }
        if is_standalone {
            if let Some(seed) = params.get("seed").and_then(|v| v.as_i64()) {
                if seed >= 0 {
                    parts.push(format!("seed={}", seed));
                }
            }
        }
    }
    (parts.join(":"), fam.to_string())
}

fn param_str_or<'a>(params: &'a Value, key: &str, default: &'a str) -> &'a str {
    let s = param_str(params, key);
    if s.is_empty() { default } else { s }
}

fn auto_split_latent_steps(total: i64) -> (i64, i64) {
    let t = total.max(0);
    if t < 2 {
        return (2, 1);
    }
    match t {
        2 => (1, 1),
        3 => (2, 1),
        4 => (3, 1),
        5 => (3, 2),
        6 => (4, 2),
        8 => (6, 2),
        15 => (10, 5),
        25 => (17, 8),
        _ => {
            let s2 = ((t as f64 * 0.3).round() as i64).max(1);
            ((t - s2).max(1), s2)
        }
    }
}

/// 内置蒸馏/加速底座的默认步数（含 Turbo/6step/4step/8step/distill，v0.5.3 #64）。
fn baked_ckpt_steps(ck: &str) -> Option<i64> {
    if ck.contains("fasth3") || ck.contains("omniref") {
        return Some(8);
    }
    if ck.contains("4step") || ck.contains("4-step") || ck.contains("anyflow") {
        return Some(4);
    }
    if ck.contains("8step") || ck.contains("8-step") {
        return Some(8);
    }
    if ck.contains("6step") || ck.contains("6-step") || ck.contains("pika") {
        return Some(6);
    }
    if ck.contains("turbo") || ck.contains("distill") {
        return Some(6);
    }
    None
}

fn infer_default_total_steps(params: &Value, resolved_ckpt: &str, resolved_lora: &str) -> i64 {
    let ck = resolved_ckpt.to_ascii_lowercase();
    let lr = resolved_lora.to_ascii_lowercase();
    let sp = param_str(params, "sampler").to_ascii_lowercase();
    if lr.contains("anyflow2") || sp == "piflow" || lr.contains("dwd") {
        4
    } else if lr.contains("lightx2v")
        || lr.contains("fl2v_turbo")
        || lr.contains("fl2v-turbo")
        || lr.contains("ref2v_turbo")
        || lr.contains("ref2v-turbo")
        || lr.contains("ref2va_turbo")
    {
        if lr.contains("4step") || lr.contains("4_step") {
            4
        } else {
            8
        }
    } else if lr.contains("pika") || lr.contains("ref2va") {
        6
    } else if lr.is_empty() || lr == "none" {
        baked_ckpt_steps(&ck).unwrap_or(25)
    } else {
        8
    }
}

/// 构建 `--latent-upscaler <spec>`（split / refine / upscale_only）。
fn build_latent_upscaler_spec(
    params: &Value,
    scan: &Value,
    tela_ver: &str,
    resolved_ckpt: &str,
    resolved_lora: &str,
    use_window: bool,
    caps: &crate::hw::TelaCaps,
    conflicts: &mut Vec<Value>,
) -> String {
    let raw = param_str(params, "latent_upscaler").to_string();
    let low = raw.to_ascii_lowercase();
    if raw.is_empty() || low == "off" || low == "none" {
        return String::new();
    }
    if !crate::hw_probe::version_at_least(tela_ver, (0, 5, 20)) {
        conflicts.push(v0521_conflict(
            "latent_upscaler_requires_0520",
            "L0",
            "error",
            true,
            format!("H3 二段潜空间超分 (`--latent-upscaler`) 需 tela v0.5.20+（当前为 tela {}）。", if tela_ver.is_empty() { "未知" } else { tela_ver }),
            "关闭潜空间超分",
            json!({"latent_upscaler": "off"}),
        ));
        return String::new();
    }
    let lu_list = scan_array(Some(scan), "available_latent_upscalers");
    let mut matched: Option<&Value> = None;
    for u in &lu_list {
        let fn_l = u.get("filename").and_then(|v| v.as_str()).unwrap_or("").to_ascii_lowercase();
        if !fn_l.is_empty() && (low == fn_l || low == std::path::Path::new(&fn_l).file_name().and_then(|s| s.to_str()).unwrap_or("")) {
            matched = Some(u);
            break;
        }
    }
    let want_lms = matches!(low.as_str(), "lms_v01" | "lms-v01" | "lms");
    let want_3dconv = matches!(low.as_str(), "3d_conv_v1" | "3dconv_v1" | "3d-conv-v1");
    if matched.is_none() && want_lms {
        matched = lu_list.iter().find(|u| {
            u.get("variant").and_then(|v| v.as_str()).map(|s| s.eq_ignore_ascii_case("lms_v01")).unwrap_or(false)
                || u.get("filename").and_then(|v| v.as_str()).unwrap_or("").to_ascii_lowercase().contains("lms")
        }).copied();
    } else if matched.is_none() && want_3dconv {
        matched = lu_list.iter().find(|u| {
            let f = u.get("filename").and_then(|v| v.as_str()).unwrap_or("").to_ascii_lowercase();
            !f.contains("lms")
        }).copied();
    } else if matched.is_none() && matches!(low.as_str(), "auto" | "default" | "3dconv" | "3d-conv") {
        matched = lu_list.first().copied();
    }
    let base_tok = if let Some(m) = matched {
        let spec = model_cli_spec(m);
        if spec.is_empty() { raw.replace('\\', "/") } else { spec.replace('\\', "/") }
    } else if std::path::Path::new(&raw).is_file() {
        raw.replace('\\', "/")
    } else {
        conflicts.push(v0521_conflict(
            "latent_upscaler_ckpt_missing",
            "L1",
            "error",
            true,
            "未检测到所选潜空间二采模型，请在「模型管家」下载对应权重（`models/latent_upscale_models/`）。".to_string(),
            "关闭潜空间超分",
            json!({"latent_upscaler": "off"}),
        ));
        return String::new();
    };
    let mut mode = param_str_or(params, "latent_upscaler_mode", "split").to_ascii_lowercase();
    if mode == "denoise" {
        mode = "refine".to_string();
    }
    if !matches!(mode.as_str(), "split" | "refine" | "upscale_only") {
        mode = "split".to_string();
    }
    if mode == "split" && use_window {
        conflicts.push(v0521_conflict(
            "latent_upscaler_split_window_mutex",
            "L3",
            "error",
            true,
            "split（换模型二采）不能与长视频分窗（--window-frames）同时使用；请改用 refine 或关闭分窗。".to_string(),
            "切换 refine（同模型二采）",
            json!({"latent_upscaler_mode": "refine"}),
        ));
    }
    let mut parts = vec![base_tok];
    if mode == "split" {
        let raw_s1 = param_f64(params, "latent_upscaler_s1").unwrap_or(0.0).round() as i64;
        let raw_s2 = param_f64(params, "latent_upscaler_s2").unwrap_or(0.0).round() as i64;
        let knots_str = param_str(params, "knots");
        let k_steps = if knots_str.is_empty() {
            0
        } else {
            knots_str.split(|c: char| c == ',' || c.is_whitespace()).filter(|s| !s.is_empty()).count().saturating_sub(1) as i64
        };
        let eff_steps = param_f64(params, "steps").unwrap_or(0.0).round() as i64;
        let inferred = if k_steps >= 2 {
            k_steps
        } else if eff_steps >= 2 {
            eff_steps
        } else {
            infer_default_total_steps(params, resolved_ckpt, resolved_lora)
        };
        let (v_s1, v_s2) = if raw_s1 <= 0 && raw_s2 <= 0 {
            auto_split_latent_steps(inferred)
        } else if raw_s1 <= 0 {
            let s2 = raw_s2.max(1);
            ((inferred - s2).max(1), s2)
        } else if raw_s2 <= 0 {
            let s1 = raw_s1.max(1);
            (s1, (inferred - s1).max(1))
        } else {
            (raw_s1.max(1), raw_s2.max(1))
        };
        parts.push(format!("{}+{}", v_s1, v_s2));
        if let Some(ss) = params.get("latent_upscaler_split_sigma").and_then(value_f64) {
            if ss > 0.0 && ss < 1.0 {
                parts.push(format!("split={}", fmt_g(ss)));
            } else {
                conflicts.push(v0521_conflict(
                    "latent_upscaler_invalid_split_sigma",
                    "L3",
                    "error",
                    true,
                    "Split 分界噪声 `split=<sigma>` 必须在 (0, 1) 范围内。".to_string(),
                    "清空手动阈值",
                    json!({"latent_upscaler_split_sigma": null}),
                ));
            }
        }
    } else if mode == "refine" {
        let mut dn = param_f64(params, "latent_upscaler_denoise").unwrap_or(0.45);
        if !(dn > 0.0 && dn <= 1.0) {
            conflicts.push(v0521_conflict(
                "latent_upscaler_invalid_denoise",
                "L3",
                "error",
                true,
                "后段潜空间精修强度 `denoise` 必须在 (0, 1] 范围内（建议 0.35~0.55）。".to_string(),
                "设为 0.45",
                json!({"latent_upscaler_denoise": 0.45}),
            ));
            dn = 0.45;
        }
        parts.push(format!("denoise={}", fmt_g(dn)));
    }
    let size_raw = param_str(params, "latent_upscaler_size").to_string();
    let scale = param_f64(params, "latent_upscaler_scale").filter(|v| *v > 0.0).unwrap_or(2.0);
    if !size_raw.is_empty() {
        match parse_wh(&size_raw) {
            Some((w, h)) if w > 0 && h > 0 && w % 32 == 0 && h % 32 == 0 && format!("{}x{}", w, h) == size_raw.to_ascii_lowercase() => {
                parts.push(format!("size={}", size_raw));
            }
            _ => {
                conflicts.push(v0521_conflict(
                    "latent_upscaler_invalid_size",
                    "L3",
                    "error",
                    true,
                    format!("潜空间超分目标分辨率 `{}` 无效，宽高必须为正整数且均为 32 的倍数（示例 `1920x1088`）。", size_raw),
                    "改用 2× 倍率",
                    json!({"latent_upscaler_size": ""}),
                ));
            }
        }
    } else if scale <= 1.0 || scale > 4.0 {
        conflicts.push(v0521_conflict(
            "latent_upscaler_invalid_scale",
            "L3",
            "error",
            true,
            "潜空间超分倍率必须在 (1, 4] 范围内（常用 2×）。".to_string(),
            "设为 2×",
            json!({"latent_upscaler_scale": 2.0}),
        ));
    } else if (scale - 2.0).abs() > 1e-3 {
        parts.push(format!("x{}", fmt_g(scale)));
    }
    // tela v0.6.0+：二段 Spark 预热 warmup 覆写（仅 split/refine 二段存在；upscale_only 上游会拒绝）。
    let warm_raw = match params.get("latent_upscaler_spark_warmup") {
        Some(Value::String(s)) => s.trim().to_ascii_lowercase(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    };
    if !warm_raw.is_empty() && warm_raw != "auto" {
        match warm_raw.parse::<f64>() {
            Ok(w) if w.is_finite() && (0.0..=1.0).contains(&w) => {
                if !caps.latent_spark_warmup {
                    conflicts.push(v0521_conflict(
                        "latent_upscaler_spark_warmup_requires_tela_060",
                        "L0",
                        "error",
                        true,
                        format!("二段 Spark 预热覆写 (`:spark-warmup=`) 需 tela v0.6.0+（当前为 tela {}）。", if tela_ver.is_empty() { "未知" } else { tela_ver }),
                        "清空 Spark 预热覆写",
                        json!({"latent_upscaler_spark_warmup": ""}),
                    ));
                } else if mode == "upscale_only" {
                    conflicts.push(v0521_conflict(
                        "latent_upscaler_spark_warmup_upscale_only",
                        "L3",
                        "error",
                        true,
                        "纯放大模式 (upscale_only) 没有二段重绘，不能使用 `spark-warmup=`；请改用 split/refine 或清空该覆写。".to_string(),
                        "清空 Spark 预热覆写",
                        json!({"latent_upscaler_spark_warmup": ""}),
                    ));
                } else {
                    parts.push(format!("spark-warmup={}", fmt_g(w)));
                }
            }
            _ => {
                conflicts.push(v0521_conflict(
                    "latent_upscaler_invalid_spark_warmup",
                    "L3",
                    "error",
                    true,
                    "二段 Spark 预热 `spark-warmup` 必须为 0–1 之间的数值（留空自动）。".to_string(),
                    "清空 Spark 预热覆写",
                    json!({"latent_upscaler_spark_warmup": ""}),
                ));
            }
        }
    }
    parts.join(":")
}

/// 构造 swap 任务的 prompt：优先 custom_prompt / prompt / role_desc，空则拼角色+目标+场景说明。
fn swap_prompt(params: &Value) -> String {
    for key in ["custom_prompt", "prompt", "role_desc"] {
        let v = param_str(params, key);
        if !v.is_empty() {
            // 若 custom_prompt 为空但 role_desc 有内容直接使用（上游会补全描述，这里保证引擎有 prompt）。
            return v.to_string();
        }
    }
    let role = param_str(params, "role_desc");
    let target = param_str(params, "target_desc");
    let note = param_str(params, "swap_scene_note");
    let mut parts = Vec::new();
    if !role.is_empty() {
        parts.push(format!("角色：{}", role));
    }
    if !target.is_empty() {
        parts.push(format!("目标：{}", target));
    }
    if !note.is_empty() {
        parts.push(format!("场景：{}", note));
    }
    parts.join("；")
}

fn guide_mp_value(params: &Value, output_mp: f64, is_remake: bool) -> String {
    let raw = param_str(params, "guide_mp").to_ascii_lowercase();
    if matches!(raw.as_str(), "1:1" | "full" | "native") {
        return if is_remake { String::new() } else { format!("{}", fmt_g(output_mp.clamp(0.23, 2.0))) };
    }
    if raw.is_empty() || raw == "auto" {
        return if is_remake { String::new() } else { format!("{}", fmt_g(output_mp.clamp(0.23, 2.0))) };
    }
    if let Ok(v) = raw.parse::<f64>() {
        if v > 0.0 && v.is_finite() {
            return fmt_g(v);
        }
    }
    if is_remake { String::new() } else { format!("{}", fmt_g(output_mp.clamp(0.23, 2.0))) }
}

/// 归一化故事板 `--shots` JSON（与 tela load_shots_json 字段契约对齐）。
pub fn normalize_shots_payload(params: &Value) -> Vec<Value> {
    let Some(list) = params.get("shots").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let follow_first = params
        .get("shots_follow_first")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let mut out = Vec::new();
    let mut first_cfg: Option<f64> = None;
    for (idx, sh) in list.iter().enumerate() {
        let Some(obj) = sh.as_object() else { continue };
        let prompt = obj.get("prompt").and_then(|v| v.as_str()).unwrap_or("").trim();
        if prompt.is_empty() {
            continue;
        }
        let mut o = serde_json::Map::new();
        o.insert("prompt".into(), json!(prompt));
        let neg = obj.get("prompt_neg").and_then(|v| v.as_str()).unwrap_or("").trim();
        if !neg.is_empty() {
            o.insert("prompt_neg".into(), json!(neg));
        }
        let frames_v = obj.get("frames").and_then(value_f64);
        if let Some(f) = frames_v {
            let f = f.round() as i64;
            if f >= 5 {
                o.insert("frames".into(), json!(f));
            }
        } else {
            let sec = obj.get("seconds").and_then(value_f64).unwrap_or(5.0);
            if sec > 0.0 && sec <= 120.0 && sec.is_finite() {
                o.insert("seconds".into(), json!(sec));
            }
        }
        if let Some(seed) = obj.get("seed").and_then(|v| v.as_i64()) {
            o.insert("seed".into(), json!(seed));
        }
        if let Some(cfg) = obj.get("cfg").and_then(value_f64) {
            if cfg.is_finite() {
                if idx == 0 {
                    first_cfg = Some(cfg);
                }
                let eff = if follow_first { first_cfg.unwrap_or(cfg) } else { cfg };
                o.insert("cfg".into(), json!(eff));
            }
        } else if follow_first && idx > 0 {
            if let Some(cfg) = first_cfg {
                o.insert("cfg".into(), json!(cfg));
            }
        }
        if let Some(c) = obj.get("chain").and_then(|v| v.as_bool()) {
            o.insert("chain".into(), json!(c));
        }
        for k in ["first_frame", "last_frame"] {
            let v = obj.get(k).and_then(|x| x.as_str()).unwrap_or("").trim();
            if !v.is_empty() {
                o.insert(k.into(), json!(v));
            }
        }
        if let Some(rf) = obj.get("ref") {
            match rf {
                Value::Array(a) => {
                    let rfs: Vec<String> = a
                        .iter()
                        .filter_map(|x| x.as_str())
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .collect();
                    if !rfs.is_empty() {
                        o.insert("ref".into(), json!(rfs));
                    }
                }
                Value::String(s) if !s.trim().is_empty() => {
                    o.insert("ref".into(), json!(s.trim()));
                }
                _ => {}
            }
        }
        if let Some(rm) = obj.get("refmod") {
            match rm {
                Value::Array(a) => {
                    let specs = format_refmods_value(&Value::Array(a.clone()));
                    if !specs.is_empty() {
                        o.insert("refmod".into(), json!(specs));
                    }
                }
                Value::String(s) if !s.trim().is_empty() => {
                    if matches!(s.trim().to_ascii_lowercase().as_str(), "none" | "off") {
                        o.insert("refmod".into(), json!("none"));
                    } else {
                        let specs = format_refmods_value(&json!([s]));
                        if !specs.is_empty() {
                            o.insert("refmod".into(), json!(specs));
                        }
                    }
                }
                _ => {}
            }
        }
        for k in ["lora", "sampler", "knots"] {
            let v = obj.get(k).and_then(|x| x.as_str()).unwrap_or("").trim();
            if !v.is_empty() {
                o.insert(k.into(), json!(v));
            }
        }
        let shift_raw = obj.get("shift").and_then(|x| x.as_str()).unwrap_or("").trim();
        if !shift_raw.is_empty() {
            let sh_params = json!({"shift": shift_raw});
            if let Ok(Some(spec)) = format_shift_spec(&sh_params) {
                o.insert("shift".into(), json!(spec));
            }
        }
        if let Some(steps) = obj.get("steps").and_then(value_f64) {
            let s = steps.round() as i64;
            if s >= 1 {
                o.insert("steps".into(), json!(s));
            }
        }
        out.push(Value::Object(o));
    }
    out
}

/// 格式化 RefMod 列表：支持对象 `{name,strength,copies}` 与字符串 `name[:strength[:copies]]`。
pub fn format_refmods_value(raw: &Value) -> Vec<String> {
    let Some(arr) = raw.as_array() else { return Vec::new() };
    let mut out = Vec::new();
    for item in arr {
        let (mut name, mut strength, mut copies) = (String::new(), 1.0_f64, 1_i64);
        if let Some(s) = item.as_str() {
            let s = s.trim();
            if s.is_empty() {
                continue;
            }
            let tail_start = s.rfind(['/', '\\']).map(|i| i + 1).unwrap_or(0);
            let tail = &s[tail_start..];
            let mut pieces = tail.split(':');
            let head = pieces.next().unwrap_or("");
            name = format!("{}{}", &s[..tail_start], head).trim().to_string();
            if let Some(p1) = pieces.next() {
                if let Ok(v) = p1.parse::<f64>() {
                    strength = v;
                }
            }
            if let Some(p2) = pieces.next() {
                if let Ok(v) = p2.parse::<i64>() {
                    copies = v;
                }
            }
        } else if let Some(o) = item.as_object() {
            name = o
                .get("name")
                .or_else(|| o.get("path"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            strength = o.get("strength").and_then(value_f64).unwrap_or(1.0);
            copies = o.get("copies").and_then(|v| v.as_i64()).unwrap_or(1);
        }
        let low = name.to_ascii_lowercase();
        if name.is_empty() || low == "none" || low == "off" {
            continue;
        }
        let strength = ((strength.clamp(0.0, 1.0) * 1000.0).round() / 1000.0).clamp(0.0, 1.0);
        let copies = copies.clamp(1, 10);
        let mut spec = name;
        if copies != 1 {
            spec = format!("{}:{}:{}", spec, fmt_g(strength), copies);
        } else if (strength - 1.0).abs() > 1e-6 {
            spec = format!("{}:{}", spec, fmt_g(strength));
        }
        out.push(spec);
    }
    out
}

/// 格式化 Dial 列表（对象 `{file,strength,hold}` / 字符串 `name[:strength[:hold]]`）。
pub fn format_dials_value(raw: &Value) -> Vec<String> {
    let Some(arr) = raw.as_array() else { return Vec::new() };
    let mut out = Vec::new();
    for item in arr {
        let (mut name, mut strength, mut hold) = (String::new(), 1.0_f64, false);
        if let Some(o) = item.as_object() {
            name = o
                .get("file")
                .or_else(|| o.get("name"))
                .or_else(|| o.get("path"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            strength = o.get("strength").and_then(value_f64).unwrap_or(1.0);
            hold = o.get("hold").and_then(|v| v.as_bool()).unwrap_or(false);
        } else if let Some(s) = item.as_str() {
            let s = s.trim();
            if s.is_empty() {
                continue;
            }
            let head = if s.len() >= 2 && s.as_bytes()[1] == b':' && s.as_bytes()[0].is_ascii_alphabetic() {
                &s[2..]
            } else {
                s
            };
            let mut it = head.split(':');
            name = it.next().unwrap_or("").to_string();
            if s.len() >= 2 && s.as_bytes()[1] == b':' && s.as_bytes()[0].is_ascii_alphabetic() {
                name = format!("{}:{}", &s[..2], name);
            }
            for tok in it {
                let low = tok.trim().to_ascii_lowercase();
                if low == "hold" {
                    hold = true;
                } else if let Ok(v) = low.parse::<f64>() {
                    strength = v;
                }
            }
        }
        let low = name.to_ascii_lowercase();
        if name.is_empty() || low == "none" || low == "off" {
            continue;
        }
        let mut spec = name.replace('\\', "/");
        if hold || (strength - 1.0).abs() > 1e-4 {
            spec = format!("{}:{}", spec, fmt_g(strength));
        }
        if hold {
            spec.push_str(":hold");
        }
        out.push(spec);
    }
    out
}

fn parse_extra_args(params: &Value) -> Vec<String> {
    let mut tokens: Vec<String> = Vec::new();
    match params.get("extra_args") {
        Some(Value::Array(a)) => {
            for v in a {
                if let Some(s) = v.as_str() {
                    tokens.extend(split_cli_tokens(s));
                }
            }
        }
        Some(Value::String(s)) => tokens = split_cli_tokens(s),
        _ => {}
    }
    const PAIR_FLAGS: &[&str] = &[
        "--decode",
        "--residency",
        "--prompt-refs",
        "--preview-out",
        "--preview-scale",
    ];
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < tokens.len() {
        let t = &tokens[i];
        // 裸 `--one-shot`（引擎 flag 只认 = 形式）：后跟 on/off 时规范化为 `--one-shot=on|off`，
        // 后跟 auto 等价于自动（不输出）；其余值整对丢弃，避免值成为游离位置参数。
        // R11-04: 此前把 `--one-shot off` 整对静默丢弃，用户写的 off 反而回落到引擎默认 on。
        if t == "--one-shot" {
            if let Some(next) = tokens.get(i + 1) {
                if !next.starts_with('-') {
                    match next.as_str() {
                        "on" | "off" => out.push(format!("--one-shot={}", next)),
                        _ => {}
                    }
                    i += 2;
                    continue;
                }
            }
            i += 1;
            continue;
        }
        // 严格值域 flag 的裸写法与 `=` 写法共用同一套校验；缺值/非法值整对丢弃，
        // 既不给引擎留下悬空 flag，也不让非法取值变成游离位置参数。
        if PAIR_FLAGS.contains(&t.as_str()) {
            if let Some(next) = tokens.get(i + 1) {
                if next.starts_with('-') {
                    i += 1;
                    continue;
                }
                if extra_flag_value_allowed(t, next) == Some(true) {
                    out.push(t.clone());
                    out.push(next.clone());
                }
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }
        if t.starts_with('-') && !is_allowed_extra(t) {
            i += 1;
            continue;
        }
        out.push(t.clone());
        i += 1;
    }
    out
}

fn split_cli_tokens(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    for c in raw.chars() {
        if let Some(q) = quote {
            if c == q {
                quote = None;
            } else {
                cur.push(c);
            }
        } else if c == '"' || c == '\'' {
            quote = Some(c);
        } else if c.is_whitespace() {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
        } else {
            cur.push(c);
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// 编译四类任务的 argv（核心入口，保留原 6 参签名供 154 单测零改动）。
///
/// 薄包装：从 `params["_tela_caps"]` 读取能力矩阵（由 engine/task 从 status 注入），
/// 再委托 `compile_with_caps`。老调用方不注入 → 能力位全 false，但新 flag 未启用时行为不变。
///
/// - `exe`：tela.exe 路径（argv[0]）；
/// - `params`：前端扁平 payload；
/// - `out`：输出文件路径；
/// - `seed`：运行时 seed（已解析）。
pub fn compile(
    exe: &str,
    kind: TaskKind,
    params: &Value,
    out: &Path,
    seed: i64,
    gpu_device: i32,
) -> AppResult<CompileResult> {
    let caps = crate::hw::TelaCaps::from_params(params);
    compile_with_caps(exe, kind, params, out, seed, gpu_device, &caps)
}

/// 带能力矩阵的编译入口（v0.5.0 迁移）。
/// `caps` 来自 `/api/status` 的 `env.doctor.tela_caps`，驱动新 flag 的 L1/L2 gate。
pub fn compile_with_caps(
    exe: &str,
    kind: TaskKind,
    params: &Value,
    out: &Path,
    seed: i64,
    gpu_device: i32,
    caps: &crate::hw::TelaCaps,
) -> AppResult<CompileResult> {
    if kind == TaskKind::Upscale {
        return compile_upscale(exe, params, out, seed, gpu_device, caps);
    }
    let mut argv = vec![exe.to_string()];
    let mut conflicts: Vec<Value> = Vec::new();
    let subcommand = kind.subcommand().to_string();
    let tela_ver = caps.tela_version.as_str();
    let scan_ref = params.get("_scan").or_else(|| params.get("scan"));
    let empty_scan = json!({});
    let scan_val = scan_ref.unwrap_or(&empty_scan);
    let gpu_cc = params
        .get("_gpu_cc")
        .or_else(|| params.get("gpu_cc"))
        .and_then(|v| v.as_i64())
        .unwrap_or(0) as i32;
    let video_submode = param_str(params, "video_submode").to_ascii_lowercase();
    let is_shots = kind == TaskKind::Video && video_submode == "shots";
    let is_dub = is_dub_active(params);
    let is_extend = is_extend_active(params);
    let is_remake_swap = kind == TaskKind::Swap
        && matches!(
            param_str(params, "swap_engine").to_ascii_lowercase().as_str(),
            "viggle_swap" | "viggle_edit"
        );
    let window_mode = param_str(params, "window_mode").to_ascii_lowercase();
    let window_beats = param_str(params, "window_beats").to_string();
    let use_window = matches!(window_mode.as_str(), "on") || !window_beats.is_empty();

    // Storyboard 全局参考图（逐镜 ref 写入 --shots JSON，不再误合并到全局 --ref）。
    let shot_refs: Vec<String> = if is_shots {
        params
            .get("shotsRefs")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str())
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    argv.push(subcommand.clone());

    // --- prompt（非 ASCII 由 prompt_stage 落盘；编译层输出占位 marker；禁止加字面引号） ---
    let prompt_owned = if kind == TaskKind::Swap {
        swap_prompt(params)
    } else {
        params
            .get("prompt")
            .or_else(|| params.get("custom_prompt"))
            .or_else(|| params.get("role_desc"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
    let prompt = prompt_owned.as_str();
    if !prompt.is_empty() && !is_shots {
        let pval = if crate::prompt_stage::needs_staging(prompt) {
            crate::prompt_stage::PROMPT_STAGE_MARKER.to_string()
        } else {
            prompt.to_string()
        };
        argv.push("--prompt".into());
        argv.push(pval);
    }

    // --- 模型三件套 / 量化（P1-01 字段映射） ---
    // 对齐上游 resolve_auto_checkpoint_and_lora：auto 时从已安装模型选择（否则真实引擎会回落到
    // 内置默认预设，去寻找用户并未下载的 Singularity 模型）。
    let resolved_checkpoint = resolve_checkpoint_spec(params, kind, scan_ref);
    if !resolved_checkpoint.is_empty() {
        argv.push("--checkpoint".into());
        argv.push(resolved_checkpoint.clone());
    }
    if kind == TaskKind::Image {
        let img_vae = resolve_image_vae_cli(params, scan_val);
        if !img_vae.is_empty() {
            argv.push("--image-vae".into());
            argv.push(img_vae);
        }
    } else if matches!(kind, TaskKind::Video | TaskKind::Swap) {
        let vvae = catalog_vae_nested_cli(scan_val, &["video_vae_int8", "video_vae_fp16"]);
        if !vvae.is_empty() {
            argv.push("--video-vae".into());
            argv.push(vvae);
        }
        let avae = catalog_vae_nested_cli(scan_val, &["audio_vae_fp32"]);
        if !avae.is_empty() {
            argv.push("--audio-vae".into());
            argv.push(avae);
        }
    }
    // v0.5.22：text_quant 统一输出 `--quant text=<eff_tq>`（不再使用 --text-quant）。
    let eff_tq_raw = params
        .get("text_quant")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let eff_tq = if eff_tq_raw.is_empty() || eff_tq_raw == "auto" || eff_tq_raw == "off" {
        "auto".to_string()
    } else {
        eff_tq_raw.clone()
    };
    if eff_tq == "w4a16" && !caps.text_w4a16 {
        conflicts.push(v0521_conflict(
            "text_w4a16_requires_0522", "L0", "error", true,
            format!("文本编码器量化 `text=w4a16` 需 tela v0.5.22+（当前为 tela {}），请升级 tela/bin/tela.exe 或切换 auto / int4。", if tela_ver.is_empty() { "未知" } else { tela_ver }),
            "文本量化切回 auto", json!({"text_quant": "auto"}),
        ));
    } else if matches!(eff_tq.as_str(), "int4" | "w4a8") && caps.text_w4a16 {
        let avail_tes: Vec<&Value> = scan_array(scan_ref, "available_text_encoders");
        let has_prebuilt_w4a8 = avail_tes.iter().any(|te| {
            matches!(
                te.get("precision").and_then(|v| v.as_str()).unwrap_or("").to_ascii_lowercase().as_str(),
                "w4a8" | "int4"
            )
        });
        let int8_cat_on = scan_catalog_installed(scan_ref, "qwen3vl_int8");
        let int4_cat_off = scan_catalog_entry(scan_ref, "qwen3vl_int4")
            .map(|e| e.get("installed").and_then(|v| v.as_bool()) != Some(true))
            .unwrap_or(false);
        if (!avail_tes.is_empty() && !has_prebuilt_w4a8) || (int8_cat_on && int4_cat_off) {
            conflicts.push(v0521_conflict(
                "text_int4_missing_prebuilt_0522", "L1", "error", true,
                format!("tela v0.5.22+ 中 `--quant text={}` 严格路由到预量化文件 `qwen3vl_32b_minimax_h3_int4.safetensors` (14.7 GB)，缺失时引擎会直接报错退出。请在『模型管家』下载 `qwen3vl_int4`，或在设置切换为 `auto` / `w4a16`（使用已有 INT8 权重的 CPU 实时重排）。", eff_tq),
                "文本量化切为 auto", json!({"text_quant": "auto"}),
            ));
        }
    }
    // 文本编码器显式/自动解析（嵌套或 fallback 根需显式路径；固定 text_quant 时按精度匹配）。
    let te_cli = resolve_text_encoder_cli(params, scan_val, &eff_tq);
    if !te_cli.is_empty() {
        argv.push("--text-encoder".into());
        argv.push(te_cli);
    }
    if eff_tq != "auto" {
        let tq_supported = match eff_tq.as_str() {
            "w4a16" => caps.text_w4a16,
            "nvfp4" | "nvfp4a8" | "int8" | "int4" | "w4a8" | "bf16" => true,
            _ => false,
        };
        if tq_supported {
            argv.push("--quant".into());
            argv.push(format!("text={}", eff_tq));
        }
    }

    // v0.5.22：VAE 解码量化守卫 + `--quant vae-video-dec=...`（显式 --video-vae-decode 必须在前）。
    let vdq_raw = params
        .get("vae_dec_quant")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let vdq = if vdq_raw.is_empty() || vdq_raw == "auto" {
        String::new()
    } else {
        vdq_raw
    };
    if matches!(kind, TaskKind::Image | TaskKind::Video | TaskKind::Swap) && !vdq.is_empty() {
        match vdq.as_str() {
            "fp16" => {
                if !caps.vae_video_dec_fp16 {
                    conflicts.push(v0521_conflict(
                        "vae_dec_fp16_requires_0522", "L0", "error", true,
                        format!("`vae-video-dec=fp16` 原生无损解码需 tela v0.5.22+（当前为 tela {}），请升级 tela/bin/tela.exe 或切回默认 `int8`。", if tela_ver.is_empty() { "未知" } else { tela_ver }),
                        "VAE 解码切为 int8", json!({"vae_dec_quant": "int8"}),
                    ));
                } else {
                    let entry = scan_catalog_entry(scan_ref, "video_vae_fp16");
                    let installed = entry
                        .and_then(|e| e.get("installed"))
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    if scan_ref.is_some() && !installed {
                        conflicts.push(v0521_conflict(
                            "vae_dec_fp16_missing_weights", "L1", "error", true,
                            "`vae-video-dec=fp16` 原生无损解码需安装 `minimax_h3_video_vae_fp16.safetensors` (4.8 GB)，请在『模型管家』下载或切回默认 `int8`。".to_string(),
                            "VAE 解码切为 int8", json!({"vae_dec_quant": "int8"}),
                        ));
                    }
                    if installed {
                        let from_fb = entry.and_then(|e| e.get("from_fallback")).and_then(|v| v.as_bool()).unwrap_or(false);
                        let matched = entry.and_then(|e| e.get("matched_file")).and_then(|v| v.as_str()).unwrap_or("");
                        let fname = entry.and_then(|e| e.get("filename")).and_then(|v| v.as_str()).unwrap_or("");
                        let nested = matched.contains('/') || matched.contains('\\') || fname.contains('/') || fname.contains('\\');
                        if from_fb || nested {
                            let spec = entry.map(scan_entry_abs_path).unwrap_or_default();
                            if !spec.is_empty() {
                                argv.push("--video-vae-decode".into());
                                argv.push(spec);
                            }
                        }
                    }
                    argv.push("--quant".into());
                    argv.push("vae-video-dec=fp16".into());
                }
            }
            "int4" if gpu_cc >= 90 => {
                conflicts.push(v0521_conflict(
                    "vae_dec_int4_sm90", "L0", "warn", false,
                    format!("vae-video-dec=int4 在 sm_{} (40/50 系) 不可用，已自动回退为 int8。", gpu_cc),
                    "VAE 解码切为 int8", json!({"vae_dec_quant": "int8"}),
                ));
                argv.push("--quant".into());
                argv.push("vae-video-dec=int8".into());
            }
            "int8:bf16" => {
                if !crate::hw_probe::version_at_least(tela_ver, (0, 4, 16)) {
                    conflicts.push(v0521_conflict(
                        "vae_dec_bf16_requires_tela_0416", "L0", "error", true,
                        format!("`vae-video-dec=int8:bf16` 需 tela v0.4.16+（当前为 tela {}），请升级引擎或切回默认 int8。", tela_ver),
                        "VAE 解码切为 int8", json!({"vae_dec_quant": "int8"}),
                    ));
                } else {
                    argv.push("--quant".into());
                    argv.push("vae-video-dec=int8:bf16".into());
                }
            }
            "int8" | "int4" => {
                argv.push("--quant".into());
                argv.push(format!("vae-video-dec={}", vdq));
            }
            _ => {}
        }
    }
    // vae-video-enc（显式 int8/fp16）
    let venc = param_str(params, "vae_enc_quant").to_ascii_lowercase();
    if matches!(kind, TaskKind::Image | TaskKind::Video | TaskKind::Swap)
        && matches!(venc.as_str(), "int8" | "fp16")
    {
        argv.push("--quant".into());
        argv.push(format!("vae-video-enc={}", venc));
    }

    // DiT / Attention 量化：tela 只认 `--quant dit=...` / `--quant attn=...`，不存在 --dit-quant / --quant-lora。
    let dit_quant = resolve_dit_quant(params, &resolved_checkpoint, gpu_cc);
    argv.push("--quant".into());
    argv.push(format!("dit={}", dit_quant));
    if let Some(aq) = resolve_attn_quant(params, gpu_cc) {
        argv.push("--quant".into());
        argv.push(format!("attn={}", aq));
    }
    // cuda-graph 是 text 选项（必须带值 auto/on/off）
    argv.push("--cuda-graph".into());
    argv.push(resolve_cuda_graph(params));
    let rvd = param_str(params, "ref_vlm_drop").to_ascii_lowercase();
    if matches!(rvd.as_str(), "on" | "off") {
        argv.push("--ref-vlm-drop".into());
        argv.push(rvd);
    }
    if matches!(kind, TaskKind::Video | TaskKind::Swap) {
        let crf = param_f64(params, "crf").map(|v| v.round() as i64).unwrap_or(16).clamp(0, 51);
        argv.push("--crf".into());
        argv.push(crf.to_string());
        let pf = param_str_or(params, "pix_fmt", "yuv420p").to_ascii_lowercase();
        argv.push("--pix-fmt".into());
        argv.push(if matches!(pf.as_str(), "yuv420p" | "yuv444p") { pf } else { "yuv420p".to_string() });
        // v0.5.24：可选 NVENC 硬件编码（--video-codec / --video-preset），默认不输出保持 libx264。
        let codec = param_str(params, "video_codec").to_ascii_lowercase();
        if matches!(codec.as_str(), "libx264" | "h264_nvenc" | "auto") {
            argv.push("--video-codec".into());
            argv.push(codec);
        }
        let vpreset = param_str(params, "video_preset");
        if !vpreset.is_empty()
            && vpreset.len() <= 24
            && vpreset.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            argv.push("--video-preset".into());
            argv.push(vpreset.to_string());
        }
    }
    // ref-cache：off 不输出；仅 auto/dna/dna:<steps> 有效（tela 0.5.21 help: off|auto|dna|dna:<steps>）
    if matches!(kind, TaskKind::Video | TaskKind::Swap) && !is_remake_swap {
        let rc = param_str(params, "ref_cache").to_ascii_lowercase();
        if rc == "auto" || rc == "dna" || rc.starts_with("dna:") {
            argv.push("--ref-cache".into());
            argv.push(rc);
        }
    }

    // --- 窗口 / 缓存 / knots / spark（video/swap） ---
    if matches!(kind, TaskKind::Video | TaskKind::Swap) && use_window {
        let wf = param_f64(params, "window_frames").map(|v| v.round() as i64).filter(|v| *v > 0).unwrap_or(141);
        let wo = param_f64(params, "window_overlap").map(|v| v.round() as i64).filter(|v| *v >= 0).unwrap_or(39);
        let rope_raw = param_str(params, "window_rope").to_ascii_lowercase();
        let rope = if matches!(rope_raw.as_str(), "local" | "global") { rope_raw } else { "local".to_string() };
        let blend = param_str_or(params, "window_blend", "auto").to_ascii_lowercase();
        let blend_ok = blend == "auto"
            || blend == "average"
            || blend.starts_with("pin")
            || blend.starts_with("warmup");
        argv.push("--window-frames".into());
        argv.push(wf.to_string());
        argv.push("--window-overlap".into());
        argv.push(wo.to_string());
        argv.push("--window-rope".into());
        argv.push(rope);
        if blend_ok {
            argv.push("--window-blend".into());
            argv.push(blend);
        }
    }
    // tela main: asymmetric prefix noise augmentation for pinned video prefix frames.
    if matches!(kind, TaskKind::Video | TaskKind::Swap) {
        match parse_prefix_noise_aug(params) {
            Ok(Some(aug)) => {
                if !caps.prefix_noise {
                    conflicts.push(v0521_conflict(
                        "prefix_noise_aug_requires_newer_engine", "L0", "error", true,
                        "前缀噪声增强 (--prefix-noise-aug) 需更新版 tela 引擎（当前引擎未探测到该参数）。".to_string(),
                        "关闭前缀噪声增强", json!({"prefix_noise_aug": 0}),
                    ));
                } else {
                    let dub_on = is_dub_active(params);
                    let submode = param_str(params, "video_submode").to_ascii_lowercase();
                    let has_canvas = submode == "inpaint"
                        || path_param_present(params, &["canvas_path", "canvas"]);
                    let has_mask = submode == "inpaint"
                        || path_param_present(params, &["mask_path", "mask"]);
                    let has_facefix = params.get("facefix").and_then(|v| v.as_bool()).unwrap_or(false);
                    if dub_on || has_canvas || has_mask || has_facefix {
                        conflicts.push(v0521_conflict(
                            "prefix_noise_aug_mod_mutex", "L3", "error", true,
                            "--prefix-noise-aug 不能与 --dub / --canvas / --mask / --facefix 同时使用。".to_string(),
                            "关闭前缀噪声增强", json!({"prefix_noise_aug": 0}),
                        ));
                    } else {
                        argv.push("--prefix-noise-aug".into());
                        argv.push(fmt_g(aug));
                    }
                }
            }
            Ok(None) => {}
            Err(()) => conflicts.push(v0521_conflict(
                "prefix_noise_aug_range", "L3", "error", true,
                "--prefix-noise-aug 必须是 0 到 0.5 之间的有限数值。".to_string(),
                "关闭前缀噪声增强", json!({"prefix_noise_aug": 0}),
            )),
        }
    }
    if matches!(kind, TaskKind::Video | TaskKind::Swap) && !is_remake_swap {
        let sc = param_str(params, "step_cache").to_ascii_lowercase();
        if matches!(sc.as_str(), "tea" | "taylor" | "reuse" | "reuse+tea" | "reuse+taylor" | "liteca") {
            argv.push("--step-cache".into());
            argv.push(sc);
        }
    }
    // spark 稀疏注意力：前端字段为 spark_mode（兼容旧 spark），必须显式输出。
    // v0.5.23 起显式 checkpoint 仅在无 steps/knots/sampler/cfg/shift/lora none 覆盖时保留默认 preset 栈。
    if matches!(kind, TaskKind::Video | TaskKind::Swap) {
        let mut sm = params.get("spark_mode").and_then(|v| v.as_str()).unwrap_or("").trim().to_ascii_lowercase();
        if sm.is_empty() {
            sm = params.get("spark").and_then(|v| v.as_str()).unwrap_or("auto").trim().to_ascii_lowercase();
        }
        if sm.is_empty() {
            sm = "auto".to_string();
        }
        let vram_policy = params
            .get("_vram_policy")
            .or_else(|| params.get("vram_policy"))
            .and_then(|v| v.as_str())
            .unwrap_or("auto")
            .trim()
            .to_ascii_lowercase();
        let spark_on = sm == "on" || (sm == "auto" && (is_remake_swap || vram_policy != "quality"));
        if sm == "off" {
            argv.push("--spark".into());
            argv.push("off".into());
        } else if spark_on {
            argv.push("--spark".into());
            argv.push("on".into());
            if let Some(tau) = param_f64(params, "spark_tau") {
                if tau > 0.0 && tau.is_finite() {
                    argv.push("--spark-tau".into());
                    argv.push(fmt_g(tau));
                }
            }
            if let Some(w) = param_f64(params, "spark_warmup") {
                if (0.0..=1.0).contains(&w) {
                    argv.push("--spark-warmup".into());
                    argv.push(fmt_g(w));
                }
            }
            if let Some(mr) = param_f64(params, "spark_min_rows") {
                let mr = mr.round() as i64;
                if mr > 0 {
                    argv.push("--spark-min-rows".into());
                    argv.push(mr.to_string());
                }
            }
            let srr = param_str(params, "spark_reblock_reuse").to_ascii_lowercase();
            if srr == "off" {
                argv.push("--spark-reblock-reuse".into());
                argv.push("off".into());
            }
        }
    }
    // knots：严格递减 sigmas（tela parse_knots 会直接抛错退出，这里提前校验）。
    {
        let knots_raw = param_str(params, "knots").to_string();
        if !knots_raw.is_empty() {
            let parts: Vec<&str> = knots_raw
                .split(|c: char| c == ',' || c.is_whitespace())
                .filter(|s| !s.is_empty())
                .collect();
            let mut vals: Vec<f64> = Vec::new();
            let mut valid = parts.len() >= 2;
            for p in &parts {
                match p.parse::<f64>() {
                    Ok(v) if (0.0..=1.0).contains(&v) => {
                        if let Some(last) = vals.last() {
                            if v >= *last {
                                valid = false;
                            }
                        }
                        vals.push(v);
                    }
                    _ => valid = false,
                }
            }
            if valid {
                argv.push("--knots".into());
                argv.push(parts.iter().map(|s| s.to_string()).collect::<Vec<_>>().join(","));
            } else {
                conflicts.push(v0521_conflict(
                    "invalid_knots",
                    "L3",
                    "error",
                    true,
                    "手动 Sigmas (--knots) 需要 2 个以上严格递减且在 [0,1] 内的数值（例如 1.0,0.5,0.0）。".to_string(),
                    "清空 Sigmas",
                    json!({"knots": ""}),
                ));
            }
        }
    }

    // --- latent 超分 / refine（仅构建 tela 认可的 `--latent-upscaler <spec>`） ---
    let resolved_lora = resolve_lora_spec(params, kind, &resolved_checkpoint, scan_ref);
    let mode = RefineMode::parse(param_str(params, "latent_upscaler"));
    let latent_spec = build_latent_upscaler_spec(
        params,
        scan_val,
        tela_ver,
        &resolved_checkpoint,
        &resolved_lora,
        use_window,
        caps,
        &mut conflicts,
    );
    if !latent_spec.is_empty() {
        argv.push("--latent-upscaler".into());
        argv.push(latent_spec);
    }
    // 串联像素超分（RelayVSR / SeedVR2）：仅非 dub / 非 remake 路径输出 `--upscaler <spec>`。
    if matches!(kind, TaskKind::Image | TaskKind::Video | TaskKind::Swap)
        && !(kind == TaskKind::Video && is_dub)
        && !is_remake_swap
    {
        let (up_spec, _up_fam) = build_upscaler_spec(params, scan_val, tela_ver, false, &mut conflicts, "");
        if !up_spec.is_empty() {
            argv.push("--upscaler".into());
            argv.push(up_spec);
        }
    }

    // --- 分辨率 ---
    if kind == TaskKind::Image {
        let (size, _source_plan, needs_ref) = resolve_image_layout(params);
        if needs_ref {
            conflicts.push(v0521_conflict(
                "source_size_requires_ref", "L1", "error", true,
                "图片分辨率选择了「跟随参考图原比例/像素 (source)」，但未上传可读的参考图或待修改底图。请上传参考图/底图，或切回固定像素档位。".to_string(),
                "切回 4MP / 9:16", json!({"aspect": "9:16", "megapixels": "4mp"}),
            ));
        }
        argv.push("--size".into());
        argv.push(size.clone());
        // v0.5.3：≥7.5MP 静帧自动启用 --spark on（除非显式 spark_mode=off）。
        if let Some((w, h)) = parse_wh(&size) {
            let mp = (w as f64 * h as f64) / 1_000_000.0;
            let spark_mode = param_str(params, "spark_mode").to_ascii_lowercase();
            if mp >= 7.5 && spark_mode != "off" {
                argv.push("--spark".into());
                argv.push("on".into());
            }
        }
        if mp_out_of_range(params) {
            conflicts.push(json!({
                "id": "mp_out_of_range", "layer": "L3", "severity": "warn", "hard": false,
                "message": "MP 超出建议范围 0.4~2.0", "fix_label": "恢复推荐 MP",
                "fix_patch": {"mp": 1.0}
            }));
        }
    } else if matches!(kind, TaskKind::Video | TaskKind::Swap) {
        let aspect_custom = param_str(params, "aspect").eq_ignore_ascii_case("custom");
        let custom_size = params.get("size").and_then(|v| v.as_str()).and_then(parse_wh);
        let emit_size = if kind == TaskKind::Video && is_dub {
            aspect_custom && custom_size.is_some()
        } else {
            true
        };
        if emit_size {
            let size = if aspect_custom {
                custom_size
                    .map(|(w, h)| format!("{}x{}", w, h))
                    .unwrap_or_else(|| resolve_video_size(params))
            } else {
                resolve_video_size(params)
            };
            argv.push("--size".into());
            argv.push(size);
        }
        if mp_out_of_range(params) {
            conflicts.push(json!({
                "id": "mp_out_of_range", "layer": "L3", "severity": "warn", "hard": false,
                "message": "MP 超出建议范围 0.4~2.0", "fix_label": "恢复推荐 MP",
                "fix_patch": {"mp": 1.0}
            }));
        }
    }

    // --- 帧数 / seconds（video/swap） ---
    if kind == TaskKind::Image {
        argv.push("--frames".into());
        argv.push("1".into());
    } else if matches!(kind, TaskKind::Video | TaskKind::Swap) {
        let mut sec_opt = params.get("seconds").and_then(value_f64);
        if sec_opt.is_none() && kind == TaskKind::Swap
            && param_str(params, "duration_mode").eq_ignore_ascii_case("preview_5s")
        {
            sec_opt = Some(5.0);
        }
        if let Some(sec) = sec_opt {
            if sec > 0.0 && sec.is_finite() {
                let frames = crate::engine::seconds_to_h3_frames(sec, 24.0);
                argv.push("--frames".into());
                argv.push(frames.to_string());
            }
        }
    }

    // --- ControlNet（字符串字段 controlnet + control_media） ---
    if matches!(kind, TaskKind::Image | TaskKind::Video | TaskKind::Swap) {
        let cn_raw = param_str(params, "controlnet").to_string();
        let cn_low = cn_raw.to_ascii_lowercase();
        let media = param_str(params, "control_media").to_string();
        let cn_active = !(cn_low.is_empty() || matches!(cn_low.as_str(), "off" | "none")) || !media.is_empty();
        if cn_active {
            if !crate::hw_probe::version_at_least(tela_ver, (0, 5, 20)) {
                conflicts.push(v0521_conflict(
                    "controlnet_requires_0520", "L0", "error", true,
                    format!("H3 结构控制 (`--controlnet` + `--control`) 需 tela v0.5.20+（当前为 tela {}）。", if tela_ver.is_empty() { "未知" } else { tela_ver }),
                    "关闭 ControlNet", json!({"controlnet": "off", "control_media": ""}),
                ));
            }
            let cns = scan_array(scan_ref, "available_controlnets");
            let matched = if matches!(cn_low.as_str(), "" | "off" | "none" | "auto" | "default" | "union" | "union-v2") {
                cns.first().copied()
            } else {
                cns.iter().find(|c| {
                    let fn_l = c.get("filename").and_then(|v| v.as_str()).unwrap_or("").to_ascii_lowercase();
                    cn_low == fn_l || cn_low == std::path::Path::new(&fn_l).file_name().and_then(|s| s.to_str()).unwrap_or("")
                }).copied()
            };
            let mut cn_tok = if let Some(m) = matched {
                let spec = model_cli_spec(m);
                if spec.is_empty() { cn_raw.replace('\\', "/") } else { spec.replace('\\', "/") }
            } else if matches!(cn_low.as_str(), "" | "off" | "none" | "auto" | "default" | "union" | "union-v2") {
                "auto".to_string()
            } else {
                cn_raw.replace('\\', "/")
            };
            if cn_tok != "auto" && !std::path::Path::new(&cn_tok).is_file() && !cn_tok.contains('/') {
                // 裸文件名交给 tela 在 model_patches 搜索
            } else if cn_tok != "auto" && !std::path::Path::new(&cn_tok).is_file() {
                cn_tok = cn_tok.trim_start_matches("./").to_string();
            }
            let strength = param_f64(params, "controlnet_strength").unwrap_or(1.0);
            let start = param_f64(params, "controlnet_start").unwrap_or(0.0).clamp(0.0, 1.0);
            let end = param_f64(params, "controlnet_end").unwrap_or(1.0).clamp(0.0, 1.0);
            let cn_spec = format!("{}:{}:{}:{}", cn_tok, fmt_g(strength), fmt_g(start), fmt_g(end));
            argv.push("--controlnet".into());
            argv.push(cn_spec);
            if media.is_empty() {
                conflicts.push(v0521_conflict(
                    "controlnet_media_missing", "L1", "error", true,
                    "已启用 ControlNet，但未上传骨骼/深度/Canny 控制参考媒体 (`--control`)。".to_string(),
                    "上传控制媒体", json!({}),
                ));
            } else {
                argv.push("--control".into());
                argv.push(media);
            }
        }
    }

    // --- dials / RefMod / LoRA / refs ---
    {
        let dial_specs = format_dials_value(params.get("dials").unwrap_or(&Value::Null));
        if !dial_specs.is_empty() {
            if !crate::hw_probe::version_at_least(tela_ver, (0, 5, 20)) {
                conflicts.push(v0521_conflict(
                    "dial_requires_0520", "L0", "error", true,
                    format!("概念特征向量 (`--dial`) 需 tela v0.5.20+（当前为 tela {}）。", if tela_ver.is_empty() { "未知" } else { tela_ver }),
                    "清空 Dial", json!({"dials": []}),
                ));
            }
            for ds in dial_specs {
                argv.push("--dial".into());
                argv.push(ds);
            }
        }
    }
    for rm in format_refmods_value(params.get("refmods").unwrap_or(&Value::Null)) {
        argv.push("--refmod".into());
        argv.push(rm);
    }
    push_extra_loras(&mut argv, params, &resolved_checkpoint, caps.lora_gating, &mut conflicts);
    if !resolved_lora.is_empty() && !resolved_lora.eq_ignore_ascii_case("none") {
        argv.push("--lora".into());
        argv.push(resolved_lora.clone());
    }
    // lora2（旧双 LoRA 字段）
    {
        let l2 = param_str(params, "lora2").to_string();
        if !l2.is_empty() && !matches!(l2.to_ascii_lowercase().as_str(), "none" | "off" | "auto") {
            let st = param_f64(params, "lora2_strength").unwrap_or(0.8);
            let md = param_str_or(params, "lora_mode", "auto");
            let lowbit = is_lowbit_ckpt(&resolved_checkpoint);
            let mode_l = if lowbit { "branch" } else { md };
            let spec = format_lora_spec(&l2, st, mode_l, lowbit);
            argv.push("--lora".into());
            argv.push(spec);
        }
    }

    // --dwd-adapter <file>（Stanford pi-H3 DWD 适配器；仅视频生成任务）
    // The frontend sends dwd_adapter for the pvDwd dropdown; keep it mapped into argv.
    if kind == TaskKind::Video {
        let dwd = param_str(params, "dwd_adapter").trim().to_string();
        if !dwd.is_empty() && !dwd.eq_ignore_ascii_case("auto") && !dwd.eq_ignore_ascii_case("off") && !dwd.eq_ignore_ascii_case("none") {
            argv.push("--dwd-adapter".into());
            argv.push(dwd);
        }
    }

    // --- 参考输入（按 submode 分派；路径格式与上游一致） ---
    let push_ref = |argv: &mut Vec<String>, spec: String| {
        if !spec.is_empty() {
            argv.push("--ref".into());
            argv.push(spec);
        }
    };
    if kind == TaskKind::Image {
        let mut raws: Vec<String> = params
            .get("ref_images")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_str()).map(|s| s.trim().to_string()).collect())
            .unwrap_or_default();
        if raws.is_empty() {
            let one = param_str(params, "ref_image");
            if !one.is_empty() {
                raws.push(one.to_string());
            }
        }
        raws.truncate(9);
        let mp_cap = if raws.len() <= 2 { "0.92mp" } else { "0.5mp" };
        for spec in format_ref_specs(&raws, mp_cap, &mut conflicts, "image") {
            push_ref(&mut argv, spec);
        }
    } else if kind == TaskKind::Swap {
        let guide = param_str(params, "guide_video").to_string();
        let role = param_str(params, "role_image").to_string();
        let mut extra: Vec<String> = params
            .get("extra_ref_images")
            .or_else(|| params.get("extra_images"))
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_str()).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect())
            .unwrap_or_default();
        let (w, h) = parse_wh(&resolve_video_size(params)).unwrap_or((1312, 736));
        let out_mp = (w as f64 * h as f64) / 1_000_000.0;
        let gmp = guide_mp_value(params, out_mp, is_remake_swap);
        let guide_spec = if guide.is_empty() {
            String::new()
        } else if gmp.is_empty() {
            guide
        } else {
            format!("{}:{}mp", guide, gmp)
        };
        if is_remake_swap {
            argv.push("--remake".into());
            argv.push("on".into());
            if !guide_spec.is_empty() {
                push_ref(&mut argv, guide_spec);
            }
            let mut raws = Vec::new();
            if !role.is_empty() {
                raws.push(role);
            }
            raws.extend(extra.drain(..));
            for spec in format_ref_specs(&raws, "0.92mp", &mut conflicts, "swap") {
                push_ref(&mut argv, spec);
            }
            let pins = param_str(params, "pins").to_string();
            if !pins.is_empty() && !matches!(pins.to_ascii_lowercase().as_str(), "none" | "off") {
                argv.push("--pins".into());
                argv.push(pins.clone());
                let ku = param_f64(params, "keyframe_until").unwrap_or(0.9).clamp(0.0, 1.0);
                argv.push("--keyframe-until".into());
                argv.push(fmt_g(ku));
            }
        } else {
            let img_cap = if extra.is_empty() { "0.92mp" } else { "0.6mp" };
            if !role.is_empty() {
                let mut raws = vec![role];
                for (i, ex) in extra.drain(..).enumerate() {
                    let cap = if i == 0 { img_cap } else { "0.5mp" };
                    let _ = cap;
                    raws.push(ex);
                }
                let first_cap = img_cap;
                let mut specs = Vec::new();
                if let Some(first) = raws.first() {
                    specs.extend(format_ref_specs(std::slice::from_ref(first), first_cap, &mut conflicts, "swap"));
                }
                if raws.len() > 1 {
                    specs.extend(format_ref_specs(&raws[1..], "0.5mp", &mut conflicts, "swap"));
                }
                for s in specs {
                    push_ref(&mut argv, s);
                }
            } else {
                for spec in format_ref_specs(&extra, img_cap, &mut conflicts, "swap") {
                    push_ref(&mut argv, spec);
                }
            }
            if !guide_spec.is_empty() {
                push_ref(&mut argv, guide_spec);
            }
        }
        let ref_mask = param_str(params, "ref_mask").to_string();
        if !ref_mask.is_empty() && !use_window {
            argv.push("--ref-mask".into());
            argv.push(ref_mask);
        }
    } else if kind == TaskKind::Video {
        if is_shots {
            let mp_cap = if shot_refs.len() <= 2 { "0.92mp" } else { "0.5mp" };
            for spec in format_ref_specs(&shot_refs, mp_cap, &mut conflicts, "shots") {
                push_ref(&mut argv, spec);
            }
            for k in ["first_frame", "last_frame"] {
                let v = param_str(params, k).to_string();
                if !v.is_empty() {
                    argv.push(if k == "first_frame" { "--first-frame".into() } else { "--last-frame".into() });
                    argv.push(v);
                }
            }
            let shots = normalize_shots_payload(params);
            if shots.is_empty() {
                conflicts.push(v0521_conflict(
                    "shots_missing", "L1", "error", true,
                    "故事板模式至少需要 1 个带提示词的分镜。".to_string(),
                    "填写分镜提示词", json!({}),
                ));
            } else {
                argv.push("--shots".into());
                argv.push(crate::prompt_stage::SHOTS_STAGE_MARKER.to_string());
            }
        } else if video_submode == "fl2va" {
            for k in ["first_frame", "last_frame"] {
                let v = param_str(params, k).to_string();
                if !v.is_empty() {
                    argv.push(if k == "first_frame" { "--first-frame".into() } else { "--last-frame".into() });
                    argv.push(v);
                }
            }
        } else if video_submode == "multiref" {
            let raw_all: Vec<String> = params
                .get("ref_items")
                .and_then(|v| v.as_array())
                .map(|a| a.iter().filter_map(|x| x.as_str()).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect())
                .unwrap_or_default();
            let mut imgs = Vec::new();
            let mut vids = Vec::new();
            let mut auds = Vec::new();
            for r in raw_all {
                let (path, _) = split_ref_modifiers(&r);
                if is_audio_path(&path) {
                    auds.push(r);
                } else if is_video_path(&path) {
                    vids.push(r);
                } else {
                    imgs.push(r);
                }
            }
            let img_count = imgs.len();
            let mp_cap = if img_count <= 2 { "0.92mp" } else { "0.5mp" };
            for spec in format_ref_specs(&imgs, mp_cap, &mut conflicts, "multiref") {
                push_ref(&mut argv, spec);
            }
            for spec in format_ref_specs(&vids, "", &mut conflicts, "multiref") {
                push_ref(&mut argv, spec);
            }
            for spec in format_ref_specs(&auds, "", &mut conflicts, "multiref") {
                push_ref(&mut argv, spec);
            }
        } else if video_submode == "inpaint" {
            let raw_items: Vec<String> = params
                .get("ref_items")
                .and_then(|v| v.as_array())
                .map(|a| a.iter().filter_map(|x| x.as_str()).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect())
                .unwrap_or_default();
            let mp_cap = if raw_items.len() <= 2 { "0.92mp" } else { "0.5mp" };
            for spec in format_ref_specs(&raw_items, mp_cap, &mut conflicts, "inpaint") {
                push_ref(&mut argv, spec);
            }
        } else if video_submode == "standard" {
            let ref_image = param_str(params, "ref_image").to_string();
            if !ref_image.is_empty() {
                let mut raws = vec![ref_image];
                // 兼容把单图放在 ref_items[0] 的调用方
                if let Some(arr) = params.get("ref_items").and_then(|v| v.as_array()) {
                    if let Some(first) = arr.first().and_then(|x| x.as_str()) {
                        let _ = first;
                    }
                }
                raws.truncate(1);
                for spec in format_ref_specs(&raws, "0.92mp", &mut conflicts, "standard") {
                    push_ref(&mut argv, spec);
                }
            } else if let Some(arr) = params.get("ref_items").and_then(|v| v.as_array()) {
                let raws: Vec<String> = arr
                    .iter()
                    .filter_map(|x| x.as_str())
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .take(1)
                    .collect();
                for spec in format_ref_specs(&raws, "0.92mp", &mut conflicts, "standard") {
                    push_ref(&mut argv, spec);
                }
            }
        }
    }
    // 对齐上游：--denoise < 1.0 仅属于局部重绘（inpaint），且必须与 --canvas 同时出现；
    // 普通/多参模式即使前端携带默认 denoise=0.85 也不得输出，否则 tela 报
    // `inpaint: --denoise < 1.0 requires --canvas`。
    if matches!(kind, TaskKind::Video | TaskKind::Image) {
        let submode_raw = match kind {
            TaskKind::Video => params.get("video_submode"),
            TaskKind::Image => params.get("image_submode"),
            _ => None,
        }
        .and_then(|v| v.as_str())
        .unwrap_or("standard")
        .trim()
        .to_ascii_lowercase();
        let canvas_p = params
            .get("canvas_path")
            .or_else(|| params.get("canvas"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let is_inpaint = submode_raw == "inpaint" || (kind == TaskKind::Image && !canvas_p.is_empty());
        if is_inpaint {
            if canvas_p.is_empty() {
                conflicts.push(v0521_conflict(
                    "inpaint_canvas_missing", "L1", "error", true,
                    if kind == TaskKind::Image {
                        "静帧局部重绘模式请上传『待修改原图 (--canvas)』。".to_string()
                    } else {
                        "局部重绘模式必须上传『原视频底板 (--canvas)』。".to_string()
                    },
                    "上传原图/底板", json!({}),
                ));
            } else {
                argv.push("--canvas".into());
                argv.push(canvas_p);
            }
            let mask_spec = mask_cli_spec(params);
            if !mask_spec.is_empty() {
                argv.push("--mask".into());
                argv.push(mask_spec.clone());
            }
            let default_dn = if kind == TaskKind::Image { 0.75 } else { 0.85 };
            let mut dn = params.get("denoise").and_then(|v| v.as_f64()).unwrap_or(default_dn);
            if !(dn > 0.0 && dn <= 1.0) {
                conflicts.push(v0521_conflict(
                    "invalid_denoise", "L3", "error", true,
                    "重绘强度 (`--denoise`) 必须在 (0, 1] 范围内。".to_string(),
                    "设为默认重绘强度",
                    json!({"denoise": default_dn}),
                ));
                dn = default_dn;
            }
            argv.push("--denoise".into());
            argv.push(fmt_unit_float(dn));
            let dd = params
                .get("diff_diffusion")
                .and_then(|v| v.as_str())
                .unwrap_or("auto")
                .trim()
                .to_ascii_lowercase();
            if matches!(dd.as_str(), "auto" | "on" | "off") && (dd != "auto" || !mask_spec.is_empty()) {
                argv.push("--diff-diffusion".into());
                argv.push(dd);
            }
            if params.get("facefix").and_then(|v| v.as_bool()).unwrap_or(false) {
                argv.push("--facefix".into());
            }
        }
    }

    // --- upscale 链 ---
    if kind == TaskKind::Upscale {
        push_array_param(&mut argv, params, "upscaler_chain", "--upscale");
        push_str_param(&mut argv, params, "scale", "--scale");
        push_str_param(&mut argv, params, "input_path", "--input");
    }

    // --- 通用 steps/cfg/sampler/shift（tela 无 --scheduler 选项；shift 必须 video/audio 形式） ---
    for (key, flag) in [
        ("steps", "--steps"),
        ("cfg", "--cfg"),
        ("sampler", "--sampler"),
    ] {
        push_str_param(&mut argv, params, key, flag);
    }
    match format_shift_spec(params) {
        Ok(Some(spec)) => {
            argv.push("--shift".into());
            argv.push(spec);
        }
        Ok(None) => {}
        Err(msg) => {
            conflicts.push(v0521_conflict(
                "invalid_shift",
                "L3",
                "error",
                true,
                msg,
                "清空 shift",
                json!({"shift": ""}),
            ));
        }
    }

    // --- VRAM / 预算 / 限流 / 设备（自适应 --vram-budget + --qkv-chunk auto + 小显存 --preload-codecs off） ---
    let (vram_flags, _vram_budget_gb) = vram_policy_flags(params, tela_ver, true);
    argv.extend(vram_flags);
    if gpu_device > 0 {
        // P1-03：render 路径传 --device N。
        argv.push("--device".into());
        argv.push(gpu_device.to_string());
    }

    // ===== v0.5.21 新参数（tela v0.5.0 迁移，L1/L2/L3 校验） =====
    let dub_active = is_dub;
    let extend_active = is_extend;

    // --dub 无损配音（pipelines.py:1342 / 383-386）
    if dub_active {
        let dub_path = params.get("dub_video").and_then(|v| v.as_str()).unwrap_or("").trim();
        // L1 能力 gate
        if !caps.dub {
            conflicts.push(v0521_conflict(
                "dub_requires_tela_0521", "L1", "error", true,
                format!("无损音频配音 (--dub) 需 tela v0.5.21+（当前为 tela {}）。", if tela_ver.is_empty() { "未知" } else { tela_ver }),
                "关闭配音", json!({"video_submode": "standard", "dub_video": ""}),
            ));
        }
        // L1 缺视频
        if dub_path.is_empty() {
            conflicts.push(v0521_conflict(
                "dub_missing_video", "L1", "error", true,
                "无损配音模式必须上传『待配音原视频 (--dub)』。".to_string(),
                "上传待配音视频", json!({}),
            ));
        }
        // L3 非法音频模式
        let audio_mode = params.get("audio_mode").and_then(|v| v.as_str()).unwrap_or("").trim().to_ascii_lowercase();
        if audio_mode == "none" || audio_mode == "forced" {
            conflicts.push(v0521_conflict(
                "dub_invalid_audio_mode", "L3", "error", true,
                "--dub 无损配音需要生成新音轨，不能与静音 (none) 或全段保留原声 (forced) 同时使用。".to_string(),
                "切为 AI 生成音轨", json!({"audio_mode": "generate"}),
            ));
        }
        // L3 与视频改写模块互斥（pipelines.py:704-737）
        let mut dub_fix = json!({});
        let mut dub_mutex = false;
        if is_latent_upscaler_active(params) { dub_fix["latent_upscaler"] = json!("off"); dub_mutex = true; }
        if is_plain_upscaler_active(params) { dub_fix["upscaler"] = json!("off"); dub_mutex = true; }
        if is_controlnet_active(params) { dub_fix["controlnet"] = json!("off"); dub_mutex = true; }
        if is_dwd_active(params) { dub_fix["dwd_adapter"] = json!(""); dub_mutex = true; }
        let submode = params.get("video_submode").and_then(|v| v.as_str()).unwrap_or("");
        if submode.eq_ignore_ascii_case("inpaint") || submode.eq_ignore_ascii_case("shots") {
            dub_fix["video_submode"] = json!("dub"); dub_mutex = true;
        }
        if dub_mutex {
            conflicts.push(v0521_conflict(
                "dub_video_mod_mutex", "L3", "error", true,
                "--dub 无损配音直接无损复用原视频画面，与重绘、超分、ControlNet 及 DWD 等视频改写模块互斥。".to_string(),
                "关闭视频改写模块", dub_fix,
            ));
        }
        // 产出 --dub <path>（非 ASCII 路径输出占位 marker，由 task.rs 落盘替换）
        let arg = if crate::prompt_stage::needs_staging(dub_path) {
            crate::prompt_stage::DUB_STAGE_MARKER.to_string()
        } else {
            dub_path.to_string()
        };
        argv.push("--dub".into());
        argv.push(arg);
    }

    // --extend 音画续写（specs_features.py:2143-2165 / pipelines.py:1423）
    if extend_active {
        let clip = params.get("extend_clip").and_then(|v| v.as_str()).unwrap_or("").trim();
        // L1 能力 gate
        if !caps.extend {
            conflicts.push(v0521_conflict(
                "extend_requires_tela_0521", "L1", "error", true,
                format!("视频无缝续写 (--extend) 需 tela v0.5.21+（当前为 tela {}）。", if tela_ver.is_empty() { "未知" } else { tela_ver }),
                "关闭续写", json!({"video_submode": "standard", "extend_clip": "", "extend_anchor": "auto"}),
            ));
        }
        // L1 缺片段
        if clip.is_empty() {
            conflicts.push(v0521_conflict(
                "extend_missing_clip", "L1", "error", true,
                "视频无缝续写模式必须上传『前续视频片段 (--extend)』。".to_string(),
                "上传续写片段", json!({}),
            ));
        }
        // L3 与 dub 互斥
        if dub_active {
            conflicts.push(v0521_conflict(
                "extend_dub_mutex", "L3", "error", true,
                "`--extend` 视频无缝续写与 `--dub` 无损配音互斥，不能同时使用。".to_string(),
                "清空续写片段", json!({"video_submode": "standard", "extend_clip": "", "extend_anchor": "auto"}),
            ));
        }
        // L3 硬掩码与 canvas/latent-upscaler 互斥（未开 :soft）
        let soft = params.get("extend_soft").and_then(|v| v.as_bool()).unwrap_or(false);
        let submode = params.get("video_submode").and_then(|v| v.as_str()).unwrap_or("");
        let has_canvas = submode.eq_ignore_ascii_case("inpaint")
            || path_param_present(params, &["canvas_path", "canvas"]);
        if !soft && (has_canvas || is_latent_upscaler_active(params)) {
            conflicts.push(v0521_conflict(
                "extend_hard_mask_mutex", "L3", "error", true,
                "默认硬掩码续写 (--extend 未开启 :soft) 与 --canvas 局部重绘及 --latent-upscaler 潜空间二采互斥；请开启 :soft 软引导，或关闭重绘/潜空间二采。".to_string(),
                "开启软引导 (:soft)", json!({"extend_soft": true}),
            ));
        }
        // tela main after v0.5.26: latent clip + :head/:tail anchor support (CLI probe only).
        let is_latent_clip = path_ext_lower(clip) == "safetensors";
        let anchor_raw = param_str(params, "extend_anchor").to_ascii_lowercase();
        let anchor_explicit = anchor_raw == "head" || anchor_raw == "tail";
        if is_latent_clip && !caps.extend_anchor {
            conflicts.push(v0521_conflict(
                "extend_latent_requires_newer_engine", "L0", "error", true,
                "以 .safetensors 潜空间片段续写 (--extend) 需更新版 tela 引擎（当前引擎未探测到 :head/:tail 能力）。".to_string(),
                "改用视频片段", json!({"extend_clip": "", "extend_anchor": "auto"}),
            ));
        }
        if anchor_explicit && !caps.extend_anchor {
            conflicts.push(v0521_conflict(
                "extend_anchor_requires_newer_engine", "L0", "error", true,
                "续写锚点 :head/:tail 需更新版 tela 引擎（当前引擎未探测到 :head/:tail 能力）。".to_string(),
                "改用自动锚点", json!({"extend_anchor": "auto"}),
            ));
        }
        // 产出 --extend <spec>（clip 非 ASCII 时用占位 marker）
        let clip_arg = if crate::prompt_stage::needs_staging(clip) {
            crate::prompt_stage::EXTEND_STAGE_MARKER.to_string()
        } else {
            clip.to_string()
        };
        let spec = if !caps.extend_anchor && anchor_explicit {
            let mut p = params.clone();
            if let Some(o) = p.as_object_mut() {
                o.insert("extend_anchor".to_string(), Value::String("auto".to_string()));
            }
            build_extend_spec(&clip_arg, &p)
        } else {
            build_extend_spec(&clip_arg, params)
        };
        if !spec.is_empty() {
            argv.push("--extend".into());
            argv.push(spec);
        }
    }

    // --guidance / --slg（specs_features.py:2206-2274）
    let raw_guidance = params.get("guidance").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let guidance_active = !guidance_is_off(&raw_guidance);
    let raw_slg = params.get("slg").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let slg_active = !slg_is_off(&raw_slg);
    // CFG > 1.0（R8：复用 params 的 cfg，无需重启子进程）
    let eff_cfg = param_f64(params, "cfg").unwrap_or(1.0);
    let controlnet_active_flag = is_controlnet_active(params);
    if guidance_active {
        if !caps.guidance {
            conflicts.push(v0521_conflict(
                "guidance_requires_tela_0521", "L1", "error", true,
                format!("组合引导 (--guidance) 需 tela v0.5.21+（当前为 tela {}）。", if tela_ver.is_empty() { "未知" } else { tela_ver }),
                "关闭组合引导", json!({"guidance": "off"}),
            ));
        }
        if eff_cfg <= 1.0 {
            conflicts.push(v0521_conflict(
                "guidance_requires_cfg_gt1", "L3", "error", true,
                "--guidance 组合引导仅在 CFG > 1.0 时生效（当前 CFG ≤ 1.0，引擎会直接拒绝）。".to_string(),
                "关闭组合引导", json!({"guidance": "off"}),
            ));
        }
        argv.push("--guidance".into());
        argv.push(raw_guidance.clone());
    }
    if slg_active {
        if !caps.slg {
            conflicts.push(v0521_conflict(
                "slg_requires_tela_0521", "L1", "error", true,
                format!("跳层引导 (--slg) 需 tela v0.5.21+（当前为 tela {}）。", if tela_ver.is_empty() { "未知" } else { tela_ver }),
                "关闭 SLG", json!({"slg": ""}),
            ));
        }
        if controlnet_active_flag {
            conflicts.push(v0521_conflict(
                "slg_controlnet_mutex", "L3", "error", true,
                "--slg 跳层引导与 --controlnet 互斥（跳过层无残差可注入）。".to_string(),
                "关闭 SLG", json!({"slg": ""}),
            ));
        }
        argv.push("--slg".into());
        argv.push(raw_slg.clone());
    }
    if (guidance_active || slg_active) && use_window {
        conflicts.push(v0521_conflict(
            "guidance_window_mutex", "L3", "error", true,
            "--guidance / --slg 仅支持单次整段直出，不支持分窗滑窗渲染。".to_string(),
            "关闭引导", json!({"guidance": "off", "slg": ""}),
        ));
    }

    // --refiner-residency host（specs_features.py:2277-2308）
    let res_mode = params.get("refiner_residency").and_then(|v| v.as_str()).unwrap_or("auto").trim().to_ascii_lowercase();
    if res_mode == "host" {
        if caps.refiner_residency {
            // L3 自定义 RAM 预算 ≤ 2 GiB
            let ram_mode = params.get("ram_budget_mode").and_then(|v| v.as_str()).unwrap_or("auto").trim().to_ascii_lowercase();
            let ram_gb = params.get("ram_budget_custom_gb").and_then(|v| v.as_f64()).unwrap_or(0.0);
            if ram_mode == "custom" && ram_gb > 0.0 && ram_gb <= 2.0 {
                conflicts.push(v0521_conflict(
                    "refiner_host_low_ram_budget", "L3", "error", true,
                    format!("细化器主机驻留 (--refiner-residency host) 约需 1.5 GiB 系统内存，当前自定义 RAM 预算仅 {} GiB（≤2 GiB）过紧。", ram_gb),
                    "切回自动驻留 (auto)", json!({"refiner_residency": "auto"}),
                ));
            }
            argv.push("--refiner-residency".into());
            argv.push("host".into());
        } else {
            // L2 warn/soft：低版本忽略参数，不静默失败
            conflicts.push(v0521_conflict(
                "refiner_residency_requires_0521", "L2", "warn", false,
                format!("`--refiner-residency host` 需 tela v0.5.21+（当前为 tela {}），本次将忽略该参数。", if tela_ver.is_empty() { "未知" } else { tela_ver }),
                "切回自动驻留", json!({"refiner_residency": "auto"}),
            ));
        }
    }

    // --residency <keep|park>（tela v0.6.0+：覆写 DiT 权重阶段驻留；auto 不输出保持引擎默认）
    let res_raw = param_str(params, "residency").trim().to_ascii_lowercase();
    if !res_raw.is_empty() && res_raw != "auto" {
        if !matches!(res_raw.as_str(), "keep" | "park") {
            conflicts.push(v0521_conflict(
                "invalid_residency", "L3", "error", true,
                format!("权重驻留模式 `{}` 无效，仅支持 auto / keep / park。", res_raw),
                "切回自动驻留 (auto)", json!({"residency": "auto"}),
            ));
        } else if !caps.residency {
            conflicts.push(v0521_conflict(
                "residency_requires_tela_060", "L0", "error", true,
                format!("`--residency {}` 需 tela v0.6.0+（当前为 tela {}）。", res_raw, if tela_ver.is_empty() { "未知" } else { tela_ver }),
                "切回自动驻留 (auto)", json!({"residency": "auto"}),
            ));
        } else {
            argv.push("--residency".into());
            argv.push(res_raw.clone());
        }
    }

    // --one-shot=on|off（tela v0.6.0+：单次渲染生命周期提示；flag 只接受 `=` 取值，不能拆成两个 token）
    let os_raw = param_str(params, "one_shot").trim().to_ascii_lowercase();
    if !os_raw.is_empty() && os_raw != "auto" {
        if !matches!(os_raw.as_str(), "on" | "off") {
            conflicts.push(v0521_conflict(
                "invalid_one_shot", "L3", "error", true,
                format!("单次渲染释放模式 `{}` 无效，仅支持 auto / on / off。", os_raw),
                "切回自动 (auto)", json!({"one_shot": "auto"}),
            ));
        } else if !caps.one_shot {
            conflicts.push(v0521_conflict(
                "one_shot_requires_tela_060", "L0", "error", true,
                format!("`--one-shot={}` 需 tela v0.6.0+（当前为 tela {}）。", os_raw, if tela_ver.is_empty() { "未知" } else { tela_ver }),
                "切回自动 (auto)", json!({"one_shot": "auto"}),
            ));
        } else {
            argv.push(format!("--one-shot={}", os_raw));
        }
    }

    // --metadata <mode>（specs_features.py:2311-2327）
    let meta_mode = params.get("metadata_mode").and_then(|v| v.as_str()).unwrap_or("embed").trim().to_ascii_lowercase();
    if meta_mode == "sidecar" || meta_mode == "none" {
        if caps.metadata {
            argv.push("--metadata".into());
            argv.push(meta_mode.clone());
        } else {
            // L2 warn/soft：低版本忽略参数
            conflicts.push(v0521_conflict(
                "metadata_mode_requires_0521", "L2", "warn", false,
                format!("`--metadata {}` 需 tela v0.5.21+（当前为 tela {}），本次将忽略该参数。", meta_mode, if tela_ver.is_empty() { "未知" } else { tela_ver }),
                "切回默认内嵌", json!({"metadata_mode": "embed"}),
            ));
        }
    }

    // v0.5.24：Spectral Tracing 粗到细 DCT 扩散（--spectral off|on|speed[:delta[:min_scale]]|fixed:<schedule>）。
    {
        let spectral_raw = param_str(params, "spectral").trim().to_string();
        match parse_spectral_spec(&spectral_raw) {
            Ok(Some(spec)) => {
                if !caps.spectral {
                    conflicts.push(v0521_conflict(
                        "spectral_requires_tela_0523", "L0", "error", true,
                        format!("粗到细 DCT 频谱追踪 (--spectral) 需 tela v0.5.23+（当前为 tela {}）。", if tela_ver.is_empty() { "未知" } else { tela_ver }),
                        "关闭 Spectral 追踪", json!({"spectral": "off"}),
                    ));
                } else if (spec == "speed" || spec.starts_with("speed:"))
                    && !crate::hw_probe::version_at_least(tela_ver, (0, 5, 24))
                {
                    conflicts.push(v0521_conflict(
                        "spectral_speed_requires_tela_0524", "L0", "error", true,
                        format!("Spectral speed 快速模式需 tela v0.5.24+（当前为 tela {}）。", if tela_ver.is_empty() { "未知" } else { tela_ver }),
                        "改用 on 模式", json!({"spectral": "on"}),
                    ));
                }
                let push_conflict = |conflicts: &mut Vec<Value>, id: &str, msg: String| {
                    conflicts.push(v0521_conflict(
                        id, "L3", "error", true, msg, "关闭 Spectral 追踪", json!({"spectral": "off"}),
                    ));
                };
                let inpaint_active = match kind {
                    TaskKind::Image => {
                        let sub = param_str(params, "image_submode").trim().to_ascii_lowercase();
                        sub == "inpaint"
                            || !params
                                .get("canvas_path")
                                .or_else(|| params.get("canvas"))
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .trim()
                                .is_empty()
                    }
                    TaskKind::Video => {
                        param_str(params, "video_submode").trim().to_ascii_lowercase() == "inpaint"
                    }
                    _ => false,
                };
                if use_window {
                    push_conflict(&mut conflicts, "spectral_window_mutex", "--spectral 不支持长视频分窗滑窗渲染（--window-frames）。".to_string());
                }
                if dub_active {
                    push_conflict(&mut conflicts, "spectral_dub_mutex", "--spectral 不能与无损配音（--dub）同时使用。".to_string());
                }
                if extend_active {
                    push_conflict(&mut conflicts, "spectral_extend_mutex", "--spectral 不能与视频续写（--extend）同时使用。".to_string());
                }
                if guidance_active {
                    push_conflict(&mut conflicts, "spectral_guidance_mutex", "--spectral 不能与组合引导（--guidance）同时使用。".to_string());
                }
                if slg_active {
                    push_conflict(&mut conflicts, "spectral_slg_mutex", "--spectral 不能与跳层引导（--slg）同时使用。".to_string());
                }
                if is_remake_swap {
                    push_conflict(&mut conflicts, "spectral_remake_mutex", "--spectral 不能与视频重制（--remake）同时使用。".to_string());
                }
                if inpaint_active {
                    push_conflict(&mut conflicts, "spectral_inpaint_mutex", "--spectral 不能与局部重绘（--canvas / --mask / --facefix / --denoise < 1）同时使用。".to_string());
                }
                if controlnet_active_flag {
                    push_conflict(&mut conflicts, "spectral_controlnet_mutex", "--spectral 不能与 ControlNet（--controlnet）同时使用。".to_string());
                }
                if is_latent_upscaler_active(params) {
                    push_conflict(&mut conflicts, "spectral_latent_upscaler_mutex", "--spectral 不能与潜空间二采（--latent-upscaler）同时使用。".to_string());
                }
                let sp = param_str(params, "sampler").trim().to_ascii_lowercase();
                if !sp.is_empty()
                    && sp != "auto"
                    && !matches!(sp.as_str(), "lcm" | "euler" | "piflow" | "res_multistep" | "dpmpp_2m" | "unipc")
                {
                    push_conflict(
                        &mut conflicts,
                        "spectral_invalid_sampler",
                        format!("--spectral 仅支持单阶段采样器（lcm / euler / piflow / res_multistep / dpmpp_2m / unipc），当前 --sampler {} 不兼容。", sp),
                    );
                }
                argv.push("--spectral".into());
                argv.push(spec);
            }
            Ok(None) => {}
            Err(msg) => {
                conflicts.push(v0521_conflict(
                    "invalid_spectral", "L3", "error", true,
                    format!("Spectral Tracing 参数非法：{}（格式：off / on|speed[:<delta>[:<min_scale>]] / fixed:<schedule>，示例 on、speed 或 fixed:0.65@0,1.0@2）。", msg),
                    "关闭 Spectral 追踪", json!({"spectral": "off"}),
                ));
            }
        }
    }

    // R1：`--from` 走白名单原样透传（extra_args 分支已处理，这里仅保留显式检测供测试/审计）。
    let _ = has_from_extra(params);

    // --- expert override / extra args（字符串或数组；白名单过滤未知 flag） ---
    for t in parse_extra_args(params) {
        argv.push(t);
    }

    if matches!(kind, TaskKind::Image | TaskKind::Video | TaskKind::Swap) {
        let audio_arg = match kind {
            TaskKind::Image => "none".to_string(),
            TaskKind::Video => video_audio_arg(params),
            TaskKind::Swap => swap_audio_arg(params),
            _ => String::new(),
        };
        if !audio_arg.is_empty() {
            argv.push("--audio".into());
            argv.push(audio_arg);
        }
    }

    // v0.5.22：统一 `--preview <value>`（image/video/swap；upscale 无 preview）。
    if matches!(kind, TaskKind::Image | TaskKind::Video | TaskKind::Swap) {
        let preview_val = resolve_preview_cli_value(params, caps, kind == TaskKind::Image);
        argv.push("--preview".into());
        argv.push(preview_val);
    }

    // --- seed / out ---
    argv.push("--seed".into());
    argv.push(seed.to_string());
    argv.push("-o".into());
    argv.push(out.to_string_lossy().to_string());

    let cmd_display = argv.join(" ");
    let latent_meta = latent_meta(params);
    if mode != RefineMode::Off && latent_meta["refine_base_steps"].as_u64().unwrap_or(0) > 0 {
        // BASE-10 AC④：meta 回传供 UI 显示精修步数提示。
    }
    Ok(CompileResult {
        argv,
        cmd_display,
        subcommand,
        latent_meta,
        shot_refs,
        conflicts,
    })
}

/// 独立超分任务（Upscale）：`render -i <input> --upscaler <spec> [--crf/--pix-fmt] --preview ... -o <out>`。
/// tela 不存在 `--scale` / `--input` / 顶层 `--upscale` 选项；超分参数全部编进 `--upscaler` 规格串。
fn compile_upscale(
    exe: &str,
    params: &Value,
    out: &Path,
    _seed: i64,
    gpu_device: i32,
    caps: &crate::hw::TelaCaps,
) -> AppResult<CompileResult> {
    let mut argv = vec![exe.to_string(), "render".into()];
    let mut conflicts: Vec<Value> = Vec::new();
    let tela_ver = caps.tela_version.as_str();
    let scan_ref = params.get("_scan").or_else(|| params.get("scan"));
    let empty_scan = json!({});
    let scan_val = scan_ref.unwrap_or(&empty_scan);

    let input = param_str(params, "input_path").to_string();
    if input.is_empty() {
        // preflight L1 已阻断；这里不输出非法 -i。
    } else {
        if !std::path::Path::new(&input).is_file() {
            conflicts.push(v0521_conflict(
                "upscale_input_not_found",
                "L1",
                "error",
                true,
                format!("找不到输入文件：{}", input),
                "重新选择输入文件",
                json!({}),
            ));
        }
        argv.push("-i".into());
        argv.push(input.clone());
    }

    let mut eff = params.clone();
    if let Value::Object(m) = &mut eff {
        let raw_low = param_str(params, "upscaler").to_ascii_lowercase();
        if raw_low.is_empty() || raw_low == "off" || raw_low == "none" {
            m.insert("upscaler".into(), json!("relayvsr"));
        }
    }
    let (up_spec, _up_fam) = build_upscaler_spec(&eff, scan_val, tela_ver, true, &mut conflicts, "upscale_");
    if !up_spec.is_empty() {
        argv.push("--upscaler".into());
        argv.push(up_spec);
    }
    let (vram_flags, _budget) = vram_policy_flags(params, tela_ver, false);
    argv.extend(vram_flags);
    if gpu_device > 0 {
        argv.push("--device".into());
        argv.push(gpu_device.to_string());
    }
    let is_vid_in = !input.is_empty() && is_video_path(&input);
    if is_vid_in || input.is_empty() {
        let crf = param_f64(params, "crf").map(|v| v.round() as i64).unwrap_or(16).clamp(0, 51);
        if crf != 16 {
            argv.push("--crf".into());
            argv.push(crf.to_string());
        }
        let pf = param_str_or(params, "pix_fmt", "yuv420p").to_ascii_lowercase();
        if matches!(pf.as_str(), "yuv420p" | "yuv444p") && pf != "yuv420p" {
            argv.push("--pix-fmt".into());
            argv.push(pf);
        }
    }
    for t in parse_extra_args(params) {
        argv.push(t);
    }
    let is_img_in = !input.is_empty() && !is_video_path(&input);
    argv.push("--preview".into());
    argv.push(resolve_preview_cli_value(params, caps, is_img_in));
    argv.push("-o".into());
    argv.push(out.to_string_lossy().to_string());
    let cmd_display = argv.join(" ");
    Ok(CompileResult {
        argv,
        cmd_display,
        subcommand: "render".to_string(),
        latent_meta: latent_meta(params),
        shot_refs: Vec::new(),
        conflicts,
    })
}

/// 从扫描摘要取数组条目（字段不存在返回空）。
fn scan_array<'a>(scan: Option<&'a Value>, key: &str) -> Vec<&'a Value> {
    scan.and_then(|s| s.get(key))
        .and_then(|v| v.as_array())
        .map(|a| a.iter().collect())
        .unwrap_or_default()
}

/// 模型条目的 CLI 规格：顶层文件用裸文件名，fallback/嵌套文件用绝对路径（对齐 resolve_model_cli_spec）。
fn model_cli_spec(entry: &Value) -> String {
    let fname = entry.get("filename").and_then(|v| v.as_str()).unwrap_or("").trim();
    if fname.is_empty() {
        return String::new();
    }
    let from_fb = entry.get("from_fallback").and_then(|v| v.as_bool()).unwrap_or(false);
    let matched = entry.get("matched_file").and_then(|v| v.as_str()).unwrap_or("");
    let nested = fname.contains('/') || fname.contains('\\')
        || matched.contains('/') || matched.contains('\\');
    if from_fb || nested {
        let abs = scan_entry_abs_path(entry);
        if !abs.is_empty() {
            return abs;
        }
    }
    fname.to_string()
}

/// 任务偏好的 checkpoint role（简化版 resolve_auto_checkpoint_and_lora 选择逻辑）。
fn preferred_ckpt_role(params: &Value, kind: TaskKind) -> &'static str {
    match kind {
        TaskKind::Image => {
            let sub = params
                .get("image_submode")
                .and_then(|v| v.as_str())
                .unwrap_or("standard")
                .trim()
                .to_ascii_lowercase();
            let canvas = params
                .get("canvas_path")
                .or_else(|| params.get("canvas"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            if sub == "inpaint" || !canvas.is_empty() {
                "ref2va"
            } else {
                "image"
            }
        }
        TaskKind::Swap => match params
            .get("swap_engine")
            .and_then(|v| v.as_str())
            .unwrap_or("ref2va")
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "viggle_edit" => "remake_edit",
            "viggle_swap" => "remake_swap",
            _ => "ref2va",
        },
        TaskKind::Video => {
            let submode = params
                .get("video_submode")
                .and_then(|v| v.as_str())
                .unwrap_or("standard")
                .trim()
                .to_ascii_lowercase();
            if submode == "fl2va" {
                "fl2va"
            } else if matches!(submode.as_str(), "multiref" | "inpaint" | "shots") {
                "ref2va"
            } else {
                let has_ref = params
                    .get("ref_image")
                    .and_then(|v| v.as_str())
                    .map(|s| !s.trim().is_empty())
                    .unwrap_or(false)
                    || params.get("ref_items").and_then(|v| v.as_array()).map(|a| !a.is_empty()).unwrap_or(false)
                    || params.get("refmods").and_then(|v| v.as_array()).map(|a| !a.is_empty()).unwrap_or(false);
                if has_ref { "ref2va" } else { "fl2va" }
            }
        }
        TaskKind::Upscale => "",
    }
}

/// auto/空 checkpoint 解析为已安装模型；显式选择原样保留。
fn resolve_checkpoint_spec(params: &Value, kind: TaskKind, scan: Option<&Value>) -> String {
    for key in ["checkpoint", "ckpt"] {
        if let Some(v) = params.get(key).and_then(|v| v.as_str()).map(str::trim) {
            if !v.is_empty() && !v.eq_ignore_ascii_case("auto") {
                return v.to_string();
            }
        }
    }
    let dits = scan_array(scan, "available_dit");
    if dits.is_empty() {
        return String::new();
    }
    let order: &[&str] = match preferred_ckpt_role(params, kind) {
        "fl2va" => &["fl2va", "ref2va"],
        "ref2va" => &["ref2va", "fl2va"],
        "image" => &["image", "ref2va", "fl2va"],
        "remake_swap" => &["remake_swap"],
        "remake_edit" => &["remake_edit"],
        _ => &[],
    };
    for role in order {
        if let Some(entry) = dits.iter().find(|d| d.get("role").and_then(|v| v.as_str()) == Some(*role)) {
            let spec = model_cli_spec(entry);
            if !spec.is_empty() {
                return spec;
            }
        }
    }
    let first = model_cli_spec(dits[0]);
    if first.is_empty() {
        String::new()
    } else if preferred_ckpt_role(params, kind).is_empty() {
        // Upscale 不需要 checkpoint
        String::new()
    } else {
        first
    }
}

fn fmt_lora_strength(v: f64) -> String {
    let s = (v.clamp(0.0, 2.0) * 1000.0).round() / 1000.0;
    if (s.fract()).abs() < 1e-9 {
        format!("{}", s as i64)
    } else {
        let t = format!("{:.3}", s);
        t.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

fn is_lowbit_ckpt(ckpt: &str) -> bool {
    let low = ckpt.to_ascii_lowercase();
    low.contains("nvfp4") || low.contains("int4") || low.contains("w4a8") || low.contains("w4a4")
}

/// 校验/规范化 `--lora` 的 `:sigma=<lo>..<hi>`（tela v0.6.3 #616）：inclusive [0,1]，须 lo<=hi。
fn normalize_lora_sigma(raw: &str) -> Result<String, String> {
    let s = raw.trim();
    if s.is_empty() {
        return Ok(String::new());
    }
    if s.contains("...") {
        return Err("sigma 须为 lo..hi（0 <= lo <= hi <= 1）".to_string());
    }
    let parts: Vec<&str> = s.split("..").collect();
    if parts.len() != 2 {
        return Err("sigma 须为 lo..hi（0 <= lo <= hi <= 1）".to_string());
    }
    let lo_s = parts[0].trim();
    let hi_s = parts[1].trim();
    if lo_s.is_empty() || hi_s.is_empty() {
        return Err("sigma 上下界不能为空".to_string());
    }
    let lo: f64 = lo_s.parse().map_err(|_| "sigma 上下界必须是数字".to_string())?;
    let hi: f64 = hi_s.parse().map_err(|_| "sigma 上下界必须是数字".to_string())?;
    if !lo.is_finite() || !hi.is_finite() || lo < 0.0 || hi > 1.0 || lo > hi {
        return Err("sigma 须满足 0 <= lo <= hi <= 1".to_string());
    }
    // 规范化数字文本：避免 `+0.5` / `.5` / `1.` / `-0` 等引擎 C++ 数字解析器可能拒绝的写法。
    fn canon(v: f64) -> String {
        if v == 0.0 { "0".to_string() } else { format!("{}", v) }
    }
    Ok(format!("{}..{}", canon(lo), canon(hi)))
}

/// 校验/规范化 `--lora` 的 `:blocks=<spec>`（tela v0.6.3 #616）：单索引/`lo..hi`，逗号列表，范围 0..=255。
fn normalize_lora_blocks(raw: &str) -> Result<String, String> {
    let s = raw.trim();
    if s.is_empty() {
        return Ok(String::new());
    }
    let mut out: Vec<String> = Vec::new();
    for raw_tok in s.split(',') {
        let tok = raw_tok.trim();
        if tok.is_empty() {
            return Err("blocks 含空索引或多余逗号".to_string());
        }
        if tok.contains("...") {
            return Err("blocks 区间格式应为 a..b".to_string());
        }
        let parts: Vec<&str> = tok.split("..").collect();
        if parts.len() > 2 {
            return Err("blocks 区间格式应为 a..b".to_string());
        }
        let (lo, hi, ranged) = if parts.len() == 1 {
            let n: i32 = tok.parse().map_err(|_| format!("blocks 索引 '{}' 不是整数", tok))?;
            (n, n, false)
        } else {
            let a = parts[0].trim();
            let b = parts[1].trim();
            if a.is_empty() || b.is_empty() {
                return Err("blocks 区间上下界不能为空".to_string());
            }
            let lo: i32 = a.parse().map_err(|_| format!("blocks 索引 '{}' 不是整数", a))?;
            let hi: i32 = b.parse().map_err(|_| format!("blocks 索引 '{}' 不是整数", b))?;
            (lo, hi, true)
        };
        if lo < 0 || hi >= 256 {
            return Err("blocks 索引须在 0..255".to_string());
        }
        if lo > hi {
            return Err("blocks 区间须满足 start <= end".to_string());
        }
        out.push(if ranged { format!("{}..{}", lo, hi) } else { format!("{}", lo) });
    }
    Ok(out.join(","))
}

/// 格式化 `--lora` spec（含 tela v0.6.3 #616 通用 `:sigma=`/`:blocks=` 门控修饰符）。
/// sigma 仅支持 `:branch`（未显式指定时自动用 branch）；blocks 可用于 fold/branch；:ref 不可与二者组合。
fn format_lora_spec_ex(
    file: &str,
    strength: f64,
    mode: &str,
    lowbit_ckpt: bool,
    sigma: &str,
    blocks: &str,
) -> Result<String, String> {
    let clean = file.trim().replace('\\', "/");
    let mode_low = mode.trim().to_ascii_lowercase();
    // 引擎硬规则：预量化 NVFP4/INT4 底座不支持 :fold，统一强制 :branch。
    let mut apply = if lowbit_ckpt {
        "branch".to_string()
    } else {
        match mode_low.as_str() {
            "branch" => "branch".to_string(),
            "fold" => "fold".to_string(),
            "ref" => "ref".to_string(),
            _ => "auto".to_string(),
        }
    };
    let sg = sigma.trim();
    let bl = blocks.trim();
    if !sg.is_empty() || !bl.is_empty() {
        if apply == "ref" {
            return Err(":ref 不能与 sigma= 或 blocks= 组合".to_string());
        }
        if !sg.is_empty() {
            if apply == "fold" {
                return Err("sigma 门控仅支持 :branch（不能与 :fold 组合）".to_string());
            }
            apply = "branch".to_string();
        }
    }
    let st = fmt_lora_strength(strength);
    let mut spec = match apply.as_str() {
        "branch" | "fold" | "ref" => format!("{}:{}:{}", clean, st, apply),
        _ => format!("{}:{}", clean, st),
    };
    if !sg.is_empty() {
        spec.push_str(&format!(":sigma={}", normalize_lora_sigma(sg)?));
    }
    if !bl.is_empty() {
        spec.push_str(&format!(":blocks={}", normalize_lora_blocks(bl)?));
    }
    Ok(spec)
}

fn format_lora_spec(file: &str, strength: f64, mode: &str, lowbit_ckpt: bool) -> String {
    // 空门控永不失败；保底分支防御未来修改导致无 gating 调用 panic。
    format_lora_spec_ex(file, strength, mode, lowbit_ckpt, "", "").unwrap_or_else(|_| {
        let clean = file.trim().replace('\\', "/");
        if lowbit_ckpt {
            return format!("{}:{}:branch", clean, fmt_lora_strength(strength));
        }
        match mode.trim().to_ascii_lowercase().as_str() {
            "branch" | "fold" | "ref" => {
                format!("{}:{}:{}", clean, fmt_lora_strength(strength), mode.trim().to_ascii_lowercase())
            }
            _ => format!("{}:{}", clean, fmt_lora_strength(strength)),
        }
    })
}

/// v0.5.3 PR #63：LightX2V / ref2v_turbo / fl2v_turbo 族加速 LoRA 识别。
fn is_turbo_accel_lora(filename: &str) -> bool {
    let f = filename.to_ascii_lowercase();
    f.contains("lightx2v")
        || f.contains("fl2v_turbo")
        || f.contains("fl2v-turbo")
        || f.contains("ref2v_turbo")
        || f.contains("ref2v-turbo")
        || f.contains("ref2va_turbo")
        || (f.contains("turbo")
            && (f.contains("8step") || f.contains("4step") || f.contains("fusion")))
}

/// 对齐上游：auto 时按 checkpoint 角色选择已安装加速 LoRA（v0.5.3 修复 hybrid/ref2v_turbo）。
fn resolve_lora_spec(params: &Value, kind: TaskKind, resolved_ckpt: &str, scan: Option<&Value>) -> String {
    let palm_role = preferred_ckpt_role(params, kind);
    if matches!(palm_role, "remake_swap" | "remake_edit") {
        return "none".to_string();
    }
    let raw = params.get("lora").and_then(|v| v.as_str()).unwrap_or("").trim();
    let low = raw.to_ascii_lowercase();
    let strength = params.get("lora_strength").and_then(|v| v.as_f64()).unwrap_or(1.0);
    let mode = params.get("lora_mode").and_then(|v| v.as_str()).unwrap_or("auto");
    let lowbit = is_lowbit_ckpt(resolved_ckpt);
    if matches!(low.as_str(), "none" | "off") {
        return "none".to_string();
    }
    if !raw.is_empty() && low != "auto" {
        return format_lora_spec(raw, strength, mode, lowbit);
    }
    let ckpt_low = resolved_ckpt.to_ascii_lowercase();
    if ckpt_low.contains("image") {
        return "none".to_string();
    }
    // hybrid (fl2va+ref2va) 底座按 ref2va 解析（v0.5.3 #61：不再误退 25 步）。
    let want_role = if ckpt_low.contains("hybrid")
        || ckpt_low.contains("ref2v")
        || ckpt_low.contains("ref2va")
        || ckpt_low.contains("singularity")
        || ckpt_low.contains("omniref")
        || ckpt_low.contains("fasth3")
    {
        "ref2va"
    } else if ckpt_low.contains("fl2v") || ckpt_low.contains("fl2va") || ckpt_low.contains("t2v") {
        "fl2va"
    } else {
        match palm_role {
            "fl2va" => "fl2va",
            _ => "ref2va",
        }
    };
    let loras = scan_array(scan, "available_loras");
    let fname_of = |l: &Value| -> String {
        l.get("filename")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_ascii_lowercase()
    };
    let pick = if want_role == "fl2va" {
        loras
            .iter()
            .find(|l| fname_of(l).contains("fl2v_turbo_8step"))
            .or_else(|| {
                loras.iter().find(|l| {
                    let f = fname_of(l);
                    is_turbo_accel_lora(&f) && (f.contains("fl2v") || f.contains("t2v"))
                })
            })
            .or_else(|| loras.iter().find(|l| l.get("role").and_then(|v| v.as_str()) == Some("fl2va")))
    } else {
        loras
            .iter()
            .find(|l| fname_of(l).contains("ref2v_turbo_8step"))
            .or_else(|| {
                loras.iter().find(|l| {
                    let f = fname_of(l);
                    f.contains("ref2v_turbo") || f.contains("ref2v-turbo") || f.contains("ref2va_turbo")
                })
            })
            .or_else(|| loras.iter().find(|l| l.get("role").and_then(|v| v.as_str()) == Some("ref2va")))
            .or_else(|| {
                loras.iter().find(|l| {
                    let f = fname_of(l);
                    f.contains("pika") || is_turbo_accel_lora(&f)
                })
            })
    };
    if let Some(entry) = pick {
        let spec = model_cli_spec(entry);
        if !spec.is_empty() {
            return format_lora_spec(&spec, strength, mode, lowbit);
        }
    }
    "none".to_string()
}

fn extra_loras_fix_patch(params: &Value, idx: usize) -> Value {
    let mut arr = params
        .get("extra_loras")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    if let Some(Value::Object(map)) = arr.get_mut(idx) {
        map.remove("sigma");
        map.remove("blocks");
    }
    // 前端 applyFixPatch 按 workspace 字段名逐键消费：必须包成 {"extra_loras": [...]}。
    json!({ "extra_loras": Value::Array(arr) })
}

fn push_extra_loras(
    argv: &mut Vec<String>,
    params: &Value,
    resolved_ckpt: &str,
    lora_gating: bool,
    conflicts: &mut Vec<Value>,
) {
    let lowbit = is_lowbit_ckpt(resolved_ckpt);
    let Some(arr) = params.get("extra_loras").and_then(|v| v.as_array()) else {
        return;
    };
    for (idx, item) in arr.iter().enumerate() {
        let (file, strength, mode, passthrough, sigma, blocks) = if let Some(s) = item.as_str() {
            (s.trim().to_string(), 1.0, "auto".to_string(), true, String::new(), String::new())
        } else if item.is_object() {
            let f = item
                .get("file")
                .or_else(|| item.get("lora"))
                .or_else(|| item.get("name"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let st = item.get("strength").and_then(|v| v.as_f64()).unwrap_or(1.0);
            let md = item.get("mode").and_then(|v| v.as_str()).unwrap_or("auto").to_string();
            // Numeric JSON values for gate fields (MCP/imported recipes) must be treated as text so validation surfaces an explicit conflict.
            let gate_text = |v: Option<&Value>| -> String {
                match v {
                    None | Some(Value::Null) => String::new(),
                    Some(Value::String(s)) => s.trim().to_string(),
                    Some(other) => other.to_string(),
                }
            };
            let sg = gate_text(item.get("sigma"));
            let bl = gate_text(item.get("blocks"));
            (f, st, md, false, sg, bl)
        } else {
            continue;
        };
        let low = file.to_ascii_lowercase();
        if file.is_empty() || matches!(low.as_str(), "auto" | "none" | "off") {
            continue;
        }
        let spec = if passthrough {
            file
        } else {
            let ungated = format_lora_spec(&file, strength, &mode, lowbit);
            if sigma.is_empty() && blocks.is_empty() {
                ungated
            } else if !lora_gating {
                // tela v0.6.3（#616）起正式支持 LoRA 门控；旧引擎（capability=false）硬冲突并一键清除门控。
                conflicts.push(v0521_conflict(
                    &format!("extra_lora_gating_unsupported_{}", idx),
                    "L3",
                    "error",
                    true,
                    format!(
                        "附加 LoRA 第 {} 项使用了 sigma/blocks 门控，但当前引擎不支持（需升级到包含该功能的 tela main / 后续版本）",
                        idx + 1
                    ),
                    "清除该 LoRA 门控",
                    extra_loras_fix_patch(params, idx),
                ));
                ungated
            } else {
                match format_lora_spec_ex(&file, strength, &mode, lowbit, &sigma, &blocks) {
                    Ok(s) => s,
                    Err(err) => {
                        conflicts.push(v0521_conflict(
                            &format!("extra_lora_gating_invalid_{}", idx),
                            "L3",
                            "error",
                            true,
                            format!("附加 LoRA 第 {} 项门控无效：{}", idx + 1, err),
                            "清除该 LoRA 门控",
                            extra_loras_fix_patch(params, idx),
                        ));
                        ungated
                    }
                }
            }
        };
        argv.push("--lora".into());
        argv.push(spec);
    }
}

fn fmt_unit_float(v: f64) -> String {
    let r = (v.clamp(0.0, 1.0) * 1000.0).round() / 1000.0;
    if (r.fract()).abs() < 1e-9 {
        format!("{}", r as i64)
    } else {
        let t = format!("{:.3}", r);
        t.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

fn mask_cli_spec(params: &Value) -> String {
    let mp = params
        .get("mask_path")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    if mp.is_empty() {
        return String::new();
    }
    let mut spec = mp.to_string();
    if params.get("mask_invert").and_then(|v| v.as_bool()).unwrap_or(false) {
        spec.push_str(":invert");
    }
    let grow = params.get("mask_grow").and_then(|v| v.as_i64()).unwrap_or(0);
    if grow > 0 {
        spec.push_str(&format!(":grow={}", grow));
    }
    let feather = params.get("mask_feather").and_then(|v| v.as_i64()).unwrap_or(0);
    if feather > 0 {
        spec.push_str(&format!(":feather={}", feather));
    }
    spec
}

fn video_audio_arg(params: &Value) -> String {
    let raw = params
        .get("audio_mode")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    match raw.as_str() {
        "" | "auto" | "generate" => "generate".to_string(),
        "forced" => "forced".to_string(),
        "none" => "none".to_string(),
        "custom_file" | "custom" => {
            let f = params
                .get("audio_file")
                .or_else(|| params.get("audio_path"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            if f.is_empty() { "generate".to_string() } else { f.to_string() }
        }
        other => other.to_string(),
    }
}

fn swap_audio_arg(params: &Value) -> String {
    let raw = params
        .get("audio_mode")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    match raw.as_str() {
        "" | "auto" | "forced" => "forced".to_string(),
        "generate" => "generate".to_string(),
        "none" | "mute" => "none".to_string(),
        "custom_file" | "custom" => {
            let f = params
                .get("audio_file")
                .or_else(|| params.get("audio_path"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            if f.is_empty() { "forced".to_string() } else { f.to_string() }
        }
        other => other.to_string(),
    }
}

/// extra_args 白名单（防注入）：仅允许已知安全的 flag。
/// v0.5.0 迁移：由 5 项扩到 12 项（追加 7 个 v0.5.21 flag）。
/// 严格值域 flag 的取值校验：`=` 写法与裸 flag + 独立取值写法共用同一规则。
/// 返回 None 表示该 flag 没有严格值域规则（不在本表）。
fn extra_flag_value_allowed(flag: &str, val: &str) -> Option<bool> {
    match flag {
        "--decode" => Some(matches!(val, "on" | "off")),
        "--residency" => Some(matches!(val, "auto" | "keep" | "park")),
        "--one-shot" => Some(matches!(val, "on" | "off")),
        "--prompt-refs" => Some(!val.is_empty() && !val.starts_with('-')),
        "--preview-out" => Some(!val.trim().is_empty() && !val.starts_with('-')),
        "--preview-scale" => Some(
            val.trim()
                .parse::<f64>()
                .map(|x| x.is_finite() && (0.5..=4.0).contains(&x))
                .unwrap_or(false),
        ),
        _ => None,
    }
}

fn is_allowed_extra(v: &str) -> bool {
    const ALLOWED: &[&str] = &[
        "--fp8", "--bf16", "--taylor", "--flow-shift", "--no-cuda-graph",
        // v0.5.21 新增（对齐 §3.2 白名单扩展）
        "--dub", "--extend", "--guidance", "--slg", "--refiner-residency", "--metadata", "--from",
        // v0.5.23 新增
        "--spectral",
        // v0.5.24 / tela v0.5.24+ 新增（LiteCa、NVENC、潜空间二采、分步早停与续跑）
        "--step-cache", "--video-codec", "--video-preset", "--latent-upscaler",
        "--stop-preview", "--stop-after-step", "--resume-step",
        // tela main after v0.5.26
        "--prefix-noise-aug", "--decode",
        // 注意：--reset 会清空 GUI 已拼好的参数，绝不透传；--one-shot 只放行等号形式。
        "--residency", "--prompt-refs", "--dwd-adapter",
        // tela v0.6.4：采样动画预览导出（--preview-out）与预览缩放（--preview-scale，自 v0.6.2 起）。
        // GUI 仍以 HUD 实时预览为主，不自动拼装这两项；专家可在“附加 CLI 参数”里按需透传。
        "--preview-out", "--preview-scale",
    ];
    if let Some((flag, val)) = v.split_once('=') {
        if let Some(ok) = extra_flag_value_allowed(flag, val) {
            return ok;
        }
    }
    ALLOWED.contains(&v)
}

/// 通用字符串参数：跳过缺失/null/空/auto/0。
fn push_str_param(argv: &mut Vec<String>, params: &Value, key: &str, flag: &str) {
    let val = match params.get(key) {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        _ => return,
    };
    if val.is_empty() || val.eq_ignore_ascii_case("auto") || val == "0" {
        return;
    }
    argv.push(flag.to_string());
    argv.push(val);
}

fn push_array_param(argv: &mut Vec<String>, params: &Value, key: &str, flag: &str) {
    if let Some(arr) = params.get(key).and_then(|v| v.as_array()) {
        for v in arr.iter().filter_map(|x| x.as_str()) {
            if !v.trim().is_empty() {
                argv.push(flag.to_string());
                argv.push(v.to_string());
            }
        }
    }
}

/// `_enrich_vram_plan_policy` 等价（BASE-11 / 架构 §3.4.3）。
/// 扫描 argv 中 tracked flags，成对收集 "{flag} {value}"，产出 active_policy_flags/summary。
pub fn enrich_vram_plan_policy(argv: &[String]) -> Value {
    const TRACKED: &[&str] = &[
        "--vram-budget", "--qkv-chunk", "--preload-codecs", "--gpu-limit",
        "--ram-budget", "--spill-dir",
    ];
    let mut flags: Vec<String> = Vec::new();
    let mut i = 0;
    while i < argv.len() {
        if TRACKED.contains(&argv[i].as_str()) {
            let flag = argv[i].clone();
            if flag == "--preload-codecs" {
                flags.push(flag);
            } else if i + 1 < argv.len() && !argv[i + 1].starts_with("--") {
                flags.push(format!("{} {}", flag, argv[i + 1]));
                i += 1;
            } else {
                flags.push(flag);
            }
        }
        i += 1;
    }
    let has_budget = flags.iter().any(|f| f.starts_with("--vram-budget"));
    let mut parts: Vec<String> = Vec::new();
    if !has_budget {
        parts.push("全量显存调度".to_string());
    }
    parts.extend(flags.iter().cloned());
    parts.push("自动按阶段流式卸载".to_string());
    json!({
        "active_policy_flags": flags,
        "active_policy_summary": format!("生效显存策略：{}", parts.join(" · ")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn align32_rounds_up() {
        assert_eq!(align32(1280.0), 1280);
        assert_eq!(align32(1281.0), 1312);
        assert_eq!(align32(720.1), 736);
    }

    #[test]
    fn resolve_size_aspect_mp_is_32_aligned() {
        let p = json!({"aspect": "16:9", "mp": 1.0});
        let (w, h) = resolve_size(&p);
        assert_eq!(w % 32, 0);
        assert_eq!(h % 32, 0);
        assert!(w > h, "16:9 应横向");
    }

    #[test]
    fn resolve_size_custom_wins() {
        let p = json!({"aspect": "16:9", "mp": 1.0, "width": 800, "height": 600});
        assert_eq!(resolve_size(&p), (800, 608));
    }

    #[test]
    fn mp_out_of_range_flags_extremes() {
        assert!(mp_out_of_range(&json!({"mp": 3.0})));
        assert!(mp_out_of_range(&json!({"mp": 0.2})));
        assert!(!mp_out_of_range(&json!({"mp": 1.0})));
    }

    #[test]
    fn refine_steps_full_formula() {
        // knots 段数优先：0,3,6,10 -> 3 段。
        let (base, stage2, _) = refine_steps(&json!({"knots": "0,3,6,10", "steps": 20, "latent_upscaler_denoise": 0.5}));
        assert_eq!(base, 3);
        assert_eq!(stage2, 3, "max(min(3,4)=3, ceil(3*0.5)=2)=3");
    }

    #[test]
    fn refine_steps_falls_back_to_eff_steps() {
        let (base, stage2, _) = refine_steps(&json!({"steps": 20, "latent_upscaler_denoise": 0.45}));
        assert_eq!(base, 20);
        assert_eq!(stage2, 9, "max(min(20,4)=4, ceil(20*0.45)=9)=9");
    }

    #[test]
    fn latent_split_window_hard_conflict_with_fix() {
        let p = json!({"latent_upscaler": "split", "use_window": true});
        let c = latent_split_window_conflict(&p).expect("应产生硬冲突");
        assert_eq!(c["id"], "latent_upscaler_split_window_mutex");
        assert_eq!(c["severity"], "error");
        assert_eq!(c["fix_patch"]["latent_upscaler"], "refine");
        assert!(latent_split_window_conflict(&json!({"latent_upscaler": "refine", "use_window": true})).is_none());
    }

    #[test]
    fn collect_shot_refs_dedups_and_caps() {
        let p = json!({
            "video_submode": "shots",
            "shotsRefs": ["a.png", "b.png", "a.png"],
            "shots": [{"ref": ["b.png", "c.png"]}]
        });
        let refs = collect_shot_refs(&p);
        assert_eq!(refs, vec!["a.png", "b.png", "c.png"]);
    }

    #[test]
    fn compile_image_emits_key_flags() {
        let p = json!({
            "prompt": "a cat", "aspect": "16:9", "mp": 1.0,
            "checkpoint": "dit.safetensors", "image_vae": "vae.safetensors",
            "text_quant": "int4", "steps": 20, "gpu_device": 2,
            "refmods": ["r1.safetensors"], "controlnet": ["c1.safetensors"],
        });
        let out = Path::new("C:/out/images/x.png");
        let r = compile("tela.exe", TaskKind::Image, &p, out, 42, 2).unwrap();
        let a = &r.argv;
        assert!(a.windows(2).any(|w| w[0] == "--checkpoint" && w[1] == "dit.safetensors"));
        assert!(a.windows(2).any(|w| w[0] == "--image-vae" && w[1] == "vae.safetensors"));
        assert!(a.windows(2).any(|w| w[0] == "--quant" && w[1] == "text=int4"));
        assert!(a.windows(2).any(|w| w[0] == "--refmod" && w[1] == "r1.safetensors"));
        assert!(a.windows(2).any(|w| w[0] == "--device" && w[1] == "2"), "render 须传 --device N");
        assert!(
            !a.windows(2).any(|w| w[0] == "--size" && w[1].eq_ignore_ascii_case("auto")),
            "不得无脑 size auto"
        );
        assert!(r.cmd_display.contains("--checkpoint"));
    }

    #[test]
    fn compile_video_shots_routes_ref2va_and_emits_ref() {
        let p = json!({
            "prompt": "multi shot", "video_submode": "shots",
            "shotsRefs": ["ref1.png"], "aspect": "16:9", "mp": 0.5
        });
        let r = compile("tela.exe", TaskKind::Video, &p, Path::new("out.mp4"), 1, 0).unwrap();
        assert_eq!(r.subcommand, "render");
        assert_eq!(r.argv[1], "render");
        assert_eq!(r.shot_refs, vec!["ref1.png"]);
        assert!(r.argv.windows(2).any(|w| w[0] == "--ref" && w[1] == "ref1.png:0.92mp"));
        assert!(r.conflicts.iter().any(|c| c["id"] == "shots_missing"), "未提供 shots 数组应给出硬冲突");
        let p2 = json!({
            "prompt": "", "video_submode": "shots",
            "shotsRefs": ["ref1.png"], "aspect": "16:9", "mp": 0.5,
            "shots": [{"prompt": "shot one", "seconds": 5, "chain": true}]
        });
        let r2 = compile("tela.exe", TaskKind::Video, &p2, Path::new("out.mp4"), 1, 0).unwrap();
        assert!(r2.argv.windows(2).any(|w| w[0] == "--shots" && w[1] == "@shots.json"));
        assert!(!r2.argv.iter().any(|a| a == "--prompt"), "shots 模式不得传顶层 --prompt");
    }

    #[test]
    fn enrich_vram_policy_scans_real_argv() {
        let argv = vec![
            "tela.exe".into(), "video".into(),
            "--vram-budget".into(), "8".into(),
            "--gpu-limit".into(), "4".into(),
            "--preload-codecs".into(),
        ];
        let v = enrich_vram_plan_policy(&argv);
        let flags = v["active_policy_flags"].as_array().unwrap();
        assert_eq!(flags.len(), 3);
        let summary = v["active_policy_summary"].as_str().unwrap();
        assert!(summary.contains("--vram-budget 8"));
        assert!(summary.contains("自动按阶段流式卸载"));
        assert!(!summary.contains("全量显存调度"), "有 budget 时不应加全量前缀");
    }

    #[test]
    fn enrich_vram_policy_fallback_text() {
        let v = enrich_vram_plan_policy(&["tela.exe".into(), "video".into()]);
        let summary = v["active_policy_summary"].as_str().unwrap();
        assert!(summary.contains("全量显存调度 · 自动按阶段流式卸载"));
    }


    // ===== T03 · v0.5.0 迁移：6 flag 精确语法 + L1/L2/L3 校验单测 =====

    fn caps_all() -> crate::hw::TelaCaps {
        crate::hw::TelaCaps {
            dub: true, extend: true, guidance: true, slg: true,
            refiner_residency: true, metadata: true, unpruned_adaln: true,
            vae_video_dec_fp16: true, text_w4a16: true, preview_taeh3: true,
            quantize_v2_mixed: true, spectral: true,
            prefix_noise: false, extend_anchor: false,
            latent_spark_warmup: false, residency: false, one_shot: false, lora_gating: false, unipc_sampler: false,
            tela_version: "0.5.21".into(),
        }
    }

    fn caps_none() -> crate::hw::TelaCaps {
        crate::hw::TelaCaps { tela_version: "0.5.18".into(), ..Default::default() }
    }

    fn arg_pos(argv: &[String], flag: &str) -> Option<usize> {
        argv.iter().position(|a| a == flag)
    }

    #[test]
    fn extend_spec_modifier_order_strict() {
        // 严格顺序：clip → :frames → :at= → :no-audio → :soft（上游 _build_extend_cli_spec）。
        let p = json!({"extend_frames": 120, "extend_at": 3, "extend_no_audio": true, "extend_soft": true});
        assert_eq!(build_extend_spec("clip.mp4", &p), "clip.mp4:120:at=3:no-audio:soft");
        // frames=0 不输出；at=0 仍输出（非 null）。
        let p2 = json!({"extend_frames": 0, "extend_at": 0});
        assert_eq!(build_extend_spec("c.mp4", &p2), "c.mp4:at=0");
        // 空 clip 返回空。
        assert_eq!(build_extend_spec("", &p), "");
    }

    #[test]
    fn dub_flag_exact_syntax() {
        let p = json!({"video_submode": "dub", "dub_video": "input.mp4", "audio_mode": "generate"});
        let out = std::path::Path::new("out.mp4");
        let r = compile_with_caps("tela.exe", TaskKind::Video, &p, out, 1, 0, &caps_all()).unwrap();
        let i = arg_pos(&r.argv, "--dub").expect("--dub 必须出现");
        assert_eq!(r.argv[i + 1], "input.mp4");
        assert!(r.conflicts.is_empty(), "能力齐全+合法请求应无冲突");
    }

    #[test]
    fn dub_missing_video_and_bad_audio_mode() {
        let p = json!({"video_submode": "dub", "audio_mode": "forced"});
        let r = compile_with_caps("tela.exe", TaskKind::Video, &p, std::path::Path::new("o.mp4"), 1, 0, &caps_all()).unwrap();
        let ids: Vec<&str> = r.conflicts.iter().map(|c| c["id"].as_str().unwrap_or("")).collect();
        assert!(ids.contains(&"dub_missing_video"), "缺视频须 L1 硬错");
        assert!(ids.contains(&"dub_invalid_audio_mode"), "forced 须 L3 硬错");
        let bad = r.conflicts.iter().find(|c| c["id"] == "dub_invalid_audio_mode").unwrap();
        assert_eq!(bad["fix_patch"]["audio_mode"], json!("generate"));
    }

    #[test]
    fn dub_mutex_with_latent_upscaler() {
        let p = json!({"video_submode": "dub", "dub_video": "in.mp4", "latent_upscaler": "split"});
        let r = compile_with_caps("tela.exe", TaskKind::Video, &p, std::path::Path::new("o.mp4"), 1, 0, &caps_all()).unwrap();
        let c = r.conflicts.iter().find(|c| c["id"] == "dub_video_mod_mutex").expect("须拦截互斥");
        assert_eq!(c["layer"], "L3");
        assert_eq!(c["fix_patch"]["latent_upscaler"], json!("off"));
    }

    #[test]
    fn extend_flag_exact_syntax() {
        let p = json!({
            "video_submode": "extend", "extend_clip": "tail.mp4", "extend_frames": 90,
            "extend_at": 5, "extend_no_audio": true, "extend_soft": false
        });
        let r = compile_with_caps("tela.exe", TaskKind::Video, &p, std::path::Path::new("o.mp4"), 1, 0, &caps_all()).unwrap();
        let i = arg_pos(&r.argv, "--extend").expect("--extend 必须出现");
        assert_eq!(r.argv[i + 1], "tail.mp4:90:at=5:no-audio");
        assert!(!r.conflicts.iter().any(|c| c["id"] == "extend_dub_mutex"));
    }

    #[test]
    fn extend_anchor_and_latent_clip_upstream_main() {
        let mut c = caps_all();
        c.extend_anchor = true;
        let p = json!({
            "video_submode": "extend", "extend_clip": "clip.safetensors", "extend_frames": 90,
            "extend_at": 5, "extend_anchor": "tail", "extend_no_audio": true
        });
        let r = compile_with_caps("tela.exe", TaskKind::Video, &p, std::path::Path::new("o.mp4"), 1, 0, &c).unwrap();
        let i = arg_pos(&r.argv, "--extend").expect("--extend");
        assert_eq!(r.argv[i + 1], "clip.safetensors:90:at=5:tail:no-audio");
        assert!(r.conflicts.is_empty(), "new engine + latent clip + anchor should pass: {:?}", r.conflicts);
        // Auto anchor keeps the legacy spec byte-identical.
        let p_auto = json!({"video_submode": "extend", "extend_clip": "clip.mp4", "extend_at": 0, "extend_anchor": "auto"});
        let r_auto = compile_with_caps("tela.exe", TaskKind::Video, &p_auto, std::path::Path::new("o.mp4"), 1, 0, &c).unwrap();
        let ia = arg_pos(&r_auto.argv, "--extend").unwrap();
        assert_eq!(r_auto.argv[ia + 1], "clip.mp4:at=0");
        // Old engine: latent clips and explicit anchors are rejected with hard conflicts.
        let r_old = compile_with_caps("tela.exe", TaskKind::Video, &p, std::path::Path::new("o.mp4"), 1, 0, &caps_all()).unwrap();
        let ids: Vec<&str> = r_old.conflicts.iter().map(|c| c["id"].as_str().unwrap_or("")).collect();
        assert!(ids.contains(&"extend_latent_requires_newer_engine"));
        assert!(ids.contains(&"extend_anchor_requires_newer_engine"));
        let p_old_anchor = json!({"video_submode": "extend", "extend_clip": "clip.mp4", "extend_anchor": "head"});
        let r_old2 = compile_with_caps("tela.exe", TaskKind::Video, &p_old_anchor, std::path::Path::new("o.mp4"), 1, 0, &caps_all()).unwrap();
        assert!(r_old2.conflicts.iter().any(|c| c["id"] == "extend_anchor_requires_newer_engine"));
        assert!(!r_old2.argv.iter().any(|a| a.contains(":head")));
    }

    #[test]
    fn prefix_noise_aug_upstream_main() {
        let mut c = caps_all();
        c.prefix_noise = true;
        let r = compile_with_caps("tela.exe", TaskKind::Video, &json!({"prefix_noise_aug": 0.08}), std::path::Path::new("o.mp4"), 1, 0, &c).unwrap();
        let i = arg_pos(&r.argv, "--prefix-noise-aug").expect("--prefix-noise-aug");
        assert_eq!(r.argv[i + 1], "0.08");
        assert!(r.conflicts.is_empty());
        // 0 / empty disables the flag.
        let r0 = compile_with_caps("tela.exe", TaskKind::Video, &json!({"prefix_noise_aug": 0}), std::path::Path::new("o.mp4"), 1, 0, &c).unwrap();
        assert!(arg_pos(&r0.argv, "--prefix-noise-aug").is_none());
        // Out of range / non-finite.
        for bad in [json!(0.6), json!(-0.1), json!("nan")] {
            let rb = compile_with_caps("tela.exe", TaskKind::Video, &json!({"prefix_noise_aug": bad}), std::path::Path::new("o.mp4"), 1, 0, &c).unwrap();
            assert!(rb.conflicts.iter().any(|c| c["id"] == "prefix_noise_aug_range"), "{:?}", rb.conflicts);
            assert!(arg_pos(&rb.argv, "--prefix-noise-aug").is_none());
        }
        // Hard mutex with dub/canvas/mask/facefix.
        let p_dub = json!({"video_submode": "dub", "dub_video": "in.mp4", "audio_mode": "generate", "prefix_noise_aug": 0.1});
        let rd = compile_with_caps("tela.exe", TaskKind::Video, &p_dub, std::path::Path::new("o.mp4"), 1, 0, &c).unwrap();
        assert!(rd.conflicts.iter().any(|c| c["id"] == "prefix_noise_aug_mod_mutex"));
        let p_alias = json!({"prefix_noise_aug": 0.1, "canvas": "c.png"});
        let ra = compile_with_caps("tela.exe", TaskKind::Video, &p_alias, std::path::Path::new("o.mp4"), 1, 0, &c).unwrap();
        assert!(ra.conflicts.iter().any(|c| c["id"] == "prefix_noise_aug_mod_mutex"));
        // Old engine rejected.
        let ro = compile_with_caps("tela.exe", TaskKind::Video, &json!({"prefix_noise_aug": 0.1}), std::path::Path::new("o.mp4"), 1, 0, &caps_all()).unwrap();
        assert!(ro.conflicts.iter().any(|c| c["id"] == "prefix_noise_aug_requires_newer_engine"));
        // Extend + pin/warmup is the intended combination.
        let p_ok = json!({"video_submode": "extend", "extend_clip": "clip.mp4", "prefix_noise_aug": 0.1, "window_blend": "pin"});
        let rok = compile_with_caps("tela.exe", TaskKind::Video, &p_ok, std::path::Path::new("o.mp4"), 1, 0, &c).unwrap();
        assert!(!rok.conflicts.iter().any(|c| c["id"] == "prefix_noise_aug_mod_mutex"));
        assert!(arg_pos(&rok.argv, "--prefix-noise-aug").is_some());
    }

    fn caps_061() -> crate::hw::TelaCaps {
        crate::hw::TelaCaps {
            tela_version: "0.6.1".into(),
            residency: true, one_shot: true, latent_spark_warmup: true,
            ..caps_all()
        }
    }

    fn caps_062() -> crate::hw::TelaCaps {
        crate::hw::TelaCaps { tela_version: "0.6.2".into(), ..caps_061() }
    }

    fn caps_lora_gating() -> crate::hw::TelaCaps {
        crate::hw::TelaCaps { lora_gating: true, ..caps_062() }
    }

    fn caps_063() -> crate::hw::TelaCaps {
        caps_lora_gating()
    }

    fn caps_064() -> crate::hw::TelaCaps {
        crate::hw::TelaCaps { unipc_sampler: true, ..caps_063() }
    }

    #[test]
    fn v062_render_cli_matches_v061_and_never_emits_serve_only_flags() {
        // tela v0.6.2 adds no render flags; serve v2 flags are serve-only and must never leak into render argv.
        let p = json!({
            "prompt": "x", "seconds": 5, "residency": "park", "one_shot": "on",
            "step_cache": "liteca", "spectral": "speed:0.1"
        });
        let a = compile_with_caps("tela.exe", TaskKind::Video, &p, std::path::Path::new("o.mp4"), 1, 0, &caps_061()).unwrap();
        let b = compile_with_caps("tela.exe", TaskKind::Video, &p, std::path::Path::new("o.mp4"), 1, 0, &caps_062()).unwrap();
        assert!(a.conflicts.is_empty(), "{:?}", a.conflicts);
        assert!(b.conflicts.is_empty(), "{:?}", b.conflicts);
        assert_eq!(b.argv, a.argv, "0.6.2 渲染命令行应与 0.6.1 完全一致");
        for flag in ["--max-connections", "--reactor-shards", "--parse-threads", "--io-threads", "--drain-timeout-s"] {
            assert!(!b.argv.iter().any(|x| x == flag), "serve-only flag 不应出现在 render argv: {}", flag);
        }
    }

    #[test]
    fn v064_unipc_sampler_contract_and_spectral_combo() {
        // tela v0.6.4 新增第 11 个采样器 unipc：普通渲染与 --spectral 组合都必须放行并原样输出。
        let p = json!({"prompt": "fox", "sampler": "unipc", "steps": 20});
        let r = compile_with_caps("tela.exe", TaskKind::Video, &p, std::path::Path::new("o.mp4"), 1, 0, &caps_064()).unwrap();
        assert_eq!(arg_val(&r, "--sampler"), Some("unipc"), "argv 应输出 --sampler unipc: {:?}", r.argv);
        assert!(r.conflicts.is_empty(), "unipc 不应触发冲突: {:?}", r.conflicts);
        let ps = json!({"prompt": "fox", "sampler": "unipc", "spectral": "on"});
        let rs = compile_with_caps("tela.exe", TaskKind::Video, &ps, std::path::Path::new("o.mp4"), 1, 0, &caps_064()).unwrap();
        assert_eq!(arg_val(&rs, "--sampler"), Some("unipc"));
        assert_eq!(arg_val(&rs, "--spectral"), Some("on"));
        assert!(!rs.conflicts.iter().any(|c| c["id"] == "spectral_invalid_sampler"), "unipc 在 spectral 允许列表内: {:?}", rs.conflicts);
        // 多步 SDE 仍被 spectral 拒绝（unipc 放行不得放宽既有互斥）。
        let bad = json!({"prompt": "fox", "sampler": "unipc_sde", "spectral": "on"});
        let rb = compile_with_caps("tela.exe", TaskKind::Video, &bad, std::path::Path::new("o.mp4"), 1, 0, &caps_064()).unwrap();
        assert!(rb.conflicts.iter().any(|c| c["id"] == "spectral_invalid_sampler"), "仅精确匹配 unipc: {:?}", rb.conflicts);
        // 0.6.4 新增的 --preview-out 仅作“附加 CLI 参数”经白名单透传，GUI 不自动拼装（实时预览走 HUD）；
        // 与 0.6.3 的既有参数 argv 保持一致。
        let p_common = json!({"prompt": "x", "seconds": 5, "residency": "park", "one_shot": "on", "step_cache": "liteca", "spectral": "speed:0.1"});
        let a = compile_with_caps("tela.exe", TaskKind::Video, &p_common, std::path::Path::new("o.mp4"), 1, 0, &caps_063()).unwrap();
        let b = compile_with_caps("tela.exe", TaskKind::Video, &p_common, std::path::Path::new("o.mp4"), 1, 0, &caps_064()).unwrap();
        assert_eq!(b.argv, a.argv, "0.6.4 对既有参数渲染命令行不应变化");
        assert!(b.conflicts.is_empty(), "{:?}", b.conflicts);
    }

    #[test]
    fn residency_and_one_shot_v061_cli_contract() {
        let c = caps_061();
        let r = compile_with_caps("tela.exe", TaskKind::Video, &json!({"residency": "park", "one_shot": "off"}), std::path::Path::new("o.mp4"), 1, 0, &c).unwrap();
        assert_eq!(arg_val(&r, "--residency"), Some("park"), "--residency 是 text option，后随独立值");
        assert!(r.argv.iter().any(|a| a == "--one-shot=off"), "flag option 的值必须用等号形式传递: {:?}", r.argv);
        assert!(!r.argv.iter().any(|a| a == "--one-shot"), "不得输出裸 --one-shot + 独立值");
        assert!(!r.argv.iter().any(|a| a == "off"), "off 不得成为游离 token");
        assert!(r.conflicts.is_empty(), "{:?}", r.conflicts);
        let r2 = compile_with_caps("tela.exe", TaskKind::Video, &json!({"residency": "keep", "one_shot": "on"}), std::path::Path::new("o.mp4"), 1, 0, &c).unwrap();
        assert_eq!(arg_val(&r2, "--residency"), Some("keep"));
        assert!(r2.argv.iter().any(|a| a == "--one-shot=on"));
        assert!(r2.conflicts.is_empty());
        // auto / empty → 不输出任何新参数。
        for p in [json!({}), json!({"residency": "auto", "one_shot": "auto"}), json!({"residency": "", "one_shot": ""})] {
            let ra = compile_with_caps("tela.exe", TaskKind::Video, &p, std::path::Path::new("o.mp4"), 1, 0, &c).unwrap();
            assert!(!ra.argv.iter().any(|a| a.starts_with("--residency") || a.starts_with("--one-shot")), "{:?}", ra.argv);
            assert!(ra.conflicts.is_empty(), "{:?}", ra.conflicts);
        }
        // 非法值：硬错 + fix_patch auto，且不输出参数。
        let rb = compile_with_caps("tela.exe", TaskKind::Video, &json!({"residency": "ramdisk", "one_shot": "maybe"}), std::path::Path::new("o.mp4"), 1, 0, &c).unwrap();
        let bad_res = rb.conflicts.iter().find(|x| x["id"] == "invalid_residency").expect("invalid_residency");
        assert_eq!(bad_res["fix_patch"]["residency"], "auto");
        let bad_os = rb.conflicts.iter().find(|x| x["id"] == "invalid_one_shot").expect("invalid_one_shot");
        assert_eq!(bad_os["fix_patch"]["one_shot"], "auto");
        assert!(!rb.argv.iter().any(|a| a.starts_with("--residency") || a.starts_with("--one-shot")));
        // 旧引擎（0.5.26 能力）：硬错并给 fix_patch，不静默输出。
        let ro = compile_with_caps("tela.exe", TaskKind::Video, &json!({"residency": "park", "one_shot": "on"}), std::path::Path::new("o.mp4"), 1, 0, &caps_all()).unwrap();
        let ids: Vec<&str> = ro.conflicts.iter().map(|x| x["id"].as_str().unwrap_or("")).collect();
        assert!(ids.contains(&"residency_requires_tela_060"), "{:?}", ids);
        assert!(ids.contains(&"one_shot_requires_tela_060"), "{:?}", ids);
        let fr = ro.conflicts.iter().find(|x| x["id"] == "residency_requires_tela_060").unwrap();
        assert_eq!(fr["fix_patch"]["residency"], "auto");
        let fo = ro.conflicts.iter().find(|x| x["id"] == "one_shot_requires_tela_060").unwrap();
        assert_eq!(fo["fix_patch"]["one_shot"], "auto");
        assert!(!ro.argv.iter().any(|a| a.starts_with("--residency") || a.starts_with("--one-shot")));
        // auto 在旧引擎上不报错。
        let rao = compile_with_caps("tela.exe", TaskKind::Video, &json!({"residency": "auto", "one_shot": "auto"}), std::path::Path::new("o.mp4"), 1, 0, &caps_all()).unwrap();
        assert!(rao.conflicts.is_empty());
    }

    #[test]
    fn latent_upscaler_spark_warmup_v060() {
        let scan = json!({"available_latent_upscalers": [{
            "filename": "h3_upscaler_lms_v0.1.safetensors", "variant": "lms_v01", "installed": true
        }]});
        let base = |extra: Value| {
            let mut p = json!({
                "prompt": "x", "lora": "none", "aspect": "16:9", "mp": "0.5", "seconds": 5,
                "latent_upscaler": "lms_v01", "latent_upscaler_denoise": 0.45,
                "latent_upscaler_scale": 2, "latent_upscaler_size": "", "_scan": scan.clone()
            });
            for (k, v) in extra.as_object().unwrap() { p[k] = v.clone(); }
            p
        };
        let c = caps_061();
        // refine 合法值：追加在 denoise 之后；0 也必须显式输出。
        let r = compile_with_caps("tela.exe", TaskKind::Video, &base(json!({"latent_upscaler_mode": "refine", "latent_upscaler_spark_warmup": "0.25"})), std::path::Path::new("o.mp4"), 1, 0, &c).unwrap();
        assert_eq!(arg_val(&r, "--latent-upscaler"), Some("h3_upscaler_lms_v0.1.safetensors:denoise=0.45:spark-warmup=0.25"));
        assert!(r.conflicts.is_empty(), "{:?}", r.conflicts);
        let r0 = compile_with_caps("tela.exe", TaskKind::Video, &base(json!({"latent_upscaler_mode": "refine", "latent_upscaler_spark_warmup": 0})), std::path::Path::new("o.mp4"), 1, 0, &c).unwrap();
        assert_eq!(arg_val(&r0, "--latent-upscaler"), Some("h3_upscaler_lms_v0.1.safetensors:denoise=0.45:spark-warmup=0"));
        // auto / 留空 → 不输出修饰符。
        for empty in [json!(""), json!("auto"), Value::Null] {
            let re = compile_with_caps("tela.exe", TaskKind::Video, &base(json!({"latent_upscaler_mode": "refine", "latent_upscaler_spark_warmup": empty})), std::path::Path::new("o.mp4"), 1, 0, &c).unwrap();
            let spec = arg_val(&re, "--latent-upscaler").unwrap_or("");
            assert!(!spec.contains("spark-warmup"), "spec={spec}");
            assert!(re.conflicts.is_empty());
        }
        // 非法值：硬错、fix_patch 清空、不输出修饰符（但保留合法 latent spec）。
        for bad in [json!("1.2"), json!("-0.1"), json!("nan"), json!("abc")] {
            let rb = compile_with_caps("tela.exe", TaskKind::Video, &base(json!({"latent_upscaler_mode": "refine", "latent_upscaler_spark_warmup": bad})), std::path::Path::new("o.mp4"), 1, 0, &c).unwrap();
            let cf = rb.conflicts.iter().find(|x| x["id"] == "latent_upscaler_invalid_spark_warmup").expect("invalid spark warmup conflict");
            assert_eq!(cf["fix_patch"]["latent_upscaler_spark_warmup"], "");
            let spec = arg_val(&rb, "--latent-upscaler").unwrap_or("");
            assert!(!spec.contains("spark-warmup"), "bad={bad} spec={spec}");
        }
        // upscale_only：上游明确拒绝 override（没有二段 pass）。
        let ru = compile_with_caps("tela.exe", TaskKind::Video, &base(json!({"latent_upscaler_mode": "upscale_only", "latent_upscaler_spark_warmup": "0.3"})), std::path::Path::new("o.mp4"), 1, 0, &c).unwrap();
        assert!(ru.conflicts.iter().any(|x| x["id"] == "latent_upscaler_spark_warmup_upscale_only"), "{:?}", ru.conflicts);
        let su = arg_val(&ru, "--latent-upscaler").unwrap_or("");
        assert!(!su.contains("spark-warmup"), "spec={su}");
        // 旧引擎：硬错、fix_patch 清空、不输出修饰符。
        let ro = compile_with_caps("tela.exe", TaskKind::Video, &base(json!({"latent_upscaler_mode": "refine", "latent_upscaler_spark_warmup": "0.25"})), std::path::Path::new("o.mp4"), 1, 0, &caps_all()).unwrap();
        assert!(ro.conflicts.iter().any(|x| x["id"] == "latent_upscaler_spark_warmup_requires_tela_060"), "{:?}", ro.conflicts);
        let so = arg_val(&ro, "--latent-upscaler").unwrap_or("");
        assert!(!so.contains("spark-warmup"), "spec={so}");
    }

    #[test]
    fn extra_args_v061_whitelist_and_destructive_reset_exclusion() {
        assert!(is_allowed_extra("--residency"));
        assert!(is_allowed_extra("--residency=park"));
        assert!(is_allowed_extra("--residency=auto"));
        assert!(is_allowed_extra("--residency=keep"));
        assert!(!is_allowed_extra("--residency=ramdisk"));
        assert!(!is_allowed_extra("--one-shot"), "裸 --one-shot 后跟 off 会被引擎当成位置参数，只放行 =on|=off");
        assert!(is_allowed_extra("--one-shot=on"));
        assert!(is_allowed_extra("--one-shot=off"));
        assert!(!is_allowed_extra("--one-shot=maybe"));
        assert!(is_allowed_extra("--prompt-refs"));
        assert!(is_allowed_extra("--prompt-refs=none"));
        assert!(!is_allowed_extra("--reset"), "--reset 会清空前面所有参数，绝不能透传");
        // 白名单 token 编译：--one-shot off（错误写法）会被拒绝；正确写法保留。
        let p_ok = json!({"extra_args": "--residency park --one-shot=off --prompt-refs none --reset"});
        let r = compile_with_caps("tela.exe", TaskKind::Video, &p_ok, std::path::Path::new("o.mp4"), 1, 0, &caps_061()).unwrap();
        assert_eq!(arg_val(&r, "--residency"), Some("park"));
        assert!(r.argv.iter().any(|a| a == "--one-shot=off"));
        assert_eq!(arg_val(&r, "--prompt-refs"), Some("none"));
        assert!(!r.argv.iter().any(|a| a == "--reset"));
        // R11-04: 错误写法 `--one-shot off` 规范化为单 token `--one-shot=off`，不把 off 变成位置参数，也不静默丢弃语义。
        let p_split = json!({"extra_args": "--one-shot off"});
        let rs = compile_with_caps("tela.exe", TaskKind::Video, &p_split, std::path::Path::new("o.mp4"), 1, 0, &caps_061()).unwrap();
        assert!(!rs.argv.iter().any(|a| a == "off"), "{:?}", rs.argv);
        assert!(!rs.argv.iter().any(|a| a == "--one-shot"));
        assert!(rs.argv.iter().any(|a| a == "--one-shot=off"), "{:?}", rs.argv);
        let p_on = json!({"extra_args": "--one-shot on"});
        let ron = compile_with_caps("tela.exe", TaskKind::Video, &p_on, std::path::Path::new("o.mp4"), 1, 0, &caps_061()).unwrap();
        assert!(ron.argv.iter().any(|a| a == "--one-shot=on"), "{:?}", ron.argv);
        let p_auto = json!({"extra_args": "--one-shot auto"});
        let rauto = compile_with_caps("tela.exe", TaskKind::Video, &p_auto, std::path::Path::new("o.mp4"), 1, 0, &caps_061()).unwrap();
        assert!(!rauto.argv.iter().any(|a| a.starts_with("--one-shot")), "{:?}", rauto.argv);
        assert_eq!(rauto.argv.iter().filter(|a| *a == "auto").count(), 2, "仅默认 --cuda-graph auto / --qkv-chunk auto 合法，extra 中的 auto 须被吞掉：{:?}", rauto.argv);
    }

    #[test]
    fn dwd_adapter_emits_dwd_flag_for_video_only() {
        let p = json!({"prompt": "x", "dwd_adapter": "pi_h3_1_5_4step_dwd_adapter_int8_convrot.safetensors"});
        let r = compile_with_caps("tela.exe", TaskKind::Video, &p, std::path::Path::new("o.mp4"), 1, 0, &caps_061()).unwrap();
        assert!(r.conflicts.is_empty(), "{:?}", r.conflicts);
        assert_eq!(arg_val(&r, "--dwd-adapter"), Some("pi_h3_1_5_4step_dwd_adapter_int8_convrot.safetensors"));
        for off in ["", "auto", "off", "none"] {
            let ro = compile_with_caps("tela.exe", TaskKind::Video, &json!({"prompt": "x", "dwd_adapter": off}), std::path::Path::new("o.mp4"), 1, 0, &caps_061()).unwrap();
            assert!(!ro.argv.iter().any(|a| a == "--dwd-adapter"), "dwd_adapter={off:?} 不应输出: {:?}", ro.argv);
        }
        // DWD 与 --dub 互斥冲突仍提供一键修复补丁。
        let mutex = compile_with_caps(
            "tela.exe", TaskKind::Video,
            &json!({"prompt": "x", "video_submode": "dub", "dub_video": "in.mp4", "audio_mode": "generate", "dwd_adapter": "dwd.safetensors"}),
            std::path::Path::new("o.mp4"), 1, 0, &caps_061(),
        ).unwrap();
        let c = mutex.conflicts.iter().find(|c| c["id"] == "dub_video_mod_mutex").expect("dub_video_mod_mutex");
        assert_eq!(c["fix_patch"]["dwd_adapter"], "");
        assert!(is_allowed_extra("--dwd-adapter"));
    }

    #[test]
    fn lora_sigma_blocks_emit_gated_specs_on_supported_engine() {
        let p = json!({
            "prompt": "x", "checkpoint": "model_bf16.safetensors",
            "extra_loras": [
                {"file": "style.safetensors", "strength": 0.8, "mode": "branch", "sigma": "0.76 .. 1.0", "blocks": "0..41, 5"},
                {"file": "a.safetensors", "strength": 0.3, "mode": "auto", "sigma": "0..0.75", "blocks": "0,5..12"},
                {"file": "b.safetensors", "strength": 1.0, "mode": "auto", "blocks": "0..41"},
                {"file": "c.safetensors", "strength": 1.0, "mode": "fold", "blocks": "0..41"}
            ]
        });
        let r = compile_with_caps("tela.exe", TaskKind::Video, &p, std::path::Path::new("o.mp4"), 1, 0, &caps_lora_gating()).unwrap();
        assert!(r.conflicts.is_empty(), "{:?}", r.conflicts);
        let loras: Vec<&str> = r.argv.windows(2).filter(|w| w[0] == "--lora").map(|w| w[1].as_str()).collect();
        assert_eq!(loras, vec![
            "style.safetensors:0.8:branch:sigma=0.76..1:blocks=0..41,5",
            "a.safetensors:0.3:branch:sigma=0..0.75:blocks=0,5..12",
            "b.safetensors:1:blocks=0..41",
            "c.safetensors:1:fold:blocks=0..41",
        ]);
        // 预量化低比特底座强制 branch：即使 UI 选 fold，sigma 仍合法并输出 branch 门控。
        let low = compile_with_caps(
            "tela.exe", TaskKind::Video,
            &json!({"prompt": "x", "checkpoint": "model_nvfp4.safetensors", "extra_loras": [{"file": "s.safetensors", "strength": 0.7, "mode": "fold", "sigma": "0.5..1.0"}]}),
            std::path::Path::new("o.mp4"), 1, 0, &caps_lora_gating(),
        ).unwrap();
        assert!(low.conflicts.is_empty(), "{:?}", low.conflicts);
        assert_eq!(arg_val(&low, "--lora"), Some("s.safetensors:0.7:branch:sigma=0.5..1"));
    }

    #[test]
    fn lora_sigma_blocks_validate_and_gate_capability() {
        // 旧引擎（v0.6.2 release，无 lora_gating 能力位）：硬冲突 + 一键清除门控，argv 退回无门控 spec。
        let old = compile_with_caps(
            "tela.exe", TaskKind::Video,
            &json!({"prompt": "x", "extra_loras": [{"file": "style.safetensors", "strength": 0.8, "mode": "branch", "sigma": "0.76..1.0", "blocks": "0..41"}]}),
            std::path::Path::new("o.mp4"), 1, 0, &caps_062(),
        ).unwrap();
        let uc = old.conflicts.iter().find(|c| c["id"] == "extra_lora_gating_unsupported_0").expect("unsupported conflict");
        assert_eq!(uc["hard"], true);
        assert_eq!(uc["layer"], "L3");
        assert_eq!(arg_val(&old, "--lora"), Some("style.safetensors:0.8:branch"));
        assert!(old.argv.iter().all(|a| !a.contains("sigma=") && !a.contains("blocks=")));
        assert_eq!(uc["fix_patch"]["extra_loras"][0]["file"], "style.safetensors");
        assert!(uc["fix_patch"]["extra_loras"][0].get("sigma").is_none());
        assert!(uc["fix_patch"]["extra_loras"][0].get("blocks").is_none());

        // 新引擎支持的语法边界：7 组非法门控均被判无效并提供逐项 fix_patch。
        let bad = json!({
            "prompt": "x",
            "extra_loras": [
                {"file": "d.safetensors", "strength": 1.0, "mode": "branch", "sigma": "0.9..0.2"},
                {"file": "e.safetensors", "strength": 1.0, "mode": "branch", "sigma": "0.5"},
                {"file": "f.safetensors", "strength": 1.0, "mode": "branch", "blocks": "256"},
                {"file": "g.safetensors", "strength": 1.0, "mode": "fold", "sigma": "0..0.5"},
                {"file": "h.safetensors", "strength": 1.0, "mode": "ref", "blocks": "0..1"},
                {"file": "i.safetensors", "strength": 1.0, "mode": "branch", "sigma": "1.2..1.5"},
                {"file": "j.safetensors", "strength": 1.0, "mode": "branch", "blocks": "5..2"},
                {"file": "k.safetensors", "strength": 1.0, "mode": "branch", "sigma": 0.5},
                {"file": "l.safetensors", "strength": 1.0, "mode": "branch", "blocks": true}
            ]
        });
        let r = compile_with_caps("tela.exe", TaskKind::Video, &bad, std::path::Path::new("o.mp4"), 1, 0, &caps_lora_gating()).unwrap();
        for idx in 0..9 {
            let id = format!("extra_lora_gating_invalid_{}", idx);
            let c = r.conflicts.iter().find(|c| c["id"] == id).unwrap_or_else(|| panic!("missing {id}: {:?}", r.conflicts));
            assert_eq!(c["hard"], true);
            let fixed = &c["fix_patch"]["extra_loras"][idx];
            assert!(fixed.get("sigma").is_none() && fixed.get("blocks").is_none(), "fix_patch {idx} 未清门控: {fixed}");
        }
        let loras: Vec<&str> = r.argv.windows(2).filter(|w| w[0] == "--lora").map(|w| w[1].as_str()).collect();
        assert_eq!(loras, vec![
            "d.safetensors:1:branch", "e.safetensors:1:branch", "f.safetensors:1:branch",
            "g.safetensors:1:fold", "h.safetensors:1:ref", "i.safetensors:1:branch", "j.safetensors:1:branch",
            "k.safetensors:1:branch", "l.safetensors:1:branch",
        ]);
    }

    #[test]
    fn lora_gating_spec_normalization_is_canonical() {
        assert_eq!(normalize_lora_sigma(" 0.76 .. 1.0 ").unwrap(), "0.76..1");
        assert_eq!(normalize_lora_sigma("+0.50..1.0").unwrap(), "0.5..1");
        assert_eq!(normalize_lora_sigma("-0..0.25").unwrap(), "0..0.25");
        assert_eq!(normalize_lora_sigma("0.5..0.5").unwrap(), "0.5..0.5");
        assert!(normalize_lora_sigma("1e-1..1").is_ok());
        for bad in ["0.5", "0.2..0.1", "-0.1..1", "0..1.1", "0...1", "..1", "0..", "NaN..1", "inf..1"] {
            assert!(normalize_lora_sigma(bad).is_err(), "sigma {bad:?} 应被拒");
        }
        assert_eq!(normalize_lora_blocks(" 01 , +5 .. 12 ").unwrap(), "1,5..12");
        assert!(normalize_lora_blocks("0,255").is_ok());
        assert!(normalize_lora_blocks("0..255").is_ok());
        assert_eq!(normalize_lora_blocks("   ").unwrap(), "");
        for bad in [",", "0,", "0,,1", "0..", "..5", "1...3", "-1", "256", "10..5"] {
            assert!(normalize_lora_blocks(bad).is_err(), "blocks {bad:?} 应被拒");
        }
    }

    #[test]
    fn extra_args_allow_decode_and_prefix_noise() {
        assert!(is_allowed_extra("--prefix-noise-aug"));
        assert!(is_allowed_extra("--decode=off"));
        assert!(is_allowed_extra("--decode=on"));
        assert!(is_allowed_extra("--decode"));
        assert!(!is_allowed_extra("--decode=maybe"));
        assert!(!is_allowed_extra("--prefix-noise-aug=0.1"));
    }

    #[test]
    fn extend_hard_mask_mutex_unless_soft() {
        let p = json!({"video_submode": "extend", "extend_clip": "tail.mp4", "latent_upscaler": "split"});
        let r = compile_with_caps("tela.exe", TaskKind::Video, &p, std::path::Path::new("o.mp4"), 1, 0, &caps_all()).unwrap();
        let c = r.conflicts.iter().find(|c| c["id"] == "extend_hard_mask_mutex").expect("硬掩码须拦截");
        assert_eq!(c["fix_patch"]["extend_soft"], json!(true));
        let p2 = json!({"video_submode": "extend", "extend_clip": "tail.mp4", "latent_upscaler": "split", "extend_soft": true});
        let r2 = compile_with_caps("tela.exe", TaskKind::Video, &p2, std::path::Path::new("o.mp4"), 1, 0, &caps_all()).unwrap();
        assert!(!r2.conflicts.iter().any(|c| c["id"] == "extend_hard_mask_mutex"));
        // R8-02: canvas_path is the canonical frontend/MCP key; alias must trigger the mutex too.
        let p_alias = json!({"video_submode": "extend", "extend_clip": "tail.mp4", "canvas_path": "c.png"});
        let ra = compile_with_caps("tela.exe", TaskKind::Video, &p_alias, std::path::Path::new("o.mp4"), 1, 0, &caps_all()).unwrap();
        assert!(ra.conflicts.iter().any(|c| c["id"] == "extend_hard_mask_mutex"), "{:?}", ra.conflicts);
    }

    #[test]
    fn r8_extend_dub_fix_patches_also_leave_submode() {
        let r = compile_with_caps("tela.exe", TaskKind::Video, &json!({"video_submode": "dub", "dub_video": "in.mp4"}), std::path::Path::new("o.mp4"), 1, 0, &caps_none()).unwrap();
        let d = r.conflicts.iter().find(|c| c["id"] == "dub_requires_tela_0521").unwrap();
        assert_eq!(d["fix_patch"]["video_submode"], "standard");
        assert_eq!(d["fix_patch"]["dub_video"], "");
        let e = compile_with_caps("tela.exe", TaskKind::Video, &json!({"video_submode": "extend", "extend_clip": "in.mp4"}), std::path::Path::new("o.mp4"), 1, 0, &caps_none()).unwrap();
        let x = e.conflicts.iter().find(|c| c["id"] == "extend_requires_tela_0521").unwrap();
        assert_eq!(x["fix_patch"]["video_submode"], "standard");
        assert_eq!(x["fix_patch"]["extend_clip"], "");
        // After applying the patch, extend/dub must be completely inactive (no follow-up missing-clip conflict).
        let after = json!({"video_submode": "standard", "extend_clip": "", "dub_video": ""});
        let r2 = compile_with_caps("tela.exe", TaskKind::Video, &after, std::path::Path::new("o.mp4"), 1, 0, &caps_none()).unwrap();
        assert!(!r2.conflicts.iter().any(|c| c["id"].as_str().unwrap_or("").starts_with("extend_") || c["id"].as_str().unwrap_or("").starts_with("dub_")));
    }

    #[test]
    fn guidance_slg_flags_and_l3_cfg_window_mutex() {
        let p = json!({"guidance": "7.5", "slg": "3.0", "cfg": 1.0, "window_beats": "0,4,8"});
        let r = compile_with_caps("tela.exe", TaskKind::Video, &p, std::path::Path::new("o.mp4"), 1, 0, &caps_all()).unwrap();
        let gi = arg_pos(&r.argv, "--guidance").expect("--guidance");
        assert_eq!(r.argv[gi + 1], "7.5");
        let si = arg_pos(&r.argv, "--slg").expect("--slg");
        assert_eq!(r.argv[si + 1], "3.0");
        let ids: Vec<&str> = r.conflicts.iter().map(|c| c["id"].as_str().unwrap_or("")).collect();
        assert!(ids.contains(&"guidance_requires_cfg_gt1"), "CFG<=1 须拦截");
        assert!(ids.contains(&"guidance_window_mutex"), "分窗须拦截");
    }

    #[test]
    fn guidance_slg_off_words_emit_no_flag() {
        let p = json!({"guidance": "off", "slg": "none"});
        let r = compile_with_caps("tela.exe", TaskKind::Video, &p, std::path::Path::new("o.mp4"), 1, 0, &caps_all()).unwrap();
        assert!(arg_pos(&r.argv, "--guidance").is_none(), "off 不发 --guidance");
        assert!(arg_pos(&r.argv, "--slg").is_none(), "none 不发 --slg");
    }

    #[test]
    fn l1_hard_error_when_caps_missing() {
        let p = json!({"guidance": "7.5", "slg": "3.0", "cfg": 5.0});
        let r = compile_with_caps("tela.exe", TaskKind::Video, &p, std::path::Path::new("o.mp4"), 1, 0, &caps_none()).unwrap();
        for id in ["guidance_requires_tela_0521", "slg_requires_tela_0521"] {
            let c = r.conflicts.iter().find(|c| c["id"] == id).expect(id);
            assert_eq!(c["layer"], "L1");
            assert_eq!(c["severity"], "error");
            assert_eq!(c["hard"], true);
            assert!(c.get("fix_patch").is_some(), "须带 fix_patch");
        }
    }

    #[test]
    fn l2_warn_downgrade_for_residency_metadata() {
        let p = json!({"refiner_residency": "host", "metadata_mode": "sidecar"});
        let r = compile_with_caps("tela.exe", TaskKind::Video, &p, std::path::Path::new("o.mp4"), 1, 0, &caps_none()).unwrap();
        assert!(arg_pos(&r.argv, "--refiner-residency").is_none());
        assert!(arg_pos(&r.argv, "--metadata").is_none());
        for id in ["refiner_residency_requires_0521", "metadata_mode_requires_0521"] {
            let c = r.conflicts.iter().find(|c| c["id"] == id).expect(id);
            assert_eq!(c["layer"], "L2");
            assert_eq!(c["severity"], "warn");
            assert_eq!(c["hard"], false);
        }
    }

    #[test]
    fn residency_metadata_flags_with_caps() {
        let p = json!({"refiner_residency": "host", "metadata_mode": "none"});
        let r = compile_with_caps("tela.exe", TaskKind::Video, &p, std::path::Path::new("o.mp4"), 1, 0, &caps_all()).unwrap();
        let i = arg_pos(&r.argv, "--refiner-residency").expect("--refiner-residency");
        assert_eq!(r.argv[i + 1], "host");
        let j = arg_pos(&r.argv, "--metadata").expect("--metadata");
        assert_eq!(r.argv[j + 1], "none");
    }

    #[test]
    fn extra_whitelist_accepts_new_flags() {
        for f in ["--dub", "--extend", "--guidance", "--slg", "--refiner-residency", "--metadata", "--from"] {
            assert!(is_allowed_extra(f), "{} 须在白名单", f);
        }
        assert!(!is_allowed_extra("--evil-flag"));
    }

    #[test]
    fn extra_args_allow_v064_preview_out_and_scale() {
        assert!(is_allowed_extra("--preview-out"));
        assert!(is_allowed_extra("--preview-out=C:/tmp/preview.mp4"));
        assert!(!is_allowed_extra("--preview-out="), "空路径不得放行");
        assert!(!is_allowed_extra("--preview-out=-x.mp4"), "以 - 开头的取值不得放行");
        assert!(is_allowed_extra("--preview-scale"));
        for ok in ["--preview-scale=0.5", "--preview-scale=1", "--preview-scale=1.5", "--preview-scale=4"] {
            assert!(is_allowed_extra(ok), "{} 应放行", ok);
        }
        for bad in ["--preview-scale=0.4", "--preview-scale=4.5", "--preview-scale=abc", "--preview-scale=", "--preview-scale=nan"] {
            assert!(!is_allowed_extra(bad), "{} 应被白名单拒绝", bad);
        }
        let p = json!({"prompt": "x", "extra_args": "--preview-out C:/tmp/p.mp4 --preview-scale=1.5 --preview-scale=9 --preview-out= --evil-flag"});
        let r = compile_with_caps("tela.exe", TaskKind::Video, &p, std::path::Path::new("o.mp4"), 1, 0, &caps_064()).unwrap();
        assert!(r.argv.windows(2).any(|w| w[0] == "--preview-out" && w[1] == "C:/tmp/p.mp4"), "独立值形式应透传: {:?}", r.argv);
        assert!(r.argv.iter().any(|a| a == "--preview-scale=1.5"));
        assert!(!r.argv.iter().any(|a| a == "--preview-scale=9"), "越界 scale 必须丢弃: {:?}", r.argv);
        assert!(!r.argv.iter().any(|a| a == "--preview-out="), "空路径必须丢弃: {:?}", r.argv);
        assert!(!r.argv.iter().any(|a| a == "--evil-flag"));
    }

    #[test]
    fn extra_args_strict_value_flags_validate_bare_pairs() {
        // 裸写法合法值保留（与既有 `--residency park` / `--prompt-refs none` 一致）。
        let ok = json!({"prompt": "x", "extra_args": "--decode off --residency park --prompt-refs none --preview-out C:/tmp/p.mp4 --preview-scale 1.5 --one-shot off --fp8"});
        let r = compile_with_caps("tela.exe", TaskKind::Video, &ok, std::path::Path::new("o.mp4"), 1, 0, &caps_064()).unwrap();
        assert!(r.argv.windows(2).any(|w| w[0] == "--decode" && w[1] == "off"), "{:?}", r.argv);
        assert!(r.argv.windows(2).any(|w| w[0] == "--residency" && w[1] == "park"), "{:?}", r.argv);
        assert!(r.argv.windows(2).any(|w| w[0] == "--prompt-refs" && w[1] == "none"), "{:?}", r.argv);
        assert!(r.argv.windows(2).any(|w| w[0] == "--preview-out" && w[1] == "C:/tmp/p.mp4"), "{:?}", r.argv);
        assert!(r.argv.windows(2).any(|w| w[0] == "--preview-scale" && w[1] == "1.5"), "{:?}", r.argv);
        assert!(r.argv.iter().any(|a| a == "--one-shot=off"), "{:?}", r.argv);
        assert!(r.argv.iter().any(|a| a == "--fp8"), "{:?}", r.argv);
        // 裸写法越界/非法/缺值：整对丢弃，既不悬空也不残留游离位置参数（argv 与不传 extra_args 完全一致）。
        let base = compile_with_caps("tela.exe", TaskKind::Video, &json!({"prompt": "x"}), std::path::Path::new("o.mp4"), 1, 0, &caps_064()).unwrap();
        for bad in [
            "--preview-scale 9",
            "--preview-scale 0.4",
            "--preview-scale abc",
            "--preview-scale nan",
            "--preview-scale",
            "--preview-out -x.mp4",
            "--preview-out",
            "--decode maybe",
            "--decode",
            "--residency ramdisk",
            "--residency",
            "--prompt-refs -x",
            "--prompt-refs",
            "--one-shot maybe",
            "--one-shot",
        ] {
            let p = json!({"prompt": "x", "extra_args": bad});
            let r = compile_with_caps("tela.exe", TaskKind::Video, &p, std::path::Path::new("o.mp4"), 1, 0, &caps_064()).unwrap();
            assert_eq!(r.argv, base.argv, "bad extra_args={bad:?} 不得产生任何透传 token");
        }
        // 裸 flag 后紧跟另一个合法 flag：只丢缺值的裸 flag，后续 flag 正常透传。
        let p = json!({"prompt": "x", "extra_args": "--preview-out --fp8 --decode --bf16"});
        let r = compile_with_caps("tela.exe", TaskKind::Video, &p, std::path::Path::new("o.mp4"), 1, 0, &caps_064()).unwrap();
        assert!(!r.argv.iter().any(|a| a == "--preview-out" || a == "--decode"), "{:?}", r.argv);
        assert!(r.argv.iter().any(|a| a == "--fp8"), "{:?}", r.argv);
        assert!(r.argv.iter().any(|a| a == "--bf16"), "{:?}", r.argv);
    }

    #[test]
    fn compile_thin_wrapper_reads_caps_from_params() {
        let p = json!({"guidance": "7.5", "cfg": 5.0, "_tela_caps": serde_json::to_value(caps_all()).unwrap()});
        let r = compile("tela.exe", TaskKind::Video, &p, std::path::Path::new("o.mp4"), 1, 0).unwrap();
        assert!(arg_pos(&r.argv, "--guidance").is_some());
        assert!(!r.conflicts.iter().any(|c| c["id"] == "guidance_requires_tela_0521"));
    }

    #[test]
    fn compile_video_multi_ref_uses_render_and_valid_tela_cli_flags() {
        let scan = json!({
            "available_dit": [{
                "id": "dit_ref2va_nvfp4",
                "filename": "minimax-h3-ref2va-nvfp4.safetensors",
                "role": "ref2va", "precision": "nvfp4",
                "abs_path": "D:/models/diffusion_models/minimax-h3-ref2va-nvfp4.safetensors",
                "from_fallback": false
            }],
            "available_loras": [{
                "filename": "pika_h3_flex_ref2va_v1_bf16.safetensors",
                "role": "ref2va",
                "abs_path": "D:/models/loras/pika_h3_flex_ref2va_v1_bf16.safetensors",
                "from_fallback": false
            }]
        });
        let p = json!({
            "prompt": "test", "video_submode": "multiref", "size": "",
            "seconds": 3.75, "lora": "auto", "lora_strength": 1.0, "lora_mode": "auto",
            "step_cache": "off", "ref_cache": "off", "audio_mode": "generate",
            "cfg": 1.0, "denoise": 0.85, "_scan": scan,
        });
        let r = compile("tela.exe", TaskKind::Video, &p, Path::new("out.mp4"), 42, 0).unwrap();
        assert_eq!(r.argv[1], "render", "tela 顶层子命令必须是 render");
        assert!(r.argv.windows(2).any(|w| w[0] == "--checkpoint" && w[1] == "minimax-h3-ref2va-nvfp4.safetensors"));
        assert!(r.argv.windows(2).any(|w| w[0] == "--lora" && w[1] == "pika_h3_flex_ref2va_v1_bf16.safetensors:1:branch"));
        assert!(r.argv.iter().any(|a| a == "-o"));
        assert!(!r.argv.iter().any(|a| a == "--out"));
        assert!(!r.argv.iter().any(|a| a == "--lora-strength"));
        assert!(!r.argv.iter().any(|a| a == "--step-cache"), "off 状态不得输出 --step-cache");
        assert!(!r.argv.windows(2).any(|w| w[0] == "--size" && w[1].trim().is_empty()));
        assert!(r.argv.windows(2).any(|w| w[0] == "--audio" && w[1] == "generate"));
        assert!(!r.argv.iter().any(|a| a == "--denoise"), "非局部重绘不得输出 --denoise（否则 tela 要求 --canvas）");
    }

    #[test]
    fn compile_inpaint_emits_canvas_mask_and_denoise_only_in_inpaint() {
        let p = json!({
            "prompt": "inpaint test", "video_submode": "inpaint",
            "canvas_path": "C:/out/canvas.png", "mask_path": "C:/out/mask.png",
            "mask_invert": true, "mask_grow": 6, "mask_feather": 8,
            "denoise": 0.65, "diff_diffusion": "on", "facefix": true,
            "aspect": "16:9", "mp": 0.5, "seconds": 2.0,
        });
        let r = compile("tela.exe", TaskKind::Video, &p, Path::new("out.mp4"), 1, 0).unwrap();
        assert_eq!(r.argv[1], "render");
        assert!(r.argv.windows(2).any(|w| w[0] == "--canvas" && w[1] == "C:/out/canvas.png"));
        assert!(r.argv.windows(2).any(|w| w[0] == "--mask" && w[1] == "C:/out/mask.png:invert:grow=6:feather=8"));
        assert!(r.argv.windows(2).any(|w| w[0] == "--denoise" && w[1] == "0.65"));
        assert!(r.argv.windows(2).any(|w| w[0] == "--diff-diffusion" && w[1] == "on"));
        assert!(r.argv.iter().any(|a| a == "--facefix"));
        let missing = json!({"prompt": "x", "video_submode": "inpaint", "denoise": 0.5});
        let r2 = compile("tela.exe", TaskKind::Video, &missing, Path::new("out.mp4"), 1, 0).unwrap();
        assert!(r2.conflicts.iter().any(|c| c["id"] == "inpaint_canvas_missing"));
    }

    // ===== v0.5.2 / tela v0.5.22 迁移 =====
    fn caps_0522() -> crate::hw::TelaCaps {
        crate::hw::TelaCaps {
            dub: true, extend: true, guidance: true, slg: true,
            refiner_residency: true, metadata: true, unpruned_adaln: true,
            vae_video_dec_fp16: true, text_w4a16: true, preview_taeh3: true,
            quantize_v2_mixed: true, spectral: false,
            prefix_noise: false, extend_anchor: false,
            latent_spark_warmup: false, residency: false, one_shot: false, lora_gating: false, unipc_sampler: false,
            tela_version: "0.5.22".into(),
        }
    }

    fn scan_with(tes: &[(&str, &str)], installed_ids: &[&str]) -> Value {
        let catalog: Vec<Value> = ["qwen3vl_int8", "qwen3vl_int4", "video_vae_fp16", "taeh3_preview_int8"]
            .iter()
            .map(|id| json!({"id": id, "installed": installed_ids.contains(id)}))
            .collect();
        let avail: Vec<Value> = tes
            .iter()
            .map(|(fname, prec)| json!({"filename": fname, "precision": prec, "installed": true}))
            .collect();
        json!({"catalog": catalog, "available_text_encoders": avail})
    }

    fn arg_val<'a>(r: &'a CompileResult, flag: &str) -> Option<&'a str> {
        arg_pos(&r.argv, flag).and_then(|i| r.argv.get(i + 1).map(|s| s.as_str()))
    }

    #[test]
    fn preview_modes_follow_0522_resolution_contract() {
        // 0.5.22 + auto + 无 TAEH3 -> linear（防国内 HF 卡网）；0.5.21 -> on/off
        let p = json!({"prompt": "fox", "aspect": "16:9", "mp": 1.0, "_preview_mode": "auto"});
        let r = compile_with_caps("tela.exe", TaskKind::Video, &p, std::path::Path::new("o.mp4"), 1, 0, &caps_0522()).unwrap();
        assert_eq!(arg_val(&r, "--preview"), Some("linear"));

        let r21 = compile_with_caps("tela.exe", TaskKind::Video, &p, std::path::Path::new("o.mp4"), 1, 0, &caps_none()).unwrap();
        assert_eq!(arg_val(&r21, "--preview"), Some("on"));
        let p_off = json!({"prompt": "fox", "_preview_mode": "off"});
        let r21off = compile_with_caps("tela.exe", TaskKind::Video, &p_off, std::path::Path::new("o.mp4"), 1, 0, &caps_none()).unwrap();
        assert_eq!(arg_val(&r21off, "--preview"), Some("off"));

        // 主目录 TAEH3：video auto -> on:fps=12；image -> on
        let scan = json!({"has_preview_taeh3": true, "preview_taeh3_path": "C:/models/vae_approx/taeh3_decoder_int8.safetensors", "preview_taeh3_from_fallback": false});
        let p_tae = json!({"prompt": "fox", "_preview_mode": "auto", "_scan": scan});
        let rv = compile_with_caps("tela.exe", TaskKind::Video, &p_tae, std::path::Path::new("o.mp4"), 1, 0, &caps_0522()).unwrap();
        assert_eq!(arg_val(&rv, "--preview"), Some("on:fps=12"));
        let ri = compile_with_caps("tela.exe", TaskKind::Image, &p_tae, std::path::Path::new("o.png"), 1, 0, &caps_0522()).unwrap();
        assert_eq!(arg_val(&ri, "--preview"), Some("on"));

        // fallback TAEH3 + taeh3_24 -> <abs>:fps=24
        let scan_fb = json!({"has_preview_taeh3": true, "preview_taeh3_path": "C:/fb/vae_approx/taeh3_decoder_int8.safetensors", "preview_taeh3_from_fallback": true});
        let p_fb = json!({"prompt": "fox", "_preview_mode": "taeh3_24", "_scan": scan_fb});
        let rf = compile_with_caps("tela.exe", TaskKind::Video, &p_fb, std::path::Path::new("o.mp4"), 1, 0, &caps_0522()).unwrap();
        let pv = arg_val(&rf, "--preview").unwrap_or("");
        assert!(pv.ends_with(":fps=24") && pv.contains("taeh3_decoder_int8.safetensors"), "pv={}", pv);
    }

    #[test]
    fn text_w4a16_routes_to_int8_and_guards_fail_fast() {
        // 只有 INT8 编码器：w4a16 路由到 INT8 且无硬冲突
        let scan = scan_with(&[("qwen3vl_32b_minimax_h3_int8_convrot.safetensors", "int8")], &["qwen3vl_int8"]);
        let p = json!({"prompt": "fox", "text_quant": "w4a16", "_scan": scan});
        let r = compile_with_caps("tela.exe", TaskKind::Video, &p, std::path::Path::new("o.mp4"), 1, 0, &caps_0522()).unwrap();
        assert!(!r.conflicts.iter().any(|c| c["hard"] == true), "conflicts={:?}", r.conflicts);
        assert!(r.argv.windows(2).any(|w| w[0] == "--quant" && w[1] == "text=w4a16"));
        assert_eq!(arg_val(&r, "--text-encoder"), Some("qwen3vl_32b_minimax_h3_int8_convrot.safetensors"));

        // 0.5.21 上 w4a16 -> L0 硬冲突
        let r_old = compile_with_caps("tela.exe", TaskKind::Video, &p, std::path::Path::new("o.mp4"), 1, 0, &caps_none()).unwrap();
        assert!(r_old.conflicts.iter().any(|c| c["id"] == "text_w4a16_requires_0522"));

        // 0.5.22 + int4 但未安装预量化 INT4 -> L1 硬冲突
        let p_int4 = json!({"prompt": "fox", "text_quant": "int4", "_scan": scan});
        let r_int4 = compile_with_caps("tela.exe", TaskKind::Video, &p_int4, std::path::Path::new("o.mp4"), 1, 0, &caps_0522()).unwrap();
        assert!(r_int4.conflicts.iter().any(|c| c["id"] == "text_int4_missing_prebuilt_0522"));

        // 安装 INT4 后消除冲突
        let scan_ok = scan_with(
            &[
                ("qwen3vl_32b_minimax_h3_int8_convrot.safetensors", "int8"),
                ("qwen3vl_32b_minimax_h3_int4.safetensors", "w4a8"),
            ],
            &["qwen3vl_int8", "qwen3vl_int4"],
        );
        let p_ok = json!({"prompt": "fox", "text_quant": "int4", "_scan": scan_ok});
        let r_ok = compile_with_caps("tela.exe", TaskKind::Video, &p_ok, std::path::Path::new("o.mp4"), 1, 0, &caps_0522()).unwrap();
        assert!(!r_ok.conflicts.iter().any(|c| c["id"] == "text_int4_missing_prebuilt_0522"));
        assert_eq!(arg_val(&r_ok, "--text-encoder"), Some("qwen3vl_32b_minimax_h3_int4.safetensors"));
    }

    #[test]
    fn vae_fp16_decode_guards_and_flag_order() {
        let p = json!({"prompt": "ocean", "vae_dec_quant": "fp16"});
        // 0.5.22 + 未安装 FP16 权重 -> L1 冲突
        let scan_missing = scan_with(&[], &["qwen3vl_int8"]);
        let p_miss = json!({"prompt": "ocean", "vae_dec_quant": "fp16", "_scan": scan_missing});
        let r_miss = compile_with_caps("tela.exe", TaskKind::Video, &p_miss, std::path::Path::new("o.mp4"), 1, 0, &caps_0522()).unwrap();
        assert!(r_miss.conflicts.iter().any(|c| c["id"] == "vae_dec_fp16_missing_weights"));

        // 0.5.21 -> 版本冲突
        let r_old = compile_with_caps("tela.exe", TaskKind::Video, &p, std::path::Path::new("o.mp4"), 1, 0, &caps_none()).unwrap();
        assert!(r_old.conflicts.iter().any(|c| c["id"] == "vae_dec_fp16_requires_0522"));

        // 主目录已安装（非 fallback） -> 只发 --quant vae-video-dec=fp16，不发 int8 视频 VAE
        let mut scan_ok = scan_with(&[], &["qwen3vl_int8", "video_vae_fp16"]);
        scan_ok["catalog"][2]["abs_path"] = json!("C:/models/vae/minimax_h3_video_vae_fp16.safetensors");
        scan_ok["catalog"][2]["from_fallback"] = json!(false);
        let p_ok = json!({"prompt": "ocean", "vae_dec_quant": "fp16", "_scan": scan_ok});
        let r_ok = compile_with_caps("tela.exe", TaskKind::Video, &p_ok, std::path::Path::new("o.mp4"), 1, 0, &caps_0522()).unwrap();
        assert!(!r_ok.conflicts.iter().any(|c| c["id"].as_str().unwrap_or("").starts_with("vae_dec_fp16")));
        assert!(r_ok.argv.windows(2).any(|w| w[0] == "--quant" && w[1] == "vae-video-dec=fp16"));
        assert!(!r_ok.argv.iter().any(|a| a.contains("minimax_h3_video_vae_int8_convrot")));

        // fallback 权重：--video-vae-decode 必须在 --quant vae-video-dec=fp16 之前
        let mut scan_fb = scan_with(&[], &["qwen3vl_int8", "video_vae_fp16"]);
        scan_fb["catalog"][2]["abs_path"] = json!("D:/fb/vae/minimax_h3_video_vae_fp16.safetensors");
        scan_fb["catalog"][2]["from_fallback"] = json!(true);
        let p_fb = json!({"prompt": "ocean", "vae_dec_quant": "fp16", "_scan": scan_fb});
        let r_fb = compile_with_caps("tela.exe", TaskKind::Video, &p_fb, std::path::Path::new("o.mp4"), 1, 0, &caps_0522()).unwrap();
        let dec_idx = arg_pos(&r_fb.argv, "--video-vae-decode").expect("fallback 须显式 --video-vae-decode");
        let q_idx = r_fb.argv.windows(2).position(|w| w[0] == "--quant" && w[1] == "vae-video-dec=fp16").unwrap();
        assert!(dec_idx < q_idx, "--video-vae-decode 必须在 --quant vae-video-dec=fp16 之前");
        assert!(r_fb.argv[dec_idx + 1].contains("minimax_h3_video_vae_fp16.safetensors"));
    }

    #[test]
    fn quantize_mixed_flags_not_emitted_for_old_tela() {
        // 仅验证能力位/版本判断辅助逻辑：0.5.21 不应触发 v2 mixed 文案版本阈值。
        assert!(!crate::hw_probe::version_at_least("0.5.21", (0, 5, 22)));
        assert!(crate::hw_probe::version_at_least("0.5.22", (0, 5, 22)));
        assert!(!crate::hw_probe::version_at_least("0.5.22", (0, 5, 23)));
        assert!(crate::hw_probe::version_at_least("0.5.23", (0, 5, 23)));
    }

    // ===== v0.5.23 / tela v0.5.23 迁移：--spectral =====
    fn caps_0523() -> crate::hw::TelaCaps {
        crate::hw::TelaCaps {
            dub: true, extend: true, guidance: true, slg: true,
            refiner_residency: true, metadata: true, unpruned_adaln: true,
            vae_video_dec_fp16: true, text_w4a16: true, preview_taeh3: true,
            quantize_v2_mixed: true, spectral: true,
            prefix_noise: false, extend_anchor: false,
            latent_spark_warmup: false, residency: false, one_shot: false, lora_gating: false, unipc_sampler: false,
            tela_version: "0.5.23".into(),
        }
    }

    fn caps_0524() -> crate::hw::TelaCaps {
        let mut c = caps_0523();
        c.tela_version = "0.5.24".into();
        c
    }

    #[test]
    fn spectral_spec_parser_supports_v0524_speed_mode() {
        for (raw, expected) in [
            ("speed", "speed"),
            ("SPEED", "speed"),
            ("speed:0.005", "speed:0.005"),
            ("speed:0.02:0.7", "speed:0.02:0.7"),
            ("speed:0.01:0", "speed:0.01:0"),
        ] {
            assert_eq!(parse_spectral_spec(raw).unwrap().as_deref(), Some(expected), "raw={}", raw);
        }
        for bad in ["speed:", "speed:0", "speed:1", "speed:0:1:2", "speed:bad"] {
            assert!(parse_spectral_spec(bad).is_err(), "应判非法: {}", bad);
        }
        let out = std::path::Path::new("o.mp4");
        let ok = compile_with_caps(
            "tela.exe",
            TaskKind::Video,
            &json!({"prompt": "fox", "spectral": "speed", "sampler": "euler"}),
            out,
            1,
            0,
            &caps_0524(),
        )
        .unwrap();
        assert_eq!(arg_val(&ok, "--spectral"), Some("speed"));
        assert!(!ok.conflicts.iter().any(|c| c["hard"] == true));
        let old = compile_with_caps(
            "tela.exe",
            TaskKind::Video,
            &json!({"prompt": "fox", "spectral": "speed", "sampler": "euler"}),
            out,
            1,
            0,
            &caps_0523(),
        )
        .unwrap();
        assert!(old
            .conflicts
            .iter()
            .any(|c| c["id"] == "spectral_speed_requires_tela_0524" && c["hard"] == true));
    }

    #[test]
    fn step_cache_liteca_and_nvenc_flags_compile() {
        let out = std::path::Path::new("o.mp4");
        let r = compile_with_caps(
            "tela.exe",
            TaskKind::Video,
            &json!({
                "prompt": "fox",
                "step_cache": "liteca",
                "video_codec": "h264_nvenc",
                "video_preset": "p4",
                "sampler": "euler",
                "steps": 25
            }),
            out,
            1,
            0,
            &caps_0524(),
        )
        .unwrap();
        assert_eq!(arg_val(&r, "--step-cache"), Some("liteca"));
        assert_eq!(arg_val(&r, "--video-codec"), Some("h264_nvenc"));
        assert_eq!(arg_val(&r, "--video-preset"), Some("p4"));
        assert!(!r.conflicts.iter().any(|c| c["hard"] == true));
        // 未指定时不输出，保持默认 libx264。
        let plain = compile_with_caps(
            "tela.exe",
            TaskKind::Video,
            &json!({"prompt": "fox", "sampler": "euler"}),
            out,
            1,
            0,
            &caps_0524(),
        )
        .unwrap();
        assert_eq!(arg_val(&plain, "--video-codec"), None);
        assert_eq!(arg_val(&plain, "--video-preset"), None);
    }

    #[test]
    fn spectral_spec_parser_matches_tela_0523() {
        assert_eq!(parse_spectral_spec("").unwrap(), None);
        assert_eq!(parse_spectral_spec("off").unwrap(), None);
        assert_eq!(parse_spectral_spec("OFF").unwrap(), None);
        assert_eq!(parse_spectral_spec("on").unwrap(), Some("on".into()));
        assert_eq!(parse_spectral_spec("on:0.005").unwrap(), Some("on:0.005".into()));
        assert_eq!(parse_spectral_spec("ON:0.02:0.7").unwrap(), Some("on:0.02:0.7".into()));
        assert_eq!(parse_spectral_spec("on:0.01:0").unwrap(), Some("on:0.01:0".into()));
        assert_eq!(parse_spectral_spec("fixed:0.65@0,1.0@2").unwrap(), Some("fixed:0.65@0,1.0@2".into()));
        assert_eq!(
            parse_spectral_spec("fixed:30x52@0,46x80@2").unwrap(),
            Some("fixed:30x52@0,46x80@2".into())
        );
        // 非法值
        for bad in [
            "off:1", "on:", "on:0", "on:1", "on:0:1:2", "fixed", "fixed:", "fixed:0.65@1",
            "fixed:0.65@0,0.5@0", "fixed:0.65@0,0.5@1", "fixed:31x52@0", "fixed:1.1@0",
            "warp",
        ] {
            assert!(parse_spectral_spec(bad).is_err(), "应判非法: {}", bad);
        }
    }

    #[test]
    fn compile_video_emits_spectral_and_passes_on_valid_specs() {
        let out = std::path::Path::new("o.mp4");
        for (spec, expected) in [
            ("on", "on"),
            ("on:0.005", "on:0.005"),
            ("on:0.01:0.65", "on:0.01:0.65"),
            ("fixed:0.65@0,1.0@2", "fixed:0.65@0,1.0@2"),
            ("fixed:30x52@0,46x80@2", "fixed:30x52@0,46x80@2"),
        ] {
            let p = json!({"prompt": "fox", "spectral": spec, "sampler": "euler", "cfg": 1.0});
            let r = compile_with_caps("tela.exe", TaskKind::Video, &p, out, 1, 0, &caps_0523()).unwrap();
            assert_eq!(arg_val(&r, "--spectral"), Some(expected), "spec={}", spec);
            assert!(!r.conflicts.iter().any(|c| c["hard"] == true), "spec={} conflicts={:?}", spec, r.conflicts);
        }
        // off / 缺省不输出 flag
        for p in [json!({"prompt": "fox"}), json!({"prompt": "fox", "spectral": "off"})] {
            let r = compile_with_caps("tela.exe", TaskKind::Video, &p, out, 1, 0, &caps_0523()).unwrap();
            assert!(!r.argv.iter().any(|a| a == "--spectral"));
        }
    }

    #[test]
    fn spectral_requires_tela_0523_and_invalid_spec_is_hard_conflict() {
        let out = std::path::Path::new("o.mp4");
        let p = json!({"prompt": "fox", "spectral": "on"});
        let r22 = compile_with_caps("tela.exe", TaskKind::Video, &p, out, 1, 0, &caps_0522()).unwrap();
        assert!(r22.conflicts.iter().any(|c| c["id"] == "spectral_requires_tela_0523" && c["hard"] == true));
        let r_bad = compile_with_caps(
            "tela.exe", TaskKind::Video, &json!({"prompt": "fox", "spectral": "on:2"}), out, 1, 0, &caps_0523(),
        ).unwrap();
        assert!(r_bad.conflicts.iter().any(|c| c["id"] == "invalid_spectral" && c["hard"] == true));
        assert!(!r_bad.argv.iter().any(|a| a == "--spectral"), "非法 spec 不得输出给引擎");
    }

    #[test]
    fn spectral_conflicts_cover_tela_mutex_list() {
        let out = std::path::Path::new("o.mp4");
        let cases: Vec<(&str, Value, &str)> = vec![
            ("window", json!({"prompt": "fox", "spectral": "on", "window_mode": "on", "window_frames": 141}), "spectral_window_mutex"),
            ("dub", json!({"prompt": "fox", "spectral": "on", "video_submode": "dub", "dub_video": "in.mp4"}), "spectral_dub_mutex"),
            ("extend", json!({"prompt": "fox", "spectral": "on", "video_submode": "extend", "extend_clip": "in.mp4"}), "spectral_extend_mutex"),
            ("guidance", json!({"prompt": "fox", "spectral": "on", "guidance": "7.5", "cfg": 5.0}), "spectral_guidance_mutex"),
            ("slg", json!({"prompt": "fox", "spectral": "on", "slg": "3.0"}), "spectral_slg_mutex"),
            ("remake", json!({"prompt": "fox", "spectral": "on", "swap_engine": "viggle_swap"}), "spectral_remake_mutex"),
            ("inpaint_video", json!({"prompt": "fox", "spectral": "on", "video_submode": "inpaint", "canvas_path": "c.png", "mask_path": "m.png"}), "spectral_inpaint_mutex"),
            ("inpaint_image", json!({"prompt": "fox", "spectral": "on", "image_submode": "inpaint", "canvas_path": "c.png"}), "spectral_inpaint_mutex"),
            ("controlnet", json!({"prompt": "fox", "spectral": "on", "controlnet": "cn.safetensors", "control_media": "ctrl.png"}), "spectral_controlnet_mutex"),
            ("latent_upscaler", json!({"prompt": "fox", "spectral": "on", "latent_upscaler": "split"}), "spectral_latent_upscaler_mutex"),
            ("sampler", json!({"prompt": "fox", "spectral": "on", "sampler": "dpmpp_2m_sde"}), "spectral_invalid_sampler"),
        ];
        for (name, p, expect_id) in cases {
            let kind = if name == "inpaint_image" { TaskKind::Image } else if name == "remake" { TaskKind::Swap } else { TaskKind::Video };
            let r = compile_with_caps("tela.exe", kind, &p, out, 1, 0, &caps_0523()).unwrap();
            assert!(
                r.conflicts.iter().any(|c| c["id"] == expect_id && c["fix_patch"]["spectral"] == "off"),
                "{} 应产生 {}，实际 {:?}", name, expect_id, r.conflicts
            );
            assert_eq!(arg_val(&r, "--spectral"), Some("on"));
        }
        // 允许的采样器与无冲突组合（v0.6.4 起含 unipc）
        for sp in ["lcm", "euler", "piflow", "res_multistep", "dpmpp_2m", "unipc", "auto"] {
            let p = json!({"prompt": "fox", "spectral": "on", "sampler": sp});
            let r = compile_with_caps("tela.exe", TaskKind::Video, &p, out, 1, 0, &caps_0523()).unwrap();
            assert!(!r.conflicts.iter().any(|c| c["hard"] == true), "sampler={} conflicts={:?}", sp, r.conflicts);
        }
    }

    // ===== 真实 tela 0.5.21 兼容回归（历史失败任务 + 四类任务 argv 契约） =====

    fn caps_0521() -> crate::hw::TelaCaps {
        crate::hw::TelaCaps {
            dub: true,
            extend: true,
            guidance: true,
            slg: true,
            refiner_residency: true,
            metadata: true,
            unpruned_adaln: true,
            vae_video_dec_fp16: false,
            text_w4a16: false,
            preview_taeh3: false,
            quantize_v2_mixed: false,
            spectral: false,
            prefix_noise: false,
            extend_anchor: false,
            latent_spark_warmup: false,
            residency: false,
            one_shot: false,
            lora_gating: false,
            unipc_sampler: false,
            tela_version: "0.5.21".into(),
        }
    }

    fn assert_no_unknown_or_removed_flags(argv: &[String]) {
        for bad in [
            "--vae", "--dit-quant", "--quant-lora", "--scheduler", "--scale", "--input",
            "--latent-scale", "--single-pass-lock-wf",
        ] {
            assert!(!argv.iter().any(|a| a == bad), "argv 不应输出不存在的选项 {}: {:?}", bad, argv);
        }
        assert!(
            !argv.iter().any(|a| a.starts_with("--latent-upscaler:")),
            "不应把修饰符写成独立 flag: {:?}",
            argv
        );
    }

    #[test]
    fn history_video_multiref_payload_compiles_to_valid_tela_0_5_21_argv() {
        let scan = json!({
            "catalog": [
                {"id": "video_vae_int8", "filename": "minimax_h3_video_vae_int8_convrot.safetensors", "installed": true, "from_fallback": false},
                {"id": "video_vae_fp16", "filename": "minimax_h3_video_vae_fp16.safetensors", "installed": false},
                {"id": "qwen3vl_int8", "installed": false},
                {"id": "qwen3vl_int4", "installed": false},
                {"id": "taeh3_preview_int8", "installed": false}
            ],
            "available_dit": [{
                "id": "dit_ref2va_nvfp4",
                "filename": "minimax-h3-ref2va-nvfp4.safetensors",
                "role": "ref2va", "precision": "nvfp4",
                "abs_path": "D:/tela/models/diffusion_models/minimax-h3-ref2va-nvfp4.safetensors",
                "from_fallback": false, "installed": true
            }],
            "available_loras": [{
                "filename": "pika_h3_flex_ref2va_v1_bf16.safetensors",
                "role": "ref2va", "precision": "bf16",
                "abs_path": "D:/tela/models/loras/pika_h3_flex_ref2va_v1_bf16.safetensors",
                "from_fallback": false, "installed": true
            }],
            "available_text_encoders": [{
                "filename": "qwen3vl_32b_minimax_h3_nvfp4_awq.safetensors",
                "precision": "nvfp4", "from_fallback": false
            }]
        });
        let prompt = "The swordsman stands motionless.\nAudio: NO BGM.\nDialogue: 别眨眼。";
        // 纯 ASCII 提示词测试「不再加字面引号」；这里用 ASCII 版本避免走 @file staging。
        let ascii_prompt = "The swordsman stands motionless.\nAudio: NO BGM.\nDialogue: keep still.";
        let p = json!({
            "prompt": ascii_prompt,
            "video_submode": "multiref",
            "checkpoint": "auto", "lora": "auto", "lora_strength": 1.0, "lora_mode": "auto",
            "text_encoder": "", "dit_quant": "auto", "attn_quant": "auto",
            "vae_enc_quant": "auto", "vae_dec_quant": "auto", "cuda_graph": "auto",
            "ref_vlm_drop": "auto", "ref_cache": "off",
            "crf": 16, "pix_fmt": "yuv420p",
            "audio_mode": "generate",
            "aspect": "16:9", "mp": "1.5", "size": "", "seconds": 4,
            "sampler": "auto", "steps": 0, "cfg": 1, "shift": "", "knots": "",
            "spark_mode": "auto", "spark_reblock_reuse": "on",
            "step_cache": "off", "window_mode": "auto", "window_frames": 141,
            "window_overlap": 39, "window_blend": "auto", "window_rope": "local",
            "guidance": "off", "slg": "", "refiner_residency": "auto", "metadata_mode": "embed",
            "refmods": [], "dials": [], "controlnet": "off", "control_media": "",
            "extra_loras": [], "upscaler": "off",
            "latent_upscaler": "off",
            "ref_items": [
                "D:\\tela\\outputs\\uploads\\a_1.png",
                "D:\\tela\\outputs\\uploads\\a_2.png",
                "D:\\tela\\outputs\\uploads\\a_3.png",
                "D:\\tela\\outputs\\uploads\\v_1.wav"
            ],
            "_gpu_cc": 120,
            "_vram_total_gb": 7.96,
            "_vram_free_gb": 0.9,
            "_vram_budget_mode": "recommended",
            "_vram_policy": "auto",
            "_scan": scan,
        });
        let out = Path::new("D:/tela/outputs/videos/out.mp4");
        let r = compile_with_caps("tela.exe", TaskKind::Video, &p, out, 979726609, 0, &caps_0521()).unwrap();
        let a = &r.argv;
        assert_no_unknown_or_removed_flags(a);
        assert_eq!(arg_val(&r, "--prompt"), Some(ascii_prompt), "提示词不得被加字面引号");
        assert_eq!(arg_val(&r, "--checkpoint"), Some("minimax-h3-ref2va-nvfp4.safetensors"));
        assert_eq!(arg_val(&r, "--lora"), Some("pika_h3_flex_ref2va_v1_bf16.safetensors:1:branch"));
        assert_eq!(arg_val(&r, "--size"), Some("1632x928"), "mp 字符串 1.5 必须走官方尺寸表");
        assert_eq!(arg_val(&r, "--frames"), Some("90"));
        assert_eq!(arg_val(&r, "--cuda-graph"), Some("auto"));
        assert_eq!(arg_val(&r, "--spark"), Some("on"));
        assert_eq!(arg_val(&r, "--vram-budget"), Some("6gb"));
        assert_eq!(arg_val(&r, "--qkv-chunk"), Some("auto"));
        assert_eq!(arg_val(&r, "--preload-codecs"), Some("off"));
        // 3 张图片参考默认 0.5mp；音频参考裸路径放最后
        let refs: Vec<&str> = a.windows(2).filter(|w| w[0] == "--ref").map(|w| w[1].as_str()).collect();
        assert_eq!(refs, vec![
            "D:\\tela\\outputs\\uploads\\a_1.png:0.5mp",
            "D:\\tela\\outputs\\uploads\\a_2.png:0.5mp",
            "D:\\tela\\outputs\\uploads\\a_3.png:0.5mp",
            "D:\\tela\\outputs\\uploads\\v_1.wav",
        ]);
        // 非启用项不得输出
        assert!(arg_pos(a, "--ref-cache").is_none(), "off 不应输出 --ref-cache");
        assert!(arg_pos(a, "--window-frames").is_none(), "auto 模式不应无条件输出 --window-frames");
        assert!(a.windows(2).any(|w| w[0] == "--quant" && w[1] == "dit=nvfp4"));
        let hard: Vec<_> = r.conflicts.iter().filter(|c| c["hard"] == true).collect();
        assert!(hard.is_empty(), "合法 multiref 任务不应有硬冲突: {:?}", r.conflicts);
        let _ = prompt;
    }

    #[test]
    fn compile_upscale_uses_i_and_upscaler_spec_only() {
        let scan = json!({
            "available_upscalers": [{
                "filename": "seedvr2_7b_sharp_fp16.safetensors",
                "role": "upscaler", "upscaler_family": "seedvr2", "variant": "7b",
                "precision": "fp16", "installed": true, "from_fallback": false
            }]
        });
        let tmp = std::env::temp_dir().join(format!("tela_up_test_{}.mp4", std::process::id()));
        let _ = std::fs::write(&tmp, b"0000");
        let p = json!({
            "input_path": tmp.to_string_lossy(),
            "upscaler": "seedvr2-7b", "scale": 2, "quant": "int8", "detail": 1.0,
            "interval": 15, "color_fix": "lab", "batch_size": 0, "overlap": 2,
            "tile": 0, "tile_overlap": 64, "noise": 1.0, "crf": 16, "pix_fmt": "yuv420p",
            "seed": -1, "_gpu_cc": 120, "_vram_total_gb": 7.96, "_vram_budget_mode": "recommended",
            "_scan": scan
        });
        let r = compile_with_caps("tela.exe", TaskKind::Upscale, &p, Path::new("out.mp4"), 1, 0, &caps_0521()).unwrap();
        let a = &r.argv;
        assert_no_unknown_or_removed_flags(a);
        assert!(a.windows(2).any(|w| w[0] == "-i" && w[1] == tmp.to_string_lossy()));
        assert_eq!(arg_val(&r, "--upscaler"), Some("seedvr2_7b_sharp_fp16.safetensors"));
        assert!(arg_pos(a, "--prompt").is_none(), "独立超分不需要 --prompt");
        assert!(arg_pos(a, "--checkpoint").is_none(), "独立超分不需要 --checkpoint");
        assert!(arg_pos(a, "--frames").is_none());
        assert!(arg_pos(a, "--qkv-chunk").is_none(), "独立超分不接受 H3 专用 --qkv-chunk");
        assert!(arg_pos(a, "--preload-codecs").is_none(), "独立超分不接受 H3 专用 --preload-codecs");
        assert!(a.windows(2).any(|w| w[0] == "--preview"));
        assert_eq!(arg_val(&r, "-o"), Some("out.mp4"));
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn compile_fl2va_emits_first_and_last_frame() {
        let p = json!({
            "prompt": "a bird takes off", "video_submode": "fl2va",
            "first_frame": "C:/out/first.png", "last_frame": "C:/out/last.png",
            "aspect": "16:9", "mp": "0.5", "seconds": 5, "audio_mode": "generate"
        });
        let r = compile_with_caps("tela.exe", TaskKind::Video, &p, Path::new("o.mp4"), 1, 0, &caps_0521()).unwrap();
        assert_eq!(arg_val(&r, "--first-frame"), Some("C:/out/first.png"));
        assert_eq!(arg_val(&r, "--last-frame"), Some("C:/out/last.png"));
        assert_eq!(arg_val(&r, "--size"), Some("928x544"));
        assert_eq!(arg_val(&r, "--frames"), Some("124"));
    }

    #[test]
    fn compile_image_uses_official_size_map_and_ref_images() {
        let p = json!({
            "prompt": "a cat with spaces", "aspect": "16:9", "megapixels": "4mp",
            "ref_images": ["C:/in/a.png", "C:/in/b.png", "C:/in/c.png"],
            "image_submode": "standard", "_scan": {}
        });
        let r = compile_with_caps("tela.exe", TaskKind::Image, &p, Path::new("o.png"), 1, 0, &caps_0521()).unwrap();
        assert_no_unknown_or_removed_flags(&r.argv);
        assert_eq!(arg_val(&r, "--prompt"), Some("a cat with spaces"));
        assert_eq!(arg_val(&r, "--size"), Some("2560x1440"));
        assert_eq!(arg_val(&r, "--frames"), Some("1"));
        let refs: Vec<&str> = r.argv.windows(2).filter(|w| w[0] == "--ref").map(|w| w[1].as_str()).collect();
        assert_eq!(refs, vec!["C:/in/a.png:0.5mp", "C:/in/b.png:0.5mp", "C:/in/c.png:0.5mp"]);
    }

    #[test]
    fn compile_latent_upscaler_builds_valid_spec_and_guards_missing_model() {
        let scan = json!({
            "available_latent_upscalers": [{
                "filename": "h3_upscaler_lms_v0.1.safetensors",
                "variant": "lms_v01", "installed": true, "from_fallback": false
            }]
        });
        let p = json!({
            "prompt": "x", "lora": "none", "aspect": "16:9", "mp": "0.5", "seconds": 5,
            "latent_upscaler": "lms_v01", "latent_upscaler_mode": "refine",
            "latent_upscaler_denoise": 0.45, "latent_upscaler_scale": 2,
            "latent_upscaler_size": "", "_scan": scan
        });
        let r = compile_with_caps("tela.exe", TaskKind::Video, &p, Path::new("o.mp4"), 1, 0, &caps_0521()).unwrap();
        assert_eq!(arg_val(&r, "--latent-upscaler"), Some("h3_upscaler_lms_v0.1.safetensors:denoise=0.45"));
        assert_no_unknown_or_removed_flags(&r.argv);

        let p_missing = json!({
            "prompt": "x", "latent_upscaler": "lms_v01", "aspect": "16:9", "mp": "0.5", "seconds": 5,
            "_scan": {}
        });
        let r_missing = compile_with_caps("tela.exe", TaskKind::Video, &p_missing, Path::new("o.mp4"), 1, 0, &caps_0521()).unwrap();
        assert!(r_missing.conflicts.iter().any(|c| c["id"] == "latent_upscaler_ckpt_missing" && c["hard"] == true));
        assert!(arg_pos(&r_missing.argv, "--latent-upscaler").is_none());
    }

    #[test]
    fn compile_normalizes_shift_and_only_emits_valid_caches_and_window_flags() {
        let p = json!({
            "prompt": "x", "aspect": "16:9", "mp": "0.5", "seconds": 5,
            "shift": "6", "ref_cache": "auto", "cuda_graph": "on", "spark_mode": "off",
            "step_cache": "tea", "window_mode": "auto", "window_frames": 141
        });
        let r = compile_with_caps("tela.exe", TaskKind::Video, &p, Path::new("o.mp4"), 1, 0, &caps_0521()).unwrap();
        assert_eq!(arg_val(&r, "--shift"), Some("6/3"));
        assert_eq!(arg_val(&r, "--ref-cache"), Some("auto"));
        assert_eq!(arg_val(&r, "--cuda-graph"), Some("on"));
        assert_eq!(arg_val(&r, "--spark"), Some("off"));
        assert_eq!(arg_val(&r, "--step-cache"), Some("tea"));
        assert!(arg_pos(&r.argv, "--window-frames").is_none());

        let p_win = json!({
            "prompt": "x", "aspect": "16:9", "mp": "0.5", "seconds": 5,
            "window_mode": "on", "window_frames": 141, "window_overlap": 39,
            "window_rope": "local", "window_blend": "auto"
        });
        let rw = compile_with_caps("tela.exe", TaskKind::Video, &p_win, Path::new("o.mp4"), 1, 0, &caps_0521()).unwrap();
        assert_eq!(arg_val(&rw, "--window-frames"), Some("141"));
        assert_eq!(arg_val(&rw, "--window-overlap"), Some("39"));
        assert_eq!(arg_val(&rw, "--window-rope"), Some("local"));
        assert_eq!(arg_val(&rw, "--window-blend"), Some("auto"));
    }

    #[test]
    fn compile_0521_does_not_emit_unsupported_vae_fp16_or_w4a16() {
        let p = json!({"prompt": "ocean", "aspect": "16:9", "mp": "0.5", "seconds": 5, "vae_dec_quant": "fp16"});
        let r = compile_with_caps("tela.exe", TaskKind::Video, &p, Path::new("o.mp4"), 1, 0, &caps_0521()).unwrap();
        assert!(r.conflicts.iter().any(|c| c["id"] == "vae_dec_fp16_requires_0522"));
        assert!(!r.argv.windows(2).any(|w| w[0] == "--quant" && w[1] == "vae-video-dec=fp16"));
        let p2 = json!({"prompt": "fox", "aspect": "16:9", "mp": "0.5", "seconds": 5, "text_quant": "w4a16"});
        let r2 = compile_with_caps("tela.exe", TaskKind::Video, &p2, Path::new("o.mp4"), 1, 0, &caps_0521()).unwrap();
        assert!(r2.conflicts.iter().any(|c| c["id"] == "text_w4a16_requires_0522"));
        assert!(!r2.argv.windows(2).any(|w| w[0] == "--quant" && w[1] == "text=w4a16"));
    }

    // ===== v0.5.3 迁移：1–16MP 42 档 / source 跟随 / 实际步数 / 加速 LoRA 识别 =====
    fn write_test_png(w: u32, h: u32, name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("tela_argv_src_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join(name);
        let mut bytes = vec![0u8; 33];
        bytes[0..8].copy_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
        bytes[12..16].copy_from_slice(b"IHDR");
        bytes[16..20].copy_from_slice(&w.to_be_bytes());
        bytes[20..24].copy_from_slice(&h.to_be_bytes());
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn image_ladder_has_42_entries_and_spark_auto_threshold() {
        assert_eq!(IMAGE_SIZE_TABLE.len(), 42);
        for asp in ["9:16", "3:4", "4:3", "16:9", "21:9", "1:1"] {
            for mp in ["1mp", "2mp", "4mp", "6mp", "8mp", "12mp", "16mp"] {
                let s = image_size_lookup(asp, mp).unwrap_or_else(|| panic!("missing {} {}", asp, mp));
                let (w, h) = s.split_once('x').unwrap();
                assert_eq!(w.parse::<u32>().unwrap() % 32, 0, "{} {}", asp, mp);
                assert_eq!(h.parse::<u32>().unwrap() % 32, 0, "{} {}", asp, mp);
            }
        }
        // 6MP 不触发 Spark；8MP / 16MP 自动 --spark on。
        let r6 = compile_with_caps("tela.exe", TaskKind::Image, &json!({"prompt":"cat","aspect":"9:16","megapixels":"6mp"}), Path::new("o.png"), 1, 0, &caps_0523()).unwrap();
        assert_eq!(arg_val(&r6, "--size"), Some("1856x3296"));
        assert!(arg_val(&r6, "--spark").is_none());
        let r16 = compile_with_caps("tela.exe", TaskKind::Image, &json!({"prompt":"cat","aspect":"9:16","megapixels":"16mp"}), Path::new("o.png"), 1, 0, &caps_0523()).unwrap();
        assert_eq!(arg_val(&r16, "--size"), Some("3072x5440"));
        assert_eq!(arg_val(&r16, "--spark"), Some("on"));
        let r_off = compile_with_caps("tela.exe", TaskKind::Image, &json!({"prompt":"cat","aspect":"9:16","megapixels":"16mp","spark_mode":"off"}), Path::new("o.png"), 1, 0, &caps_0523()).unwrap();
        assert!(arg_val(&r_off, "--spark").is_none());
    }

    #[test]
    fn image_source_follow_requires_ref_and_grids_original_size() {
        // 未上传参考图 → L1 硬冲突 source_size_requires_ref
        let p_missing = json!({"prompt":"cat","aspect":"source","megapixels":"source"});
        let r_miss = compile_with_caps("tela.exe", TaskKind::Image, &p_missing, Path::new("o.png"), 1, 0, &caps_0523()).unwrap();
        assert!(r_miss.conflicts.iter().any(|c| c["id"] == "source_size_requires_ref" && c["hard"] == true));
        // 295x413 原图 → 渲染网格 320x448，resize_back=true（Lanczos 回缩）
        let png = write_test_png(295, 413, "ref_295x413.png");
        let p = json!({"prompt":"cat","aspect":"source","megapixels":"source","ref_images":[png.to_string_lossy()]});
        let r = compile_with_caps("tela.exe", TaskKind::Image, &p, Path::new("o.png"), 1, 0, &caps_0523()).unwrap();
        assert!(r.conflicts.is_empty(), "conflicts={:?}", r.conflicts);
        assert_eq!(arg_val(&r, "--size"), Some("320x448"));
        let plan = image_source_plan(&p).expect("source plan");
        assert_eq!((plan.source_w, plan.source_h), (295, 413));
        assert_eq!((plan.render_w, plan.render_h), (320, 448));
        assert!(plan.resize_back);
        // 仅比例跟随：按 4MP 档与源比例推导 32 对齐尺寸
        let p_ratio = json!({"prompt":"cat","aspect":"source","megapixels":"4mp","ref_images":[png.to_string_lossy()]});
        let rr = compile_with_caps("tela.exe", TaskKind::Image, &p_ratio, Path::new("o.png"), 1, 0, &caps_0523()).unwrap();
        let sz = arg_val(&rr, "--size").unwrap_or("");
        let (w, h) = sz.split_once('x').expect("WxH");
        assert_eq!(w.parse::<u32>().unwrap() % 32, 0);
        assert_eq!(h.parse::<u32>().unwrap() % 32, 0);
        assert!(!image_source_plan(&p_ratio).unwrap().resize_back);
        let _ = std::fs::remove_dir_all(png.parent().unwrap());
    }

    #[test]
    fn step_desc_from_argv_and_params() {
        let r_steps = compile_with_caps("tela.exe", TaskKind::Video, &json!({"prompt":"x","steps":12}), Path::new("o.mp4"), 1, 0, &caps_0523()).unwrap();
        assert_eq!(step_desc_from_argv(&r_steps.argv), "12步");
        let r_knots = compile_with_caps("tela.exe", TaskKind::Video, &json!({"prompt":"x","knots":"1,0.5,0"}), Path::new("o.mp4"), 1, 0, &caps_0523()).unwrap();
        assert_eq!(step_desc_from_argv(&r_knots.argv), "2步(Sigmas)");
        let r_auto = compile_with_caps("tela.exe", TaskKind::Video, &json!({"prompt":"x"}), Path::new("o.mp4"), 1, 0, &caps_0523()).unwrap();
        assert_eq!(step_desc_from_argv(&r_auto.argv), "自动步");
        assert_eq!(step_desc_from_params(&json!({"steps":8})), "8步");
        assert_eq!(step_desc_from_params(&json!({"knots":"1,0.9,0.5,0"})), "3步(Sigmas)");
    }

    #[test]
    fn ref2v_turbo_and_hybrid_resolution_v053() {
        assert!(is_turbo_accel_lora("minimax_h3_ref2v_turbo_8step_v1.0_768p_comfyui_bf16.safetensors"));
        assert!(is_turbo_accel_lora("ref2v_turbo_4step_v0.1.safetensors"));
        assert!(is_turbo_accel_lora("hybrid_ref2v_turbo_fusion_bf16.safetensors"));
        assert_eq!(infer_default_total_steps(&json!({}), "", "minimax_h3_ref2v_turbo_8step.safetensors"), 8);
        assert_eq!(infer_default_total_steps(&json!({}), "", "minimax_h3_ref2v_turbo_4step.safetensors"), 4);
        assert_eq!(infer_default_total_steps(&json!({}), "", "pika_h3_flex_ref2va_v1_bf16.safetensors"), 6);
        assert_eq!(infer_default_total_steps(&json!({}), "minimax_h3_fasth3_omniref_8step_int8.safetensors", "none"), 8);
        assert_eq!(infer_default_total_steps(&json!({}), "my_model_turbo_6step.safetensors", "none"), 6);

        let scan = json!({
            "available_dit": [{
                "filename": "minimax_h3_hybrid_fl2va_ref2va_b25-49-int8.safetensors",
                "role": "ref2va", "abs_path": "D:/models/diffusion_models/minimax_h3_hybrid_fl2va_ref2va_b25-49-int8.safetensors"
            }],
            "available_loras": [
                {"filename": "minimax_h3_ref2v_turbo_8step_v1.0_768p_comfyui_bf16.safetensors", "role": "ref2va", "abs_path": "D:/models/loras/minimax_h3_ref2v_turbo_8step_v1.0_768p_comfyui_bf16.safetensors"},
                {"filename": "pika_h3_flex_ref2va_v1_bf16.safetensors", "role": "ref2va", "abs_path": "D:/models/loras/pika_h3_flex_ref2va_v1_bf16.safetensors"}
            ]
        });
        let p = json!({"prompt": "x", "video_submode": "standard", "checkpoint": "auto", "lora": "auto", "_scan": scan});
        let r = compile_with_caps("tela.exe", TaskKind::Video, &p, Path::new("o.mp4"), 1, 0, &caps_0523()).unwrap();
        assert_eq!(arg_val(&r, "--checkpoint"), Some("minimax_h3_hybrid_fl2va_ref2va_b25-49-int8.safetensors"));
        let lora = arg_val(&r, "--lora").unwrap_or("");
        assert!(lora.contains("ref2v_turbo_8step"), "hybrid 底座应选 ref2v_turbo，实际 {}", lora);
    }
}
