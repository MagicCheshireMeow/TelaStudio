//! 引擎参数构造（T04a）：preview-cmd + tela CLI 参数构造（参考 app.py 生成逻辑），
//! 视频/图片尺寸映射、17k+5 帧对齐、非 ASCII 路径 staging。

use crate::errors::{AppError, AppResult};
use serde_json::{json, Map, Value};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// 视频尺寸映射（等价 app.py VIDEO_SIZE_MAP 的常用子集）。
pub fn video_size_map() -> Value {
    let draft = serde_json::json!({"16:9": "448x256", "21:9": "512x224", "9:16": "256x448", "4:3": "384x288", "3:4": "288x384", "1:1": "320x320"});
    json!({
        // v0.5.2：0.1 MP 草稿档（6 纵横比，对齐 media_grid.py VIDEO_SIZE_MAP["0.1"]）。
        "0.1": draft,
        "0.1MP": {"16:9": "448x256", "21:9": "512x224", "9:16": "256x448", "4:3": "384x288", "3:4": "288x384", "1:1": "320x320"},
        "16:9": {"0.5MP": "896x512", "1MP": "1280x720", "2MP": "1920x1080"},
        "9:16": {"0.5MP": "512x896", "1MP": "720x1280", "2MP": "1080x1920"},
        "1:1": {"0.5MP": "768x768", "1MP": "1024x1024", "2MP": "1440x1440"},
        "4:3": {"0.5MP": "832x624", "1MP": "1152x864", "2MP": "1600x1200"},
        "3:4": {"0.5MP": "624x832", "1MP": "864x1152", "2MP": "1200x1600"},
    })
}

/// 图片尺寸映射（v0.5.3：1/2/6/12MP 补齐为 7 档 × 6 纵横比 = 42 组，key = "aspect|megapixels"）。
pub fn image_size_map() -> Value {
    json!({
        "9:16|1": "736x1312",  "9:16|2": "1088x1920", "9:16|4": "1536x2720", "9:16|6": "1856x3296",
        "9:16|8": "2144x3808", "9:16|12": "2592x4608", "9:16|16": "3072x5440",
        "3:4|1": "864x1152",   "3:4|2": "1248x1664",  "3:4|4": "1728x2304",  "3:4|6": "2112x2816",
        "3:4|8": "2432x3264",  "3:4|12": "3008x4000", "3:4|16": "3456x4608",
        "4:3|1": "1152x864",   "4:3|2": "1664x1248",  "4:3|4": "2304x1728",  "4:3|6": "2816x2112",
        "4:3|8": "3264x2432",  "4:3|12": "4000x3008", "4:3|16": "4608x3456",
        "16:9|1": "1312x736",  "16:9|2": "1920x1088", "16:9|4": "2560x1440", "16:9|6": "3296x1856",
        "16:9|8": "3840x2176", "16:9|12": "4608x2592", "16:9|16": "5120x2880",
        "21:9|1": "1536x672",  "21:9|2": "2176x928",  "21:9|4": "3040x1312", "21:9|6": "3744x1600",
        "21:9|8": "4320x1856", "21:9|12": "5280x2272", "21:9|16": "6112x2624",
        "1:1|1": "1024x1024",  "1:1|2": "1408x1408",  "1:1|4": "2048x2048",  "1:1|6": "2464x2464",
        "1:1|8": "2816x2816",  "1:1|12": "3456x3456", "1:1|16": "4096x4096",
    })
}

/// 秒数 -> H3 帧数（17k+5 对齐，等价 app.py::seconds_to_h3_frames）。
/// 目标帧数形如 17k+5（5,22,39,56,73,...），取最接近的。
pub fn seconds_to_h3_frames(seconds: f64, fps: f64) -> i64 {
    let fps = if fps <= 0.0 { 24.0 } else { fps };
    let s = seconds.max(0.5);
    let raw = (s * fps).round() as i64;
    let k = ((raw - 5) as f64 / 17.0).round() as i64;
    (17 * k.max(1) + 5).max(5)
}

/// 将任意帧数对齐到最近的 17k+5（>=5）。
pub fn snap_17k5(frames: i64) -> i64 {
    if frames <= 5 {
        return 5;
    }
    let k = ((frames - 5) as f64 / 17.0).round() as i64;
    (17 * k.max(1) + 5).max(5)
}

