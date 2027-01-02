//! 硬件探测与状态聚合：1:1 移植 studio/app.py 的 /api/hw 与 /api/status。
//! nvidia-smi 实时利用率 1s 缓存、GPU 清单 15s 缓存、tela doctor 8s 缓存，
//! 避免前端 3s 轮询反复拉起子进程；无 GPU / 无 tela.exe 时优雅降级为 ok:false。

use crate::app_state::AppState;
use crate::config::Config;
use crate::errors::{AppError, AppResult};
use crate::hw_probe::{
    apply_cuda_visible, is_gpu_cc_supported, parse_cli_caps_from_help, parse_compute_cap,
    parse_doctor_json, parse_host_memory_kb, parse_smi_combined, round1, rows_to_inventory,
    rows_to_live, version_at_least, GpuRow,
};
use crate::process::{run_capture_limited, tela_runtime_env};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// 主机内存快照（等价 app.py::get_host_memory_info）。
#[derive(Clone, Copy, Debug, Default)]
struct HostMemory {
    ram_total_gb: f64,
    ram_avail_gb: f64,
    commit_total_gb: f64,
    commit_avail_gb: f64,
    pagefile_gb: f64,
}

/// P0-1/P0-2：统一 GPU 快照（TTL 3.5s > HUD 3s 轮询）。
/// 单次 11 字段 nvidia-smi 查询填充本快照，实时遥测与 GPU 清单均从同一 rows 派生，
/// 消除旧的「遥测 1s TTL + 清单 15s 独立二次查询」双子进程结构。
#[derive(Clone)]
pub struct GpuSnapshot {
    pub probed_at: Instant,
    pub cuda_vis: String,
    pub rows: Vec<GpuRow>,
}

/// GPU 快照 TTL：3.5s > HUD 3s 轮询，留 0.5s 抖动余量（落实 Q4「提 TTL」方案）。
const GPU_SNAPSHOT_TTL: Duration = Duration::from_millis(3500);

/// 共享硬件缓存：CPU/RAM 快照 3s、GPU 统一快照 3.5s、doctor 8s、tela 版本 60s。
pub struct HwCache {
    hw: Option<Value>,
    probed_at: Option<Instant>,
    /// 防止并发重复预热的锁标记。
    warming: Mutex<bool>,
    /// 统一 GPU 快照（遥测 + 清单共用）。
    gpu_snapshot: Mutex<Option<GpuSnapshot>>,
    /// nvidia-smi 在途去重锁（参考 warming）。
    smi_inflight: Mutex<bool>,
    doctor: Mutex<Option<(Instant, String, i32, Value)>>,
    tela_version: Mutex<Option<(Instant, String)>>,
    /// CLI 能力位缓存：key=(tela.exe mtime_ns, size)，二进制不变则复用，
    /// 避免每次 status 轮询都起 `tela render --help` 子进程（R3 性能门禁）。
    cli_caps: Mutex<Option<((u128, u64), Value)>>,
    cpu_last: Mutex<Option<(i64, i64, i64)>>,
    /// GPU 运行期摘要缓存（device -> (cc, total_gb, free_gb)），30s TTL：
    /// preview/argv 编译高频读取，避免每次预览都触发 nvidia-smi。
    gpu_summary: Mutex<Option<(Instant, i32, (i32, f64, f64))>>,
}

impl Default for HwCache {
    fn default() -> Self {
        HwCache::new()
    }
}

impl HwCache {
    pub fn new() -> Self {
        HwCache {
            hw: None,
            probed_at: None,
            warming: Mutex::new(false),
            gpu_snapshot: Mutex::new(None),
            smi_inflight: Mutex::new(false),
            doctor: Mutex::new(None),
            tela_version: Mutex::new(None),
            cli_caps: Mutex::new(None),
            cpu_last: Mutex::new(None),
            gpu_summary: Mutex::new(None),
        }
    }

    fn is_fresh(&self) -> bool {
        self.probed_at
            .map(|t| t.elapsed() < Duration::from_secs(3))
            .unwrap_or(false)
    }

    /// 预热：写入 CPU/RAM/GPU 快照（无副作用失败时保留占位）。
    pub fn warm(&mut self, gpu: Value, cpu_pct: f64, ram_used: f64, ram_total: f64) {
        let ram_pct = if ram_total > 0.0 {
            round1(ram_used * 100.0 / ram_total)
        } else {
            0.0
        };
        self.hw = Some(json!({
            "ok": true,
            "gpu": gpu,
            "cpu": {"pct": round1(cpu_pct)},
            "ram": {"used_gb": round1(ram_used), "total_gb": round1(ram_total), "pct": ram_pct},
        }));
        self.probed_at = Some(Instant::now());
    }

    pub fn get(&self) -> Option<Value> {
        if self.is_fresh() {
            self.hw.clone()
        } else {
            None
        }
    }

    /// 无论是否过期都返回最近快照（首屏占位）。
    pub fn get_stale(&self) -> Option<Value> {
        self.hw.clone()
    }

    pub fn try_mark_warming(&self) -> bool {
        if let Ok(mut g) = self.warming.lock() {
            if *g {
                return false;
            }
            *g = true;
            true
        } else {
            false
        }
    }

    pub fn end_warming(&self) {
        if let Ok(mut g) = self.warming.lock() {
            *g = false;
        }
    }

    /// 取新鲜快照：TTL 3.5s 内且 cuda_vis 匹配才命中。
    pub fn get_snapshot(&self, cuda_vis: &str) -> Option<GpuSnapshot> {
        let guard = self.gpu_snapshot.lock().ok()?;
        guard
            .as_ref()
            .filter(|s| s.probed_at.elapsed() < GPU_SNAPSHOT_TTL && s.cuda_vis == cuda_vis)
            .cloned()
    }

    /// 无论是否过期都返回最近快照（在途去重时回落，避免白屏）。
    fn get_stale_snapshot(&self) -> Option<GpuSnapshot> {
        self.gpu_snapshot.lock().ok()?.clone()
    }

    pub fn put_snapshot(&self, snapshot: GpuSnapshot) {
        if let Ok(mut guard) = self.gpu_snapshot.lock() {
            *guard = Some(snapshot);
        }
    }

    /// CAS 标记 nvidia-smi 在途；返回 true 表示本调用负责查询。
    pub fn try_mark_smi(&self) -> bool {
        let mut g = self.smi_inflight.lock().unwrap_or_else(|p| p.into_inner());
        if *g {
            return false;
        }
        *g = true;
        true
    }

    pub fn end_smi(&self) {
        let mut g = self.smi_inflight.lock().unwrap_or_else(|p| p.into_inner());
        *g = false;
    }

    fn get_doctor(&self, models_dir: &str, device: i32) -> Option<Value> {
        let guard = self.doctor.lock().ok()?;
        guard
            .as_ref()
            .filter(|(at, dir, dev, _)| {
                at.elapsed() < Duration::from_secs(8) && dir == models_dir && *dev == device
            })
            .map(|(_, _, _, v)| v.clone())
    }

    fn put_doctor(&self, models_dir: &str, device: i32, value: Value) {
        if let Ok(mut guard) = self.doctor.lock() {
            *guard = Some((Instant::now(), models_dir.to_string(), device, value));
        }
    }

    /// CLI 能力位缓存命中：签名 (mtime_ns, size) 完全一致才复用。
    fn get_cli_caps(&self, sig: (u128, u64)) -> Option<Value> {
        let guard = self.cli_caps.lock().ok()?;
        guard
            .as_ref()
            .filter(|(cached_sig, _)| *cached_sig == sig)
            .map(|(_, v)| v.clone())
    }

    fn put_cli_caps(&self, sig: (u128, u64), value: Value) {
        if let Ok(mut guard) = self.cli_caps.lock() {
            *guard = Some((sig, value));
        }
    }

    fn get_tela_version(&self) -> Option<String> {
        let guard = self.tela_version.lock().ok()?;
        guard
            .as_ref()
            .filter(|(at, _)| at.elapsed() < Duration::from_secs(60))
            .map(|(_, v)| v.clone())
    }

    pub(crate) fn put_tela_version(&self, version: String) {
        if let Ok(mut guard) = self.tela_version.lock() {
            *guard = Some((Instant::now(), version));
        }
    }

    /// v0.5.26：引擎文件变化后清空版本 / CLI 能力 / GPU 摘要缓存（TTL 内立即失效）。
    pub fn clear_tela_caches(&self) {
        if let Ok(mut g) = self.tela_version.lock() {
            *g = None;
        }
        if let Ok(mut g) = self.cli_caps.lock() {
            *g = None;
        }
        if let Ok(mut g) = self.gpu_summary.lock() {
            *g = None;
        }
    }

    fn take_cpu_last(&self) -> Option<(i64, i64, i64)> {
        self.cpu_last.lock().ok().and_then(|g| *g)
    }

    fn set_cpu_last(&self, value: (i64, i64, i64)) {
        if let Ok(mut guard) = self.cpu_last.lock() {
            *guard = Some(value);
        }
    }

    fn get_gpu_summary(&self, device: i32) -> Option<(i32, f64, f64)> {
        let guard = self.gpu_summary.lock().ok()?;
        guard
            .as_ref()
            .filter(|(at, dev, _)| at.elapsed() < Duration::from_secs(30) && *dev == device)
            .map(|(_, _, v)| *v)
    }

    fn put_gpu_summary(&self, device: i32, value: (i32, f64, f64)) {
        if let Ok(mut guard) = self.gpu_summary.lock() {
            *guard = Some((Instant::now(), device, value));
        }
    }
}

/// P1-1：run_capture_limited 已迁至 process.rs（Job Object 主动 kill + spawn_blocking 池），
/// 本模块统一调用 process::run_capture_limited，错误语义不变（"子进程执行超时"）。

/// 查找 nvidia-smi：PATH 优先，Windows System32 兜底（等价 app.py::_find_nvidia_smi）。
pub fn find_nvidia_smi() -> Option<String> {
    // 等价 Python shutil.which：只做 PATH 目录查找，不为每次轮询额外拉起 --version。
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            for name in ["nvidia-smi.exe", "nvidia-smi"] {
                let candidate = dir.join(name);
                if candidate.is_file() {
                    return Some(candidate.to_string_lossy().to_string());
                }
            }
        }
    }
    #[cfg(windows)]
    {
        let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".to_string());
        let candidate = Path::new(&root).join("System32").join("nvidia-smi.exe");
        if candidate.is_file() {
            return Some(candidate.to_string_lossy().to_string());
        }
    }
    None
}

fn run_smi(args: &[String], timeout: Duration) -> Option<String> {
    let smi = find_nvidia_smi()?;
    match run_capture_limited(&smi, args, &HashMap::new(), timeout) {
        Ok((_, stdout, _)) if !stdout.trim().is_empty() => Some(stdout),
        _ => None,
    }
}

/// P0-2：单次 11 字段合并查询（不加 -i，一次拿全所有卡），填充统一快照。
/// 带 smi_inflight 在途去重：已有在途查询时回落到最近快照（哪怕过期），避免并发重复拉 smi。
fn refresh_snapshot(state: &AppState, cuda_vis: &str) -> GpuSnapshot {
    // 新鲜快照直接复用。
    if let Some(s) = state
        .hw_cache
        .read()
        .unwrap_or_else(|p| p.into_inner())
        .get_snapshot(cuda_vis)
    {
        return s;
    }
    // 尝试获取在途标记；拿不到说明另一线程正在查，回落最近快照。
    let owns = state
        .hw_cache
        .read()
        .unwrap_or_else(|p| p.into_inner())
        .try_mark_smi();
    if !owns {
        return state
            .hw_cache
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .get_stale_snapshot()
            .unwrap_or(GpuSnapshot {
                probed_at: Instant::now(),
                cuda_vis: cuda_vis.to_string(),
                rows: Vec::new(),
            });
    }

    // RAII 确保任何提前返回/panic 都会释放 smi_inflight，避免永久去重卡死。
    struct SmiRelease<'a>(&'a AppState);
    impl Drop for SmiRelease<'_> {
        fn drop(&mut self) {
            let cache = self.0.hw_cache.write().unwrap_or_else(|p| p.into_inner());
            cache.end_smi();
        }
    }
    let _smi_release = SmiRelease(state);

    // 本调用负责唯一的 nvidia-smi 查询：11 字段、无 -i、6s 超时。
    let args = vec![
        "--query-gpu=index,name,driver_version,memory.total,memory.free,compute_cap,utilization.gpu,memory.used,temperature.gpu,power.draw,power.limit".to_string(),
        "--format=csv,noheader,nounits".to_string(),
    ];
    let rows = run_smi(&args, Duration::from_secs(6))
        .map(|out| parse_smi_combined(&out))
        .unwrap_or_default();
    let snapshot = GpuSnapshot {
        probed_at: Instant::now(),
        cuda_vis: cuda_vis.to_string(),
        rows,
    };
    {
        let cache = state.hw_cache.write().unwrap_or_else(|p| p.into_inner());
        cache.put_snapshot(snapshot.clone());
    }
    snapshot
}

