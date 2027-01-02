//! 硬件探测解析函数：1:1 移植 studio/app.py 的 nvidia-smi / tela doctor 输出解析。
//! 纯函数无副作用，便于单元测试；子进程调用与缓存放在 hw.rs。

use serde_json::{json, Value};

/// 四舍五入到 1 位小数。
pub fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

/// 四舍五入到 2 位小数。
pub fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

/// 解析 compute capability："12.0" -> 120，"75" -> 75（等价 app.py::_parse_compute_cap）。
pub fn parse_compute_cap(raw: &str) -> i32 {
    let s = raw.trim();
    if s.is_empty() {
        return 0;
    }
    if let Some((maj, minor)) = s.split_once('.') {
        let major = maj.trim().parse::<i32>().unwrap_or(0);
        let minor_digit = minor
            .trim()
            .chars()
            .next()
            .and_then(|c| c.to_digit(10))
            .unwrap_or(0) as i32;
        major * 10 + minor_digit
    } else {
        s.parse::<i32>().unwrap_or(0)
    }
}

/// 解析 semver 比较（等价 app.py::parse_semver / tela_version_at_least）。
pub fn version_at_least(version: &str, min: (i32, i32, i32)) -> bool {
    let digits: Vec<i32> = version
        .split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
        .take(3)
        .filter_map(|s| s.parse::<i32>().ok())
        .collect();
    if digits.len() < 3 {
        return true; // 版本未知时放行（与 Python 一致）。
    }
    (digits[0], digits[1], digits[2]) >= min
}

/// 官方预编译包对 sm<86 的支持判定（等价 app.py::_is_gpu_cc_supported）。
pub fn is_gpu_cc_supported(cc: i32, tela_version: &str) -> bool {
    if cc <= 0 || cc >= 86 {
        return true;
    }
    if cc >= 75 {
        version_at_least(tela_version, (0, 5, 20))
    } else {
        false
    }
}

/// 解析 `nvidia-smi --query-gpu=index,name,driver_version,memory.total,memory.free,compute_cap`
/// 的 CSV 输出（等价 app.py::_query_nvidia_smi_gpus）。
pub fn parse_gpu_inventory(stdout: &str, tela_version: &str) -> Vec<Value> {
    let mut gpus: Vec<Value> = Vec::new();
    for raw_line in stdout.lines() {
        let parts: Vec<&str> = raw_line.split(',').map(str::trim).collect();
        if parts.len() < 5 {
            continue;
        }
        let physical_index = parts[0].parse::<i32>().unwrap_or(gpus.len() as i32);
        let cc = if parts.len() >= 6 {
            parse_compute_cap(parts[5])
        } else {
            0
        };
        let vram_total = parts[3].parse::<f64>().unwrap_or(0.0) / 1024.0;
        let vram_free = parts[4].parse::<f64>().unwrap_or(0.0) / 1024.0;
        gpus.push(json!({
            "index": gpus.len(),
            "physical_index": physical_index,
            "name": parts[1],
            "driver_version": parts[2],
            "vram_total_gb": round1(vram_total),
            "vram_free_gb": round1(vram_free),
            "gpu_cc": cc,
            "cc_supported": if cc > 0 && cc < 86 { is_gpu_cc_supported(cc, tela_version) } else { true },
            "is_blackwell": cc >= 120,
            "recommended_precision": if cc >= 120 { "nvfp4" } else { "int4" },
        }));
    }
    gpus
}

/// 空 GPU 实时快照（等价 app.py::_gpu_live 的默认 out）。
pub fn empty_gpu_live(device: i32) -> Value {
    json!({
        "ok": false,
        "device": device,
        "util": Value::Null,
        "mem_used_gb": Value::Null,
        "mem_total_gb": Value::Null,
        "temp": Value::Null,
        "power": Value::Null,
        "power_limit": Value::Null,
    })
}