/// 将区间按切点分段并对齐到 17k+5（等价 plan_shot_segments 核心）。
pub fn plan_segments(duration: f64, cuts: &[f64], fps: f64) -> Vec<Value> {
    if duration <= 0.0 {
        return Vec::new();
    }
    let fps = if fps <= 0.0 { 24.0 } else { fps };
    let mut bounds: Vec<f64> = vec![0.0];
    for &c in cuts {
        if c > 0.05 && c < duration - 0.05 {
            bounds.push(c);
        }
    }
    bounds.push(duration);
    bounds.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    bounds.dedup_by(|a, b| (*a - *b).abs() < 1e-6);

    // 合并 <22 帧的尾段（等价 app.py:10432-10445）。
    let mut merged: Vec<(f64, f64)> = bounds.windows(2).map(|w| (w[0], w[1])).collect();
    loop {
        if merged.len() <= 1 {
            break;
        }
        let mut merge_at = None;
        for i in (0..merged.len()).rev() {
            let span_frames = ((merged[i].1 - merged[i].0) * fps).round() as i64;
            if span_frames < 22 {
                merge_at = Some(i);
                break;
            }
        }
        match merge_at {
            Some(i) if i > 0 => {
                let end = merged[i].1;
                merged[i - 1].1 = end;
                merged.remove(i);
            }
            Some(0) => {
                let end = merged[0].1;
                merged[1].0 = merged[0].0;
                merged.remove(0);
                let _ = end;
            }
            _ => break,
        }
    }

    merged
        .iter()
        .enumerate()
        .map(|(idx, (st, en))| {
            let avail = ((en - st) * fps).round() as i64;
            json!({
                "index": idx + 1,
                "start_sec": round2(*st),
                "end_sec": round2(*en),
                "duration": round2(en - st),
                "target_frames": snap_17k5(avail.max(5)),
                "avail_frames": avail,
            })
        })
        .collect()
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

/// 构造 tela CLI 参数（预览核心，等价 compile_*_plan 生成的 cmd）。
/// 返回一个可直接展示/执行的 argv 列表；非 ASCII prompt 用 @file staging。
pub fn build_tela_argv(
    exe: &str,
    task: &str,
    params: &Value,
    out_path: &Path,
    seed: i64,
) -> AppResult<Vec<String>> {
    // P1-01：委托 argv.rs 四类编译器（保留旧签名供 preview/单测）。gpu_device 从 params 读取。
    let kind = crate::argv::TaskKind::parse(task)?;
    let gpu_device = params.get("gpu_device").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
    let result = crate::argv::compile(exe, kind, params, out_path, seed, gpu_device)?;
    Ok(result.argv)
}

/// /api/preview-cmd：构造预览计划（不执行），含 readiness 守卫结果。
pub fn preview_cmd(
    state: &crate::app_state::AppState,
    task: &str,
    params: &Value,
) -> AppResult<Value> {
    let cfg = state.config_snapshot();
    let out = state.paths.output_dir.join("videos").join("preview.mp4");
    let seed = params.get("seed").and_then(|v| v.as_i64()).unwrap_or(-1);
    let resolved_seed = crate::queue::resolve_runtime_seed(seed, &Default::default());
    let kind = crate::argv::TaskKind::parse(task)?;
    let gpu_device = cfg.gpu_device;
    // P0-1：高频预览只读轻量能力快照 + 运行期配置/显存上下文，不再构建完整 /api/status。
    let (tela_caps, tela_ver) = crate::hw::tela_caps_snapshot(state);
    let scan = crate::models::scan_summary_for_preview(state, &cfg);
    let mut effective = params.clone();
    inject_runtime_context(state, &cfg, &mut effective, &tela_caps, scan);
    // P1-01/02：直接用同一编译器产出 argv + cmd_display + latent_meta + 编译期 conflicts。
    let compiled = crate::argv::compile(
        &state.paths.tela_exe.to_string_lossy(),
        kind,
        &effective,
        &out,
        resolved_seed,
        gpu_device,
    )?;
    let argv = compiled.argv.clone();

    // Pre-Flight L0-L6 守卫（保留旧字段）+ 合并编译期 L3 冲突。
    let (mut ready, mut conflicts) = preflight(state, task, params, &cfg);
    conflicts.extend(compiled.conflicts.clone());
    // v0.5.2：与上游 _plan_readiness 对齐——v0.5.21/0.5.22 编译期硬守卫（L0 或关键依赖）计入 readiness。
    const READINESS_IDS: &[&str] = &[
        "model_dependencies_missing", "gpu_unsupported", "upscaler_requires_0519",
        "upscaler_ckpt_missing", "upscaler_vae_missing",
        "latent_upscaler_ckpt_missing", "controlnet_ckpt_missing",
        "relayvsr_x4_requires_0520", "latent_upscaler_requires_0520",
        "controlnet_requires_0520", "dial_requires_0520",
        "dub_requires_tela_0521", "extend_requires_tela_0521",
        "guidance_requires_tela_0521", "slg_requires_tela_0521",
        "vae_dec_fp16_requires_0522", "vae_dec_fp16_missing_weights",
        "text_w4a16_requires_0522", "text_int4_missing_prebuilt_0522",
        "spectral_requires_tela_0523",
        "attn_fp8_requires_ada",
    ];
    for c in &compiled.conflicts {
        let id = c.get("id").and_then(|v| v.as_str()).unwrap_or("");
        let hard = c.get("hard").and_then(|v| v.as_bool()).unwrap_or(false);
        if READINESS_IDS.contains(&id) || hard {
            if let Some(msg) = c.get("message").and_then(|v| v.as_str()) {
                if !ready.reasons.iter().any(|r| r == msg) {
                    ready.reasons.push(msg.to_string());
                }
            }
        }
    }
    // 启动前显存门槛提示（tela v0.5.21 打开引擎前要求 >=4 GiB 空闲显存，否则直接退出码 1）。
    if let Some(free) = effective.get("_vram_free_gb").and_then(|v| v.as_f64()) {
        if free > 0.0 && free < 4.0 {
            let msg = format!(
                "当前 GPU 空闲显存仅 {:.1} GiB（低于 tela 启动门槛 4 GiB），引擎会直接以退出码 1 报显存不足；请先关闭占用显存的程序（浏览器/微信/剪映等）或释放显存后重试。",
                free
            );
            if !conflicts.iter().any(|c| c.get("id").and_then(|v| v.as_str()) == Some("gpu_vram_free_low")) {
                conflicts.push(json!({
                    "id": "gpu_vram_free_low",
                    "layer": "L0",
                    "severity": "warn",
                    "hard": false,
                    "fix_label": "",
                    "fix_patch": {},
                    "message": msg,
                }));
            }
        }
    }
    // 为旧 conflicts（无 severity/fix_patch）补默认字段，保证前端一键修复不缺字段（P1-02 AC③）。
    for c in conflicts.iter_mut() {
        if let Value::Object(m) = c {
            let default_severity = if m.get("hard").and_then(|v| v.as_bool()).unwrap_or(false) {
                "error"
            } else {
                "warn"
            };
            m.entry("severity".to_string()).or_insert(Value::String(default_severity.to_string()));
            m.entry("fix_patch".to_string()).or_insert(json!({}));
            m.entry("fix_label".to_string()).or_insert(Value::String(String::new()));
        }
    }

    // BASE-11/P1-02①：vplan 全字段（从真实 argv 扫描显存策略）。
    let vpolicy = crate::argv::enrich_vram_plan_policy(&argv);
    let vram_plan = json!({
        "summary": vpolicy["active_policy_summary"],
        "level": if ready.reasons.is_empty() { "ok" } else { "warn" },
        "commit_tight": argv.iter().any(|a| a == "--vram-budget"),
        "stream_floor_tight": argv.iter().any(|a| a == "--ram-budget"),
        "anti_wddm_triggered": argv.iter().any(|a| a == "--qkv-chunk"),
        "active_policy_flags": vpolicy["active_policy_flags"],
        "active_policy_summary": vpolicy["active_policy_summary"],
    });
    // 引擎能力门（BASE-10⑤ gating + latent v0.5.20+）。复用上面轻量快照的 tela 版本。
    let version_gate = json!({
        "shots_upscaler_fixed": crate::hw_probe::version_at_least(&tela_ver, (0, 5, 20)),
        "latent_upscaler": crate::hw_probe::version_at_least(&tela_ver, (0, 5, 20)),
    });

    let mut plan = Map::new();
    plan.insert("ok".into(), Value::Bool(true));
    plan.insert("task".into(), Value::String(task.to_string()));
    // v0.5.3 PR #57：实际步数描述 + effective 摘要（供进度卡片/预检 chips 展示）。
    let step_desc = crate::argv::step_desc_from_argv(&argv);
    let flag_val = |flag: &str| -> String {
        argv.windows(2)
            .find(|w| w[0] == flag)
            .and_then(|w| w.get(1).cloned())
            .unwrap_or_default()
    };
    let eff_shots_count = effective
        .get("shots")
        .and_then(|v| v.as_array())
        .map(|a| a.len())
        .unwrap_or(0);
    let eff_vram_budget = argv
        .windows(2)
        .find(|w| w[0] == "--vram-budget")
        .and_then(|w| w.get(1).cloned())
        .unwrap_or_default();
    let eff_refmods_count = effective
        .get("refmods")
        .and_then(|v| v.as_array())
        .map(|a| a.len())
        .unwrap_or(0);
    let effective_summary = json!({
        "step_desc": step_desc,
        "checkpoint": flag_val("--checkpoint"),
        "lora": flag_val("--lora"),
        "size": flag_val("--size"),
        "frames": flag_val("--frames"),
        "video_submode": effective.get("video_submode").and_then(|v| v.as_str()).unwrap_or(""),
        "image_submode": effective.get("image_submode").and_then(|v| v.as_str()).unwrap_or(""),
        "swap_engine": effective.get("swap_engine").and_then(|v| v.as_str()).unwrap_or(""),
        "shots_count": eff_shots_count,
        "refmods": effective.get("refmods").and_then(|v| v.as_array()).cloned().unwrap_or_default(),
        "refmods_count": eff_refmods_count,
        "use_window": argv.iter().any(|a| a == "--window-frames"),
        "window_frames": flag_val("--window-frames"),
        "window_overlap": flag_val("--window-overlap"),
        "vram_budget": eff_vram_budget,
        "attn_quant": effective.get("attn_quant").and_then(|v| v.as_str()).unwrap_or(""),
        "ref_cache": effective.get("ref_cache").and_then(|v| v.as_str()).unwrap_or(""),
        "upscaler": effective.get("upscaler").and_then(|v| v.as_str()).unwrap_or(""),
        "spectral": flag_val("--spectral"),
    });
    plan.insert("step_desc".into(), Value::String(step_desc));
    plan.insert("effective".into(), effective_summary);
    plan.insert("argv".into(), serde_json::to_value(&argv)?);
    plan.insert("cmd_display".into(), Value::String(compiled.cmd_display.clone()));
    plan.insert("seed".into(), Value::Number(resolved_seed.into()));
    plan.insert("conflicts".into(), serde_json::to_value(&conflicts)?);
    plan.insert(
        "readiness".into(),
        json!({"ready": ready.reasons.is_empty(), "reasons": ready.reasons}),
    );
    plan.insert("vram_plan".into(), vram_plan);
    plan.insert("latent_upscaler_meta".into(), compiled.latent_meta.clone());
    plan.insert("version_gate".into(), version_gate);
    plan.insert(
        "tela_exe_ok".into(),
        Value::Bool(state.paths.tela_exe.is_file()),
    );
    Ok(Value::Object(plan))
}

/// Pre-Flight 结果。
pub struct Readiness {
    pub reasons: Vec<String>,
}

/// L0–L6 守卫（等价 _plan_readiness + _validate_l0_l2_l3_common 关键项）。
pub fn preflight(
    state: &crate::app_state::AppState,
    task: &str,
    params: &Value,
    cfg: &crate::config::Config,
) -> (Readiness, Vec<Value>) {
    let mut reasons: Vec<String> = Vec::new();
    let mut conflicts: Vec<Value> = Vec::new();

    let add = |reasons: &mut Vec<String>,
               conflicts: &mut Vec<Value>,
               layer: &str,
               id: &str,
               msg: &str,
               hard: bool| {
        conflicts.push(json!({"id": id, "layer": layer, "message": msg, "hard": hard}));
        if hard {
            reasons.push(msg.to_string());
        }
    };

    // L0: 引擎/模型目录/精度硬件门
    if !state.paths.tela_exe.is_file() {
        add(
            &mut reasons,
            &mut conflicts,
            "L0",
            "tela_missing",
            "未找到 Tela 引擎，请先在模型管家配置 tela/bin/tela.exe",
            true,
        );
    }
    if cfg.models_dir.trim().is_empty() {
        add(
            &mut reasons,
            &mut conflicts,
            "L0",
            "models_dir_missing",
            "请先配置模型目录",
            true,
        );
    }
    let text_quant = cfg.text_quant.as_str();
    if matches!(text_quant, "nvfp4" | "nvfp4a8") {
        // 无 GPU 计算能力信息时给软警告，不硬阻断。
        conflicts.push(json!({
            "id": "nvfp4_arch_check", "layer": "L0", "hard": false,
            "message": "NVFP4 需 RTX 50 系（sm_120+）或 v0.5.11+ 解锁，请确认显卡架构"
        }));
    }

    // L1: 任务模态 <-> checkpoint role（简化：upscale 需 input_path）
    if task.eq_ignore_ascii_case("upscale") {
        let has_input = params
            .get("input_path")
            .and_then(|v| v.as_str())
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false);
        if !has_input {
            add(
                &mut reasons,
                &mut conflicts,
                "L1",
                "upscale_no_input",
                "超分任务缺少输入图片/视频",
                true,
            );
        }
    }

    // L2: 本地量化文件存在性（软警告：所选 text_quant 对应文件未安装时提示）。
    {
        let selected = params.get("text_quant").and_then(|v| v.as_str()).unwrap_or(&text_quant);
        if !selected.eq_ignore_ascii_case("auto") {
            let roots = crate::models::collect_roots(cfg);
            let found = roots.iter().any(|root| {
                let dir = root.join("text_encoders");
                std::fs::read_dir(&dir)
                    .map(|rd| {
                        rd.flatten().any(|e| {
                            e.file_name()
                                .to_string_lossy()
                                .to_ascii_lowercase()
                                .contains(&selected.to_ascii_lowercase())
                        })
                    })
                    .unwrap_or(false)
            });
            if !found {
                conflicts.push(json!({
                    "id": "quant_file_missing", "layer": "L2", "hard": false,
                    "severity": "warn", "fix_patch": {"text_quant": "auto"},
                    "fix_label": "改用自动量化",
                    "message": format!("所选量化 {} 的本地编码器文件未检测到，可能影响生成", selected)
                }));
            }
        }
    }
    // L3: knots 语法（简化：含非法字符时提示）
    if let Some(knots) = params.get("knots").and_then(|v| v.as_str()) {
        if knots.contains("..") {
            add(
                &mut reasons,
                &mut conflicts,
                "L3",
                "bad_knots",
                "knots 语法非法",
                true,
            );
        }
    }

    // L4: 显存预算/窗口安全（软提示，不阻断）。
    if let Some(budget) = params.get("vram_budget_gb").and_then(|v| v.as_f64()) {
        if budget > 0.0 && budget < 4.0 {
            conflicts.push(json!({
                "id": "vram_budget_low", "layer": "L4", "hard": false,
                "severity": "warn", "fix_patch": {"vram_budget_gb": 8},
                "fix_label": "提高到 8GB",
                "message": "显存预算低于 4GB，可能导致生成中途 OOM"
            }));
        }
    }
    // L5: refmod 校验（存在性：所选 refmod 文件缺失时软提示）。
    if let Some(arr) = params.get("refmods").and_then(|v| v.as_array()) {
        let roots = crate::models::collect_roots(cfg);
        for r in arr.iter().filter_map(|x| x.as_str()) {
            let exists = roots.iter().any(|root| root.join("refmods").join(r).is_file());
            if !exists && !r.is_empty() {
                conflicts.push(json!({
                    "id": "refmod_missing", "layer": "L5", "hard": false,
                    "severity": "warn", "fix_patch": {"refmods": []},
                    "fix_label": "移除缺失 RefMod",
                    "message": format!("RefMod 文件未找到：{}", r)
                }));
            }
        }
    }
    // L6: FFmpeg（swap/upscale 需要）
    if matches!(task.to_ascii_lowercase().as_str(), "swap" | "upscale") {
        if crate::paths::resolve_ffmpeg(&state.paths).is_none() {
            add(
                &mut reasons,
                &mut conflicts,
                "L6",
                "ffmpeg_missing",
                "缺少 FFmpeg 或 ffprobe",
                true,
            );
        }
    }

    (Readiness { reasons }, conflicts)
}

