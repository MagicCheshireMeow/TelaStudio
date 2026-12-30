//! 配置读写（架构 §8.6 / T02）：TelaStudio.conf 原子写（内容保持 JSON 格式）、GBK 兼容、旧字段兼容、
//! `model_source` / `model_download_source` 双键归一（Q1 别名迁移）、public_view() 密钥脱敏。
//!
//! v0.4.15 对齐增量（B1/WP1.2）：
//! - 新增 `workspace_prefs` / `auto_save` / `tela_models_persist` 字段（§7.5）；
//! - `save_atomic` 改为 merge 写入，保留磁盘旧配置的未知键（P2-03 根因）；
//! - `apply_saved` 支持 `model_download_source`（新键，规范值 hf_mirror）与旧 `model_source`
//!   别名（含 `hf-mirror` 连字符），新键优先；旧配置无新键时自动迁移（Q1 潜在争议处置）；
//! - `try_parse` 区分"非法值"供设置接口返回 400（对齐 app.py:11187），`parse` 保留容错默认 auto。

use crate::errors::{AppError, AppResult};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::fs;
use std::path::Path;
use std::sync::Mutex;

/// 配置读写锁，模拟原 `_CONFIG_IO_LOCK`，保证读-改-写原子性。
static CONFIG_IO_LOCK: Mutex<()> = Mutex::new(());

/// 模型源枚举（F-02）：auto / modelscope / huggingface / hf-mirror。
/// 序列化兼容旧键 `model_source`（连字符 hf-mirror），规范上游键 `model_download_source`
/// 使用下划线 `hf_mirror`（见 `as_canonical_str`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModelSource {
    Auto,
    Modelscope,
    Huggingface,
    #[serde(rename = "hf-mirror")]
    HfMirror,
}

impl Default for ModelSource {
    fn default() -> Self {
        ModelSource::Auto
    }
}

impl ModelSource {
    /// 从字符串解析，非法值一律 Auto（F-02 / AC-6）。接受 hf_mirror / hf-mirror / hfmirror。
    pub fn parse(raw: &str) -> Self {
        Self::try_parse(raw).unwrap_or(ModelSource::Auto)
    }

    /// 严格解析：非法值返回 None，供设置接口区分"非法值 -> 400"（BASE-02 AC⑥）。
    pub fn try_parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(ModelSource::Auto),
            "modelscope" | "ms" => Some(ModelSource::Modelscope),
            "huggingface" | "hf" => Some(ModelSource::Huggingface),
            "hf-mirror" | "hf_mirror" | "hfmirror" => Some(ModelSource::HfMirror),
            _ => None,
        }
    }

    /// 本地前端兼容回写值（沿用连字符 hf-mirror，避免破坏既有 QA 与下拉框 value）。
    pub fn as_str(&self) -> &'static str {
        match self {
            ModelSource::Auto => "auto",
            ModelSource::Modelscope => "modelscope",
            ModelSource::Huggingface => "huggingface",
            ModelSource::HfMirror => "hf-mirror",
        }
    }

    /// 上游 v0.4.15 规范值（对齐 `model_download_source` 的值域，下划线 hf_mirror）。
    pub fn as_canonical_str(&self) -> &'static str {
        match self {
            ModelSource::HfMirror => "hf_mirror",
            other => other.as_str(),
        }
    }
}