/// v0.5.26：引擎管理器专用 GPU 快照（复用同一 3.5s 统一快照，不新增常态子进程）。
/// 返回活动 GPU 的名称、驱动版本、显存与 compute capability；无 GPU 时返回 None。
pub fn engine_gpu_snapshot(state: &AppState, device: i32) -> Option<Value> {
    let cuda_vis = cuda_visible_devices();
    let snap = refresh_snapshot(state, &cuda_vis);
    let row = snap
        .rows
        .iter()
        .find(|r| r.index == device)
        .or_else(|| snap.rows.get(device.max(0) as usize))
        .or_else(|| snap.rows.first())?;
    let cc = parse_compute_cap(&row.compute_cap_raw);
    Some(json!({
        "name": row.name,
        "driver_version": row.driver_version,
        "memory_total_gb": round1(row.memory_total_mib / 1024.0),
        "compute_cap": cc,
        "compute_cap_raw": row.compute_cap_raw,
    }))
}

/// v0.5.26：读取驱动支持的最大 CUDA 版本（如 `13.5`）。
/// 优先解析 `nvidia-smi` 头部；当新版 `nvidia-smi` 的 CUDA UMD 查询返回 `N/A` 时，
/// 通过 `nvcuda.dll!cuDriverGetVersion`（失败再试 `nvml.dll` 旧接口）读取真实版本；
/// 全部失败才返回 None，由 engine_manager 按上游 install.ps1 回退 cu128。
pub fn driver_cuda_version() -> Option<String> {
    if let Some(smi) = find_nvidia_smi() {
        if let Ok((_, stdout, stderr)) =
            run_capture_limited(&smi, &[], &HashMap::new(), Duration::from_secs(5))
        {
            let text = if stdout.trim().is_empty() { stderr } else { stdout };
            if let Some(version) = crate::engine_manager::parse_cuda_driver_version(&text) {
                return Some(version);
            }
        }
    }
    cuda_driver_version_from_api()
}

/// 直接查询 CUDA 用户态驱动 API：`cuDriverGetVersion` 返回 `1000*major + 10*minor`。
/// 典型场景：驱动 621.01 的 `nvidia-smi` 显示 `CUDA UMD Version: N/A`，但 `nvcuda.dll`
/// 正常工作并报告 CUDA 13.5（13050）。仅使用系统已有 DLL，不新增子进程/依赖产物。
#[cfg(windows)]
fn cuda_driver_version_from_api() -> Option<String> {
    use windows_sys::Win32::Foundation::FreeLibrary;
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

    unsafe fn query_version(dll_name: &[u16], init_proc: &[u8], ver_proc: &[u8]) -> Option<i32> {
        let module = LoadLibraryW(dll_name.as_ptr());
        if module == 0 {
            return None;
        }
        let mut raw: Option<i32> = None;
        let init_addr = GetProcAddress(module, init_proc.as_ptr());
        let ver_addr = GetProcAddress(module, ver_proc.as_ptr());
        if let (Some(init_fn), Some(ver_fn)) = (init_addr, ver_addr) {
            let init: unsafe extern "system" fn() -> i32 = std::mem::transmute(init_fn);
            if init() == 0 {
                let get: unsafe extern "system" fn(*mut i32) -> i32 = std::mem::transmute(ver_fn);
                let mut value: i32 = 0;
                if get(&mut value) == 0 {
                    raw = Some(value);
                }
            }
        }
        let _ = FreeLibrary(module);
        raw
    }

    let wide = |s: &str| -> Vec<u16> { s.encode_utf16().chain(std::iter::once(0)).collect() };
    let nvcuda = wide("nvcuda.dll");
    if let Some(raw) = unsafe { query_version(&nvcuda, b"cuInit\0", b"cuDriverGetVersion\0") } {
        if let Some(version) = crate::engine_manager::format_cuda_driver_version(raw) {
            return Some(version);
        }
    }
    let nvml = wide("nvml.dll");
    if let Some(raw) =
        unsafe { query_version(&nvml, b"nvmlInit_v2\0", b"nvmlSystemGetCudaDriverVersion\0") }
    {
        if let Some(version) = crate::engine_manager::format_cuda_driver_version(raw) {
            return Some(version);
        }
    }
    None
}

#[cfg(not(windows))]
fn cuda_driver_version_from_api() -> Option<String> {
    None
}

/// tela v0.5.21 能力矩阵（v0.5.0 迁移）。
/// 全部 bool 缺省 false：旧 doctor / 老版本 tela 缺能力位时一律视为不支持，由 semver 兜底放行。
/// `tela_version` 仅作诊断展示，不参与能力判定。
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct TelaCaps {
    #[serde(default)]
    pub dub: bool,
    #[serde(default)]
    pub extend: bool,
    #[serde(default)]
    pub guidance: bool,
    #[serde(default)]
    pub slg: bool,
    #[serde(default)]
    pub refiner_residency: bool,
    #[serde(default)]
    pub metadata: bool,
    #[serde(default)]
    pub unpruned_adaln: bool,
    // v0.5.2 / tela v0.5.22 新增能力位
    #[serde(default)]
    pub vae_video_dec_fp16: bool,
    #[serde(default)]
    pub text_w4a16: bool,
    #[serde(default)]
    pub preview_taeh3: bool,
    #[serde(default)]
    pub quantize_v2_mixed: bool,
    // v0.5.23 / tela v0.5.23 新增能力位：Spectral Tracing (--spectral)
    #[serde(default)]
    pub spectral: bool,
    // tela main after v0.5.26 (CLI probe only; unreleased feature flags)
    #[serde(default)]
    pub prefix_noise: bool,
    #[serde(default)]
    pub extend_anchor: bool,
    // tela v0.6.0+ 能力位
    #[serde(default)]
    pub latent_spark_warmup: bool,
    #[serde(default)]
    pub residency: bool,
    #[serde(default)]
    pub one_shot: bool,
    // tela v0.6.3 (#616): --lora :sigma=/ :blocks= gating（正式发布；CLI help 实测 + semver ≥0.6.3 兜底）
    #[serde(default)]
    pub lora_gating: bool,
    // tela v0.6.4: 第 11 个采样器 unipc（CLI help 实测 + semver ≥0.6.4 兜底）
    #[serde(default)]
    pub unipc_sampler: bool,
    #[serde(default)]
    pub tela_version: String,
}

impl Default for TelaCaps {
    fn default() -> Self {
        TelaCaps {
            dub: false,
            extend: false,
            guidance: false,
            slg: false,
            refiner_residency: false,
            metadata: false,
            unpruned_adaln: false,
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
            tela_version: String::new(),
        }
    }
}