// ------------------------------------------------------------------ 域 H：量化 / RefMod

/// 引擎是否可用（无 tela.exe 返回结构化 ENGINE_NOT_FOUND）。
fn require_engine(state: &crate::app_state::AppState) -> AppResult<String> {
    let exe = crate::paths::resolve_tela_exe(&state.paths)?;
    Ok(exe.to_string_lossy().to_string())
}

/// 轻量读取 tela 版本（与 hw 同源缓存；避免在 argv 编译层重复起子进程）。
pub fn current_tela_version(state: &crate::app_state::AppState) -> String {
    crate::hw::tela_version_cached(state)
}

/// 向扁平 payload 注入运行期只读上下文（配置项 + GPU 能力/显存 + 模型扫描摘要）。
/// preview_cmd 与 task::run_render 共用，避免两条路径参数不一致。
pub fn inject_runtime_context(
    state: &crate::app_state::AppState,
    cfg: &crate::config::Config,
    params: &mut Value,
    caps: &crate::hw::TelaCaps,
    scan: Value,
) {
    let (gpu_cc, vram_total, vram_free) = crate::hw::gpu_runtime_summary(state, cfg.gpu_device);
    let tela_ver = crate::hw::tela_version_cached(state);
    let Some(m) = params.as_object_mut() else {
        return;
    };
    m.insert("_tela_caps".into(), serde_json::to_value(caps).unwrap_or_else(|_| json!({})));
    m.insert("_scan".into(), scan);
    m.insert("_preview_mode".into(), json!(cfg.preview_mode));
    m.insert("_tela_version".into(), json!(tela_ver));
    m.insert("_gpu_cc".into(), json!(gpu_cc));
    m.insert("_vram_total_gb".into(), json!(vram_total));
    m.insert("_vram_free_gb".into(), json!(vram_free));
    m.insert("_vram_budget_mode".into(), json!(cfg.vram_budget_mode));
    m.insert("_vram_budget_custom_gb".into(), json!(cfg.vram_budget_custom_gb));
    m.insert("_vram_policy".into(), json!(cfg.vram_policy));
    m.insert("_ram_budget_mode".into(), json!(cfg.ram_budget_mode));
    m.insert("_ram_budget_custom_gb".into(), json!(cfg.ram_budget_custom_gb));
    if !cfg.spill_dir.trim().is_empty() {
        m.insert("_spill_dir".into(), json!(cfg.spill_dir.trim()));
    }
    if !m.contains_key("gpu_device") {
        m.insert("gpu_device".into(), json!(cfg.gpu_device.max(0)));
    }
    if cfg.gpu_limit >= 10 && !m.contains_key("gpu_limit") {
        m.insert("gpu_limit".into(), json!(cfg.gpu_limit));
    }
    let param_tq = m
        .get("text_quant")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if param_tq.is_empty() || param_tq == "auto" {
        m.insert("text_quant".into(), json!(cfg.text_quant));
    }
}