/// 完整配置结构（schema 见架构 §8.6 / §7.5），字段带默认值以兼容旧文件。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub onboarding_done: bool,
    pub user_mode: String,
    pub user_ui_mode: String,
    pub models_dir: String,
    pub extra_models_dirs: Vec<String>,
    pub gpu_device: i32,
    pub vram_policy: String,
    pub vram_budget_mode: String,
    pub vram_budget_custom_gb: f64,
    pub ram_budget_mode: String,
    pub ram_budget_custom_gb: f64,
    pub spill_dir: String,
    pub text_quant: String,
    pub text_int4: bool,
    pub gpu_limit: i32,
    pub comfyui_fallback: bool,
    pub llm_api_base: String,
    pub llm_api_key: String,
    pub llm_model: String,
    pub llm_auto_analyze: bool,
    pub mcp_lan_enabled: bool,
    pub mcp_lan_port: u16,
    pub mcp_lan_token: String,
    pub expert_override_default: bool,
    /// 本地前端沿用的模型源键（连字符值）；新配置也可用 `model_download_source` 写入。
    pub model_source: ModelSource,
    /// P2(Q-H)：不写用户 PATH 开关（默认 false = 正常写 PATH）。
    #[serde(default)]
    pub ffmpeg_skip_path: bool,
    /// FFmpeg PATH 校准持久化：上次校准是否已成功写入用户 PATH。
    #[serde(default)]
    pub ffmpeg_path_calibrated: bool,
    /// 已校准并写入 PATH 的 FFmpeg 目录（绝对路径；空串表示尚未校准）。
    #[serde(default)]
    pub ffmpeg_path_dir: String,
    /// P2：记录 MCP 防火墙规则状态，供 status 回显。
    #[serde(default)]
    pub mcp_firewall_enabled: bool,
    /// BASE-07：4 工作区 80+ 控件值的可选后端镜像（主存储前端 localStorage）。
    #[serde(default)]
    pub workspace_prefs: Value,
    /// BASE-06：设置弹窗关闭时脏自动保存开关（默认开）。
    #[serde(default = "default_true")]
    pub auto_save: bool,
    /// P3-04：是否写用户级持久环境变量 TELA_MODELS（默认关，"配置即权威"不变）。
    #[serde(default)]
    pub tela_models_persist: bool,
    /// v0.5.2：实时预览模式 auto | taeh3_12 | taeh3_24 | linear | off。
    #[serde(default)]
    pub preview_mode: String,
    /// v0.5.1：队列完成后发送系统桌面通知。
    #[serde(default)]
    pub queue_notify_desktop: bool,
    /// v0.5.1：队列完成后播放提示音（默认开）。
    #[serde(default = "default_true")]
    pub queue_notify_sound: bool,
}

fn default_true() -> bool {
    true
}

impl Default for Config {
    fn default() -> Self {
        let default_models = std::env::var("TELA_MODELS")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                std::env::var("H3_MODELS")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
            })
            .unwrap_or_default();
        Config {
            onboarding_done: false,
            user_mode: String::new(),
            user_ui_mode: "beginner".to_string(),
            models_dir: default_models,
            extra_models_dirs: Vec::new(),
            gpu_device: 0,
            vram_policy: "auto".to_string(),
            vram_budget_mode: "recommended".to_string(),
            vram_budget_custom_gb: 0.0,
            ram_budget_mode: "auto".to_string(),
            ram_budget_custom_gb: 0.0,
            spill_dir: String::new(),
            text_quant: "auto".to_string(),
            text_int4: false,
            gpu_limit: 0,
            comfyui_fallback: true,
            llm_api_base: String::new(),
            llm_api_key: String::new(),
            llm_model: "deepseek-chat".to_string(),
            llm_auto_analyze: true,
            mcp_lan_enabled: false,
            mcp_lan_port: 17890,
            mcp_lan_token: String::new(),
            expert_override_default: false,
            model_source: ModelSource::Auto,
            ffmpeg_skip_path: false,
            ffmpeg_path_calibrated: false,
            ffmpeg_path_dir: String::new(),
            mcp_firewall_enabled: false,
            workspace_prefs: json_object(),
            auto_save: true,
            tela_models_persist: false,
            preview_mode: "auto".to_string(),
            queue_notify_desktop: false,
            queue_notify_sound: true,
        }
    }
}

fn json_object() -> Value {
    Value::Object(Map::new())
}

