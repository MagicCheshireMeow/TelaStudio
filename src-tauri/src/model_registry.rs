//! 模型注册表（T03）：40 条 MODEL_CATALOG（从 Python 完整移植，内嵌 JSON），
//! 10 类 safetensors header 检查、build_bundle_model_ids、_is_valid_downloaded_model 等价校验。

use crate::source_probe::SourceKind;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::UNIX_EPOCH;

/// diffusion 模型 header 检查结果缓存：key=path，value=(mtime_ns, size, gpu_cc, result)。
/// 模型文件未变化时复用，避免每次模型扫描（8s TTL 过期后）重复读取/解析 safetensors header。
static DIFFUSION_HEADER_CACHE: OnceLock<Mutex<HashMap<String, (u128, u64, i32, Value)>>> = OnceLock::new();

/// 40 条模型目录（从 studio/model_registry.py 原样导出，编译期内联）。
const CATALOG_JSON: &str = include_str!("catalog.json");

/// 单个模型条目（含双源字段 ms_*/hf_*）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelEntry {
    pub id: String,
    pub name: String,
    pub category: String,
    pub filename: String,
    #[serde(default)]
    pub alt_filenames: Vec<String>,
    #[serde(default)]
    pub size_gb: f64,
    #[serde(default)]
    pub group: String,
    #[serde(default)]
    pub precision: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub badge: String,
    #[serde(default)]
    pub desc: String,
    #[serde(default)]
    pub ms_repo: Option<String>,
    #[serde(default)]
    pub ms_path: Option<String>,
    #[serde(default)]
    pub hf_repo: Option<String>,
    #[serde(default)]
    pub hf_path: Option<String>,
    // 额外元数据（upscaler_family / scale_factor / variant 等）保真。
    #[serde(flatten)]
    pub extra: Value,
}

impl ModelEntry {
    /// 该模型在指定源是否有完整映射（HfMirror 与 HuggingFace 共用 hf_* 映射）。
    pub fn source_available(&self, kind: SourceKind) -> bool {
        match kind {
            SourceKind::ModelScope => {
                self.ms_repo
                    .as_ref()
                    .map(|s| !s.is_empty())
                    .unwrap_or(false)
                    && self
                        .ms_path
                        .as_ref()
                        .map(|s| !s.is_empty())
                        .unwrap_or(false)
            }
            SourceKind::HuggingFace | SourceKind::HfMirror => {
                self.hf_repo
                    .as_ref()
                    .map(|s| !s.is_empty())
                    .unwrap_or(false)
                    && self
                        .hf_path
                        .as_ref()
                        .map(|s| !s.is_empty())
                        .unwrap_or(false)
            }
        }
    }

    /// 目标分类目录（相对 models_dir）。
    pub fn category_dir(&self) -> &str {
        &self.category
    }
}

/// 加载目录（缓存）。
pub fn catalog() -> &'static Vec<ModelEntry> {
    static CATALOG: OnceLock<Vec<ModelEntry>> = OnceLock::new();
    CATALOG.get_or_init(|| {
        serde_json::from_str(CATALOG_JSON).unwrap_or_else(|err| {
            eprintln!("[model_registry] catalog JSON 解析失败: {}", err);
            Vec::new()
        })
    })
}

/// 按 id 查找。
pub fn by_id(id: &str) -> Option<&'static ModelEntry> {
    catalog().iter().find(|m| m.id == id)
}

/// 按 id 批量查找（去重保序，跳过无效 id）。
pub fn resolve_ids(ids: &[String]) -> Vec<&'static ModelEntry> {
    let mut seen = std::collections::HashSet::new();
    ids.iter()
        .filter_map(|id| {
            if seen.insert(id.as_str()) {
                by_id(id)
            } else {
                None
            }
        })
        .collect()
}