/// 解析 `nvidia-smi -i N --query-gpu=utilization.gpu,memory.used,memory.total,
/// temperature.gpu,power.draw,power.limit --format=csv,noheader,nounits`
/// （等价 app.py::_gpu_live）。
pub fn parse_gpu_live(stdout: &str, device: i32) -> Value {
    let mut out = empty_gpu_live(device);
    let line = stdout.lines().next().unwrap_or("");
    let parts: Vec<&str> = line.split(',').map(str::trim).collect();
    if parts.len() < 4 {
        return out;
    }
    let num = |v: &str| -> Value {
        match v.parse::<f64>() {
            Ok(val) if val.is_finite() => json!(round1(val)),
            _ => Value::Null,
        }
    };
    let used_mib = parts[1].parse::<f64>().ok().filter(|v| v.is_finite());
    let total_mib = parts[2].parse::<f64>().ok().filter(|v| v.is_finite());
    out["ok"] = json!(true);
    out["util"] = num(parts[0]);
    out["mem_used_gb"] = used_mib
        .map(|v| json!(round2(v / 1024.0)))
        .unwrap_or(Value::Null);
    out["mem_total_gb"] = total_mib
        .map(|v| json!(round1(v / 1024.0)))
        .unwrap_or(Value::Null);
    out["temp"] = num(parts[3]);
    out["power"] = if parts.len() > 4 { num(parts[4]) } else { Value::Null };
    out["power_limit"] = if parts.len() > 5 {
        num(parts[5])
    } else {
        Value::Null
    };
    out
}

/// 单次合并 nvidia-smi 查询的一行（11 字段，等价 §3.1.2 合并查询）。
///
/// 字段顺序固定：`index,name,driver_version,memory.total,memory.free,compute_cap,
/// utilization.gpu,memory.used,temperature.gpu,power.draw,power.limit`。
/// 解析按列下标，不做正则猜测。不可解析的数值用 `f64::NAN` 表示（live 视图转 Null、
/// inventory 视图按旧解析器语义转 0.0），保证与旧解析器逐字段等价。
#[derive(Clone, Debug)]
pub struct GpuRow {
    pub index: i32,
    pub name: String,
    pub driver_version: String,
    pub memory_total_mib: f64,
    pub memory_free_mib: f64,
    pub compute_cap_raw: String,
    pub utilization: f64,
    pub memory_used_mib: f64,
    pub temperature: f64,
    pub power_draw: f64,
    pub power_limit: f64,
}

/// 解析单个数值列：可解析且有限则返回值，否则 NaN（与旧解析器 N/A -> Null/0.0 语义对齐）。
fn smi_num(raw: &str) -> f64 {
    raw.trim()
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite())
        .unwrap_or(f64::NAN)
}

/// 有限数值或 0.0（inventory 视图沿用旧 `unwrap_or(0.0)` 语义）。
fn finite_or_zero(v: f64) -> f64 {
    if v.is_finite() {
        v
    } else {
        0.0
    }
}

/// 解析合并查询的 CSV 输出（每行一卡），产出 `Vec<GpuRow>`。
/// 11 字段固定顺序，列数不足 11 的行跳过（与旧解析器「列数不足跳过」一致）。
pub fn parse_smi_combined(stdout: &str) -> Vec<GpuRow> {
    let mut rows = Vec::new();
    for raw_line in stdout.lines() {
        let parts: Vec<&str> = raw_line.split(',').map(str::trim).collect();
        if parts.len() < 11 {
            continue;
        }
        rows.push(GpuRow {
            index: parts[0].parse::<i32>().unwrap_or(rows.len() as i32),
            name: parts[1].to_string(),
            driver_version: parts[2].to_string(),
            memory_total_mib: smi_num(parts[3]),
            memory_free_mib: smi_num(parts[4]),
            compute_cap_raw: parts[5].to_string(),
            utilization: smi_num(parts[6]),
            memory_used_mib: smi_num(parts[7]),
            temperature: smi_num(parts[8]),
            power_draw: smi_num(parts[9]),
            power_limit: smi_num(parts[10]),
        });
    }
    rows
}

/// 从合并行派生实时遥测视图，字段与 `parse_gpu_live(stdout, device)` 逐字段相同（8 字段）。
/// `device` 为 nvidia-smi 物理索引（对应旧 `-i device`），未找到时回落 `empty_gpu_live`。
pub fn rows_to_live(rows: &[GpuRow], device: i32) -> Value {
    let mut out = empty_gpu_live(device);
    let Some(row) = rows.iter().find(|r| r.index == device) else {
        return out;
    };
    let num = |v: f64| -> Value {
        if v.is_finite() {
            json!(round1(v))
        } else {
            Value::Null
        }
    };
    out["ok"] = json!(true);
    out["util"] = num(row.utilization);
    out["mem_used_gb"] = if row.memory_used_mib.is_finite() {
        json!(round2(row.memory_used_mib / 1024.0))
    } else {
        Value::Null
    };
    out["mem_total_gb"] = if row.memory_total_mib.is_finite() {
        json!(round1(row.memory_total_mib / 1024.0))
    } else {
        Value::Null
    };
    out["temp"] = num(row.temperature);
    out["power"] = num(row.power_draw);
    out["power_limit"] = num(row.power_limit);
    out
}