/// UTF-8 优先、GBK 兜底的文本读取（等价 app.py::_read_text_utf8_or_gbk）。
fn read_text_utf8_or_gbk(path: &Path) -> AppResult<String> {
    let bytes = fs::read(path)?;
    match String::from_utf8(bytes.clone()) {
        Ok(s) => Ok(s),
        Err(_) => {
            let (decoded, _, _) = encoding_rs::GBK.decode(&bytes);
            Ok(decoded.into_owned())
        }
    }
}

impl Config {
    /// 从文件加载配置；逐字段兼容旧键与非法值。
    pub fn from_file(path: &Path) -> Config {
        let mut cfg = Config::default();
        let _guard = CONFIG_IO_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        if path.is_file() {
            if let Ok(text) = read_text_utf8_or_gbk(path) {
                match serde_json::from_str::<Value>(&text) {
                    Ok(Value::Object(saved)) => {
                        // 逐字段吸收，未知键忽略；保留全部键用于 public_view 的向后兼容输出。
                        apply_saved(&mut cfg, &saved);
                    }
                    _ => {}
                }
            }
        }
        cfg.normalize();
        cfg
    }

    /// 归一化全部字段（等价 app.py:499-514）。
    fn normalize(&mut self) {
        if self.user_ui_mode.trim().to_ascii_lowercase() != "pro" {
            self.user_ui_mode = "beginner".to_string();
        } else {
            self.user_ui_mode = "pro".to_string();
        }
        self.gpu_device = self.gpu_device.max(0);

        self.vram_policy = normalize_choice(
            &self.vram_policy,
            &["auto", "quality", "speed", "low_vram"],
            "auto",
        );
        self.vram_budget_mode = normalize_choice(
            &self.vram_budget_mode,
            &["recommended", "low", "high", "custom"],
            "recommended",
        );
        self.ram_budget_mode = normalize_choice(&self.ram_budget_mode, &["auto", "custom"], "auto");
        self.vram_budget_custom_gb = round1(self.vram_budget_custom_gb.max(0.0));
        self.ram_budget_custom_gb = round1(self.ram_budget_custom_gb.max(0.0));
        self.spill_dir = self.spill_dir.trim().to_string();

        self.text_quant = normalize_choice(
            &self.text_quant.to_ascii_lowercase(),
            &["auto", "int8", "int4", "w4a8", "w4a16", "nvfp4", "nvfp4a8", "bf16"],
            "auto",
        );
        self.preview_mode = normalize_choice(
            &self.preview_mode.to_ascii_lowercase(),
            &["auto", "taeh3_12", "taeh3_24", "linear", "off"],
            "auto",
        );
        // 旧字段兼容：text_quant 缺失但 text_int4=true -> int4
        if self.text_quant == "auto" && self.text_int4 {
            self.text_quant = "int4".to_string();
        }
        self.text_int4 = self.text_quant == "int4";

        self.gpu_limit = normalize_gpu_limit(self.gpu_limit);

        self.extra_models_dirs = self
            .extra_models_dirs
            .iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();

        if !(1024..=65535).contains(&self.mcp_lan_port) {
            self.mcp_lan_port = 17890;
        }
    }

    /// 原子写：读取磁盘已有对象 -> merge 已知键 -> 临时文件 -> fsync -> rename 覆盖。
    /// merge 保证未知键（旧版本/其它端写入）首次保存不丢失（P2-03）。
    pub fn save_atomic(&self, path: &Path) -> AppResult<()> {
        let _guard = CONFIG_IO_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        // 1) 读取磁盘旧对象（UTF-8/GBK 兼容），非法/缺失视为空对象。
        let mut merged: Map<String, Value> = if path.is_file() {
            read_text_utf8_or_gbk(path)
                .ok()
                .and_then(|t| serde_json::from_str::<Value>(&t).ok())
                .and_then(|v| v.as_object().cloned())
                .unwrap_or_default()
        } else {
            Map::new()
        };
        // 2) 用当前 struct 的已知键覆盖（未知键保留）。
        if let Value::Object(fresh) = serde_json::to_value(self)? {
            for (k, v) in fresh {
                merged.insert(k, v);
            }
        }
        // 3) 同时写规范键，保证上游 v0.4.15 契约字段落盘（值用下划线 hf_mirror）。
        merged.insert(
            "model_download_source".to_string(),
            Value::String(self.model_source.as_canonical_str().to_string()),
        );
        let payload = serde_json::to_string_pretty(&Value::Object(merged))?;
        crate::fsutil::atomic_write_string(path, &payload).map_err(AppError::Io)
    }