/// 组合下载模型 ID（等价 build_bundle_model_ids，:1412-1501）。
pub fn build_bundle_model_ids(precision: &str, playstyles: &[String], gpu_cc: i32) -> Vec<String> {
    let mut prec = precision.trim().to_ascii_lowercase();
    if prec == "nvfp4" && gpu_cc > 0 && gpu_cc < 120 {
        prec = "int4".to_string();
    }
    if !matches!(prec.as_str(), "nvfp4" | "int4" | "int8") {
        prec = if gpu_cc >= 120 { "nvfp4" } else { "int4" }.to_string();
    }

    let text_enc_id = match prec.as_str() {
        "nvfp4" => "qwen3vl_nvfp4_awq",
        "int8" => "qwen3vl_int8",
        _ => "qwen3vl_int4",
    };

    let chosen_owned: std::collections::HashSet<String> = playstyles
        .iter()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    let has = |s: &str| chosen_owned.contains(s);

    let base_styles = ["swap", "image", "video", "remake"];
    let upscale_styles = [
        "upscale",
        "upscale_relayvsr",
        "upscale_relayvsr_x4",
        "upscale_seedvr2_3b",
        "upscale_seedvr2_7b",
    ];
    let addon_styles = ["latent_upscaler", "latent_upscaler_lms", "controlnet_v2"];
    let any_base = base_styles.iter().any(|s| has(s));
    let any_upscale = upscale_styles.iter().any(|s| has(s));
    let any_addon = addon_styles.iter().any(|s| has(s));
    let base_swap_only = !any_base && !any_upscale && !any_addon;

    let mut ids: Vec<String> = Vec::new();
    if any_base || base_swap_only {
        ids.extend([
            text_enc_id.to_string(),
            "video_vae_int8".into(),
            "audio_vae_fp32".into(),
            "image_vae_2d".into(),
        ]);
    }

    if base_swap_only || has("swap") {
        match prec.as_str() {
            "nvfp4" => ids.push("dit_ref2va_nvfp4".into()),
            "int8" => ids.push("dit_singularity_int8".into()),
            _ => ids.push("dit_ref2va_int4".into()),
        }
        ids.push("lora_pika_ref2va_6step".into());
    }
    if has("image") {
        if prec == "nvfp4" && (gpu_cc == 0 || gpu_cc >= 120) {
            ids.push("dit_image_nvfp4".into());
        } else {
            ids.push("dit_image_int4".into());
        }
    }
    if has("video") {
        match prec.as_str() {
            "nvfp4" => ids.push("dit_fl2va_nvfp4".into()),
            "int8" => ids.push("dit_fl2va_int8".into()),
            _ => ids.push("dit_fl2va_int4".into()),
        }
        ids.push("lora_lightx2v_fl2va_8step".into());
    }
    if has("remake") {
        match prec.as_str() {
            "nvfp4" => ids.extend([
                "dit_viggle_remake_swap_nvfp4".into(),
                "dit_viggle_remake_edit_nvfp4".into(),
            ]),
            "int4" => ids.extend([
                "dit_viggle_remake_swap_int4".into(),
                "dit_viggle_remake_edit_int4".into(),
            ]),
            _ => ids.extend([
                "dit_viggle_remake_swap_int8".into(),
                "dit_viggle_remake_edit_int8".into(),
            ]),
        }
    }

    if has("upscale") || has("upscale_relayvsr") {
        ids.extend(["relayvsr_x2_dit".into(), "relayvsr_x2_vae".into()]);
    }
    if has("upscale_relayvsr_x4") {
        ids.extend(["relayvsr_x4_dit".into(), "relayvsr_x4_vae".into()]);
    }
    if has("upscale_seedvr2_3b") {
        ids.extend(["seedvr2_3b_dit".into(), "seedvr2_ema_vae".into()]);
    }
    if has("upscale_seedvr2_7b") {
        ids.extend(["seedvr2_7b_sharp_dit".into(), "seedvr2_ema_vae".into()]);
    }
    if has("latent_upscaler") {
        ids.push("latent_upscaler_3d_conv".into());
    }
    if has("latent_upscaler_lms") {
        ids.push("latent_upscaler_lms_v01".into());
    }
    if has("controlnet_v2") {
        ids.push("controlnet_union_v2_int8".into());
    }

    // 保序去重。
    let mut seen = std::collections::HashSet::new();
    ids.into_iter()
        .filter(|id| seen.insert(id.clone()))
        .collect()
}

// ===================== safetensors header 检查 =====================