/// 去除终端 ANSI 控制序列（stderr 错误摘要用）。
fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for n in chars.by_ref() {
                    if ('@'..='~').contains(&n) {
                        break;
                    }
                }
                continue;
            }
            continue;
        }
        if c == '\r' {
            continue;
        }
        out.push(c);
    }
    out
}

/// 从 stderr 尾部行集合生成单行摘要（最多 6 行 / 1500 字符）。
pub fn summarize_engine_tail(lines: &[String]) -> String {
    let cleaned: Vec<String> = lines
        .iter()
        .map(|l| strip_ansi(l).trim().to_string())
        .filter(|l| !l.is_empty())
        .collect();
    if cleaned.is_empty() {
        return String::new();
    }
    let start = cleaned.len().saturating_sub(6);
    let joined = cleaned[start..].join(" | ");
    if joined.chars().count() > 1500 {
        let tail: String = joined.chars().rev().take(1500).collect::<Vec<_>>().into_iter().rev().collect();
        format!("…{}", tail)
    } else {
        joined
    }
}

/// 识别 tela v0.5.26 解码阶段的宿主内存守卫失败（Windows 16GB 机器在 DiT 后未释放
/// 宿主权重、可用内存不足以容纳解码 RGB 帧时触发，详见上游 issue #497/#501/#502）。
pub fn is_host_ram_guard_failure(detail: &str) -> bool {
    let low = detail.to_ascii_lowercase();
    low.contains("h3 decoded video frames") && low.contains("headroom")
}