    /// 面向前端的公开视图：密钥/token 脱敏，补充兼容字段（has_llm_key / gpu_device、
    /// `model_source` 本地键 + `model_download_source` 上游规范键）。
    pub fn public_view(&self) -> Value {
        let mut obj = serde_json::to_value(self).unwrap_or_else(|_| Value::Object(Map::new()));
        if let Value::Object(ref mut map) = obj {
            map.insert("llm_api_key".to_string(), Value::String(String::new()));
            map.insert("mcp_lan_token".to_string(), Value::String(String::new()));
            map.insert(
                "has_llm_key".to_string(),
                Value::Bool(!self.llm_api_key.trim().is_empty()),
            );
            // 本地前端沿用连字符值；上游契约使用下划线规范值。
            map.insert(
                "model_source".to_string(),
                Value::String(self.model_source.as_str().to_string()),
            );
            map.insert(
                "model_download_source".to_string(),
                Value::String(self.model_source.as_canonical_str().to_string()),
            );
        }
        obj
    }

    /// 模型根目录（空 -> None）。
    pub fn models_path(&self) -> Option<&str> {
        if self.models_dir.trim().is_empty() {
            None
        } else {
            Some(self.models_dir.trim())
        }
    }

    /// 合并来自 `/api/settings` 的部分更新 JSON。
    /// 对 `model_download_source` / `model_source` 非法值返回 400（AppError::invalid），
    /// 对齐 app.py:11187（BASE-02 AC⑥）。
    pub fn apply_patch(&mut self, patch: &Value) -> AppResult<()> {
        let obj = patch
            .as_object()
            .ok_or_else(|| AppError::invalid("设置请求体必须是 JSON 对象"))?;
        for key in ["model_download_source", "model_source"] {
            if let Some(v) = obj.get(key) {
                if v.is_null() {
                    continue;
                }
                let raw = v.as_str().unwrap_or("");
                if ModelSource::try_parse(raw).is_none() {
                    return Err(AppError::invalid(format!(
                        "非法的模型下载源路由：{}。可选值：auto / hf_mirror / huggingface / modelscope。",
                        raw
                    )));
                }
            }
        }
        if let Some(v) = obj.get("preview_mode") {
            if !v.is_null() {
                let raw = v.as_str().unwrap_or("").trim().to_ascii_lowercase();
                if !["auto", "taeh3_12", "taeh3_24", "linear", "off"].contains(&raw.as_str()) {
                    return Err(AppError::invalid(format!(
                        "非法的预览模式：{}。可选值：auto / taeh3_12 / taeh3_24 / linear / off。",
                        raw
                    )));
                }
            }
        }
        // B17：端口严格校验并拒绝截断回绕（70000 不能静默变成 4464）。
        if let Some(v) = obj.get("mcp_lan_port") {
            if !v.is_null() {
                let valid = v
                    .as_u64()
                    .and_then(|n| u16::try_from(n).ok())
                    .filter(|p| (1024..=65535).contains(p));
                if valid.is_none() {
                    return Err(AppError::invalid("LAN MCP 端口必须是 1024~65535 之间的整数"));
                }
            }
        }
        apply_saved(self, obj);
        self.normalize();
        Ok(())
    }
}