impl TelaCaps {
    /// 从 `/api/status` 的 `env.doctor.tela_caps` 读取；字段缺失按 false 处理（零回归）。
    pub fn from_status(status: &Value) -> Self {
        let doctor = status.get("env").and_then(|e| e.get("doctor"));
        let mut parsed: TelaCaps = doctor
            .and_then(|d| d.get("tela_caps"))
            .map(|caps| serde_json::from_value(caps.clone()).unwrap_or_default())
            .unwrap_or_default();
        // 补 tela_version 诊断字段（可能只在 doctor 顶层，与 tela_caps 是否存在无关）。
        if parsed.tela_version.is_empty() {
            parsed.tela_version = doctor
                .and_then(|d| d.get("tela_version"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
        }
        parsed
    }

    /// 从 params 的私有键 `_tela_caps` 读取（engine/task 注入）。
    pub fn from_params(params: &Value) -> Self {
        params
            .get("_tela_caps")
            .map(|caps| serde_json::from_value(caps.clone()).unwrap_or_default())
            .unwrap_or_default()
    }

    /// 从 doctor 原始 JSON 的 tela_caps 块读取（若上游 doctor 直接给出能力位）。
    pub fn from_doctor(doctor: &Value) -> Self {
        doctor
            .get("tela_caps")
            .map(|caps| serde_json::from_value(caps.clone()).unwrap_or_default())
            .unwrap_or_default()
    }
}

/// 从本机 `tela render --help` 实测 CLI 能力位（对齐 hardware_doctor.py:976-1058）。
/// 缓存 key=(mtime_ns, size)：二进制不变则直接返回缓存，**不新增子进程**（R3 性能门禁）。
/// 5s 超时 + CREATE_NO_WINDOW 由 `run_capture_limited` / `spawn_managed` 统一保证。
/// 探测失败 / 无 tela.exe → 全部 false（由 semver 兜底决定能力）。
fn probe_cli_caps(state: &AppState) -> Value {
    let defaults = serde_json::to_value(TelaCaps::default()).unwrap_or_else(|_| json!({}));
    if !state.paths.tela_exe.is_file() {
        return defaults;
    }
    // 文件签名：(mtime_ns, size)，与上游 _CLI_CAPS_CACHE 完全一致。
    let sig = match std::fs::metadata(&state.paths.tela_exe) {
        Ok(meta) => {
            let mtime_ns = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            (mtime_ns, meta.len())
        }
        Err(_) => return defaults,
    };
    if let Some(cached) = state.hw_cache.read().ok().and_then(|g| g.get_cli_caps(sig)) {
        return cached;
    }
    let cfg = state.config_snapshot();
    let env = tela_runtime_env(&cfg.models_dir, cfg.comfyui_fallback, &HashMap::new());
    let program = state.paths.tela_exe.to_string_lossy().to_string();
    let render_args = vec!["render".to_string(), "--help".to_string()];
    let render_text = match run_capture_limited(&program, &render_args, &env, Duration::from_secs(5)) {
        Ok((_, stdout, stderr)) => {
            if stdout.trim().is_empty() { stderr } else { stdout }
        }
        Err(_) => return defaults,
    };
    // v0.5.2：quantize v2 混合精度能力由 `tela quantize --help` 探测（旧引擎无该子命令时不阻断）。
    let q_args = vec!["quantize".to_string(), "--help".to_string()];
    let q_text = match run_capture_limited(&program, &q_args, &env, Duration::from_secs(5)) {
        Ok((_, stdout, stderr)) => {
            if stdout.trim().is_empty() { stderr } else { stdout }
        }
        Err(_) => String::new(),
    };
    let caps = parse_cli_caps_from_help(&format!("{}\n{}", render_text, q_text));
    if let Ok(cache) = state.hw_cache.write() {
        cache.put_cli_caps(sig, caps.clone());
    }
    caps
}

/// 组装能力矩阵：CLI 实测优先 + semver 兜底（对齐 hardware_doctor.py:1061-1145）。
/// - 6 个新能力位：`cap = cli_cap || ver_0521`，实测为真优先放行；
/// - `unpruned_adaln`：仅 semver 决定（`ver_0521`），与上游一致。
/// - 保留既有 3 键（needs_upgrade / text_nvfp4_ampere / turing_sm75）兼容旧前端。
///
/// `ver_0521` 规则（上游 1094-1096）：`parsed==None || >=(0,5,21) || (dev && >=(0,5,20))`。
/// 本 Rust 的 `version_at_least` 对「版本未知」返回 true，与 `parsed is None` 语义一致。
fn tela_caps_from_state(state: &AppState) -> Value {
    let tela_version = tela_version_cached(state);
    let cli = probe_cli_caps(state);
    caps_from_version_and_cli(&tela_version, &cli)
}

/// P0-1：轻量能力快照（只读 tela 版本与 CLI 能力缓存，不触发 GPU/doctor/模型扫描）。
/// `preview_cmd`、渲染入队等高频路径用它替代完整 `get_status()`，字段与原
/// `TelaCaps::from_status(/api/status)` 对齐。
pub fn tela_caps_snapshot(state: &AppState) -> (TelaCaps, String) {
    let tela_version = tela_version_cached(state);
    let cli = probe_cli_caps(state);
    let caps_value = caps_from_version_and_cli(&tela_version, &cli);
    let mut caps: TelaCaps = serde_json::from_value(caps_value).unwrap_or_default();
    caps.tela_version = tela_version.clone();
    (caps, tela_version)
}

/// async 版本：在 tokio 运行时内放到阻塞池，避免 `tela --version` / CLI 探测占用 async worker。
pub async fn tela_caps_snapshot_async(state: &AppState) -> (TelaCaps, String) {
    match tokio::runtime::Handle::try_current() {
        Ok(handle) => {
            let owned = state.clone();
            handle
                .spawn_blocking(move || tela_caps_snapshot(&owned))
                .await
                .unwrap_or_else(|_| (TelaCaps::default(), String::new()))
        }
        Err(_) => tela_caps_snapshot(state),
    }
}

/// 纯函数版能力矩阵组装（供单测覆盖「0.5.18→无 dub/extend」「0.5.21→有」两档）。
/// `version_at_least` 对「版本未知」返回 true，与上游 `parsed is None → ver_0521` 一致。
fn caps_from_version_and_cli(tela_version: &str, cli: &Value) -> Value {
    let lower = tela_version.to_ascii_lowercase();
    let is_dev = lower.contains("dev");
    let ver_0521 = version_at_least(tela_version, (0, 5, 21))
        || (is_dev && version_at_least(tela_version, (0, 5, 20)));
    // v0.5.2 / tela v0.5.22：ver_0522 = parsed None || >=0.5.22 || (dev && >=0.5.21)
    let ver_0522 = version_at_least(tela_version, (0, 5, 22))
        || (is_dev && version_at_least(tela_version, (0, 5, 21)));
    // v0.5.23 / tela v0.5.23：ver_0523 = parsed None || >=0.5.23 || (dev && >=0.5.22)
    let ver_0523 = version_at_least(tela_version, (0, 5, 23))
        || (is_dev && version_at_least(tela_version, (0, 5, 22)));
    // v0.5.26 / tela v0.5.24+：speed 频谱、LiteCa、NVENC
    let ver_0524 = version_at_least(tela_version, (0, 5, 24))
        || (is_dev && version_at_least(tela_version, (0, 5, 23)));
    // v0.6.1 / tela v0.6.0+：--residency / --one-shot（render --help 不打印，仅 semver 兜底 + CLI 实测）
    let ver_060 = version_at_least(tela_version, (0, 6, 0))
        || (is_dev && version_at_least(tela_version, (0, 5, 26)));
    // 旧版兼容位（对齐原 GUI hardware_doctor.py `_compat_caps`；前端版本闸门读取）
    let ver_0519 = version_at_least(tela_version, (0, 5, 19))
        || (is_dev && version_at_least(tela_version, (0, 5, 18)));
    // v0.6.3 / tela v0.6.3 (#616)：LoRA :sigma=/:blocks= 门控正式发布（dev 构建 >=0.6.2 兜底）
    let ver_063 = version_at_least(tela_version, (0, 6, 3))
        || (is_dev && version_at_least(tela_version, (0, 6, 2)));
    // v0.6.4 / tela v0.6.4：unipc 采样器（dev 构建 >=0.6.3 兜底）
    let ver_064 = version_at_least(tela_version, (0, 6, 4))
        || (is_dev && version_at_least(tela_version, (0, 6, 3)));
    let cap = |key: &str| -> bool {
        cli.get(key).and_then(|v| v.as_bool()).unwrap_or(false) || ver_0521
    };
    let cap22 = |key: &str| -> bool {
        cli.get(key).and_then(|v| v.as_bool()).unwrap_or(false) || ver_0522
    };
    let cap23 = |key: &str| -> bool {
        cli.get(key).and_then(|v| v.as_bool()).unwrap_or(false) || ver_0523
    };
    let cap24 = |key: &str| -> bool {
        cli.get(key).and_then(|v| v.as_bool()).unwrap_or(false) || ver_0524
    };
    json!({
        // 旧版兼容位（对齐原 GUI hardware_doctor.py `_compat_caps`；前端采样器/VAE/RefCache/注意力版本闸门读取）
        "ref_cache": version_at_least(tela_version, (0, 4, 9)),
        "attn_fp4": version_at_least(tela_version, (0, 4, 11)),
        "vae_bf16": version_at_least(tela_version, (0, 4, 16)),
        "res_multistep": version_at_least(tela_version, (0, 5, 3)),
        "multistep_samplers": version_at_least(tela_version, (0, 5, 5)),
        "res_2s": cli.get("res_2s").and_then(|v| v.as_bool()).unwrap_or(false) || ver_0519,
        // 既有 3 键（零回归，旧前端继续读取）
        "needs_upgrade": false,
        "text_nvfp4_ampere": version_at_least(tela_version, (0, 5, 11)),
        "turing_sm75": version_at_least(tela_version, (0, 5, 20)),
        // v0.5.21 新能力位（CLI 实测优先 + semver 兜底）
        "dub": cap("dub"),
        "extend": cap("extend"),
        "guidance": cap("guidance"),
        "slg": cap("slg"),
        "refiner_residency": cap("refiner_residency"),
        "metadata": cap("metadata"),
        "unpruned_adaln": ver_0521,
        // v0.5.2 / tela v0.5.22 能力位
        "vae_video_dec_fp16": cap22("vae_video_dec_fp16"),
        "text_w4a16": cap22("text_w4a16"),
        "preview_taeh3": cap22("preview_taeh3"),
        "quantize_v2_mixed": cap22("quantize_v2_mixed"),
        // v0.5.23 / tela v0.5.23 能力位
        "spectral": cap23("spectral"),
        // v0.5.26 / tela v0.5.24+ 能力位
        "spectral_speed": cap24("spectral_speed"),
        "step_cache_liteca": cap24("step_cache_liteca"),
        "video_nvenc": cap24("video_nvenc"),
        // tela main after v0.5.26: CLI-only, never inferred from semver
        "prefix_noise": cli.get("prefix_noise").and_then(|v| v.as_bool()).unwrap_or(false),
        "extend_anchor": cli.get("extend_anchor").and_then(|v| v.as_bool()).unwrap_or(false),
        // tela v0.6.0+：residency/one_shot 支持 CLI 实测或 semver 兜底；spark-warmup 仅在 help 实测命中时开放。
        "latent_spark_warmup": cli.get("latent_spark_warmup").and_then(|v| v.as_bool()).unwrap_or(false),
        "residency": cli.get("residency").and_then(|v| v.as_bool()).unwrap_or(false) || ver_060,
        "one_shot": cli.get("one_shot").and_then(|v| v.as_bool()).unwrap_or(false) || ver_060,
        // tela v0.6.3 (#616): LoRA :sigma=/:blocks= 门控正式发布；CLI 实测优先 + semver 兜底。
        "lora_gating": cli.get("lora_gating").and_then(|v| v.as_bool()).unwrap_or(false) || ver_063,
        // tela v0.6.4: unipc 采样器；CLI 实测优先 + semver 兜底。
        "unipc_sampler": cli.get("unipc_sampler").and_then(|v| v.as_bool()).unwrap_or(false) || ver_064,
    })
}

/// 读取 tela 版本（60s 缓存），失败返回空串。
/// pub(crate)：更新兼容卡（updater::tela_compat_fields）复用同一探测结果，避免重复起子进程。
pub(crate) fn tela_version_cached(state: &AppState) -> String {
    if let Some(v) = state.hw_cache.read().ok().and_then(|g| g.get_tela_version()) {
        return v;
    }
    let version = if state.paths.tela_exe.is_file() {
        let program = state.paths.tela_exe.to_string_lossy().to_string();
        let args = vec!["--version".to_string()];
        match run_capture_limited(&program, &args, &HashMap::new(), Duration::from_secs(5)) {
            Ok((_, out, err)) => {
                let text = if out.trim().is_empty() { err } else { out };
                let text = text.trim();
                let found = text.split_whitespace().find_map(|token| {
                    let cleaned = token.trim_matches(|c: char| {
                        !c.is_ascii_alphanumeric() && c != '.'
                    });
                    let digits = cleaned.split('.').filter(|p| !p.is_empty()).count();
                    if digits >= 3 {
                        Some(cleaned.to_string())
                    } else {
                        None
                    }
                });
                found.unwrap_or_else(|| text.chars().take(40).collect())
            }
            Err(_) => String::new(),
        }
    } else {
        String::new()
    };
    if let Ok(cache) = state.hw_cache.write() {
        cache.put_tela_version(version.clone());
    }
    version
}

/// 主机物理/提交内存：Windows 走 GlobalMemoryStatusEx（等价 app.py），
/// 其他平台走 PowerShell WMI 近似。
fn host_memory_info() -> HostMemory {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::SystemInformation::{
            GlobalMemoryStatusEx, MEMORYSTATUSEX,
        };
        unsafe {
            let mut stat: MEMORYSTATUSEX = std::mem::zeroed();
            stat.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
            if GlobalMemoryStatusEx(&mut stat) != 0 {
                let gb = |v: u64| round1(v as f64 / (1024.0 * 1024.0 * 1024.0));
                return HostMemory {
                    ram_total_gb: gb(stat.ullTotalPhys),
                    ram_avail_gb: gb(stat.ullAvailPhys),
                    commit_total_gb: gb(stat.ullTotalPageFile),
                    commit_avail_gb: gb(stat.ullAvailPageFile),
                    pagefile_gb: gb(stat.ullTotalPageFile.saturating_sub(stat.ullTotalPhys)),
                };
            }
        }
    }
    // 回退：PowerShell 读取物理/提交内存（KB）。
    let script = "Get-CimInstance Win32_OperatingSystem | ForEach-Object { \"$($_.TotalVisibleMemorySize) $($_.FreePhysicalMemory) $($_.TotalVirtualMemorySize) $($_.FreeVirtualMemory)\" }";
    let args = vec![
        "-NoProfile".to_string(),
        "-Command".to_string(),
        script.to_string(),
    ];
    if let Ok((code, out, _)) = run_capture_limited(
        "powershell",
        &args,
        &HashMap::new(),
        Duration::from_secs(4),
    ) {
        if code == 0 {
            if let Some((total, free, commit_total, commit_avail)) =
                parse_host_memory_kb(out.trim())
            {
                let gb = |kb: f64| round1(kb / 1_048_576.0);
                return HostMemory {
                    ram_total_gb: gb(total),
                    ram_avail_gb: gb(free),
                    commit_total_gb: gb(commit_total),
                    commit_avail_gb: gb(commit_avail),
                    pagefile_gb: gb((commit_total - total).max(0.0)),
                };
            }
        }
    }
    HostMemory::default()
}

/// CPU 利用率：Windows GetSystemTimes 差分（等价 app.py::_cpu_percent）；
/// 首次采样返回 0.0，后续每次轮询给出真实值。
pub fn cpu_percent(cache: &HwCache) -> f64 {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::FILETIME;
        use windows_sys::Win32::System::Threading::GetSystemTimes;
        unsafe {
            let zero = FILETIME {
                dwLowDateTime: 0,
                dwHighDateTime: 0,
            };
            let (mut idle, mut kernel, mut user) = (zero, zero, zero);
            if GetSystemTimes(&mut idle, &mut kernel, &mut user) != 0 {
                let combine = |ft: &FILETIME| -> i64 {
                    ((ft.dwHighDateTime as i64) << 32) | (ft.dwLowDateTime as i64)
                };
                let current = (combine(&idle), combine(&kernel), combine(&user));
                if let Some(prev) = cache.take_cpu_last() {
                    let total = (current.1 - prev.1) + (current.2 - prev.2);
                    if total > 0 {
                        let used = total - (current.0 - prev.0);
                        return round1((used as f64 * 100.0 / total as f64).clamp(0.0, 100.0));
                    }
                }
                cache.set_cpu_last(current);
            }
        }
    }
    0.0
}

fn cuda_visible_devices() -> String {
    std::env::var("CUDA_VISIBLE_DEVICES")
        .unwrap_or_default()
        .trim()
        .to_string()
}

fn active_gpu_device(cfg: &Config, gpus: Option<&[Value]>) -> i32 {
    let device = cfg.gpu_device.max(0);
    match gpus {
        Some(list) if !list.is_empty() && device as usize >= list.len() => 0,
        _ => device,
    }
}

/// 实时 GPU 遥测（等价 app.py::_gpu_live）：从统一快照派生（TTL 3.5s），字段与前端完全一致。
/// 不再单独拉 nvidia-smi；合并查询由 enumerate_gpus / refresh_snapshot 负责。
pub fn gpu_live(state: &AppState, device: i32) -> Value {
    let dev = device.max(0);
    let cuda_vis = cuda_visible_devices();
    let snapshot = refresh_snapshot(state, &cuda_vis);
    rows_to_live(&snapshot.rows, dev)
}