/// 统一构造引擎非零退出错误：保留退出码 + tela stderr 摘要 + 可操作的友好提示。
pub fn engine_exit_error(code: i32, stderr_tail: &str) -> AppError {
    let detail = stderr_tail.trim();
    let mut msg = format!("tela 引擎退出码: {}", code);
    if !detail.is_empty() {
        msg.push('：');
        msg.push_str(detail);
    }
    let low = detail.to_ascii_lowercase();
    if low.contains("out of memory") {
        msg.push_str("（提示：GPU 显存不足或被其他程序占用，请先关闭占用显存的程序或降低显存预算后重试）");
    } else if is_host_ram_guard_failure(detail) {
        msg.push_str("（提示：tela v0.5.26 解码阶段宿主内存守卫存在已知误判（上游 #507），tela v0.6.1 已重写修复。请优先升级引擎到 v0.6.1+；若仍在 v0.5.26，可应用 tools/patch_tela_0526_host_guard.py 补丁，或临时关闭占用内存的程序后重试）");
    }
    AppError::Engine(msg)
}

/// 执行引擎命令并等待（Job Object 取消 + GBK 兜底）。
/// 按完整行读取子进程管道，再按整行做 UTF-8/GBK 解码。
/// 修复 8KB 分块直接解码可能把跨块 UTF-8 多字节字符切坏、或拆散长行的问题；
/// 对始终无换行的超长输出以 64KB 为上限刷新，避免无限攒内存。
fn read_lines_streaming<R: std::io::Read>(mut reader: R, mut emit: impl FnMut(&str)) {
    let mut buf = [0u8; 8192];
    let mut pending: Vec<u8> = Vec::new();
    let mut skip_leading_lf = false;
    loop {
        let n = match reader.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        pending.extend_from_slice(&buf[..n]);
        if skip_leading_lf && !pending.is_empty() {
            if pending[0] == b'\n' {
                pending.remove(0);
            }
            skip_leading_lf = false;
        }
        loop {
            let Some(pos) = pending.iter().position(|b| *b == b'\n' || *b == b'\r') else { break };
            let mut line = pending[..pos].to_vec();
            let mut skip = pos + 1;
            let delim_is_cr = pending[pos] == b'\r';
            if delim_is_cr && pending.get(skip) == Some(&b'\n') {
                skip += 1;
            }
            pending.drain(..skip);
            if delim_is_cr && pending.is_empty() {
                // CRLF 恰好跨 read 边界：下一块开头的 LF 属于本行终止符，不是新的空行。
                skip_leading_lf = true;
            }
            while line.last() == Some(&b'\r') {
                line.pop();
            }
            let text = crate::process::decode_utf8_or_gbk(&line);
            emit(&text);
        }
        if pending.len() >= 64 * 1024 {
            let text = crate::process::decode_utf8_or_gbk(&pending);
            pending.clear();
            emit(&text);
        }
    }
    if !pending.is_empty() {
        let text = crate::process::decode_utf8_or_gbk(&pending);
        for line in text.lines() {
            emit(line);
        }
    }
}