/// 从合并行派生 GPU 清单视图，字段与 `parse_gpu_inventory(stdout, tela_version)` 逐字段相同。
pub fn rows_to_inventory(rows: &[GpuRow], tela_version: &str) -> Vec<Value> {
    rows.iter()
        .enumerate()
        .map(|(ordinal, row)| {
            let cc = parse_compute_cap(&row.compute_cap_raw);
            json!({
                "index": ordinal,
                "physical_index": row.index,
                "name": row.name,
                "driver_version": row.driver_version,
                "vram_total_gb": round1(finite_or_zero(row.memory_total_mib) / 1024.0),
                "vram_free_gb": round1(finite_or_zero(row.memory_free_mib) / 1024.0),
                "gpu_cc": cc,
                "cc_supported": if cc > 0 && cc < 86 { is_gpu_cc_supported(cc, tela_version) } else { true },
                "is_blackwell": cc >= 120,
                "recommended_precision": if cc >= 120 { "nvfp4" } else { "int4" },
            })
        })
        .collect()
}

/// 从 doctor 原始输出中截取第一个 `{` 到最后一个 `}` 的 JSON 对象
/// （等价 app.py::_probe_tela_doctor_json）。
pub fn parse_doctor_json(raw: &str) -> Option<Value> {
    let start = raw.find('{')?;
    let end = raw.rfind('}')?;
    if end <= start {
        return None;
    }
    serde_json::from_str(&raw[start..=end])
        .ok()
        .filter(|v: &Value| v.is_object())
}

/// 按 CUDA_VISIBLE_DEVICES 过滤/重排 GPU 列表，使 ordinal 与 `--device N` 对齐
/// （等价 app.py::enumerate_nvidia_gpus 中 cuda_vis 分支）。
pub fn apply_cuda_visible(gpus: Vec<Value>, cuda_vis: &str) -> Vec<Value> {
    let tokens: Vec<&str> = cuda_vis
        .split(',')
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .collect();
    if tokens.is_empty() || gpus.is_empty() {
        return gpus;
    }
    if tokens == ["-1"] || tokens == ["NoDevFiles"] {
        return Vec::new();
    }
    if tokens.iter().all(|t| t.chars().all(|c| c.is_ascii_digit())) {
        let mut visible = Vec::new();
        for token in &tokens {
            let physical = token.parse::<i32>().unwrap_or(-1);
            if let Some(gpu) = gpus
                .iter()
                .find(|g| g.get("physical_index").and_then(|v| v.as_i64()) == Some(physical as i64))
            {
                let mut record = gpu.clone();
                if let Value::Object(ref mut m) = record {
                    m.insert("index".to_string(), json!(visible.len()));
                }
                visible.push(record);
            }
        }
        visible
    } else {
        gpus.into_iter().take(tokens.len().max(1)).collect()
    }
}