/// 合并 `tela doctor --json` 的 gpu 字段到单卡记录（等价 app.py 多卡重对齐逻辑）。
fn merge_doctor_gpu(base: &mut Value, gpu: Option<&Value>, tela_version: &str) {
    let Some(gpu) = gpu else { return };
    if let Some(name) = gpu.get("name").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
        if let Value::Object(ref mut m) = base {
            m.insert("name".to_string(), json!(name));
        }
    }
    let cc = gpu
        .get("cc")
        .and_then(|v| v.as_i64())
        .unwrap_or_else(|| {
            gpu.get("cc")
                .and_then(|v| v.as_str())
                .map(parse_compute_cap)
                .unwrap_or(0) as i64
        }) as i32;
    if cc > 0 {
        if let Value::Object(ref mut m) = base {
            m.insert("gpu_cc".to_string(), json!(cc));
        }
    }
    if let Some(vram) = gpu.get("vram_total_mb").and_then(|v| v.as_f64()).filter(|v| *v > 0.0) {
        if let Value::Object(ref mut m) = base {
            m.insert("vram_total_gb".to_string(), json!(round1(vram / 1024.0)));
        }
    }
    if let Some(vram) = gpu.get("vram_free_mb").and_then(|v| v.as_f64()).filter(|v| *v > 0.0) {
        if let Value::Object(ref mut m) = base {
            m.insert("vram_free_gb".to_string(), json!(round1(vram / 1024.0)));
        }
    }
    // kernel_image_ok 透传（缺省 true）：doctor gpu 缺字段时按 true 处理，旧 doctor 不误报。
    let kernel_image_ok = gpu
        .get("kernel_image_ok")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let kernel_image_error = gpu
        .get("kernel_image_error")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let final_cc = base
        .get("gpu_cc")
        .and_then(|v| v.as_i64())
        .unwrap_or(0) as i32;
    if let Value::Object(ref mut m) = base {
        m.insert("kernel_image_ok".to_string(), json!(kernel_image_ok));
        m.insert("kernel_image_error".to_string(), json!(kernel_image_error));
        // kernel-image 损坏时强制 cc_supported=false（对齐 hardware_doctor.py:1316-1317）。
        let cc_ok = kernel_image_ok && is_gpu_cc_supported(final_cc, tela_version);
        m.insert("cc_supported".to_string(), json!(cc_ok));
        m.insert("is_blackwell".to_string(), json!(final_cc >= 120));
        m.insert(
            "recommended_precision".to_string(),
            json!(if final_cc >= 120 { "nvfp4" } else { "int4" }),
        );
    }
}