fn run_engine_cmd(
    state: &crate::app_state::AppState,
    argv: &[String],
    cancel_token: Option<Arc<AtomicBool>>,
) -> AppResult<()> {
    let cfg = state.config_snapshot();
    let env = crate::process::tela_runtime_env(&cfg.models_dir, cfg.comfyui_fallback, &HashMap::new());
    let exe = argv.first().cloned().unwrap_or_default();
    let mut child = crate::process::spawn_managed(&exe, &argv[1..], Some(&state.paths.root), &env)?;
    // P1-07：实时广播到前端（原 push_line 只进内存，前端看不到）。
    state.events.broadcast(crate::events::LogEvent::line(format!("[CMD] {}", argv.join(" "))));
    let stdout = child.child.stdout.take();
    let stderr = child.child.stderr.take();
    let tail: Arc<std::sync::Mutex<Vec<String>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut readers = Vec::new();
    if let Some(out) = stdout {
        let events = state.events.clone();
        readers.push(std::thread::spawn(move || {
            read_lines_streaming(out, |line| {
                if !line.trim().is_empty() {
                    events.broadcast(crate::events::LogEvent::line(line.to_string()));
                }
            });
        }));
    }
    if let Some(err) = stderr {
        let events = state.events.clone();
        let tail_err = tail.clone();
        readers.push(std::thread::spawn(move || {
            read_lines_streaming(err, |line| {
                if line.trim().is_empty() {
                    return;
                }
                events.broadcast(crate::events::LogEvent::line(format!("[stderr] {}", line)));
                if let Ok(mut guard) = tail_err.lock() {
                    guard.push(line.to_string());
                    if guard.len() > 40 {
                        let drop_n = guard.len() - 40;
                        guard.drain(0..drop_n);
                    }
                }
            });
        }));
    }
    let token = cancel_token;
    let code = loop {
        // N4：带 per-task token 时只看自身 token，不再 OR 渲染全局 cancel_flag
        // （否则渲染任务取消会误杀并行/排队的量化与 RefMod 编译）；
        // 无 token 的旧调用才回退全局标志。
        let cancelled = match &token {
            Some(t) => t.load(Ordering::SeqCst),
            None => {
                state.cancel_flag.lock().map(|g| *g).unwrap_or(false)
                    || state.queue.cancel_flag()
            }
        };
        if cancelled {
            let _ = child.kill_tree();
            break -1;
        }
        match child.child.try_wait() {
            Ok(Some(status)) => break status.code().unwrap_or(-1),
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(150)),
            Err(_) => break -1,
        }
    };
    for h in readers {
        let _ = h.join();
    }
    if code != 0 {
        let lines = tail.lock().map(|g| g.clone()).unwrap_or_default();
        let summary = summarize_engine_tail(&lines);
        return Err(engine_exit_error(code, &summary));
    }
    Ok(())
}