/// 从 `tela render --help` 输出解析本机真实支持的 CLI 能力位（纯函数，无副作用）。
/// 等价上游 `core/hardware_doctor.py::_probe_tela_cli_capabilities` 的关键字命中判定。
/// 子进程调用与 (mtime_ns, size) 缓存放在 hw.rs::probe_cli_caps；本函数仅负责文本→能力位映射。
/// 只解析 v0.5.0 迁移新增的 6 个能力位 + unpruned 相关（旧能力位已由 semver 兜底覆盖）。
pub fn parse_cli_caps_from_help(help_txt: &str) -> Value {
    let low = help_txt.to_ascii_lowercase();
    // 只检查 `vae-video-dec=` 后紧跟的取值 token 是否含 fp16，避免把同行的 vae-video-enc=int8|fp16 误判成解码支持 fp16。
    let vae_fp16 = low
        .split_whitespace()
        .any(|tok| tok.strip_prefix("vae-video-dec=").map(|v| v.contains("fp16")).unwrap_or(false));
    let quantize_v2_mixed = low.contains("--keep-int8-blocks") || low.contains("--av-lambda");
    json!({
        "dub": low.contains("--dub"),
        "extend": low.contains("--extend"),
        "guidance": low.contains("--guidance"),
        "slg": low.contains("--slg"),
        "refiner_residency": low.contains("--refiner-residency"),
        "metadata": low.contains("--metadata"),
        // v0.5.2 / tela v0.5.22 关键能力探测（render --help + quantize --help 合并文本）
        "vae_video_dec_fp16": vae_fp16,
        "text_w4a16": low.contains("w4a16"),
        "preview_taeh3": low.contains(":fps=") || low.contains("taeh3"),
        "quantize_v2_mixed": quantize_v2_mixed,
        // 旧版兼容位（原 GUI hardware_doctor.py CLI 实测）：--sampler 列表出现 res_2s。
        "res_2s": low.contains("res_2s"),
        // v0.5.23：Spectral Tracing 粗到细 DCT 扩散（render --help 命中 --spectral）
        "spectral": low.contains("--spectral"),
        // v0.5.24+ / tela v0.5.24+：speed 频谱模式、LiteCa 步缓存、NVENC 编码
        "spectral_speed": low.contains("|speed") || low.contains("speed[:"),
        "step_cache_liteca": low.contains("liteca"),
        "video_nvenc": low.contains("h264_nvenc"),
        // tela main after v0.5.26: CLI-only capabilities (no semver fallback)
        "prefix_noise": low.contains("--prefix-noise-aug"),
        "extend_anchor": low.contains(":head") && low.contains(":tail"),
        // tela v0.6.0+: latent upscaler stage-2 spark warmup override
        "latent_spark_warmup": low.contains("spark-warmup=<0..1>"),
        // tela v0.6.0+: hidden flags (not printed by render --help today; kept for future-proof probing)
        "residency": low.contains("--residency <"),
        "one_shot": low.contains("--one-shot"),
        // tela v0.6.3 (#616): --lora :sigma=<lo>..<hi> / :blocks=<spec> gating
        "lora_gating": low.contains("sigma=<lo>..<hi>") && low.contains("blocks=<spec>"),
        // tela v0.6.4: 第 11 个采样器 unipc（render --help 的 --sampler 列表尾部 `|unipc`）
        "unipc_sampler": low.contains("dpmpp_3m_sde|unipc"),
    })
}