/// 枚举 GPU：从统一快照派生清单 + CUDA_VISIBLE_DEVICES 对齐 + doctor 重对齐。
/// 快照 TTL 3.5s（取代旧清单独立缓存 15s 与第二次 nvidia-smi 查询），字段逐字节不变。
pub fn enumerate_gpus(state: &AppState, cuda_vis: &str) -> Vec<Value> {
    let tela_version = tela_version_cached(state);
    let snapshot = refresh_snapshot(state, cuda_vis);
    let smi_gpus = rows_to_inventory(&snapshot.rows, &tela_version);
    let mut visible = apply_cuda_visible(smi_gpus, cuda_vis);
    let doctor_ready = state.paths.tela_exe.is_file();
    // P1-2：doctor 缓存 key 统一为配置 models_dir（与 build_doctor 一致），
    // 消除 enumerate_gpus 用空串、build_doctor 用 cfg.models_dir 导致的多卡重复探测。
    let doctor_models_dir = state.config_snapshot().models_dir;

    if doctor_ready && visible.len() > 1 {
        let mut reconciled = Vec::new();
        for idx in 0..visible.len() {
            let (data, _) = probe_doctor_raw(state, &doctor_models_dir, idx as i32);
            let gpu = data.as_ref().and_then(|d| d.get("gpu"));
            if gpu
                .and_then(|g| g.get("ok"))
                .and_then(|v| v.as_bool())
                == Some(false)
                && gpu
                    .and_then(|g| g.get("name"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .is_empty()
            {
                continue;
            }
            let mut base = visible[idx].clone();
            merge_doctor_gpu(&mut base, gpu, &tela_version);
            reconciled.push(base);
        }
        if !reconciled.is_empty() {
            visible = reconciled;
        }
    } else if doctor_ready && visible.is_empty() {
        // nvidia-smi 缺失但 tela.exe 可用时，用 doctor 逐设备探测（兼容 WDDM 驱动）。
        for idx in 0..8 {
            let (data, _) = probe_doctor_raw(state, &doctor_models_dir, idx);
            let gpu = data.as_ref().and_then(|d| d.get("gpu"));
            let name = gpu
                .and_then(|g| g.get("name"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if name.is_empty() {
                break;
            }
            let cc = gpu
                .and_then(|g| g.get("cc"))
                .and_then(|v| v.as_i64())
                .unwrap_or(0) as i32;
            // kernel-image 自检透传（缺省 true）+ 损坏时强制 cc_supported=false（R2 单卡路径）。
            let kernel_image_ok = gpu
                .and_then(|g| g.get("kernel_image_ok"))
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            let kernel_image_error = gpu
                .and_then(|g| g.get("kernel_image_error"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            visible.push(json!({
                "index": idx,
                "physical_index": idx,
                "name": name,
                "driver_version": "",
                "vram_total_gb": round1(gpu.and_then(|g| g.get("vram_total_mb")).and_then(|v| v.as_f64()).unwrap_or(0.0) / 1024.0),
                "vram_free_gb": round1(gpu.and_then(|g| g.get("vram_free_mb")).and_then(|v| v.as_f64()).unwrap_or(0.0) / 1024.0),
                "gpu_cc": cc,
                "kernel_image_ok": kernel_image_ok,
                "kernel_image_error": kernel_image_error,
                "cc_supported": kernel_image_ok && is_gpu_cc_supported(cc, &tela_version),
                "is_blackwell": cc >= 120,
                "recommended_precision": if cc >= 120 { "nvfp4" } else { "int4" },
            }));
        }
    }

    visible
}

/// 调用 `tela doctor --json --device N`，返回（解析 JSON，原始输出），8s 缓存。
/// 等价 app.py::_probe_tela_doctor_json。
fn probe_doctor_raw(state: &AppState, models_dir: &str, device: i32) -> (Option<Value>, String) {
    if let Some(cached) = state
        .hw_cache
        .read()
        .ok()
        .and_then(|g| g.get_doctor(models_dir, device))
    {
        let data = cached
            .get("data")
            .cloned()
            .filter(|v| v.is_object());
        let raw = cached
            .get("raw_output")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        return (data, raw);
    }
    if !state.paths.tela_exe.is_file() {
        return (None, String::new());
    }
    let cfg = state.config_snapshot();
    let mut env = tela_runtime_env(models_dir, cfg.comfyui_fallback, &HashMap::new());
    env.insert("NO_COLOR".to_string(), "1".to_string());
    let args = vec![
        "doctor".to_string(),
        "--json".to_string(),
        "--device".to_string(),
        device.max(0).to_string(),
    ];
    let program = state.paths.tela_exe.to_string_lossy().to_string();
    let result = run_capture_limited(&program, &args, &env, Duration::from_secs(12));
    let (data, raw) = match result {
        Ok((_, stdout, stderr)) => {
            let text = if stdout.trim().is_empty() { stderr } else { stdout };
            (parse_doctor_json(&text), text.trim().to_string())
        }
        Err(err) => (None, format!("doctor --json 调用异常: {}", err)),
    };
    if let Ok(cache) = state.hw_cache.write() {
        cache.put_doctor(
            models_dir,
            device,
            json!({
                "data": data.clone().unwrap_or(Value::Null),
                "raw_output": raw.clone(),
            }),
        );
    }
    (data, raw)
}

/// 按 tela 版本推断 CUDA 主版本（等价 app.py::_infer_required_cuda_major 的精简版）。
fn cuda_info_toolkit(tela_version: &str) -> &'static str {
    if !tela_version.is_empty() && version_at_least(tela_version, (0, 5, 8)) {
        "cu13"
    } else {
        "cu12"
    }
}

/// CUDA 运行库检查（等价 app.py::check_cuda_runtime_details 的精简版）。
fn cuda_runtime_details(state: &AppState) -> Value {
    let version = tela_version_cached(state);
    let major13 = state.paths.tela_bin_dir.join("cudart64_13.dll").is_file()
        || state.paths.tela_bin_dir.join("cublasLt64_13.dll").is_file()
        || cuda_info_toolkit(&version) == "cu13";
    let required: &[&str] = if major13 {
        &["cudart64_13.dll", "cublasLt64_13.dll"]
    } else {
        &["cudart64_12.dll", "cublas64_12.dll", "cublasLt64_12.dll"]
    };
    let path_dirs: Vec<PathBuf> = std::env::var("PATH")
        .unwrap_or_default()
        .split(';')
        .filter(|p| !p.trim().is_empty())
        .map(PathBuf::from)
        .collect();
    let mut missing = Vec::new();
    for dll in required {
        if state.paths.tela_bin_dir.join(dll).is_file() {
            continue;
        }
        if path_dirs.iter().any(|dir| dir.join(dll).is_file()) {
            continue;
        }
        missing.push(dll.to_string());
    }
    json!({
        "ok": missing.is_empty(),
        "missing_dlls": missing,
        "toolkit": if major13 { "cu13" } else { "cu12" },
    })
}

/// 驱动自检（等价 app.py::inspect_nvidia_driver 的关键字段）。
fn inspect_driver(gpus: &[Value], device: i32) -> Value {
    let mut res = json!({
        "has_gpu": false,
        "gpu_name": "",
        "driver_version": "",
        "vram_total_gb": 0.0,
        "gpu_count": gpus.len(),
        "driver_ok": true,
        "driver_warn": "",
        "message": "待检测",
    });
    if find_nvidia_smi().is_none() && gpus.is_empty() {
        // P3-01：三态文案之「无 GPU / 驱动缺失」——driver_warn 必须同步写入（原恒空 Bug）。
        res["driver_ok"] = json!(false);
        res["driver_warn"] = json!("未检测到 NVIDIA 显卡驱动");
        res["message"] = json!("未检测到 NVIDIA 显卡驱动（请先安装 NVIDIA 官方驱动 572+）");
        return res;
    }
    if let Some(gpu) = gpus.get(device.max(0) as usize) {
        res["has_gpu"] = json!(true);
        res["gpu_name"] = gpu.get("name").cloned().unwrap_or(json!(""));
        res["driver_version"] = gpu.get("driver_version").cloned().unwrap_or(json!(""));
        res["vram_total_gb"] = gpu.get("vram_total_gb").cloned().unwrap_or(json!(0.0));
        // P3-01：驱动过旧判定（版本 < 572 主版本号 → 警告文案）。
        let version = gpu.get("driver_version").and_then(|v| v.as_str()).unwrap_or("");
        let major: u32 = version.split('.').next().and_then(|s| s.trim().parse().ok()).unwrap_or(0);
        if major > 0 && major < 572 {
            res["driver_warn"] = json!(format!("显卡驱动 {} 版本过旧，建议升级到 572+", version));
            res["driver_ok"] = json!(false);
            res["message"] = json!("显卡驱动过旧");
        } else {
            res["message"] = json!("驱动正常");
        }
    }
    res
}

/// 列出 Windows 盘符（等价 app.py::list_windows_drives：drive/default_dir/free_gb/total_gb）。
fn list_drives() -> Vec<Value> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
        let mut out = Vec::new();
        for letter in b'C'..=b'J' {
            let name = letter as char;
            let root = format!("{}:\\", name);
            if !Path::new(&root).exists() {
                continue;
            }
            let wide: Vec<u16> = root.encode_utf16().chain(std::iter::once(0)).collect();
            let (mut free, mut total, mut total_free) = (0_u64, 0_u64, 0_u64);
            unsafe {
                if GetDiskFreeSpaceExW(
                    wide.as_ptr(),
                    &mut free,
                    &mut total,
                    &mut total_free,
                ) == 0
                {
                    continue;
                }
            }
            let gb = |v: u64| round1(v as f64 / (1024.0 * 1024.0 * 1024.0));
            out.push(json!({
                "drive": format!("{}:", name),
                "default_dir": format!("{}:\\Tela_Models", name),
                "free_gb": gb(free),
                "total_gb": gb(total),
            }));
        }
        return out;
    }
    #[cfg(not(windows))]
    {
        vec![json!({
            "drive": "/",
            "default_dir": "./Tela_Models",
            "free_gb": 0.0,
            "total_gb": 0.0,
        })]
    }
}

/// 组装完整 doctor 快照（等价 app.py::run_tela_doctor 的默认 info + merge）。
fn build_doctor(state: &AppState, gpus: &[Value], device: i32) -> Value {
    let cfg = state.config_snapshot();
    let mem = host_memory_info();
    let tela_version = tela_version_cached(state);
    let cuda_vis = cuda_visible_devices();
    let (data, raw) = probe_doctor_raw(state, &cfg.models_dir, device);
    let selected = gpus.get(device.max(0) as usize);

    // 能力矩阵：保留既有 3 键 + 追加 7 个 v0.5.21 新能力位（CLI 实测优先 + semver 兜底）。
    let caps = tela_caps_from_state(state);
    let mut info = json!({
        "tela_exists": state.paths.tela_exe.is_file(),
        "tela_version": tela_version,
        "tela_caps": caps,
        "abi_version": 0,
        "cuda_toolkit": cuda_info_toolkit(&tela_version),
        "l2_hints": false,
        "codec_gazer": Value::Null,
        "models_roots": [],
        "models_write_dir": cfg.models_dir,
        "doctor_checkpoints": [],
        "gpu_device": device,
        "gpu_count": gpus.len(),
        "cuda_visible_devices": cuda_vis,
        "gpu_name": "未检测到 NVIDIA GPU",
        "gpu_cc": 0,
        "gpu_support": "unknown",
        "gpu_unified": false,
        "cc_supported": true,
        // kernel-image 自检缺省 true，避免旧 doctor JSON（无该字段）误报。
        "kernel_image_ok": true,
        "kernel_image_error": "",
        "is_blackwell": false,
        "recommended_precision": "int4",
        "vram_total_gb": 0.0,
        "vram_free_gb": 0.0,
        "cuda_driver_version": 0,
        "cuda_runtime_version": 0,
        "max_resident_blocks": {},
        "ram_total_gb": mem.ram_total_gb,
        "ram_avail_gb": mem.ram_avail_gb,
        "commit_total_gb": mem.commit_total_gb,
        "commit_avail_gb": mem.commit_avail_gb,
        "pagefile_gb": mem.pagefile_gb,
        "host_os": if cfg!(windows) { "windows" } else { "linux" },
        "host_pin_free_gb": 0.0,
        "host_allow_pin": true,
        "host_ram_budget_gb": 0.0,
        "host_env_overrides": {},
        "presets": [],
        "spill_dir": cfg.spill_dir,
        "spill_writable": true,
        "spill_free_gb": 0.0,
        "cache_subdirs": [],
        "vram_tier": "mid",
        "raw_output": raw,
    });

    if let Some(gpu) = selected {
        info["gpu_name"] = gpu.get("name").cloned().unwrap_or(json!(""));
        info["vram_total_gb"] = gpu.get("vram_total_gb").cloned().unwrap_or(json!(0.0));
        info["vram_free_gb"] = gpu.get("vram_free_gb").cloned().unwrap_or(json!(0.0));
        info["gpu_cc"] = gpu.get("gpu_cc").cloned().unwrap_or(json!(0));
    }

    if let Some(doc) = data.as_ref() {
        if let Some(v) = doc.get("abi_version").and_then(|v| v.as_i64()) {
            info["abi_version"] = json!(v);
        }
        if let Some(build) = doc.get("build") {
            if let Some(toolkit) = build.get("cuda_toolkit").and_then(|v| v.as_str()) {
                if !toolkit.is_empty() {
                    info["cuda_toolkit"] = json!(toolkit);
                }
            }
            if let Some(l2) = build.get("l2_hints").and_then(|v| v.as_bool()) {
                info["l2_hints"] = json!(l2);
            }
        }
        if let Some(gpu) = doc.get("gpu") {
            if let Some(name) = gpu.get("name").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
                info["gpu_name"] = json!(name);
            }
            if let Some(cc) = gpu.get("cc").and_then(|v| v.as_i64()) {
                info["gpu_cc"] = json!(cc);
            }
            if let Some(support) = gpu.get("support").and_then(|v| v.as_str()) {
                info["gpu_support"] = json!(support);
            }
            if let Some(unified) = gpu.get("unified").and_then(|v| v.as_bool()) {
                info["gpu_unified"] = json!(unified);
            }
            if let Some(ok) = gpu.get("kernel_image_ok").and_then(|v| v.as_bool()) {
                info["kernel_image_ok"] = json!(ok);
            }
            if let Some(err) = gpu.get("kernel_image_error").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
                info["kernel_image_error"] = json!(err);
            }
            if let Some(vram) = gpu.get("vram_total_mb").and_then(|v| v.as_f64()).filter(|v| *v > 0.0) {
                info["vram_total_gb"] = json!(round1(vram / 1024.0));
            }
            if let Some(vram) = gpu.get("vram_free_mb").and_then(|v| v.as_f64()).filter(|v| *v > 0.0) {
                info["vram_free_gb"] = json!(round1(vram / 1024.0));
            }
            if let Some(driver) = gpu.get("driver_version").and_then(|v| v.as_i64()) {
                info["cuda_driver_version"] = json!(driver);
            }
            if let Some(runtime) = gpu.get("runtime_version").and_then(|v| v.as_i64()) {
                info["cuda_runtime_version"] = json!(runtime);
            }
            if let Some(blocks) = gpu.get("max_resident_blocks") {
                info["max_resident_blocks"] = blocks.clone();
            }
        }
        if let Some(host) = doc.get("host") {
            if info["ram_total_gb"].as_f64().unwrap_or(0.0) <= 0.0 {
                if let Some(v) = host.get("ram_total_mb").and_then(|v| v.as_f64()) {
                    info["ram_total_gb"] = json!(round1(v / 1024.0));
                }
            }
            if info["ram_avail_gb"].as_f64().unwrap_or(0.0) <= 0.0 {
                if let Some(v) = host.get("ram_avail_mb").and_then(|v| v.as_f64()) {
                    info["ram_avail_gb"] = json!(round1(v / 1024.0));
                }
            }
            if let Some(os) = host.get("os").and_then(|v| v.as_str()) {
                info["host_os"] = json!(os);
            }
            if let Some(v) = host.get("env") {
                info["host_env_overrides"] = v.clone();
            }
        }
        if let Some(models) = doc.get("models") {
            if let Some(roots) = models.get("roots") {
                info["models_roots"] = roots.clone();
            }
            if let Some(dir) = models.get("write_dir").and_then(|v| v.as_str()) {
                if !dir.is_empty() {
                    info["models_write_dir"] = json!(dir);
                }
            }
            if let Some(checkpoints) = models.get("checkpoints") {
                info["doctor_checkpoints"] = checkpoints.clone();
            }
        }
        if let Some(media) = doc.get("media") {
            if let Some(codec) = media.get("codec_gazer") {
                info["codec_gazer"] = codec.clone();
            }
        }
        if let Some(assets) = doc.get("assets").and_then(|a| a.get("presets")) {
            info["presets"] = assets.clone();
        }
        if let Some(spill) = doc.get("spill") {
            if let Some(dir) = spill.get("dir").and_then(|v| v.as_str()) {
                info["spill_dir"] = json!(dir);
            }
            if let Some(writable) = spill.get("writable").and_then(|v| v.as_bool()) {
                info["spill_writable"] = json!(writable);
            }
        }
        if let Some(cache) = doc.get("cache").and_then(|c| c.get("subdirs")) {
            info["cache_subdirs"] = cache.clone();
        }
    }

    let cc = info["gpu_cc"].as_i64().unwrap_or(0) as i32;
    let kernel_image_ok = info["kernel_image_ok"].as_bool().unwrap_or(true);
    // kernel-image 损坏时强制 cc_supported=false（对齐 hardware_doctor.py:1316-1317）。
    info["cc_supported"] = json!(kernel_image_ok && is_gpu_cc_supported(cc, &tela_version));
    info["is_blackwell"] = json!(cc >= 120);
    info["recommended_precision"] = json!(if cc >= 120 { "nvfp4" } else { "int4" });
    let vram = info["vram_total_gb"].as_f64().unwrap_or(0.0);
    info["vram_tier"] = json!(if vram >= 20.0 {
        "high"
    } else if vram >= 11.5 {
        "mid"
    } else if vram > 0.0 {
        "low"
    } else {
        "mid"
    });
    info
}

/// 后台预热任务：写 HwCache（不阻塞首屏）。
pub async fn warm_async(state: &AppState) {
    if !state
        .hw_cache
        .read()
        .map(|g| g.try_mark_warming())
        .unwrap_or(false)
    {
        return;
    }
    let state2 = state.clone();
    let result = tokio::task::spawn_blocking(move || {
        let cuda_vis = cuda_visible_devices();
        let gpus = enumerate_gpus(&state2, &cuda_vis);
        let device = active_gpu_device(&state2.config_snapshot(), Some(&gpus));
        let gpu = gpu_live(&state2, device);
        let mem = host_memory_info();
        let ram_used = (mem.ram_total_gb - mem.ram_avail_gb).max(0.0);
        let cpu = match state2.hw_cache.read() {
            Ok(cache) => cpu_percent(&cache),
            Err(_) => 0.0,
        };
        (gpu, cpu, ram_used, mem.ram_total_gb)
    })
    .await;

    if let Ok((gpu, cpu, ram_used, ram_total)) = result {
        if let Ok(mut cache) = state.hw_cache.write() {
            cache.warm(gpu, cpu, ram_used, ram_total);
            cache.end_warming();
        }
    } else if let Ok(cache) = state.hw_cache.write() {
        cache.end_warming();
    }
}

/// 运行指纹（等价 app.py::_run_fingerprint 的展示字段）。
fn run_fingerprint(state: &AppState) -> Value {
    let cfg = state.config_snapshot();
    let ts = state.queue.task_state();
    let doc_ver = state
        .hw_cache
        .read()
        .ok()
        .and_then(|g| g.get_doctor(&cfg.models_dir, cfg.gpu_device))
        .and_then(|d| {
            d.get("data")
                .and_then(|v| v.get("tela_version"))
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
        })
        .unwrap_or_else(|| tela_version_cached(state));
    let mut bits = Vec::new();
    if !doc_ver.trim().is_empty() {
        bits.push(format!("tela {}", doc_ver));
    }
    let quant = cfg.text_quant.trim().to_uppercase();
    if !quant.is_empty() && quant != "AUTO" {
        bits.push(format!("text={}", quant));
    }
    let title = ts.get("title").and_then(|v| v.as_str()).unwrap_or("");
    if !title.is_empty() {
        bits.push(title.chars().take(24).collect());
    }
    let progress = ts.get("progress_text").and_then(|v| v.as_str()).unwrap_or("");
    let detail = if progress.is_empty() { title.to_string() } else { progress.to_string() };
    json!({
        "gpu_device": cfg.gpu_device,
        "models_dir": cfg.models_dir,
        "text_quant": cfg.text_quant,
        "vram_policy": cfg.vram_policy,
        "model_source": cfg.model_source.as_str(),
        "text": bits.join(" · "),
        "detail": detail,
    })
}

/// P1-3：构造 `hw` 子对象，供 `/api/hw` 与 `/api/status` 共用。
/// 接收已算好的 gpus/device/mem，避免 get_status 再重复调用 enumerate_gpus/gpu_live/host_memory_info。
fn build_hw_payload(
    state: &AppState,
    _cfg: &Config,
    _gpus: &[Value],
    device: i32,
    mem: &HostMemory,
) -> Value {
    let gpu = gpu_live(state, device);
    let ram_used = (mem.ram_total_gb - mem.ram_avail_gb).max(0.0);
    let ram_pct = if mem.ram_total_gb > 0.0 {
        round1(ram_used * 100.0 / mem.ram_total_gb)
    } else {
        0.0
    };
    let cpu = match state.hw_cache.read() {
        Ok(cache_guard) => cpu_percent(&cache_guard),
        Err(_) => 0.0,
    };
    json!({
        "ok": true,
        "gpu": gpu,
        "cpu": {"pct": cpu},
        "ram": {"used_gb": round1(ram_used), "total_gb": mem.ram_total_gb, "pct": ram_pct},
        "task": state.queue.task_state(),
        "run": run_fingerprint(state),
    })
}

/// `/api/hw` 聚合响应：前端 refreshHw 直接读取 gpu.util/mem_*/temp/power。
pub fn get_hw(state: &AppState) -> AppResult<Value> {
    let cfg = state.config_snapshot();
    let cuda_vis = cuda_visible_devices();
    let gpus = enumerate_gpus(state, &cuda_vis);
    let device = active_gpu_device(&cfg, Some(&gpus));
    let mem = host_memory_info();
    Ok(build_hw_payload(state, &cfg, &gpus, device, &mem))
}

/// P1-3：稳定子对象记忆化（TTL 30s，签名 = cfg.public_view + root_dir + BUILD_VERSION）。
/// 这些子对象在高频 `/api/status` 中每次都重新构造但内容稳定：
/// config 视图、video/image size map、env.drives/env.root_dir。命中则复用，响应结构与改前一致。
fn build_status_stable(state: &AppState, cfg: &Config) -> Value {
    let sig = format!(
        "{:?}|{}|{}",
        cfg.public_view(),
        state.paths.root.to_string_lossy(),
        crate::build_version::BUILD_VERSION
    );
    if let Ok(guard) = state.status_static_cache.read() {
        if let Some((at, key, cached)) = guard.as_ref() {
            if at.elapsed() < Duration::from_secs(30) && *key == sig {
                return cached.clone();
            }
        }
    }
    let stable = json!({
        "config": cfg.public_view(),
        "video_size_map": crate::engine::video_size_map(),
        "image_size_map": crate::engine::image_size_map(),
        "drives": list_drives(),
        "root_dir": state.paths.root.to_string_lossy(),
    });
    if let Ok(mut guard) = state.status_static_cache.write() {
        *guard = Some((Instant::now(), sig, stable.clone()));
    }
    stable
}

/// `/api/status` 聚合响应（等价 app.py:10488-10596）。
pub fn get_status(state: &AppState) -> AppResult<Value> {
    let cfg = state.config_snapshot();
    let cuda_vis = cuda_visible_devices();
    let gpus = enumerate_gpus(state, &cuda_vis);
    let device = active_gpu_device(&cfg, Some(&gpus));
    let doctor = build_doctor(state, &gpus, device);
    let cuda_info = cuda_runtime_details(state);
    let driver = inspect_driver(&gpus, device);
    // P1-3：只算一次 host_memory_info；hw 子对象从已算 gpus/device/mem 构造，去掉 get_hw 重复调用。
    let mem = host_memory_info();
    let hw = build_hw_payload(state, &cfg, &gpus, device, &mem);

    // P1-3：稳定子对象内部记忆化（config maps / drives / env 静态项），响应结构不变。
    let stable = build_status_stable(state, &cfg);
    let cfg_view = stable["config"].clone();
    let video_size_map = stable["video_size_map"].clone();
    let image_size_map = stable["image_size_map"].clone();
    let drives = stable["drives"].clone();
    let root_dir = stable["root_dir"].clone();

    // 统一走 paths 解析：exe 同级 ffmpeg/ 优先，回落 PATH（与原 Python find_tool 一致）。
    let ffmpeg_path = crate::paths::resolve_ffmpeg(&state.paths)
        .map(|p| p.to_string_lossy().to_string());
    let ffprobe_path = crate::paths::resolve_ffprobe(&state.paths)
        .map(|p| p.to_string_lossy().to_string());
    let ffmpeg_ok = ffmpeg_path.is_some() && ffprobe_path.is_some();
    let ffmpeg_in_path = ffmpeg_path
        .as_ref()
        .map(|p| {
            let dir = Path::new(p).parent().unwrap_or(Path::new(""));
            crate::paths::is_dir_in_path(dir)
                || crate::env_fix::is_ffmpeg_path_calibrated(&state.paths, &cfg, dir)
        })
        .unwrap_or(false);
    // P1-3：模型落盘扫描走 8s 短缓存（变更点显式失效），消除每次 loadStatus 的目录遍历。
    let models = crate::models::scan_summary_cached(
        state,
        &cfg,
        doctor.get("gpu_cc").and_then(|v| v.as_i64()).unwrap_or(0) as i32,
    );

    let vram_total = doctor.get("vram_total_gb").and_then(|v| v.as_f64()).unwrap_or(0.0);
    let vram_free = doctor.get("vram_free_gb").and_then(|v| v.as_f64()).unwrap_or(0.0);
    let min_custom = if version_at_least(
        doctor.get("tela_version").and_then(|v| v.as_str()).unwrap_or(""),
        (0, 5, 7),
    ) {
        3.0
    } else {
        4.0
    };

    // MCP 真实运行状态（N-04）：仅替换 mcp 子对象，其余字段逐字节不变。
    let mcp_state = state.mcp.read().map(|m| m.status_json(cfg.mcp_lan_enabled))
        .unwrap_or_else(|_| json!({"enabled": cfg.mcp_lan_enabled, "running": false, "port": cfg.mcp_lan_port}));

    Ok(json!({
        "version": crate::build_version::BUILD_VERSION,
        // Requirement B：完整版本串（含 build），供关于弹窗显示；语义版本仍在 config/update.current_version。
        "build_version": crate::build_version::BUILD_VERSION,
        "boot_id": crate::integrity::boot_id(),
        "integrity": crate::integrity::verify(false),
        "auto_shutdown": state.auto_shutdown.snapshot(),
        "notify": state.notify.snapshot(),
        "config": cfg_view,
        "llm_enabled": !cfg.llm_api_key.trim().is_empty() && !cfg.llm_api_base.trim().is_empty(),
        "video_size_map": video_size_map,
        "image_size_map": image_size_map,
        "env": {
            "root_dir": root_dir,
            "tela_exe_ok": state.paths.tela_exe.is_file(),
            "cublas_ok": cuda_info["ok"].clone(),
            "cuda_toolkit": cuda_info["toolkit"].clone(),
            "cuda_missing_dlls": cuda_info["missing_dlls"].clone(),
            "driver": driver,
            "gpus": gpus,
            "active_gpu_device": device,
            "cuda_visible_devices": cuda_vis,
            "ffmpeg_ok": ffmpeg_ok,
            "ffmpeg_path": ffmpeg_path.unwrap_or_default(),
            "ffprobe_path": ffprobe_path.unwrap_or_default(),
            "ffmpeg_version": "",
            "ffmpeg_full_build": ffmpeg_ok,
            "ffmpeg_in_path": ffmpeg_in_path,
            "ffmpeg_needs_upgrade": false,
            "ffmpeg_has_libx264": ffmpeg_ok,
            "doctor": doctor,
            "vram_presets": {
                "vram_total_gb": vram_total,
                "safe_vram_gb": vram_free,
                "min_custom_gb": min_custom,
                "max_custom_gb": if vram_total > 0.0 { (vram_total - 1.3).max(min_custom) } else { 24.0 },
            },
            "drives": drives,
            "ram_total_gb": mem.ram_total_gb,
            "ram_avail_gb": mem.ram_avail_gb,
            "commit_total_gb": mem.commit_total_gb,
            "commit_avail_gb": mem.commit_avail_gb,
            "pagefile_gb": mem.pagefile_gb,
        },
        "models": models,
        "update": {
            "current_version": crate::build_version::SEMVER_VERSION,
            "build_version": crate::build_version::BUILD_VERSION,
            // Bug B：必须是完整对象（status/tela_exists/local_version/summary），
            // 旧的字符串 "ok" 会让前端 tc.tela_exists 恒为 undefined。
            "tela_compat": crate::updater::tela_compat_fields(state),
            "update_available": false,
            "latest_version": "",
        },
        "queue": state.queue.snapshot(),
        "mcp": mcp_state,
        "task": state.queue.task_state(),
        "hw": hw,
        // P2-01 / P3-01：补充前端状态字段（guard 容错：缺字段不白屏，均为真实值）。
        "available_dials": models.get("available_dit").cloned().unwrap_or(json!([])),
        "extra_roots_summary": json!(cfg.extra_models_dirs.len()),
        "driver_warn": driver.get("driver_warn").cloned().unwrap_or(json!("")),
    }))
}

/// P0-1：热点路径（preview/enqueue/download/bundle/engine）只需要的探测字段摘要。
/// 复用既有探针/缓存（GPU 快照、8s doctor、60s tela 版本、CLI 能力缓存），
/// 不构建完整 `/api/status`（模型扫描、稳定子对象、queue/update 等）。
#[derive(Clone, Debug)]
pub struct ProbeDigest {
    pub gpu_cc: i32,
    pub recommended_precision: String,
    pub tela_version: String,
    pub tela_caps: TelaCaps,
    pub cublas_ok: bool,
    pub ffmpeg_ok: bool,
}

impl Default for ProbeDigest {
    fn default() -> Self {
        ProbeDigest {
            gpu_cc: 0,
            recommended_precision: "int4".to_string(),
            tela_version: String::new(),
            tela_caps: TelaCaps::default(),
            cublas_ok: false,
            ffmpeg_ok: false,
        }
    }
}

/// 轻量读取当前活动 GPU 的 compute capability / 总显存 / 空闲显存（GB）。
/// 优先命中 30s 摘要缓存（preview 高频路径零子进程），未命中时复用统一 GPU 快照（3.5s 缓存）。
pub fn gpu_runtime_summary(state: &AppState, device: i32) -> (i32, f64, f64) {
    if let Some(v) = state.hw_cache.read().ok().and_then(|g| g.get_gpu_summary(device)) {
        return v;
    }
    let cfg = state.config_snapshot();
    let cuda_vis = cuda_visible_devices();
    let gpus = enumerate_gpus(state, &cuda_vis);
    let dev = active_gpu_device(&cfg, Some(&gpus));
    let g = gpus
        .get(dev.max(0) as usize)
        .or_else(|| gpus.get(device.max(0) as usize))
        .or_else(|| gpus.first());
    let cc = g
        .and_then(|x| x.get("gpu_cc"))
        .and_then(|v| v.as_i64())
        .unwrap_or(0) as i32;
    let total = g
        .and_then(|x| x.get("vram_total_gb"))
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    let free = g
        .and_then(|x| x.get("vram_free_gb"))
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    let summary = (cc, total, free);
    if let Ok(g) = state.hw_cache.read() {
        g.put_gpu_summary(device, summary);
    }
    summary
}

/// 读取轻量探测摘要（与 `get_status()` 的 env/doctor/cublas/ffmpeg 字段同源）。
pub fn probe_digest(state: &AppState) -> ProbeDigest {
    let cfg = state.config_snapshot();
    let cuda_vis = cuda_visible_devices();
    let gpus = enumerate_gpus(state, &cuda_vis);
    let device = active_gpu_device(&cfg, Some(&gpus));
    let doctor = build_doctor(state, &gpus, device);
    let gpu_cc = doctor.get("gpu_cc").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
    let recommended_precision = doctor
        .get("recommended_precision")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .unwrap_or_else(|| if gpu_cc >= 120 { "nvfp4" } else { "int4" }.to_string());
    let tela_version = doctor
        .get("tela_version")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let mut tela_caps = TelaCaps::from_doctor(&doctor);
    tela_caps.tela_version = tela_version.clone();
    let cublas_ok = cuda_runtime_details(state)
        .get("ok")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let ffmpeg_ok = crate::paths::resolve_ffmpeg(&state.paths).is_some()
        && crate::paths::resolve_ffprobe(&state.paths).is_some();
    ProbeDigest {
        gpu_cc,
        recommended_precision,
        tela_version,
        tela_caps,
        cublas_ok,
        ffmpeg_ok,
    }
}

/// async 版本：放到阻塞池执行，避免探测阻塞 async worker。
pub async fn probe_digest_async(state: &AppState) -> ProbeDigest {
    match tokio::runtime::Handle::try_current() {
        Ok(handle) => {
            let owned = state.clone();
            handle
                .spawn_blocking(move || probe_digest(&owned))
                .await
                .unwrap_or_default()
        }
        Err(_) => probe_digest(state),
    }
}

/// async 版本的 `/api/hw`（阻塞探测移出 async worker）。
pub async fn get_hw_async(state: &AppState) -> AppResult<Value> {
    match tokio::runtime::Handle::try_current() {
        Ok(handle) => {
            let owned = state.clone();
            handle
                .spawn_blocking(move || get_hw(&owned))
                .await
                .map_err(|e| AppError::Other(format!("后台线程执行失败: {}", e)))?
        }
        Err(_) => get_hw(state),
    }
}

/// async 版本的 `/api/status`（阻塞探测/扫描移出 async worker）。
pub async fn get_status_async(state: &AppState) -> AppResult<Value> {
    match tokio::runtime::Handle::try_current() {
        Ok(handle) => {
            let owned = state.clone();
            handle
                .spawn_blocking(move || get_status(&owned))
                .await
                .map_err(|e| AppError::Other(format!("后台线程执行失败: {}", e)))?
        }
        Err(_) => get_status(state),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::AppPaths;

    fn test_state() -> AppState {
        let root = std::env::temp_dir().join(format!("tela_hw_contract_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&root);
        AppState::new(AppPaths::from_root(root))
    }

    #[test]
    fn status_models_scan_cache_hit_and_invalidate() {
        // P1-3 行为级证据：TTL 内模型扫描走缓存（同一摘要），invalidate 后强制重扫。
        let state = test_state();
        let cfg = state.config_snapshot();
        let first = crate::models::scan_summary_cached(&state, &cfg, 120);
        // 缓存命中：取出的条目应与首次结果相等（证明已写入缓存）。
        {
            let guard = state.models_scan_cache.read().unwrap();
            let cached = guard.as_ref().expect("scan_summary_cached 必须写入缓存");
            assert_eq!(cached.2, 120, "缓存的 gpu_cc 应匹配");
            assert_eq!(cached.3, first, "缓存摘要应与返回一致");
        }
        // 失效：清空后缓存为空。
        state.invalidate_models_scan();
        assert!(state.models_scan_cache.read().unwrap().is_none(), "invalidate 后缓存应清空");
        let second = crate::models::scan_summary_cached(&state, &cfg, 120);
        assert_eq!(first, second, "重扫结果应与首次一致（同一目录）");
    }

    #[test]
    fn status_static_cache_memoized_by_signature() {
        // P1-3 行为级证据：稳定子对象按签名记忆化；相同 cfg 命中、签名变化未命中。
        let state = test_state();
        let cfg = state.config_snapshot();
        let a = build_status_stable(&state, &cfg);
        assert!(state.status_static_cache.read().unwrap().is_some(), "稳定子对象应写入缓存");
        let b = build_status_stable(&state, &cfg);
        assert_eq!(a, b, "相同签名应命中缓存返回相同对象");
        // 变更 root_dir 影响签名 -> 未命中（缓存条目 key 与当前签名不同）。
        let cached_key = state.status_static_cache.read().unwrap().as_ref().unwrap().1.clone();
        let mut cfg2 = cfg.clone();
        cfg2.models_dir = "D:\\different-models".to_string();
        let c = build_status_stable(&state, &cfg2);
        assert_eq!(c["config"]["models_dir"], "D:\\different-models", "新签名应重算 config");
        let new_key = state.status_static_cache.read().unwrap().as_ref().unwrap().1.clone();
        assert_ne!(cached_key, new_key, "签名变化应刷新缓存 key");
    }

    #[test]
    fn status_response_structure_unchanged() {
        // P1-3 硬约束：响应结构不变（顶层字段 + env.gpus 清单 9 字段）。
        let state = test_state();
        let s1 = get_status(&state).expect("status 1");
        let s2 = get_status(&state).expect("status 2（缓存命中态）");
        for key in ["version", "config", "video_size_map", "image_size_map", "env", "models", "update", "queue", "mcp", "task", "hw", "available_dials"] {
            assert!(s1.get(key).is_some(), "顶层字段缺失: {}", key);
        }
        // P1-3：稳定子对象命中缓存后逐字节一致（动态字段如 cpu/hardware 读数允许波动）。
        assert_eq!(s1["config"], s2["config"], "config 稳定子对象应一致");
        assert_eq!(s1["video_size_map"], s2["video_size_map"], "video_size_map 应一致");
        assert_eq!(s1["image_size_map"], s2["image_size_map"], "image_size_map 应一致");
        assert_eq!(s1["env"]["drives"], s2["env"]["drives"], "env.drives 稳定子对象应一致");
        assert_eq!(s1["env"]["root_dir"], s2["env"]["root_dir"], "env.root_dir 应一致");
        let gpus = s1["env"]["gpus"].as_array().expect("env.gpus array");
        for g in gpus {
            for key in ["index", "physical_index", "name", "driver_version", "vram_total_gb", "vram_free_gb", "gpu_cc", "cc_supported", "is_blackwell", "recommended_precision"] {
                assert!(g.get(key).is_some(), "env.gpus 字段缺失: {}", key);
            }
        }
    }

    #[test]
    fn gpu_snapshot_cache_hit_and_key_mismatch() {
        // 行为级证明：put 一个快照后 TTL 内同 key 命中、不同 cuda_vis 未命中。
        let cache = HwCache::new();
        let rows = crate::hw_probe::parse_smi_combined(
            "0, GPU-A, 1.0, 8192, 4096, 12.0, 7, 1410, 45, 30.5, 140.0\n",
        );
        cache.put_snapshot(GpuSnapshot {
            probed_at: Instant::now(),
            cuda_vis: String::new(),
            rows: rows.clone(),
        });
        let hit = cache.get_snapshot("").expect("同 key 新鲜快照必须命中");
        assert_eq!(hit.rows.len(), 1);
        assert_eq!(hit.rows[0].name, "GPU-A");
        assert!(cache.get_snapshot("1").is_none(), "cuda_vis 不同必须未命中");
    }

    #[test]
    fn gpu_snapshot_ttl_expiry() {
        // TTL 3.5s：过期后 get_snapshot 返回 None，但 get_stale 仍可取（在途回落）。
        let cache = HwCache::new();
        cache.put_snapshot(GpuSnapshot {
            probed_at: Instant::now() - GPU_SNAPSHOT_TTL - Duration::from_millis(100),
            cuda_vis: "".to_string(),
            rows: Vec::new(),
        });
        assert!(cache.get_snapshot("").is_none(), "过期快照不得命中");
        assert!(cache.get_stale_snapshot().is_some(), "过期快照仍可作为 stale 回落");
    }

    #[test]
    fn smi_inflight_dedup_lock() {
        // 行为级证明：在途标记只允许一个查询者，end_smi 后释放。
        let cache = HwCache::new();
        assert!(cache.try_mark_smi(), "首个查询者应拿到在途标记");
        assert!(!cache.try_mark_smi(), "第二个查询者应被去重拒绝");
        cache.end_smi();
        assert!(cache.try_mark_smi(), "释放后应可再次获取");
        cache.end_smi();
    }

    #[test]
    fn dual_view_from_single_snapshot() {
        // 行为级证明：一份 rows 同时派生 live/inventory，字段与旧解析器对拍相等（hw_probe 已测），
        // 此处确认派生结果与快照行一致、无二次查询依赖。
        let rows = crate::hw_probe::parse_smi_combined(
            "0, GPU-A, 621.01, 8151, 6486, 12.0, 7, 1410, 8151, 45, 30.5, 140.0\n",
        );
        let live = rows_to_live(&rows, 0);
        let inv = rows_to_inventory(&rows, "0.5.21");
        assert_eq!(live["ok"], true);
        assert_eq!(live["util"], 7.0);
        assert_eq!(inv.len(), 1);
        assert_eq!(inv[0]["name"], "GPU-A");
        assert_eq!(inv[0]["gpu_cc"], 120);
    }

    #[test]
    fn api_hw_contract_matches_frontend() {
        let state = test_state();
        let hw = get_hw(&state).expect("get_hw should succeed");
        assert_eq!(hw["ok"], true);
        let gpu = &hw["gpu"];
        for key in [
            "ok",
            "device",
            "util",
            "mem_used_gb",
            "mem_total_gb",
            "temp",
            "power",
            "power_limit",
        ] {
            assert!(gpu.get(key).is_some(), "gpu.{} missing", key);
        }
        assert!(hw["cpu"]["pct"].is_number());
        assert!(hw["ram"]["total_gb"].is_number());
        assert!(hw["run"]["text"].is_string());
    }

    #[test]
    fn api_status_contract_matches_frontend() {
        let state = test_state();
        let status = get_status(&state).expect("get_status should succeed");
        let env = &status["env"];
        for key in [
            "gpus",
            "doctor",
            "drives",
            "ram_total_gb",
            "ram_avail_gb",
            "commit_total_gb",
            "commit_avail_gb",
            "cuda_visible_devices",
            "active_gpu_device",
        ] {
            assert!(env.get(key).is_some(), "env.{} missing", key);
        }
        for key in [
            "gpu_name",
            "gpu_cc",
            "cc_supported",
            "is_blackwell",
            "vram_total_gb",
            "vram_free_gb",
            "tela_version",
            "recommended_precision",
            // v0.5.0 迁移：kernel-image 自检字段（additive，缺省 true / ""）。
            "kernel_image_ok",
            "kernel_image_error",
            "tela_caps",
        ] {
            assert!(
                status["env"]["doctor"].get(key).is_some(),
                "env.doctor.{} missing",
                key
            );
        }
        // kernel_image_ok 缺省必须为 true（旧 doctor / 无 tela 不误报）。
        assert_eq!(status["env"]["doctor"]["kernel_image_ok"], json!(true));
        assert_eq!(status["env"]["doctor"]["kernel_image_error"], json!(""));
        // tela_caps：旧版兼容位 + 既有 3 键 + v0.5.21..v0.6.4 能力位，键必须齐全（值由 semver/CLI 决定）。
        for cap_key in [
            "ref_cache",
            "attn_fp4",
            "vae_bf16",
            "res_multistep",
            "multistep_samplers",
            "res_2s",
            "needs_upgrade",
            "text_nvfp4_ampere",
            "turing_sm75",
            "dub",
            "extend",
            "guidance",
            "slg",
            "refiner_residency",
            "metadata",
            "unpruned_adaln",
            "spectral",
            "spectral_speed",
            "step_cache_liteca",
            "video_nvenc",
            "latent_spark_warmup",
            "residency",
            "one_shot",
            "lora_gating",
            "unipc_sampler",
        ] {
            assert!(
                status["env"]["doctor"]["tela_caps"].get(cap_key).is_some(),
                "env.doctor.tela_caps.{} missing",
                cap_key
            );
        }
        if let Some(drives) = env["drives"].as_array() {
            for drive in drives {
                assert!(
                    drive.get("default_dir").is_some(),
                    "drive record must expose default_dir for the frontend"
                );
                assert!(drive.get("free_gb").is_some());
            }
        }
        assert!(status["models"]["catalog"].is_array());
        assert!(status["task"].get("progress_text").is_some());
    }

    // ===== T02 · v0.5.0 迁移：能力矩阵 + kernel_image_ok 契约单测 =====

    #[test]
    fn tela_caps_semver_0518_has_no_new_flags() {
        // 0.5.18 且无 CLI 实测 → 6 个新能力位全部 false。
        let cli = json!({});
        let caps = caps_from_version_and_cli("0.5.18", &cli);
        for key in ["dub", "extend", "guidance", "slg", "refiner_residency", "metadata", "unpruned_adaln"] {
            assert_eq!(caps[key], json!(false), "0.5.18 不应具备 {}", key);
        }
    }

    #[test]
    fn tela_caps_semver_0521_has_new_flags() {
        // 0.5.21 → 6 个新能力位 + unpruned_adaln 全部 true。
        let cli = json!({});
        let caps = caps_from_version_and_cli("0.5.21", &cli);
        for key in ["dub", "extend", "guidance", "slg", "refiner_residency", "metadata", "unpruned_adaln"] {
            assert_eq!(caps[key], json!(true), "0.5.21 应具备 {}", key);
        }
    }

    #[test]
    fn tela_caps_cli_probe_overrides_old_semver() {
        // 二进制实测优先：0.5.18 + CLI help 命中 --dub → dub=true，其余仍 false。
        let cli = json!({"dub": true, "extend": false});
        let caps = caps_from_version_and_cli("0.5.18", &cli);
        assert_eq!(caps["dub"], json!(true), "实测优先应放行 dub");
        assert_eq!(caps["extend"], json!(false), "未实测的 extend 仍按 semver=false");
        assert_eq!(caps["unpruned_adaln"], json!(false), "unpruned 仅 semver 决定，CLI 不覆盖");
    }

    #[test]
    fn tela_caps_dev_build_fallback() {
        // dev 构建 >= 0.5.20 按 v0.5.21 兜底（对齐上游 dev && >=(0,5,20)）。
        let caps = caps_from_version_and_cli("0.5.20-dev", &json!({}));
        assert_eq!(caps["dub"], json!(true), "dev 0.5.20 应兜底具备 dub");
    }

    #[test]
    fn tela_caps_spectral_requires_0523_with_dev_fallback() {
        // 0.5.22 无 --spectral；0.5.23 具备；dev 0.5.22+ 兜底具备。
        assert_eq!(caps_from_version_and_cli("0.5.22", &json!({}))["spectral"], json!(false));
        assert_eq!(caps_from_version_and_cli("0.5.23", &json!({}))["spectral"], json!(true));
        assert_eq!(caps_from_version_and_cli("0.5.22-dev", &json!({}))["spectral"], json!(true));
        assert_eq!(caps_from_version_and_cli("0.5.21-dev", &json!({}))["spectral"], json!(false));
        // CLI 实测优先：旧 semver + help 命中 --spectral 也放行。
        assert_eq!(caps_from_version_and_cli("0.5.22", &json!({"spectral": true}))["spectral"], json!(true));
    }

    #[test]
    fn tela_caps_0524_new_features_require_0524_or_cli() {
        let old = caps_from_version_and_cli("0.5.23", &json!({}));
        assert_eq!(old["spectral_speed"], json!(false));
        assert_eq!(old["step_cache_liteca"], json!(false));
        assert_eq!(old["video_nvenc"], json!(false));
        let new = caps_from_version_and_cli("0.5.24", &json!({}));
        assert_eq!(new["spectral_speed"], json!(true));
        assert_eq!(new["step_cache_liteca"], json!(true));
        assert_eq!(new["video_nvenc"], json!(true));
        let dev = caps_from_version_and_cli("0.5.23-dev", &json!({}));
        assert_eq!(dev["step_cache_liteca"], json!(true));
        let cli = caps_from_version_and_cli("0.5.23", &json!({"step_cache_liteca": true, "video_nvenc": true}));
        assert_eq!(cli["step_cache_liteca"], json!(true));
        assert_eq!(cli["video_nvenc"], json!(true));
        let parsed = crate::hw_probe::parse_cli_caps_from_help(
            "--spectral [off|on|speed] --step-cache <off|tea|liteca> --video-codec libx264|h264_nvenc|auto",
        );
        assert_eq!(parsed["spectral_speed"], json!(true));
        assert_eq!(parsed["step_cache_liteca"], json!(true));
        assert_eq!(parsed["video_nvenc"], json!(true));
    }

    #[test]
    fn tela_caps_060_residency_one_shot_and_spark_warmup() {
        // v0.6.0 新增：--residency / --one-shot 不能从 render --help 探测，按 semver >=0.6.0（dev >=0.5.26）兜底。
        let old = caps_from_version_and_cli("0.5.26", &json!({}));
        assert_eq!(old["residency"], json!(false));
        assert_eq!(old["one_shot"], json!(false));
        assert_eq!(old["latent_spark_warmup"], json!(false), "help 未命中时 spark-warmup 不按 semver 猜测");
        let new = caps_from_version_and_cli("0.6.1", &json!({}));
        assert_eq!(new["residency"], json!(true));
        assert_eq!(new["one_shot"], json!(true));
        let dev = caps_from_version_and_cli("0.5.26-dev", &json!({}));
        assert_eq!(dev["residency"], json!(true));
        assert_eq!(dev["one_shot"], json!(true));
        assert_eq!(caps_from_version_and_cli("0.5.25-dev", &json!({}))["residency"], json!(false));
        // CLI 实测优先：旧 semver + help 命中也可放行。
        let cli = caps_from_version_and_cli("0.5.26", &json!({"residency": true, "one_shot": true, "latent_spark_warmup": true}));
        assert_eq!(cli["residency"], json!(true));
        assert_eq!(cli["one_shot"], json!(true));
        assert_eq!(cli["latent_spark_warmup"], json!(true));
        let v061 = caps_from_version_and_cli("0.6.1", &json!({"latent_spark_warmup": true}));
        assert_eq!(v061["latent_spark_warmup"], json!(true));
        // v0.6.2：渲染 CLI/能力位与 v0.6.1 完全一致（上游仅内部引擎/服务端变更，无新增 render 选项）。
        let v062 = caps_from_version_and_cli("0.6.2", &json!({"latent_spark_warmup": true}));
        assert_eq!(v062, v061, "tela v0.6.2 能力矩阵应与 v0.6.1 相同");
        assert_eq!(v062["residency"], json!(true));
        assert_eq!(v062["one_shot"], json!(true));
        // tela v0.6.3 (#616) LoRA gating：正式发布后按 semver >=0.6.3（dev >=0.6.2）兜底；0.6.2 仍为 false。
        assert_eq!(v062["lora_gating"], json!(false));
        assert_eq!(v062["unipc_sampler"], json!(false));
        let cli_gate = caps_from_version_and_cli("0.6.2", &json!({"lora_gating": true}));
        assert_eq!(cli_gate["lora_gating"], json!(true), "旧版本 + CLI 实测仍优先放行");
        let v063 = caps_from_version_and_cli("0.6.3", &json!({}));
        assert_eq!(v063["lora_gating"], json!(true), "0.6.3 正式支持 LoRA 门控");
        assert_eq!(v063["unipc_sampler"], json!(false), "0.6.3 尚无 unipc");
        assert_eq!(caps_from_version_and_cli("0.6.2-dev", &json!({}))["lora_gating"], json!(true));
        assert_eq!(caps_from_version_and_cli("0.6.1-dev", &json!({}))["lora_gating"], json!(false));
        // tela v0.6.4：新增第 11 个采样器 unipc（semver >=0.6.4 / dev >=0.6.3 兜底 + CLI 实测优先）。
        let v064 = caps_from_version_and_cli("0.6.4", &json!({}));
        assert_eq!(v064["lora_gating"], json!(true));
        assert_eq!(v064["unipc_sampler"], json!(true), "0.6.4 正式支持 unipc");
        assert_eq!(caps_from_version_and_cli("0.6.3-dev", &json!({}))["unipc_sampler"], json!(true));
        assert_eq!(caps_from_version_and_cli("0.6.2-dev", &json!({}))["unipc_sampler"], json!(false));
        assert_eq!(caps_from_version_and_cli("0.6.3", &json!({"unipc_sampler": true}))["unipc_sampler"], json!(true));
        // 数值比较而非字典序：0.6.10 视为 >=0.6.4；带 build 后缀的完整标签也能正确解析。
        assert_eq!(caps_from_version_and_cli("0.6.10", &json!({}))["unipc_sampler"], json!(true));
        assert_eq!(caps_from_version_and_cli("0.6.4-build-2701010000", &json!({}))["unipc_sampler"], json!(true));
        // 未来版本向前兼容；0.7.0 / 0.10.0 都不能被字典序或简化解析误判。
        assert_eq!(caps_from_version_and_cli("0.7.0", &json!({}))["unipc_sampler"], json!(true));
        assert_eq!(caps_from_version_and_cli("0.10.0", &json!({}))["unipc_sampler"], json!(true));
    }

    #[test]
    fn tela_caps_legacy_gating_keys_match_compat_matrix() {
        // 前端版本闸门读取的 6 个旧能力位必须由后端输出，并与原 GUI `_compat_caps` 的语义版本阈值一致。
        let c048 = caps_from_version_and_cli("0.4.8", &json!({}));
        for k in ["ref_cache", "attn_fp4", "vae_bf16", "res_multistep", "multistep_samplers", "res_2s"] {
            assert_eq!(c048[k], json!(false), "0.4.8 不应具备 {}", k);
        }
        assert_eq!(caps_from_version_and_cli("0.4.9", &json!({}))["ref_cache"], json!(true));
        assert_eq!(caps_from_version_and_cli("0.4.11", &json!({}))["attn_fp4"], json!(true));
        assert_eq!(caps_from_version_and_cli("0.4.16", &json!({}))["vae_bf16"], json!(true));
        assert_eq!(caps_from_version_and_cli("0.5.2", &json!({}))["res_multistep"], json!(false));
        assert_eq!(caps_from_version_and_cli("0.5.3", &json!({}))["res_multistep"], json!(true));
        assert_eq!(caps_from_version_and_cli("0.5.4", &json!({}))["multistep_samplers"], json!(false));
        assert_eq!(caps_from_version_and_cli("0.5.5", &json!({}))["multistep_samplers"], json!(true));
        assert_eq!(caps_from_version_and_cli("0.5.18", &json!({}))["res_2s"], json!(false));
        assert_eq!(caps_from_version_and_cli("0.5.19", &json!({}))["res_2s"], json!(true));
        assert_eq!(caps_from_version_and_cli("0.5.18-dev", &json!({}))["res_2s"], json!(true));
        assert_eq!(caps_from_version_and_cli("0.5.1", &json!({"res_2s": true}))["res_2s"], json!(true), "CLI 实测优先");
        // 版本未知时与原实现一致：放行（version_at_least 返回 true）。
        assert_eq!(caps_from_version_and_cli("", &json!({}))["ref_cache"], json!(true));
    }

    #[test]
    fn tela_caps_from_status_defaults_when_missing() {
        // 旧 fixture 缺 tela_caps → 全 false；不崩。
        let status = json!({"env": {"doctor": {"tela_version": "0.4.15"}}});
        let caps = TelaCaps::from_status(&status);
        assert!(!caps.dub && !caps.extend && !caps.guidance);
        assert_eq!(caps.tela_version, "0.4.15");
    }

    #[test]
    fn kernel_image_false_forces_cc_supported_false() {
        // merge_doctor_gpu 双路径：kernel_image_ok=false 时 cc_supported 必须为 false。
        let mut base = json!({"gpu_cc": 120, "cc_supported": true});
        let gpu = json!({"name": "RTX 5090", "cc": 120, "kernel_image_ok": false, "kernel_image_error": "bad image"});
        merge_doctor_gpu(&mut base, Some(&gpu), "0.5.21");
        assert_eq!(base["kernel_image_ok"], json!(false));
        assert_eq!(base["kernel_image_error"], json!("bad image"));
        assert_eq!(base["cc_supported"], json!(false), "kernel-image 损坏必须强制 cc_supported=false");
    }

    #[test]
    fn kernel_image_defaults_true_when_gpu_field_missing() {
        // 旧 doctor gpu 缺 kernel_image_ok → 缺省 true，cc_supported 不受影响。
        let mut base = json!({"gpu_cc": 120, "cc_supported": false});
        let gpu = json!({"name": "RTX 5090", "cc": 120});
        merge_doctor_gpu(&mut base, Some(&gpu), "0.5.21");
        assert_eq!(base["kernel_image_ok"], json!(true), "缺字段应按 true");
        assert_eq!(base["kernel_image_error"], json!(""));
        assert_eq!(base["cc_supported"], json!(true), "0.5.21 sm_120 应支持且不被误伤");
    }

    #[test]
    fn parse_cli_caps_from_help_keywords() {
        // CLI help 关键字命中（对齐上游 _probe_tela_cli_capabilities）。
        let help = "Usage: tela render [OPTIONS]\n  --dub PATH\n  --extend SPEC\n  --guidance V\n";
        let caps = parse_cli_caps_from_help(help);
        assert_eq!(caps["dub"], json!(true));
        assert_eq!(caps["extend"], json!(true));
        assert_eq!(caps["guidance"], json!(true));
        assert_eq!(caps["slg"], json!(false));
        assert_eq!(caps["refiner_residency"], json!(false));
        assert_eq!(caps["metadata"], json!(false));
    }

    #[test]
    fn lightweight_probe_helpers_match_status_fields() {
        // P0-1 回归：轻量访问器字段必须与完整 /api/status 的 doctor/probe 字段一致。
        let state = test_state();
        let status = get_status(&state).expect("get_status should succeed");
        let (caps, ver) = tela_caps_snapshot(&state);
        let digest = probe_digest(&state);
        let status_caps = TelaCaps::from_status(&status);
        let expected_ver = status["env"]["doctor"]["tela_version"].as_str().unwrap_or("");
        assert_eq!(ver, expected_ver, "tela_caps_snapshot 的 tela 版本需与 status.doctor 一致");
        assert_eq!(
            serde_json::to_value(&caps).unwrap(),
            serde_json::to_value(&status_caps).unwrap(),
            "tela_caps_snapshot 的 TelaCaps 需与 status 解析结果一致"
        );
        assert_eq!(
            digest.gpu_cc,
            status["env"]["doctor"]["gpu_cc"].as_i64().unwrap_or(0) as i32,
            "probe_digest.gpu_cc 需与 status.doctor.gpu_cc 一致"
        );
        assert_eq!(digest.tela_version, expected_ver);
        assert_eq!(
            serde_json::to_value(&digest.tela_caps).unwrap(),
            serde_json::to_value(&status_caps).unwrap(),
            "probe_digest.tela_caps 需与 status 解析结果一致"
        );
        assert_eq!(
            digest.cublas_ok,
            status["env"]["cublas_ok"].as_bool().unwrap_or(false)
        );
        assert_eq!(
            digest.ffmpeg_ok,
            status["env"]["ffmpeg_ok"].as_bool().unwrap_or(false)
        );
        assert_eq!(
            digest.recommended_precision,
            status["env"]["doctor"]["recommended_precision"].as_str().unwrap_or("")
        );
    }

    #[tokio::test]
    async fn async_probe_helpers_run_in_blocking_pool() {
        let state = test_state();
        let (async_caps, async_ver) = tela_caps_snapshot_async(&state).await;
        let (sync_caps, sync_ver) = tela_caps_snapshot(&state);
        assert_eq!(async_ver, sync_ver);
        assert_eq!(
            serde_json::to_value(&async_caps).unwrap(),
            serde_json::to_value(&sync_caps).unwrap()
        );
        let async_digest = probe_digest_async(&state).await;
        let sync_digest = probe_digest(&state);
        assert_eq!(async_digest.gpu_cc, sync_digest.gpu_cc);
        assert_eq!(async_digest.tela_version, sync_digest.tela_version);
    }
}