/// POST /api/quantize + /api/quantize-int4（AC-H1/H2/H3）。
pub fn quantize(
    state: &crate::app_state::AppState,
    body: &Value,
    force_int4: bool,
) -> AppResult<Value> {
    let exe = require_engine(state)?;
    let cfg = state.config_snapshot();
    if cfg.models_dir.trim().is_empty() {
        return Err(AppError::invalid("尚未配置模型目录"));
    }
    let qfmt = if force_int4 {
        "int4"
    } else {
        match body.get("format").and_then(|v| v.as_str()).unwrap_or("int4").trim().to_ascii_lowercase().as_str() {
            "nvfp4" => "nvfp4",
            _ => "int4",
        }
    };
    let src = body.get("src_checkpoint").and_then(|v| v.as_str()).unwrap_or("");
    if src.is_empty() {
        return Err(AppError::invalid("缺少 src_checkpoint"));
    }
    let category = body.get("category").and_then(|v| v.as_str()).unwrap_or("diffusion_models");
    if !["diffusion_models", "text_encoders"].contains(&category) {
        return Err(AppError::invalid("category 须为 diffusion_models / text_encoders"));
    }

    // NVFP4 需 GPU CC >= 120（AC-H2）。
    if qfmt == "nvfp4" {
        // P0-1：单次轻量摘要读取 gpu_cc / tela_version，不再两次构建完整 /api/status。
        let digest = crate::hw::probe_digest(state);
        let gpu_cc = digest.gpu_cc;
        let tela_ver = digest.tela_version;
        if gpu_cc > 0 && gpu_cc < 120 && !crate::hw_probe::version_at_least(&tela_ver, (0, 5, 11)) {
            return Err(AppError::invalid(format!(
                "当前 GPU 计算能力 sm_{} < 120，不支持 NVFP4。怎么补：改用 INT4 格式（--format int4），或升级到 RTX 50 系显卡 / tela v0.5.11+。完成后重试。",
                gpu_cc
            )));
        }
    }

    // 路径白名单：源须在 models_dir 内。
    // N6：safe_join 仅词法校验；再对真实路径 canonicalize 并用 is_within_dir 复核，
    // 防止符号链接/联接点/尾随空格绕过指向 models 目录之外。
    let models_root = std::path::PathBuf::from(&cfg.models_dir);
    let src_path = crate::paths::AppPaths::safe_join(&models_root, src.trim_start_matches(['/', '\\']))?;
    let src_path = crate::paths::canonicalize_normalized(&src_path)
        .map_err(|_| AppError::NotFound(format!("源模型不存在: {}", src)))?;
    if !src_path.is_file() {
        return Err(AppError::NotFound(format!("源模型不存在: {}", src)));
    }
    let models_root_canon = crate::paths::canonicalize_normalized(&models_root)
        .unwrap_or_else(|_| models_root.clone());
    if !crate::paths::is_within_dir(&src_path, &models_root_canon) {
        return Err(AppError::invalid("源模型路径越界：必须是 models 目录内的文件"));
    }
    let dst_name = {
        let raw = body.get("dst_filename").and_then(|v| v.as_str()).unwrap_or("");
        let clean: String = raw.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.' { c } else { '_' }).collect();
        let clean = clean.trim_matches('_');
        if clean.is_empty() {
            format!("{}_{}.safetensors", src_path.file_stem().and_then(|s| s.to_str()).unwrap_or("model"), qfmt)
        } else {
            clean.to_string()
        }
    };
    if dst_name.contains("..") { return Err(AppError::invalid("非法目标文件名")); }
    let dst_path = crate::paths::AppPaths::safe_join(&models_root.join(category), &dst_name)?;
    if let Some(parent) = dst_path.parent() { std::fs::create_dir_all(parent)?; }

    let mut argv = vec![exe, "quantize".into()];
    let gpu_device = cfg.gpu_device.max(0);
    if gpu_device > 0 { argv.push("--device".into()); argv.push(gpu_device.to_string()); }
    argv.push("--models".into());
    argv.push(models_root.to_string_lossy().to_string());
    argv.push("--in".into());
    argv.push(src_path.to_string_lossy().to_string());
    argv.push("--format".into());
    argv.push(qfmt.to_string());
    argv.push("-o".into());
    argv.push(dst_path.to_string_lossy().to_string());

    // v0.5.2：tela v0.5.22+ quantize v2 混合精度参数（--av-lambda / --keep-int8-blocks）。
    let tela_ver = crate::hw::tela_version_cached(state);
    if crate::hw_probe::version_at_least(&tela_ver, (0, 5, 22)) || tela_ver.trim().is_empty() {
        let av_lambda = body
            .get("av_lambda")
            .map(|v| match v {
                Value::String(s) => s.trim().to_string(),
                Value::Number(n) => n.to_string(),
                _ => String::new(),
            })
            .unwrap_or_default();
        if !av_lambda.is_empty() {
            argv.push("--av-lambda".into());
            argv.push(av_lambda);
        }
        let keep_blocks = body
            .get("keep_int8_blocks")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        if !keep_blocks.is_empty() {
            argv.push("--keep-int8-blocks".into());
            argv.push(keep_blocks);
        }
    }

    let cmd_preview = argv.join(" ");
    // Bug I / T05：量化写 models/ 且占显存，与下载/RefMod 互斥，与 bin/ 修复可并行。
    let handle = state.queue.acquire_task(
        &format!("量化 {}", qfmt),
        crate::queue::SystemTaskKind::Quantize,
        &[crate::queue::ResourceKey::Models, crate::queue::ResourceKey::Gpu],
    )?;
    let result = run_engine_cmd(state, &argv, Some(handle.cancel_token.clone()));
    state.queue.release_task(&handle.id);
    crate::task::wake_worker_after_system_task(state);
    result?;
    if !dst_path.is_file() {
        return Err(AppError::Engine("引擎完成但未找到量化输出".to_string()));
    }
    Ok(json!({
        "ok": true,
        "output": dst_name,
        "output_model": dst_name,
        "format": qfmt,
        "category": category,
        "cmd_preview": cmd_preview,
    }))
}

/// POST /api/refmod（AC-H1/H3）：tela >= 0.5.0，输出 models/refmods/<clean>.safetensors。
pub fn build_refmod(state: &crate::app_state::AppState, body: &Value) -> AppResult<Value> {
    let exe = require_engine(state)?;
    let cfg = state.config_snapshot();
    if cfg.models_dir.trim().is_empty() {
        return Err(AppError::invalid("尚未配置模型目录"));
    }
    // P0-1：tela 版本读 60s 缓存（与 doctor.tela_version 同源），不构建完整 status。
    let tela_ver = crate::hw::tela_version_cached(state);
    if !tela_ver.is_empty() && !crate::hw_probe::version_at_least(&tela_ver, (0, 5, 0)) {
        return Err(AppError::invalid(format!(
            "编译 RefMod 需要 tela >= 0.5.0（当前 {}）。怎么补：升级 tela 引擎后重试。",
            tela_ver
        )));
    }
    let name = body.get("name").and_then(|v| v.as_str()).unwrap_or("").trim();
    let out = crate::paths::AppPaths::safe_refmods_join(&cfg.models_dir, name)?;
    if let Some(parent) = out.parent() { std::fs::create_dir_all(parent)?; }

    let ref_items: Vec<String> = body.get("ref_items").and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|x| x.as_str().map(|s| s.to_string())).collect())
        .unwrap_or_default();
    let mut argv = vec![exe, "refmod".into()];
    argv.push("--name".into());
    argv.push(out.file_stem().and_then(|s| s.to_str()).unwrap_or(name).to_string());
    argv.push("--concept".into());
    argv.push(body.get("concept").and_then(|v| v.as_str()).unwrap_or("character").to_string());
    // N6：safe_join 之后继续 canonicalize + is_within_dir 复核，防符号链接/Windows 尾随空格绕过。
    let upload_canon = crate::paths::canonicalize_normalized(&state.paths.upload_dir)
        .unwrap_or_else(|_| state.paths.upload_dir.clone());
    for item in &ref_items {
        let p = crate::paths::AppPaths::safe_join(&state.paths.upload_dir, item.trim_start_matches(['/', '\\']))?;
        let p = crate::paths::canonicalize_normalized(&p)
            .map_err(|_| AppError::NotFound(format!("参考素材不存在: {}", item)))?;
        if !p.is_file() {
            return Err(AppError::NotFound(format!("参考素材不存在: {}", item)));
        }
        if !crate::paths::is_within_dir(&p, &upload_canon) {
            return Err(AppError::invalid("参考素材路径越界：必须是上传素材目录内的文件"));
        }
        argv.push("--ref".into());
        argv.push(p.to_string_lossy().to_string());
    }
    argv.push("-o".into());
    argv.push(out.to_string_lossy().to_string());

    let cmd_preview = argv.join(" ");
    // Bug I / T05：RefMod 编译读 models/ 且占显存，与量化互斥、与 bin/ 修复可并行。
    let handle = state.queue.acquire_task(
        &format!("编译 RefMod {}", name),
        crate::queue::SystemTaskKind::Refmod,
        &[crate::queue::ResourceKey::Models, crate::queue::ResourceKey::Gpu],
    )?;
    let result = run_engine_cmd(state, &argv, Some(handle.cancel_token.clone()));
    state.queue.release_task(&handle.id);
    crate::task::wake_worker_after_system_task(state);
    result?;
    if !out.is_file() {
        return Err(AppError::Engine("引擎完成但未找到 RefMod 输出".to_string()));
    }
    Ok(json!({"ok": true, "path": out.to_string_lossy(), "name": out.file_name().and_then(|n| n.to_str()).unwrap_or(""), "cmd_preview": cmd_preview}))
}