/// 读取 safetensors header（等价 :789-818）：前 8 字节长度 + JSON，含截断校验。
pub fn read_safetensors_header(file_path: &Path) -> Result<Value, String> {
    let size = std::fs::metadata(file_path)
        .map(|m| m.len())
        .map_err(|e| format!("读取文件失败: {}", e))?;
    if size < 16 {
        return Err("文件损坏或未下载完整".to_string());
    }
    let mut file = File::open(file_path).map_err(|e| format!("打开文件失败: {}", e))?;
    let mut len_bytes = [0u8; 8];
    file.read_exact(&mut len_bytes)
        .map_err(|_| "文件损坏或未下载完整".to_string())?;
    let header_len = u64::from_le_bytes(len_bytes);
    if header_len == 0 || header_len > 100 * 1024 * 1024 || 8 + header_len > size {
        return Err("safetensors 文件头损坏或下载残缺".to_string());
    }
    let mut buf = vec![0u8; header_len as usize];
    file.read_exact(&mut buf)
        .map_err(|_| "safetensors 文件头损坏或下载残缺".to_string())?;
    let text = String::from_utf8_lossy(&buf);
    let header: Value =
        serde_json::from_str(&text).map_err(|e| format!("非标准 safetensors 文件头: {}", e))?;
    let obj = header
        .as_object()
        .ok_or_else(|| "非标准 safetensors 文件头".to_string())?;

    // 截断 sanity check：max(data_offsets[1]) <= size - 8 - header_len
    let mut max_end: u64 = 0;
    for (k, meta) in obj {
        if k == "__metadata__" {
            continue;
        }
        if let Some(offs) = meta.get("data_offsets").and_then(|v| v.as_array()) {
            if offs.len() == 2 {
                if let Some(end) = offs[1].as_u64() {
                    if end > max_end {
                        max_end = end;
                    }
                }
            }
        }
    }
    if max_end > 0 && 8 + header_len + max_end > size {
        return Err("文件未下载完整（截断残件，请重新下载）".to_string());
    }
    Ok(header)
}

/// 通用 header 有效性判断：读取成功 + 至少有一个张量键。
fn header_basic_valid(header: &Value) -> bool {
    header
        .as_object()
        .map(|m| m.keys().any(|k| k != "__metadata__"))
        .unwrap_or(false)
}

/// v0.5.2 / PR #47：Kohya 格式 H3 LoRA 张量键判定（不依赖文件名含 h3/minimax）。
fn is_kohya_h3_lora_key(key: &str) -> bool {
    let low = key.to_ascii_lowercase();
    let rest = if let Some(r) = low.strip_prefix("lora_unet_diffusion_model_") {
        r
    } else if let Some(r) = low.strip_prefix("lora_unet_") {
        r
    } else {
        return false;
    };
    if rest.starts_with("audio_patch_proj.") {
        return true;
    }
    let Some(after) = rest.strip_prefix("blocks_") else {
        return false;
    };
    let digits = after.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits == 0 {
        return false;
    }
    let suffix = &after[digits..];
    suffix.starts_with("_attn_qkv_proj.")
        || suffix.starts_with("_attn_out_proj.")
        || suffix.starts_with("_mlp_fc1.")
        || suffix.starts_with("_mlp_fc2.")
}

/// 等价上游 `is_non_h3_safetensors`：明确识别 SDXL / Flux 等非 H3 LoRA 结构。
pub fn is_non_h3_safetensors(name_low: &str, keys: &[String]) -> bool {
    if is_h3_related_filename(name_low) {
        return false;
    }
    if keys.iter().take(200).any(|k| is_kohya_h3_lora_key(k)) {
        return false;
    }
    keys.iter().any(|k| {
        let l = k.to_ascii_lowercase();
        l.contains("lora_unet_down_blocks_")
            || l.contains("lora_te1_text_model_encoder_layers")
            || l.contains("double_blocks.")
            || l.contains("lora_unet_double_blocks_")
            || l.contains("single_blocks.")
    })
}