/// 把 JSON 对象的已知键吸收进 Config（忽略未知键与 null）。
/// 模型源键：`model_download_source`（新，优先）> `model_source`（旧别名，Q1 迁移）。
fn apply_saved(cfg: &mut Config, obj: &Map<String, Value>) {
    macro_rules! set_str {
        ($field:ident) => {
            if let Some(v) = obj.get(stringify!($field)) {
                if !v.is_null() {
                    cfg.$field = v.as_str().unwrap_or("").to_string();
                }
            }
        };
    }
    macro_rules! set_bool {
        ($field:ident) => {
            if let Some(v) = obj.get(stringify!($field)) {
                if let Some(b) = v.as_bool() {
                    cfg.$field = b;
                }
            }
        };
    }
    macro_rules! set_i32 {
        ($field:ident) => {
            if let Some(v) = obj.get(stringify!($field)) {
                if let Some(n) = v.as_i64() {
                    cfg.$field = n as i32;
                }
            }
        };
    }
    macro_rules! set_f64 {
        ($field:ident) => {
            if let Some(v) = obj.get(stringify!($field)) {
                if let Some(n) = v.as_f64() {
                    cfg.$field = n;
                }
            }
        };
    }

    set_str!(user_mode);
    set_str!(user_ui_mode);
    set_str!(models_dir);
    set_str!(preview_mode);
    set_bool!(queue_notify_desktop);
    set_bool!(queue_notify_sound);
    set_str!(vram_policy);
    set_str!(vram_budget_mode);
    set_str!(ram_budget_mode);
    set_str!(spill_dir);
    set_str!(text_quant);
    set_str!(llm_api_base);
    set_str!(llm_model);
    set_str!(mcp_lan_token);
    set_bool!(onboarding_done);
    set_bool!(text_int4);
    set_bool!(comfyui_fallback);
    set_bool!(llm_auto_analyze);
    set_bool!(mcp_lan_enabled);
    set_bool!(expert_override_default);
    set_bool!(ffmpeg_skip_path);
    set_bool!(ffmpeg_path_calibrated);
    set_str!(ffmpeg_path_dir);
    set_bool!(mcp_firewall_enabled);
    set_bool!(auto_save);
    set_bool!(tela_models_persist);
    set_i32!(gpu_device);
    set_i32!(gpu_limit);
    set_f64!(vram_budget_custom_gb);
    set_f64!(ram_budget_custom_gb);

    // llm_api_key: null 表示"不修改"，字符串按原文落盘（空串表示清空）。
    if let Some(v) = obj.get("llm_api_key") {
        if !v.is_null() {
            cfg.llm_api_key = v.as_str().unwrap_or("").to_string();
        }
    }
    // B17：显式清除语义（null 仍表示不修改，避免脱敏空输入框误清）。
    if obj.get("clear_llm_api_key").and_then(|v| v.as_bool()) == Some(true) {
        cfg.llm_api_key.clear();
    }
    // 端口：只接受 u16 范围内的值，非法值在加载时忽略（设置接口 400 在 apply_patch 中处理）。
    if let Some(v) = obj.get("mcp_lan_port") {
        if let Some(port) = v.as_u64().and_then(|n| u16::try_from(n).ok()) {
            cfg.mcp_lan_port = port;
        }
    }
    // extra_models_dirs
    if let Some(v) = obj.get("extra_models_dirs") {
        if let Some(arr) = v.as_array() {
            cfg.extra_models_dirs = arr
                .iter()
                .filter_map(|x| x.as_str())
                .map(|s| s.to_string())
                .collect();
        }
    }
    // workspace_prefs（对象 JSON，整体替换）
    if let Some(v) = obj.get("workspace_prefs") {
        if v.is_object() {
            cfg.workspace_prefs = v.clone();
        }
    }
    // 模型源：新键优先，旧键兜底迁移（Q1）。非法值容错为 Auto（设置接口的 400 在 apply_patch 中处理）。
    if let Some(raw) = obj
        .get("model_download_source")
        .and_then(|v| v.as_str())
        .or_else(|| obj.get("model_source").and_then(|v| v.as_str()))
    {
        cfg.model_source = ModelSource::parse(raw);
    }
}