/// 解析 PowerShell 输出的主机内存：总物理 KB、可用物理 KB、总提交 KB、可用提交 KB。
pub fn parse_host_memory_kb(line: &str) -> Option<(f64, f64, f64, f64)> {
    let parts: Vec<&str> = line.split_whitespace().collect();
    if parts.len() < 4 {
        return None;
    }
    let mut vals = [0.0_f64; 4];
    for (idx, part) in parts.iter().take(4).enumerate() {
        vals[idx] = part.parse::<f64>().ok()?;
    }
    Some((vals[0], vals[1], vals[2], vals[3]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compute_cap_parity() {
        assert_eq!(parse_compute_cap("12.0"), 120);
        assert_eq!(parse_compute_cap("8.9"), 89);
        assert_eq!(parse_compute_cap("75"), 75);
        assert_eq!(parse_compute_cap(""), 0);
        assert_eq!(parse_compute_cap("N/A"), 0);
    }

    #[test]
    fn cli_caps_0521_help_does_not_misdetect_vae_decode_fp16() {
        let help_0521 = "quant: repeatable --quant <part>=<type>:\n  \
            vae-video-enc=int8|fp16  vae-video-dec=int8|int8:bf16|int4  text=auto|int8|int4|w4a8|nvfp4|nvfp4a8\n\
            --preview <auto|on|off>\n--ref-cache off|auto|dna|dna:<steps>";
        let caps = parse_cli_caps_from_help(help_0521);
        assert_eq!(caps["vae_video_dec_fp16"], false, "0.5.21 不支持 vae-video-dec=fp16");
        assert_eq!(caps["text_w4a16"], false);
        assert_eq!(caps["preview_taeh3"], false);
        assert_eq!(caps["spectral"], false);
        let help_0522 = "vae-video-dec=int8|int8:bf16|int4|fp16\ntext=...w4a16...\n--preview <schema>:fps=12 taeh3";
        let caps2 = parse_cli_caps_from_help(help_0522);
        assert_eq!(caps2["vae_video_dec_fp16"], true);
        assert_eq!(caps2["text_w4a16"], true);
        assert_eq!(caps2["preview_taeh3"], true);
        assert_eq!(caps2["spectral"], false);
        let help_0523 = "--spectral off|on[:<delta>[:<min_scale>]]|fixed:<schedule>";
        let caps3 = parse_cli_caps_from_help(help_0523);
        assert_eq!(caps3["spectral"], true);
        assert_eq!(caps3["prefix_noise"], false);
        assert_eq!(caps3["extend_anchor"], false);
        let help_main = "--extend <path>[:frames][:at=<idx>][:head|:tail] --prefix-noise-aug <0..0.5> --decode on|off";
        let caps4 = parse_cli_caps_from_help(help_main);
        assert_eq!(caps4["prefix_noise"], true);
        assert_eq!(caps4["extend_anchor"], true);
        assert_eq!(caps4["latent_spark_warmup"], false);
        let help_061 = "--latent-upscaler <model>[:<S1>+<S2>|:x<scale>|:size=WxH|:split=<sigma>|\
:denoise=<d>[:steps=<n>][:sampler=<name>][:spark-warmup=<0..1>]]";
        let caps5 = parse_cli_caps_from_help(help_061);
        assert_eq!(caps5["latent_spark_warmup"], true);
        assert_eq!(caps5["residency"], false, "0.6.1 help omits --residency");
        assert_eq!(caps5["one_shot"], false, "0.6.1 help omits --one-shot");
        assert_eq!(caps5["lora_gating"], false, "v0.6.2 help omits :sigma=/:blocks=");
        let help_main_gate = "--lora none|file[:s[:fold|branch|ref]][:sigma=<lo>..<hi>][:blocks=<spec>]";
        let caps6 = parse_cli_caps_from_help(help_main_gate);
        assert_eq!(caps6["lora_gating"], true, "v0.6.3+ help advertises LoRA gating");
        let caps7 = parse_cli_caps_from_help("--lora none|file[:s[:fold|branch|ref]]");
        assert_eq!(caps7["lora_gating"], false, "old help without sigma/blocks must not enable gating");
        // v0.6.4: --sampler 列表新增 unipc（第 11 个采样器）；旧 help 不得误判。
        assert_eq!(caps6["unipc_sampler"], false, "v0.6.2 help has no unipc");
        let old_sampler = "--sampler <lcm|euler|piflow|res_multistep|res_2s|er_sde|euler_ancestral|dpmpp_2m|dpmpp_2m_sde|dpmpp_3m_sde>";
        assert_eq!(parse_cli_caps_from_help(old_sampler)["unipc_sampler"], false, "10-sampler help must not enable unipc");
        assert_eq!(parse_cli_caps_from_help(old_sampler)["res_2s"], true, "10-sampler help advertises res_2s");
        assert_eq!(parse_cli_caps_from_help("--sampler <lcm|euler|piflow> [--steps <n>]")["res_2s"], false, "旧 help 未出现 res_2s 不得误判");
        let new_sampler = "--sampler <lcm|euler|piflow|res_multistep|res_2s|er_sde|euler_ancestral|dpmpp_2m|dpmpp_2m_sde|dpmpp_3m_sde|unipc> [--steps <n>]";
        assert_eq!(parse_cli_caps_from_help(new_sampler)["unipc_sampler"], true, "v0.6.4 help advertises unipc");
        // 仅出现裸词 unipc（如帮助文本其它处提及）不算命中，必须命中完整列表尾部。
        assert_eq!(parse_cli_caps_from_help("unipc sampler notes")["unipc_sampler"], false);
    }

    #[test]
    fn gpu_inventory_parity() {
        let out = "0, NVIDIA GeForce RTX 5060, 621.01, 8151, 6486, 12.0\n\
                   1, NVIDIA RTX A2000, 550.54, 6144, 5000, 8.6\n";
        let gpus = parse_gpu_inventory(out, "0.5.21");
        assert_eq!(gpus.len(), 2);
        assert_eq!(gpus[0]["gpu_cc"], 120);
        assert_eq!(gpus[0]["vram_total_gb"], 8.0);
        assert_eq!(gpus[0]["vram_free_gb"], 6.3);
        assert_eq!(gpus[0]["is_blackwell"], true);
        assert_eq!(gpus[1]["gpu_cc"], 86);
        assert_eq!(gpus[1]["vram_free_gb"], 4.9);
    }

    #[test]
    fn gpu_live_parity() {
        let out = "7, 1410, 8151, 45, 30.5, 140.0\n";
        let live = parse_gpu_live(out, 0);
        assert_eq!(live["ok"], true);
        assert_eq!(live["util"], 7.0);
        assert_eq!(live["mem_used_gb"], 1.38);
        assert_eq!(live["mem_total_gb"], 8.0);
        assert_eq!(live["temp"], 45.0);
        assert_eq!(live["power"], 30.5);
        assert_eq!(live["power_limit"], 140.0);
        assert_eq!(parse_gpu_live("", 1)["ok"], false);
    }

    #[test]
    fn cc_support_parity() {
        assert!(is_gpu_cc_supported(0, ""));
        assert!(is_gpu_cc_supported(120, ""));
        assert!(!is_gpu_cc_supported(75, "0.5.10"));
        assert!(is_gpu_cc_supported(75, "0.5.20"));
    }

    #[test]
    fn doctor_json_extraction() {
        let raw = "warning line\n{\"gpu\":{\"name\":\"RTX 5060\",\"cc\":120}}\ntrailer";
        let doc = parse_doctor_json(raw).unwrap();
        assert_eq!(doc["gpu"]["name"], "RTX 5060");
        assert!(parse_doctor_json("no json here").is_none());
    }

    #[test]
    fn cuda_visible_devices_filter() {
        let gpus = parse_gpu_inventory("0, A, d, 8000, 7000, 12.0\n1, B, d, 8000, 7000, 8.9\n", "");
        let vis = apply_cuda_visible(gpus.clone(), "1");
        assert_eq!(vis.len(), 1);
        assert_eq!(vis[0]["name"], "B");
        assert_eq!(vis[0]["index"], 0);
        assert!(apply_cuda_visible(gpus, "-1").is_empty());
    }

    #[test]
    fn host_memory_parsing() {
        let parsed = parse_host_memory_kb("33554432 16777216 50331648 25165824").unwrap();
        assert_eq!(parsed.0, 33554432.0);
        assert_eq!(parsed.3, 25165824.0);
        assert!(parse_host_memory_kb("1 2").is_none());
    }

    /// P0-2 对拍：合并查询 11 字段样例串（双卡），派生视图必须与旧解析器逐字段相等。
    const COMBINED_2GPU: &str = "0, NVIDIA GeForce RTX 5060, 621.01, 8151, 6486, 12.0, 7, 1410, 45, 30.5, 140.0\n\
                                 1, NVIDIA RTX A2000, 550.54, 6144, 5000, 8.6, 22, 2048, 55, 70.0, 150.0\n";
    const OLD_INVENTORY: &str = "0, NVIDIA GeForce RTX 5060, 621.01, 8151, 6486, 12.0\n\
                                  1, NVIDIA RTX A2000, 550.54, 6144, 5000, 8.6\n";
    const OLD_LIVE_GPU0: &str = "7, 1410, 8151, 45, 30.5, 140.0\n";

    #[test]
    fn combined_parse_column_count() {
        let rows = parse_smi_combined(COMBINED_2GPU);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].index, 0);
        assert_eq!(rows[0].name, "NVIDIA GeForce RTX 5060");
        assert_eq!(rows[0].utilization, 7.0);
        assert_eq!(rows[1].power_limit, 150.0);
        // N/A 与短行降级：不 panic，短行跳过。
        let na = "0, GPU, 1.0, N/A, N/A, 12.0, N/A, N/A, N/A, N/A, N/A\nshort, line\n";
        let rows = parse_smi_combined(na);
        assert_eq!(rows.len(), 1);
        assert!(rows[0].memory_total_mib.is_nan());
    }

    #[test]
    fn parity_rows_to_inventory() {
        let rows = parse_smi_combined(COMBINED_2GPU);
        let derived = rows_to_inventory(&rows, "0.5.21");
        let old = parse_gpu_inventory(OLD_INVENTORY, "0.5.21");
        assert_eq!(derived, old, "rows_to_inventory 必须与 parse_gpu_inventory 逐字段相等");
    }

    #[test]
    fn parity_rows_to_live() {
        let rows = parse_smi_combined(COMBINED_2GPU);
        let derived = rows_to_live(&rows, 0);
        let old = parse_gpu_live(OLD_LIVE_GPU0, 0);
        assert_eq!(derived, old, "rows_to_live 必须与 parse_gpu_live 逐字段相等");
        // device 不存在时回落空快照。
        assert_eq!(rows_to_live(&rows, 9), empty_gpu_live(9));
    }

    #[test]
    fn parity_inventory_apply_cuda_visible() {
        let rows = parse_smi_combined(COMBINED_2GPU);
        let derived = rows_to_inventory(&rows, "");
        let old = parse_gpu_inventory(OLD_INVENTORY, "");
        assert_eq!(apply_cuda_visible(derived.clone(), "1"), apply_cuda_visible(old.clone(), "1"));
        assert_eq!(apply_cuda_visible(derived, "-1"), apply_cuda_visible(old, "-1"));
    }
}