/// 检查 LoRA / DWD adapter（等价 inspect_h3_lora_header :820 + PR #47 Kohya 识别）。
pub fn inspect_lora_header(path: &Path) -> Value {
    let name_low = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match read_safetensors_header(path) {
        Ok(h) => {
            let keys: Vec<String> = h
                .as_object()
                .map(|m| {
                    m.keys()
                        .filter(|k| k.as_str() != "__metadata__")
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            let has_lora = keys.iter().any(|k| k.to_ascii_lowercase().contains("lora"));
            let non_h3 = is_non_h3_safetensors(&name_low, &keys);
            let kohya_h3 = keys.iter().take(200).any(|k| is_kohya_h3_lora_key(k));
            let is_h3_family = !non_h3 && (kohya_h3 || is_h3_related_filename(&name_low));
            let valid_tela_lora = has_lora && is_h3_family && !keys.is_empty();
            let reason = if non_h3 {
                "非 H3 架构 LoRA（SDXL / Flux 等），Tela 不支持"
            } else if !valid_tela_lora {
                "未识别为可用 H3 LoRA"
            } else {
                ""
            };
            json!({
                "valid": valid_tela_lora,
                "valid_tela_lora": valid_tela_lora,
                "is_dwd_adapter": keys.iter().any(|k| k.contains("dwd") || k.contains("adapter")),
                "is_h3_family": is_h3_family,
                "role": "any",
                "reason": reason,
            })
        }
        Err(e) => json!({"valid": false, "valid_tela_lora": false, "is_h3_family": false, "reason": e}),
    }
}

/// 检查 diffusion model（等价上游 catalog/headers.py::inspect_safetensors_header）。
/// v0.5.0 迁移：新增 `is_unpruned_adaln` 识别（has_time_embedder && !has_adaln_table
/// && precision∉{int4,nvfp4}），对齐 headers.py:204；rank-8 投影由 tela v0.5.21 内核完成（Q6）。
pub fn inspect_diffusion_header(path: &Path, gpu_cc: i32) -> Value {
    let sig = std::fs::metadata(path).ok().map(|m| {
        let mtime_ns = m
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        (mtime_ns, m.len())
    });
    let key = path.to_string_lossy().to_string();
    if let Some((mtime_ns, size)) = sig {
        if let Some(cache) = DIFFUSION_HEADER_CACHE.get() {
            if let Ok(guard) = cache.lock() {
                if let Some((cm, cs, cg, value)) = guard.get(&key) {
                    if *cm == mtime_ns && *cs == size && *cg == gpu_cc {
                        return value.clone();
                    }
                }
            }
        }
    }
    let value = inspect_diffusion_header_uncached(path, gpu_cc);
    if let Some((mtime_ns, size)) = sig {
        let cache = DIFFUSION_HEADER_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
        if let Ok(mut guard) = cache.lock() {
            if guard.len() >= 256 {
                guard.clear();
            }
            guard.insert(key, (mtime_ns, size, gpu_cc, value.clone()));
        }
    }
    value
}

fn inspect_diffusion_header_uncached(path: &Path, gpu_cc: i32) -> Value {
    match read_safetensors_header(path) {
        Ok(h) => {
            let valid = header_basic_valid(&h);
            let keys: Vec<&str> = h
                .as_object()
                .map(|m| m.keys().map(|s| s.as_str()).filter(|k| *k != "__metadata__").collect())
                .unwrap_or_default();
            let has_adaln_table = keys.iter().any(|k| k.contains("adaln_t_table") || k.contains("time_embedder.table"));
            let has_time_embedder = keys.iter().any(|k| k.contains("time_embedder.") && !k.contains("time_embedder.table"));
            let has_nvfp4_scales = keys.iter().take(150).any(|k| k.contains("weight_scale_2"));
            let has_int4_qweight = keys.iter().take(150).any(|k| k.contains("q_weight") || k.contains("qweight"));
            let name_low = path.file_name().and_then(|n| n.to_str()).unwrap_or("").to_ascii_lowercase();
            let precision = if name_low.contains("fp8") {
                "fp8"
            } else if name_low.contains("nvfp4") || has_nvfp4_scales {
                "nvfp4"
            } else if name_low.contains("int4") || name_low.contains("w4a4") || name_low.contains("w4a8") || has_int4_qweight {
                "int4"
            } else if name_low.contains("int8") || name_low.contains("convrot") {
                "int8"
            } else if name_low.contains("bf16") {
                "bf16"
            } else {
                "other"
            };
            // 未剪枝 AdaLN：含 time_embedder 但无 adaln_t_table，且非 int4/nvfp4 sidecar（headers.py:203-207）。
            let is_unpruned_adaln = has_time_embedder && !has_adaln_table && precision != "int4" && precision != "nvfp4";
            let reason = if !valid {
                "缺少张量"
            } else if is_unpruned_adaln {
                "未剪枝原版（缺 adaln_t_table），需 tela v0.5.21+ 内核加载期 rank-8 AdaLN 投影"
            } else if precision == "nvfp4" && gpu_cc > 0 && gpu_cc < 120 {
                "Blackwell RTX 50 系专属 (sm_120+)，当前显卡无法运行"
            } else {
                ""
            };
            json!({
                "valid": valid,
                "reason": reason,
                "is_unpruned_adaln": is_unpruned_adaln,
                "has_adaln_table": has_adaln_table,
                "precision": precision,
            })
        }
        Err(e) => json!({"valid": false, "reason": e, "is_unpruned_adaln": false}),
    }
}

/// 检查 text encoder（等价 inspect_text_encoder_header :1321 + v0.5.1 分组 W4/W6 拒绝）。
pub fn inspect_text_encoder_header(path: &Path, _gpu_cc: i32, _allow_ampere_nvfp4: bool) -> Value {
    let name_low = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match read_safetensors_header(path) {
        Ok(h) => {
            let valid = header_basic_valid(&h);
            let keys: Vec<&str> = h
                .as_object()
                .map(|m| m.keys().map(|s| s.as_str()).filter(|k| *k != "__metadata__").collect())
                .unwrap_or_default();
            let is_h3 = is_h3_related_filename(&name_low)
                || keys.iter().any(|k| k.to_ascii_lowercase().contains("qwen3vl"));
            if keys.iter().any(|k| k.ends_with(".weight_s_rel")) {
                return json!({
                    "valid": false,
                    "is_h3": is_h3,
                    "precision": "w4_grouped",
                    "reason": "ComfyUI 分组 w4/w6 编码器（weight_s_rel），Tela 暂不支持这种格式",
                });
            }
            let precision = if name_low.contains("nvfp4") || keys.iter().take(200).any(|k| k.contains("weight_scale_2")) {
                "nvfp4"
            } else if name_low.contains("int4") || name_low.contains("w4a8") || keys.iter().take(200).any(|k| k.contains("qweight") || k.contains("q_weight")) {
                "int4"
            } else if name_low.contains("int8") || name_low.contains("convrot") {
                "int8"
            } else {
                "bf16"
            };
            let reason = if !valid { "缺少张量" } else { "" };
            json!({
                "valid": valid,
                "is_h3": is_h3,
                "precision": precision,
                "reason": reason,
            })
        }
        Err(e) => json!({"valid": false, "is_h3": false, "reason": e}),
    }
}

/// 检查 upscaler（等价 inspect_upscaler_header :954）。
pub fn inspect_upscaler_header(path: &Path) -> Value {
    match read_safetensors_header(path) {
        Ok(h) => {
            let valid = header_basic_valid(&h);
            json!({"valid": valid, "reason": if valid { "" } else { "缺少张量" }})
        }
        Err(e) => json!({"valid": false, "reason": e}),
    }
}

/// 检查 upscaler VAE（等价 inspect_upscaler_vae_header :1058）。
pub fn inspect_upscaler_vae_header(path: &Path) -> Value {
    inspect_upscaler_header(path)
}

/// 检查 latent upscaler（等价 inspect_latent_upscaler_header :1098）。
pub fn inspect_latent_upscaler_header(path: &Path) -> Value {
    inspect_upscaler_header(path)
}

/// 检查 ControlNet（等价 inspect_controlnet_header :1159）。
pub fn inspect_controlnet_header(path: &Path) -> Value {
    inspect_upscaler_header(path)
}

/// 检查 dial（等价 inspect_dial_header :1244）：小文件 (>=16B)，仅校验 header 可读。
pub fn inspect_dial_header(path: &Path) -> Value {
    match read_safetensors_header(path) {
        Ok(_) => json!({"valid": true, "reason": ""}),
        Err(e) => json!({"valid": false, "reason": e}),
    }
}

/// 判断已下载模型是否有效（等价 app.py::_is_valid_downloaded_model :11772）。
pub fn is_valid_downloaded_model(path: &Path, category: &str, gpu_cc: i32) -> bool {
    let min_bytes: u64 = if category == "dials" {
        16
    } else {
        5 * 1024 * 1024
    };
    match std::fs::metadata(path) {
        Ok(m) if m.len() >= min_bytes => {}
        _ => return false,
    }
    let valid = match category {
        "diffusion_models" => inspect_diffusion_header(path, gpu_cc)
            .get("valid")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        "text_encoders" => inspect_text_encoder_header(path, gpu_cc, true)
            .get("valid")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        "latent_upscale_models" => inspect_latent_upscaler_header(path)
            .get("valid")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        "model_patches" => inspect_controlnet_header(path)
            .get("valid")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        "dials" => inspect_dial_header(path)
            .get("valid")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        _ => read_safetensors_header(path).is_ok(),
    };
    valid
}

/// 判断文件名是否 H3 相关（等价 is_h3_related_filename :760）。
pub fn is_h3_related_filename(name_low: &str) -> bool {
    let n = name_low.to_ascii_lowercase();
    n.contains("h3")
        || n.contains("minimax")
        || n.contains("relayvsr")
        || n.contains("seedvr")
        || n.contains("viggle")
        || n.contains("qwen3vl")
        || n.contains("anyflow")
        || n.contains("pi_h3")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_has_40_entries() {
        // v0.5.0 迁移：新增 4 条未剪枝 DiT 识别条目（40 → 44），均为仅本地识别、无下载源。
        // v0.5.2 迁移：新增 TAEH3 实时预览解码器条目（44 → 45）。
        assert_eq!(catalog().len(), 45);
        assert!(by_id("taeh3_preview_int8").is_some());
        assert_eq!(by_id("taeh3_preview_int8").unwrap().category, "vae_approx");
        let unpruned: Vec<&str> = catalog()
            .iter()
            .filter(|e| e.extra.get("is_unpruned").and_then(|v| v.as_bool()) == Some(true))
            .map(|e| e.id.as_str())
            .collect();
        assert_eq!(unpruned.len(), 4, "须有 4 条未剪枝条目");
        assert!(unpruned.contains(&"dit_fl2va_unpruned_bf16"));
        assert!(unpruned.contains(&"dit_ref2va_unpruned_int8"));
    }

    #[test]
    fn qwen3vl_int4_has_no_ms_mapping() {
        let m = by_id("qwen3vl_int4").unwrap();
        assert!(m.ms_repo.is_none());
        assert!(m.source_available(SourceKind::HuggingFace));
        assert!(!m.source_available(SourceKind::ModelScope));
    }

    #[test]
    fn singularity_has_no_hf_mapping() {
        let m = by_id("dit_singularity_int8").unwrap();
        assert!(m.hf_repo.is_none());
        assert!(m.source_available(SourceKind::ModelScope));
    }

    #[test]
    fn bundle_ids_core() {
        let ids = build_bundle_model_ids("int4", &["swap".into()], 89);
        assert!(ids.contains(&"qwen3vl_int4".to_string()));
        assert!(ids.contains(&"dit_ref2va_int4".to_string()));
        assert!(ids.contains(&"lora_pika_ref2va_6step".to_string()));
    }

    #[test]
    fn safetensors_header_parse() {
        // 构造一个最小合法 safetensors：header {"tensor":{"dtype":"F16","shape":[1],"data_offsets":[0,2]}}
        let header = r#"{"tensor":{"dtype":"F16","shape":[1],"data_offsets":[0,2]}}"#;
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&(header.len() as u64).to_le_bytes());
        bytes.extend_from_slice(header.as_bytes());
        bytes.extend_from_slice(&[0u8, 0u8]);
        let path =
            std::env::temp_dir().join(format!("tela_st_test_{}.safetensors", std::process::id()));
        std::fs::write(&path, &bytes).unwrap();
        let h = read_safetensors_header(&path).unwrap();
        assert!(h.get("tensor").is_some());
        let _ = std::fs::remove_file(&path);
    }


    #[test]
    fn unpruned_adaln_header_detection() {
        // 未剪枝：含 time_embedder.weight 但无 adaln_t_table → is_unpruned_adaln=true。
        let header = json!({            "time_embedder.weight": {"dtype": "F16", "shape": [1]},            "blocks.0.attn.q": {"dtype": "F16", "shape": [1]}        }).to_string();
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&(header.len() as u64).to_le_bytes());
        bytes.extend_from_slice(header.as_bytes());
        bytes.extend_from_slice(&[0u8; 16]);
        let path = std::env::temp_dir().join(format!("minimax_h3_fl2va_bf16_unpruned_{}.safetensors", std::process::id()));
        std::fs::write(&path, &bytes).unwrap();
        let h = inspect_diffusion_header(&path, 120);
        assert_eq!(h["is_unpruned_adaln"], json!(true), "未剪枝头须识别");
        assert_eq!(h["precision"], json!("bf16"));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn pruned_adaln_table_is_not_unpruned() {
        // 已剪枝：含 adaln_t_table → 不标未剪枝。
        let header = json!({            "adaln_t_table": {"dtype": "F16", "shape": [1]},            "time_embedder.weight": {"dtype": "F16", "shape": [1]}        }).to_string();
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&(header.len() as u64).to_le_bytes());
        bytes.extend_from_slice(header.as_bytes());
        bytes.extend_from_slice(&[0u8; 16]);
        let path = std::env::temp_dir().join(format!("minimax_h3_fl2va_pruned_int8_convrot_{}.safetensors", std::process::id()));
        std::fs::write(&path, &bytes).unwrap();
        let h = inspect_diffusion_header(&path, 120);
        assert_eq!(h["is_unpruned_adaln"], json!(false), "含 adaln_t_table 不应标未剪枝");
        let _ = std::fs::remove_file(&path);
    }
}