fn normalize_choice(raw: &str, allowed: &[&str], default: &str) -> String {
    let v = raw.trim().to_ascii_lowercase();
    if allowed.contains(&v.as_str()) {
        v
    } else {
        default.to_string()
    }
}

fn normalize_gpu_limit(raw: i32) -> i32 {
    if raw <= 0 {
        0
    } else {
        raw.max(10).min(100)
    }
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_source_parse() {
        assert_eq!(ModelSource::parse("auto"), ModelSource::Auto);
        assert_eq!(ModelSource::parse("modelscope"), ModelSource::Modelscope);
        assert_eq!(ModelSource::parse("HF-MIRROR"), ModelSource::HfMirror);
        assert_eq!(ModelSource::parse("hf_mirror"), ModelSource::HfMirror);
        assert_eq!(ModelSource::parse("garbage"), ModelSource::Auto);
        assert_eq!(ModelSource::try_parse("garbage"), None);
        assert_eq!(ModelSource::try_parse("hf_mirror"), Some(ModelSource::HfMirror));
    }

    #[test]
    fn canonical_str_uses_underscore() {
        assert_eq!(ModelSource::HfMirror.as_str(), "hf-mirror");
        assert_eq!(ModelSource::HfMirror.as_canonical_str(), "hf_mirror");
        assert_eq!(ModelSource::Auto.as_canonical_str(), "auto");
    }

    #[test]
    fn missing_model_source_defaults_auto() {
        let cfg = Config::default();
        assert_eq!(cfg.model_source, ModelSource::Auto);
        assert_eq!(cfg.auto_save, true);
        assert_eq!(cfg.tela_models_persist, false);
        assert!(cfg.workspace_prefs.is_object());
    }

    #[test]
    fn legacy_model_source_migrates() {
        // 旧配置仅含 model_source=hf-mirror（连字符）→ 迁移为 HfMirror，不回退 auto。
        let saved: Map<String, Value> = serde_json::from_str(r#"{"model_source":"hf-mirror"}"#).unwrap();
        let mut cfg = Config::default();
        apply_saved(&mut cfg, &saved);
        assert_eq!(cfg.model_source, ModelSource::HfMirror);
    }

    #[test]
    fn new_key_takes_precedence_over_legacy() {
        let saved: Map<String, Value> = serde_json::from_str(
            r#"{"model_source":"modelscope","model_download_source":"huggingface"}"#,
        )
        .unwrap();
        let mut cfg = Config::default();
        apply_saved(&mut cfg, &saved);
        assert_eq!(cfg.model_source, ModelSource::Huggingface);
    }

    #[test]
    fn apply_patch_rejects_illegal_source() {
        let mut cfg = Config::default();
        let err = cfg
            .apply_patch(&serde_json::json!({"model_download_source": "bogus"}))
            .unwrap_err();
        assert_eq!(err.code(), 1007, "非法下载源应返回 400(INVALID_INPUT)");
    }

    #[test]
    fn public_view_emits_both_source_keys() {
        let mut cfg = Config::default();
        cfg.model_source = ModelSource::HfMirror;
        let v = cfg.public_view();
        assert_eq!(v["model_source"], "hf-mirror");
        assert_eq!(v["model_download_source"], "hf_mirror");
    }

    #[test]
    fn public_view_masks_secrets() {
        let mut cfg = Config::default();
        cfg.llm_api_key = "sk-secret".to_string();
        cfg.mcp_lan_token = "tok".to_string();
        let v = cfg.public_view();
        assert_eq!(v["llm_api_key"], "");
        assert_eq!(v["mcp_lan_token"], "");
        assert_eq!(v["has_llm_key"], true);
    }

    #[test]
    fn b17_llm_key_clear_semantics_and_port_validation() {
        let mut cfg = Config::default();
        cfg.llm_api_key = "sk-secret".to_string();
        // null 表示不修改
        cfg.apply_patch(&serde_json::json!({"llm_api_key": null})).unwrap();
        assert_eq!(cfg.llm_api_key, "sk-secret");
        // 显式 clear_llm_api_key 清除
        cfg.apply_patch(&serde_json::json!({"clear_llm_api_key": true})).unwrap();
        assert_eq!(cfg.llm_api_key, "");
        // 显式空串同样清空
        cfg.llm_api_key = "sk-again".to_string();
        cfg.apply_patch(&serde_json::json!({"llm_api_key": ""})).unwrap();
        assert_eq!(cfg.llm_api_key, "");

        // 端口合法值生效
        cfg.apply_patch(&serde_json::json!({"mcp_lan_port": 17890})).unwrap();
        assert_eq!(cfg.mcp_lan_port, 17890);
        // 超范围/低位/非整数均返回 400，不再截断回绕
        for bad in [serde_json::json!(70000), serde_json::json!(65536), serde_json::json!(1023), serde_json::json!("6000")] {
            let mut c = Config::default();
            let err = c.apply_patch(&serde_json::json!({"mcp_lan_port": bad})).unwrap_err();
            assert_eq!(err.code(), 1007, "非法端口应返回 400: {}", bad);
            assert_eq!(c.mcp_lan_port, Config::default().mcp_lan_port);
        }
    }

    #[test]
    fn atomic_roundtrip_preserves_unknown_keys() {
        let dir = std::env::temp_dir().join(format!("tela_cfg_test_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("TelaStudio.conf");
        // 预置带未知键的配置。
        fs::write(
            &path,
            r#"{"gpu_device":3,"future_key":{"keep":true},"model_source":"hf-mirror"}"#,
        )
        .unwrap();
        let loaded = Config::from_file(&path);
        assert_eq!(loaded.model_source, ModelSource::HfMirror);
        assert_eq!(loaded.gpu_device, 3);
        loaded.save_atomic(&path).unwrap();
        let raw: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(raw["future_key"]["keep"], true, "未知键必须在 merge 保存后保留");
        assert_eq!(raw["model_download_source"], "hf_mirror");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_studio_config_json_migrates_on_app_state_init() {
        let root = std::env::temp_dir().join(format!(
            "tela_cfg_migrate_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let legacy = root.join("studio_config.json");
        let original = r#"{"gpu_device":4,"future_key":{"keep":true},"model_source":"hf-mirror"}"#;
        fs::write(&legacy, original).unwrap();

        let state = crate::app_state::AppState::new(crate::paths::AppPaths::from_root(root.clone()));
        let cfg = state.config_snapshot();
        assert_eq!(cfg.gpu_device, 4, "旧配置字段必须迁移到内存状态");
        assert_eq!(cfg.model_source, ModelSource::HfMirror);
        let migrated = root.join("TelaStudio.conf");
        assert!(migrated.is_file(), "启动后应生成 TelaStudio.conf");
        assert!(!legacy.exists(), "旧 studio_config.json 应已迁移移走");
        assert_eq!(fs::read_to_string(&migrated).unwrap(), original, "迁移不得改写 JSON 内容");

        // 迁移后的新路径继续按 JSON 格式 merge 保存，未知键与字段均保留。
        let mut next = cfg;
        next.gpu_device = 5;
        next.save_atomic(&state.paths.config_file).unwrap();
        let raw: Value = serde_json::from_str(&fs::read_to_string(&migrated).unwrap()).unwrap();
        assert_eq!(raw["gpu_device"], 5);
        assert_eq!(raw["future_key"]["keep"], true);
        let _ = fs::remove_dir_all(&root);
    }
}