/// POST /api/refmods/delete + DELETE /api/refmods/{name}（AC-H4）：拒绝对外部只读目录操作。
pub fn delete_refmod(state: &crate::app_state::AppState, name: &str) -> AppResult<Value> {
    let cfg = state.config_snapshot();
    if cfg.models_dir.trim().is_empty() {
        return Err(AppError::invalid("尚未配置模型目录"));
    }
    let target = crate::paths::AppPaths::safe_refmods_join(&cfg.models_dir, name)?;
    let models_root = std::path::PathBuf::from(cfg.models_dir.trim());
    // 只读外部目录（extra_models_dirs / ComfyUI）拒绝。
    for extra in &cfg.extra_models_dirs {
        if models_root == std::path::PathBuf::from(extra) {
            return Err(AppError::invalid(format!(
                "RefMod 位于只读外部目录 {}，拒绝删除。请手动删除该文件。",
                target.to_string_lossy()
            )));
        }
    }
    let canon = std::fs::canonicalize(&target).unwrap_or_else(|_| target.clone());
    let canon_root = std::fs::canonicalize(models_root.join("refmods")).unwrap_or_else(|_| models_root.join("refmods"));
    if !canon.starts_with(&canon_root) {
        return Err(AppError::invalid("RefMod 路径越界，拒绝删除"));
    }
    let mut deleted = Vec::new();
    if target.is_file() {
        std::fs::remove_file(&target)?;
        deleted.push(target.file_name().and_then(|n| n.to_str()).unwrap_or("").to_string());
    }
    Ok(json!({"ok": true, "deleted": deleted}))
}

use std::collections::HashMap;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summarize_engine_tail_strips_ansi_and_keeps_last_lines() {
        let lines: Vec<String> = (1..=10)
            .map(|i| format!("\u{1b}[38;2;244;239;231mline {}\u{1b}[0m", i))
            .collect();
        let s = summarize_engine_tail(&lines);
        assert!(!s.contains('\u{1b}'), "must strip ANSI: {:?}", s);
        assert!(s.contains("line 5") && s.contains("line 10"), "keep last 6 lines: {}", s);
        assert!(!s.contains("line 4"));
    }

    #[test]
    fn engine_exit_error_includes_code_stderr_and_oom_hint() {
        let err = engine_exit_error(
            1,
            "tela: GPU 0 (RTX 5060) out of memory: 0.7 / 8.0 GiB free (7.1 GiB used) [preflight]",
        );
        let msg = err.detail();
        assert!(msg.contains("tela 引擎退出码: 1"), "{}", msg);
        assert!(msg.contains("out of memory"), "{}", msg);
        assert!(msg.contains("GPU 显存不足"), "{}", msg);
        let plain = engine_exit_error(2, "").detail();
        assert!(plain.contains("tela 引擎退出码: 2"));
        assert!(!plain.contains("显存不足"));
    }

    #[test]
    fn host_ram_guard_failure_is_detected_and_hinted() {
        let exact = "tela: h3 decoded video frames: needs 0.39 GiB host RAM, but only 0.00 GiB headroom is available (available=1.55 GiB, reserve=1.97 GiB, total=15.79 GiB); shorten the clip, lower resolution, use a streaming upscaler, or raise --ram-budget";
        assert!(is_host_ram_guard_failure(exact));
        assert!(!is_host_ram_guard_failure(
            "tela: GPU 0 (RTX 5060) out of memory: 0.7 / 8.0 GiB free"
        ));

        let msg = engine_exit_error(1, exact).detail();
        assert!(msg.contains("tela 引擎退出码: 1"), "{}", msg);
        assert!(
            msg.contains("内存守卫") && msg.contains("补丁") && msg.contains("0.6.1"),
            "host RAM guard error should include actionable Chinese hint: {}",
            msg
        );
    }
    #[test]
    fn streaming_line_reader_preserves_multibyte_chars_split_across_reads() {
        struct ChunkReader { data: Vec<u8>, pos: usize, step: usize }
        impl std::io::Read for ChunkReader {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                if self.pos >= self.data.len() { return Ok(0); }
                let n = (self.data.len() - self.pos).min(self.step).min(buf.len());
                buf[..n].copy_from_slice(&self.data[self.pos..self.pos + n]);
                self.pos += n;
                Ok(n)
            }
        }
        let mut raw = Vec::new();
        raw.extend_from_slice("第一行中文日志\r\n".as_bytes());
        raw.extend_from_slice("second line — emoji 🚀 ok\n".as_bytes());
        raw.extend_from_slice("最后一行无换行".as_bytes());
        let mut lines = Vec::new();
        read_lines_streaming(ChunkReader { data: raw, pos: 0, step: 1 }, |line| lines.push(line.to_string()));
        assert_eq!(lines, vec!["第一行中文日志", "second line — emoji 🚀 ok", "最后一行无换行"]);
    }
}
