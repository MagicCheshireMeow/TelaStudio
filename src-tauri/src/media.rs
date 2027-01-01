//! 媒体处理（T04a）：上传 SHA-256 去重、末帧抽取（FFmpeg）、媒体探测。

use crate::errors::{AppError, AppResult};
use crate::gallery::outputs_url;
use crate::paths::AppPaths;
use crate::process::{decode_utf8_or_gbk, run_capture};
use chrono::Local;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use regex::Regex;

/// 串行化 `_upload_index.json` 的读-改-写，避免并发上传丢索引。
pub(crate) static UPLOAD_INDEX_LOCK: Mutex<()> = Mutex::new(());

/// 临时上传文件守卫：未成功落位时自动清理。
struct TempUploadGuard {
    path: Option<PathBuf>,
}

impl TempUploadGuard {
    fn new(path: PathBuf) -> Self {
        Self { path: Some(path) }
    }
    fn disarm(&mut self) {
        self.path = None;
    }
}

impl Drop for TempUploadGuard {
    fn drop(&mut self) {
        if let Some(p) = self.path.take() {
            let _ = fs::remove_file(p);
        }
    }
}

/// 上传结果（IPC/HTTP 返回同构 JSON）。
pub struct UploadResult {
    pub path: String,
    pub url: String,
    pub thumb_url: String,
    pub filename: String,
    pub orig_name: String,
    pub media_type: String,
    pub meta: Value,
    pub deduplicated: bool,
    pub sha256: String,
}

fn safe_orig_name(orig_filename: &str) -> String {
    Path::new(orig_filename)
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("upload.bin")
        .to_string()
}

fn media_type_for_ext(ext: &str) -> Option<&'static str> {
    match ext {
        ".png" | ".jpg" | ".jpeg" | ".webp" | ".bmp" | ".gif" | ".tif" | ".tiff" | ".avif" => Some("image"),
        ".mp4" | ".mov" | ".mkv" | ".webm" | ".avi" | ".m4v" => Some("video"),
        ".wav" | ".mp3" | ".m4a" | ".flac" | ".ogg" => Some("audio"),
        // tela main: tela_av_latent_v1 clip for --extend (no ffprobe)
        ".safetensors" => Some("file"),
        _ => None,
    }
}

fn normalize_upload_ext(orig_filename: &str) -> AppResult<String> {
    let raw_ext = Path::new(orig_filename)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let ext_clean: String = raw_ext
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    let ext = if ext_clean.is_empty() {
        ".bin".to_string()
    } else {
        format!(".{}", ext_clean)
    };
    if ext == ".aac" {
        return Err(AppError::invalid(
            "Tela 暂不支持裸 .aac 音频文件，请转换为 .wav / .mp3 / .m4a / .flac / .ogg 后上传。",
        ));
    }
    if media_type_for_ext(&ext).is_none() {
        return Err(AppError::invalid(format!(
            "不支持的文件类型：{}；请上传图片/视频/音频（音频支持 .wav/.mp3/.m4a/.flac/.ogg）",
            ext
        )));
    }
    Ok(ext)
}

/// 流式写入上传临时文件并计算 SHA-256（字节入口）。
fn stage_upload_bytes(paths: &AppPaths, file_bytes: &[u8]) -> AppResult<(TempUploadGuard, String)> {
    fs::create_dir_all(&paths.upload_dir)?;
    let tmp = paths
        .upload_dir
        .join(format!(".upload-{}.tmp", uuid::Uuid::new_v4().simple()));
    let digest = hex_encode(&Sha256::digest(file_bytes));
    let mut f = fs::File::create(&tmp)?;
    f.write_all(file_bytes)?;
    f.sync_all()?;
    Ok((TempUploadGuard::new(tmp), digest))
}

/// 流式写入上传临时文件并计算 SHA-256（文件入口，不整文件进内存）。
fn stage_upload_file(paths: &AppPaths, src: &Path) -> AppResult<(TempUploadGuard, String)> {
    fs::create_dir_all(&paths.upload_dir)?;
    let tmp = paths
        .upload_dir
        .join(format!(".upload-{}.tmp", uuid::Uuid::new_v4().simple()));
    let mut reader = fs::File::open(src)?;
    let mut writer = fs::File::create(&tmp)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        writer.write_all(&buf[..n])?;
    }
    writer.sync_all()?;
    Ok((TempUploadGuard::new(tmp), hex_encode(&hasher.finalize())))
}

fn load_upload_index(index_file: &Path) -> HashMap<String, String> {
    fs::read_to_string(index_file)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

/// 共享收尾：去重检查 + 原子落位 + 原子更新索引 + 媒体探测。
fn finish_staged_upload(
    paths: &AppPaths,
    staged: &mut TempUploadGuard,
    digest: String,
    orig_filename: &str,
    ext: &str,
) -> AppResult<UploadResult> {
    let temp_path = staged
        .path
        .clone()
        .ok_or_else(|| AppError::Other("上传临时文件缺失".to_string()))?;
    let index_file = paths.upload_dir.join("_upload_index.json");
    let (out_name, deduplicated) = {
        let _guard = UPLOAD_INDEX_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let mut index = load_upload_index(&index_file);
        let existing = index.get(&digest).and_then(|existing| {
            let candidate = paths.upload_dir.join(existing);
            let existing_ext = Path::new(existing)
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| format!(".{}", e.to_ascii_lowercase()))
                .unwrap_or_default();
            if candidate.is_file() && existing_ext == ext {
                Some(existing.clone())
            } else {
                None
            }
        });
        if let Some(existing) = existing {
            let _ = fs::remove_file(&temp_path);
            staged.disarm();
            (existing, true)
        } else {
            let out_name = new_filename(orig_filename, ext);
            let dst = paths.upload_dir.join(&out_name);
            crate::fsutil::atomic_replace(&temp_path, &dst)?;
            staged.disarm();
            index.insert(digest.clone(), out_name.clone());
            if let Err(e) = crate::fsutil::atomic_write(
                &index_file,
                serde_json::to_string_pretty(&index)?.as_bytes(),
            ) {
                let _ = fs::remove_file(&dst);
                return Err(AppError::Io(e));
            }
            (out_name, false)
        }
    };

    let dst = paths.upload_dir.join(&out_name);
    let media_type = media_type_for_ext(ext).unwrap_or("image");
    let meta = probe_media(paths, &dst, media_type);
    let thumb_url = if media_type == "image" || media_type == "video" {
        crate::gallery::ensure_thumb_for_output(paths, &dst)
    } else {
        String::new()
    };

    Ok(UploadResult {
        path: dst.to_string_lossy().to_string(),
        url: outputs_url(&format!("uploads/{}", out_name)),
        thumb_url,
        filename: out_name.clone(),
        orig_name: orig_filename.to_string(),
        media_type: media_type.to_string(),
        meta,
        deduplicated,
        sha256: digest,
    })
}

/// 处理上传（等价 app.py:12369-12420）：SHA-256 去重 + 安全文件名 + 媒体探测。
pub fn handle_upload(
    paths: &AppPaths,
    file_bytes: &[u8],
    orig_filename: &str,
) -> AppResult<UploadResult> {
    let orig = safe_orig_name(orig_filename);
    let ext = normalize_upload_ext(&orig)?;
    let (mut staged, digest) = stage_upload_bytes(paths, file_bytes)?;
    finish_staged_upload(paths, &mut staged, digest, &orig, &ext)
}

/// 文件路径上传：流式复制 + 流式 SHA-256，大视频不整文件进内存。
pub fn handle_upload_file(
    paths: &AppPaths,
    src: &Path,
    orig_filename: &str,
) -> AppResult<UploadResult> {
    let meta = fs::metadata(src)
        .map_err(|_| AppError::invalid(format!("文件不存在: {}", src.display())))?;
    if !meta.is_file() {
        return Err(AppError::invalid(format!("不是普通文件: {}", src.display())));
    }
    let orig = safe_orig_name(orig_filename);
    let ext = normalize_upload_ext(&orig)?;
    let (mut staged, digest) = stage_upload_file(paths, src)?;
    finish_staged_upload(paths, &mut staged, digest, &orig, &ext)
}

/// 内容通道上传薄包装（Bug H / T02）：路径/内容/分块三条入口共用唯一落盘实现。
/// 仅做文件名安全收敛，SHA-256 去重、安全落位与媒体探测全部复用 `handle_upload`。
pub fn handle_upload_bytes(
    paths: &AppPaths,
    file_bytes: &[u8],
    orig_filename: &str,
) -> AppResult<UploadResult> {
    let safe_name = safe_orig_name(orig_filename);
    handle_upload(paths, file_bytes, &safe_name)
}

impl UploadResult {
    pub fn to_json(&self) -> Value {
        json!({
            "ok": true,
            "path": self.path,
            "url": self.url,
            "thumb_url": self.thumb_url,
            "filename": self.filename,
            "orig_name": self.orig_name,
            "media_type": self.media_type,
            "meta": self.meta,
            "deduplicated": self.deduplicated,
            "sha256": self.sha256,
        })
    }
}

fn new_filename(orig: &str, ext: &str) -> String {
    let stem: String = Path::new(orig)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("media")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect::<String>()
        .trim_matches('_')
        .chars()
        .take(40)
        .collect();
    let stem = if stem.is_empty() {
        "media".to_string()
    } else {
        stem
    };
    let ts = Local::now().format("%m%d_%H%M%S");
    let nonce = uuid::Uuid::new_v4().simple().to_string();
    let nonce = &nonce[..6.min(nonce.len())];
    format!("{}_{}_{}{}", ts, nonce, stem, ext)
}

fn hex_encode(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(s, "{:02x}", b);
    }
    s
}

fn suggested_aspect(w: i32, h: i32) -> String {
    if w <= 0 || h <= 0 {
        return String::new();
    }
    let r = w as f64 / h as f64;
    if r >= 2.05 {
        "21:9".to_string()
    } else if r >= 1.55 {
        "16:9".to_string()
    } else if r >= 1.15 {
        "4:3".to_string()
    } else if r <= 0.65 {
        "9:16".to_string()
    } else if r <= 0.88 {
        "3:4".to_string()
    } else {
        "1:1".to_string()
    }
}

fn parse_frame_rate(raw: &str) -> Option<f64> {
    let mut parts = raw.split('/');
    let num = parts.next()?.trim().parse::<f64>().ok()?;
    let den = parts.next().and_then(|d| d.trim().parse::<f64>().ok()).unwrap_or(1.0);
    if den > 0.0 && num > 0.0 {
        Some(num / den)
    } else {
        None
    }
}

/// 把 ffprobe 原始 JSON 归一化为前端可直接使用的扁平 meta（R5-02）：
/// `{probed, media_type, width, height, duration, fps, suggested_aspect}`。
fn normalize_probe_payload(v: &Value, media_type: &str) -> Value {
    let duration = v
        .get("format")
        .and_then(|f| f.get("duration"))
        .and_then(|d| {
            d.as_str()
                .and_then(|s| s.trim().parse::<f64>().ok())
                .or_else(|| d.as_f64())
        })
        .unwrap_or(0.0);
    let streams = v.get("streams").and_then(|s| s.as_array());
    let stream = streams
        .and_then(|a| {
            a.iter().find(|s| {
                s.get("width").and_then(|x| x.as_u64()).unwrap_or(0) > 0
                    && s.get("height").and_then(|x| x.as_u64()).unwrap_or(0) > 0
            })
        })
        .or_else(|| streams.and_then(|a| a.first()));
    let width = stream
        .and_then(|s| s.get("width"))
        .and_then(|x| x.as_u64())
        .unwrap_or(0) as u32;
    let height = stream
        .and_then(|s| s.get("height"))
        .and_then(|x| x.as_u64())
        .unwrap_or(0) as u32;
    let fps = stream
        .and_then(|s| s.get("r_frame_rate"))
        .and_then(|x| x.as_str())
        .and_then(parse_frame_rate)
        .unwrap_or(0.0);
    let probed = duration > 0.0 || (width > 0 && height > 0) || fps > 0.0;
    let mut obj = serde_json::Map::new();
    obj.insert("probed".to_string(), json!(probed));
    obj.insert("media_type".to_string(), json!(media_type));
    if duration > 0.0 {
        obj.insert("duration".to_string(), json!((duration * 1000.0).round() / 1000.0));
    }
    if width > 0 && height > 0 {
        obj.insert("width".to_string(), json!(width));
        obj.insert("height".to_string(), json!(height));
        obj.insert(
            "suggested_aspect".to_string(),
            json!(suggested_aspect(width as i32, height as i32)),
        );
    }
    if fps > 0.0 {
        obj.insert("fps".to_string(), json!((fps * 1000.0).round() / 1000.0));
    }
    Value::Object(obj)
}

/// 媒体探测：图片读尺寸，视频/音频用 ffprobe 归一化为扁平字段（失败时标记 probed=false）。
pub fn probe_media(paths: &AppPaths, path: &Path, media_type: &str) -> Value {
    if media_type == "file" {
        return json!({"probed": false, "media_type": media_type});
    }
    if media_type == "image" {
        let (w, h) = crate::gallery::probe_image_dimensions(path);
        let mut obj = serde_json::Map::new();
        obj.insert("probed".to_string(), json!(w > 0 && h > 0));
        obj.insert("width".to_string(), json!(w));
        obj.insert("height".to_string(), json!(h));
        obj.insert("media_type".to_string(), json!("image"));
        if w > 0 && h > 0 {
            obj.insert("suggested_aspect".to_string(), json!(suggested_aspect(w, h)));
        }
        return Value::Object(obj);
    }
    if let Some(ffprobe) = crate::paths::resolve_ffprobe(paths) {
        let ffprobe = ffprobe.to_string_lossy().to_string();
        let args = vec![
            "-v".into(),
            "error".into(),
            "-show_entries".into(),
            "format=duration:stream=width,height,r_frame_rate".into(),
            "-of".into(),
            "json".into(),
            path.to_string_lossy().to_string(),
        ];
        let env = HashMap::new();
        if let Ok((0, stdout, _)) = run_capture(&ffprobe, &args, &env) {
            if let Ok(v) = serde_json::from_str::<Value>(&stdout) {
                let normalized = normalize_probe_payload(&v, media_type);
                if normalized.get("probed").and_then(|x| x.as_bool()) == Some(true) {
                    return normalized;
                }
            }
        }
    }
    json!({"probed": false, "media_type": media_type})
}

/// 判断媒体文件是否位于允许读取的目录（outputs / uploads / 已登记外部输出目录）。
fn media_path_allowed(paths: &AppPaths, path: &Path) -> bool {
    let canon = fs::canonicalize(path)
        .map(|p| crate::paths::strip_verbatim_prefix(&p))
        .unwrap_or_else(|_| crate::paths::strip_verbatim_prefix(path));
    crate::paths::is_within_dir(&canon, &paths.upload_dir)
        || crate::paths::is_within_dir(&canon, &paths.output_dir)
        || crate::gallery::is_external_output_allowed(paths, &canon)
}

/// 统一媒体输入路径解析（R4-01）：
/// - 绝对路径：canonicalize 后按目录边界校验（不再 trim 根斜杠拼 root），返回剥离 verbatim 的规范路径；
/// - 相对路径：依次在各允许根目录下 `safe_join`，命中真实文件即返回。
fn resolve_media_input(
    paths: &AppPaths,
    raw: &str,
    relative_bases: &[PathBuf],
    outside_msg: &str,
    not_found_msg: &str,
) -> AppResult<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AppError::invalid("缺少媒体路径参数"));
    }
    let normalized = trimmed.replace('\\', "/");
    let candidate = PathBuf::from(&normalized);
    let looks_verbatim = normalized.starts_with("//?/");
    if candidate.is_absolute() || looks_verbatim {
        let p = if looks_verbatim {
            crate::paths::strip_verbatim_prefix(&candidate)
        } else {
            candidate
        };
        let canonical = match fs::canonicalize(&p) {
            Ok(c) if c.is_file() => c,
            _ => return Err(AppError::NotFound(not_found_msg.to_string())),
        };
        if !media_path_allowed(paths, &canonical) {
            return Err(AppError::invalid(outside_msg.to_string()));
        }
        return Ok(crate::paths::strip_verbatim_prefix(&canonical));
    }
    let mut had_traversal = false;
    for base in relative_bases {
        match AppPaths::safe_join(base, &normalized) {
            Ok(p) if p.is_file() => {
                let canonical = fs::canonicalize(&p)
                    .map_err(|_| AppError::NotFound(not_found_msg.to_string()))?;
                if !canonical.is_file() {
                    continue;
                }
                if !media_path_allowed(paths, &canonical) {
                    return Err(AppError::invalid(outside_msg.to_string()));
                }
                return Ok(crate::paths::strip_verbatim_prefix(&canonical));
            }
            Ok(_) => {}
            Err(_) => had_traversal = true,
        }
    }
    if had_traversal {
        Err(AppError::invalid(outside_msg.to_string()))
    } else {
        Err(AppError::NotFound(not_found_msg.to_string()))
    }
}

/// 稳定短哈希（FNV-1a 64-bit），用于末帧输出名区分不同来源文件。
fn short_hash_hex(text: &str) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in text.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{:016x}", h)
}

/// 末帧输出文件名：`lastframe_<来源哈希8位>_<净化stem>.png`（R4-08）。
/// 不同桶/子目录同名视频不会互相覆盖；对 `*_lastframe.png` 再抽取不会叠加后缀。
fn last_frame_output_name(video_path: &Path) -> String {
    let raw_stem = video_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("frame");
    let mut stem = raw_stem.trim().to_string();
    loop {
        let lower = stem.to_ascii_lowercase();
        if lower.ends_with("_lastframe") {
            let cut = stem.len() - "_lastframe".len();
            stem = stem[..cut].trim_end_matches(['_', '-', ' ']).to_string();
        } else {
            break;
        }
    }
    if stem.is_empty() {
        stem = "frame".to_string();
    }
    let key = crate::paths::path_key(video_path);
    let hash = short_hash_hex(&key);
    let short = &hash[..8];
    loop {
        let name = format!("lastframe_{}_{}.png", short, stem);
        if name.len() <= 180 || stem.pop().is_none() {
            return name;
        }
    }
}

/// 抽取视频末帧（等价 app.py:15796 + task_queue.py::extract_video_last_frame）。
pub fn extract_last_frame(paths: &AppPaths, kind: &str, rel_or_name: &str) -> AppResult<Value> {
    let ffmpeg = crate::paths::resolve_ffmpeg(paths)
        .map(|p| p.to_string_lossy().to_string())
        .ok_or_else(|| AppError::ffmpeg_missing("末帧抽取"))?;

    let folder = match kind.trim().to_ascii_lowercase().as_str() {
        "swap" => "swaps",
        "video" => "videos",
        "image" => "images",
        "upscale" => "upscales",
        _ => "",
    };
    let raw = rel_or_name.trim();
    if raw.is_empty() {
        return Err(AppError::invalid("缺少视频路径"));
    }
    let normalized = raw.replace('\\', "/");
    let direct = PathBuf::from(&normalized);
    let out_msg = "视频路径不在允许目录内";
    let nf_msg = "找不到指定视频文件";
    let video_path: PathBuf = if direct.is_absolute() || normalized.starts_with("//?/") {
        // 外部输出目录/绝对路径直接按目录边界校验；自定义输出目录的历史作品借此也可抽取尾帧。
        resolve_media_input(paths, raw, &[], out_msg, nf_msg)?
    } else if let Some(rem) = normalized.strip_prefix("uploads/") {
        resolve_media_input(paths, rem, &[paths.upload_dir.clone()], out_msg, nf_msg)?
    } else if folder.is_empty() {
        let base = Path::new(&normalized)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(&normalized);
        resolve_media_input(
            paths,
            base,
            &[paths.upload_dir.clone(), paths.output_dir.clone()],
            out_msg,
            nf_msg,
        )?
    } else {
        // 兼容桶前缀（videos/x.mp4）与桶内相对（x.mp4 / custom/x.mp4）两种输入；只剥离一次桶前缀。
        let prefix = format!("{}/", folder);
        let rem = normalized.strip_prefix(prefix.as_str()).unwrap_or(&normalized);
        let base = paths.output_dir.join(folder);
        resolve_media_input(paths, rem, &[base], out_msg, nf_msg)?
    };
    if !video_path.is_file() {
        return Err(AppError::NotFound(nf_msg.to_string()));
    }

    let out_name = last_frame_output_name(&video_path);
    // 末帧是图片：统一落到 images/，避免 PNG 落进 videos/ 或 swaps/ 被画廊按视频展示。
    let images_dir = paths.output_dir.join("images");
    fs::create_dir_all(&images_dir)?;
    let out_path = images_dir.join(&out_name);
    let tmp_name = format!(".lastframe-{}.png", uuid::Uuid::new_v4().simple());
    let tmp_path = images_dir.join(tmp_name);

    // ffmpeg -sseof -1 -i input -frames:v 1 -update 1 output.png
    let args = vec![
        "-y".into(),
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-sseof".into(),
        "-1".into(),
        "-i".into(),
        video_path.to_string_lossy().to_string(),
        "-frames:v".into(),
        "1".into(),
        "-update".into(),
        "1".into(),
        tmp_path.to_string_lossy().to_string(),
    ];
    let env = HashMap::new();
    let (code, _, stderr) = run_capture(&ffmpeg, &args, &env)?;
    if code != 0 || !tmp_path.is_file() {
        let _ = fs::remove_file(&tmp_path);
        return Err(AppError::Engine(format!(
            "末帧抽取失败: {}",
            decode_utf8_or_gbk(stderr.as_bytes())
        )));
    }
    if let Err(e) = crate::fsutil::atomic_replace(&tmp_path, &out_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(AppError::Io(e));
    }
    // R4-08：写最小 sidecar，记录末帧来源（同名视频跨桶/跨目录时画廊可区分）。
    let sidecar = json!({
        "source_kind": kind.trim().to_ascii_lowercase(),
        "source_rel": normalized,
        "source_path": video_path.to_string_lossy(),
        "created_at": Local::now().to_rfc3339(),
    });
    if let Ok(bytes) = serde_json::to_vec_pretty(&sidecar) {
        let _ = fs::write(out_path.with_extension("meta.json"), bytes);
    }
    crate::gallery::invalidate_gallery_cache();

    let rel = format!("images/{}", out_name);

    Ok(json!({
        "ok": true,
        "path": out_path.to_string_lossy(),
        "rel": crate::task::bucket_rel("images", &rel),
        "url": outputs_url(&rel),
        "name": out_name,
    }))
}

/// POST /api/upload 薄桥接（AC-H8）：与 api_upload 命令共用同一个 handle_upload，零第二实现。
/// body: `{file_path | path, target_name}`。
pub fn bridge_upload(paths: &AppPaths, body: &Value) -> AppResult<Value> {
    let file_path = body
        .get("file_path")
        .or_else(|| body.get("path"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    if file_path.is_empty() {
        return Err(AppError::invalid("缺少 file_path 参数"));
    }
    let src = std::path::PathBuf::from(file_path);
    if !src.is_file() {
        return Err(AppError::invalid(format!("文件不存在: {}", file_path)));
    }
    let target_name = body
        .get("target_name")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .map(|s| s.to_string())
        .unwrap_or_else(|| {
            src.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("upload.bin")
                .to_string()
        });
    let result = handle_upload_file(paths, &src, &target_name)?;
    Ok(result.to_json())
}

/// 定位 FFmpeg/ffprobe（exe 同级 bin/ 优先）：缺失统一 AppError::ffmpeg_missing（N-09 / AC-G4）。
fn require_ffmpeg_tools(paths: &AppPaths) -> AppResult<(String, String)> {
    let ffmpeg = crate::paths::resolve_ffmpeg(paths)
        .map(|p| p.to_string_lossy().to_string())
        .ok_or_else(|| AppError::ffmpeg_missing("切镜检测/拼接需要 FFmpeg"))?;
    let ffprobe = crate::paths::resolve_ffprobe(paths)
        .map(|p| p.to_string_lossy().to_string())
        .ok_or_else(|| AppError::ffmpeg_missing("切镜检测/拼接需要 ffprobe"))?;
    Ok((ffmpeg, ffprobe))
}

/// 解析视频时长 / fps（ffprobe -show_entries）。
fn probe_duration_fps(ffprobe: &str, video: &Path) -> AppResult<(f64, f64)> {
    let args = vec![
        "-v".into(),
        "error".into(),
        "-show_entries".into(),
        "format=duration:stream=r_frame_rate".into(),
        "-of".into(),
        "json".into(),
        video.to_string_lossy().to_string(),
    ];
    let env = HashMap::new();
    let (code, stdout, stderr) = run_capture(ffprobe, &args, &env)?;
    if code != 0 {
        return Err(AppError::Engine(format!(
            "ffprobe 失败: {}",
            decode_utf8_or_gbk(stderr.as_bytes())
        )));
    }
    let v: Value = serde_json::from_str(&stdout)
        .map_err(|e| AppError::Engine(format!("ffprobe JSON 解析失败: {}", e)))?;
    let duration = v
        .get("format")
        .and_then(|f| f.get("duration"))
        .and_then(|d| d.as_str().and_then(|s| s.parse::<f64>().ok()).or_else(|| d.as_f64()))
        .unwrap_or(0.0);
    let fps = v
        .get("streams")
        .and_then(|s| s.as_array())
        .and_then(|a| a.first())
        .and_then(|s| s.get("r_frame_rate"))
        .and_then(|r| r.as_str())
        .and_then(|r| {
            let mut parts = r.split('/');
            let num = parts.next()?.parse::<f64>().ok()?;
            let den = parts.next().and_then(|d| d.parse::<f64>().ok()).unwrap_or(1.0);
            if den > 0.0 { Some(num / den) } else { None }
        })
        .unwrap_or(24.0);
    Ok((duration, fps))
}

/// POST /api/video/detect-cuts（AC-G1/G3/G4）：场景切换检测 + 17k+5 分段。
pub fn detect_cuts(paths: &AppPaths, body: &Value) -> AppResult<Value> {
    let video_path = body
        .get("video_path")
        .or_else(|| body.get("path"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    if video_path.is_empty() {
        return Err(AppError::invalid("缺少 video_path 参数"));
    }
    let threshold = body.get("threshold").and_then(|v| v.as_f64()).unwrap_or(0.30);
    let (ffmpeg, ffprobe) = require_ffmpeg_tools(paths)?;

    // 路径白名单：uploads / outputs / 已登记外部输出目录下，拒绝穿越；绝对路径按 canonical 边界校验。
    let video = resolve_media_input(
        paths,
        video_path,
        &[paths.upload_dir.clone(), paths.output_dir.clone()],
        "视频路径不在允许目录内",
        "找不到指定视频文件",
    )?;
    if !video.is_file() {
        return Err(AppError::NotFound("找不到指定视频文件".to_string()));
    }

    let (duration, fps) = probe_duration_fps(&ffprobe, &video)?;
    if duration <= 0.0 {
        return Err(AppError::Engine("无法获取视频时长".to_string()));
    }

    // ffmpeg select='gt(scene,TH)' 输出 showinfo 时间戳。
    let filter = format!("select='gt(scene,{})',showinfo", threshold);
    let args = vec![
        "-hide_banner".into(),
        "-i".into(),
        video.to_string_lossy().to_string(),
        "-vf".into(),
        filter,
        "-an".into(),
        "-f".into(),
        "null".into(),
        "-".into(),
    ];
    let env = HashMap::new();
    let (_, _, stderr) = run_capture(&ffmpeg, &args, &env)?;
    let re = Regex::new(r"pts_time:([0-9]+(?:\.[0-9]+)?)").unwrap();
    let mut cuts: Vec<f64> = Vec::new();
    for cap in re.captures_iter(&stderr) {
        if let Some(m) = cap.get(1) {
            if let Ok(t) = m.as_str().parse::<f64>() {
                if t > 0.05 && t < duration - 0.05 {
                    cuts.push(round2(t));
                }
            }
        }
    }
    cuts.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    cuts.dedup_by(|a, b| (*a - *b).abs() < 0.05);

    let segments = crate::engine::plan_segments(duration, &cuts, fps);
    let _ = Local::now(); // 时间锚点，保持与 gallery 一致的时间格式可用性
    Ok(json!({
        "ok": true,
        "cuts": cuts,
        "segments": segments,
        "duration": round2(duration),
        "fps": fps,
    }))
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

/// 构造分镜拼接 ffmpeg 参数。重编码分支对齐 tela v0.5.23 (#413)：
/// BT.709 TV-range YUV 转换 + 显式 VUI/colr 色彩标签；`format` + `setparams` 必须跟在 `scale` 之后，
/// 防止 FFmpeg 7/8 将 color_primaries/color_transfer 重置为 unknown。
fn build_concat_ffmpeg_args(list_path: &std::path::Path, out_path: &std::path::Path, reencode: bool) -> Vec<String> {
    let mut args = vec![
        "-y".into(),
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-f".into(),
        "concat".into(),
        "-safe".into(),
        "0".into(),
        "-i".into(),
        list_path.to_string_lossy().to_string(),
    ];
    if reencode {
        args.push("-c:v".into());
        args.push("libx264".into());
        args.push("-c:a".into());
        args.push("aac".into());
        args.push("-vf".into());
        args.push(
            "scale=out_color_matrix=bt709:out_range=tv:flags=accurate_rnd+full_chroma_int,format=yuv420p,setparams=colorspace=bt709:color_primaries=bt709:color_trc=bt709:range=tv"
                .into(),
        );
        args.push("-pix_fmt".into());
        args.push("yuv420p".into());
        for (flag, val) in [
            ("-colorspace", "bt709"),
            ("-color_primaries", "bt709"),
            ("-color_trc", "bt709"),
            ("-color_range", "tv"),
        ] {
            args.push(flag.into());
            args.push(val.into());
        }
    } else {
        args.push("-c".into());
        args.push("copy".into());
    }
    args.push(out_path.to_string_lossy().to_string());
    args
}

/// 临时文件守卫：无论提前返回还是正常结束都清理（失败/取消不残留列表或半成品）。
struct TempFileGuard(Option<PathBuf>);

impl TempFileGuard {
    fn new(path: PathBuf) -> Self {
        Self(Some(path))
    }
    fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if let Some(p) = self.0.take() {
            let _ = fs::remove_file(p);
        }
    }
}

/// POST /api/storyboard/concat（AC-G2/G3/G4）：分镜无损拼接（concat demuxer -c copy）。
/// 输出默认落到 outputs/videos/（参与画廊），支持 out_name（含中文）与 out_dir（相对子目录/已登记绝对目录）；
/// 先写隐藏临时文件再原子替换，失败不会破坏同名旧作品。
pub fn concat(state: &crate::AppState, body: &Value) -> AppResult<Value> {
    let paths = &state.paths;
    let started = std::time::Instant::now();
    let clips: Vec<String> = body
        .get("clips")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(|s| s.trim().to_string()))
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    if clips.len() < 2 {
        return Err(AppError::invalid("拼接至少需要 2 个片段"));
    }
    let reencode = body.get("reencode").and_then(|v| v.as_bool()).unwrap_or(false);
    let (ffmpeg, _) = require_ffmpeg_tools(paths)?;

    // 逐片段白名单校验 + concat list（UTF-8，路径转义）。
    let mut list_lines = String::from("ffconcat version 1.0\n");
    for c in &clips {
        let resolved = resolve_media_input(
            paths,
            c,
            &[paths.output_dir.clone(), paths.upload_dir.clone()],
            "拼接片段不在允许目录内",
            &format!("找不到片段: {}", c),
        )?;
        if !resolved.is_file() {
            return Err(AppError::NotFound(format!("找不到片段: {}", c)));
        }
        let escaped = resolved.to_string_lossy().replace('\\', "/").replace('\'', "'\\''");
        list_lines.push_str(&format!("file '{}'\n", escaped));
    }
    fs::create_dir_all(&paths.output_dir)?;
    let list_path = paths.output_dir.join(format!("concat_{}.txt", uuid::Uuid::new_v4().simple()));
    fs::write(&list_path, list_lines.as_bytes())?;
    // 守卫确保 run_capture 提前 Err 时也会清理 list 文件。
    let _list_guard = TempFileGuard::new(list_path.clone());

    let ts = Local::now().format("%m%d_%H%M%S").to_string();
    let out_name = crate::task::resolve_output_name(
        body.get("out_name").and_then(|v| v.as_str()),
        "mp4",
        "concat",
        &ts,
    )?;
    let target = crate::task::resolve_output_target(
        paths,
        crate::task::GenKind::Video,
        body.get("out_dir").and_then(|v| v.as_str()),
        &out_name,
    )?;
    fs::create_dir_all(&target.out_dir)?;
    let tmp_path = target
        .out_dir
        .join(format!(".concat-{}.mp4", uuid::Uuid::new_v4().simple()));
    let mut tmp_guard = TempFileGuard::new(tmp_path.clone());

    let args = build_concat_ffmpeg_args(&list_path, &tmp_path, reencode);
    let env = HashMap::new();
    let (code, _, stderr) = run_capture(&ffmpeg, &args, &env)?;
    if code != 0 || !tmp_path.is_file() {
        return Err(AppError::Engine(format!(
            "拼接失败{}: {}",
            if reencode { "（重编码）" } else { "（无损 -c copy）" },
            decode_utf8_or_gbk(stderr.as_bytes())
        )));
    }
    crate::fsutil::atomic_replace(&tmp_path, &target.out_path).map_err(AppError::Io)?;
    tmp_guard.disarm();
    crate::gallery::invalidate_gallery_cache();

    let elapsed = started.elapsed().as_secs_f64();
    let mut outcome = finalize_concat_output(state, body, &target, &out_name, elapsed);
    if let Some(obj) = outcome.as_object_mut() {
        obj.insert("clip_count".to_string(), json!(clips.len()));
        obj.insert("reencode".to_string(), json!(reencode));
    }
    Ok(outcome)
}

/// R6-03：拼接成片落盘后的统一收尾——写 `.meta.json`、登记作品台账并失效画廊缓存。
/// 独立成函数便于单测在不依赖真实 ffmpeg 的情况下验证外部/内部输出都能持久化。
fn finalize_concat_output(
    state: &crate::AppState,
    body: &Value,
    target: &crate::task::OutputTarget,
    out_name: &str,
    elapsed: f64,
) -> Value {
    let paths = &state.paths;
    let output_rel = target.rel.clone().unwrap_or_default();
    let rel = crate::task::bucket_rel("videos", &output_rel);
    let path_str = target.out_path.to_string_lossy().to_string();
    let outcome = json!({
        "ok": true,
        "kind": "video",
        "url": target.url,
        "path": path_str,
        "name": out_name,
        "rel": rel,
        "output_rel": output_rel,
        "output_name": out_name,
        "output_path": path_str,
        "orig_url": target.url,
        "external": target.external,
        "seed": body.get("seed").and_then(|v| v.as_i64()).unwrap_or(-1),
        "step_desc": "",
        "source_size": "",
        "resized_to_source": false,
        "split_clips": [],
        "refmod_name": "",
        "ready_to_restart": false,
    });
    crate::task::write_output_meta(state, body, &outcome, elapsed);
    crate::gallery::register_generated_work(paths, body, &outcome);
    crate::gallery::invalidate_gallery_cache();
    outcome
}

#[cfg(test)]
mod tests {
    use super::{finalize_concat_output, handle_upload, handle_upload_bytes, last_frame_output_name, outputs_url, resolve_media_input, media_type_for_ext, normalize_upload_ext};
    use crate::paths::AppPaths;
    use serde_json::{json, Value};
    use std::fs;

    #[test]
    fn bytes_channel_reuses_path_channel_dedup() {
        let root = std::env::temp_dir().join(format!("tela_media_bytes_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = AppPaths::from_root(root.clone());
        let payload = b"tela-upload-dedup-payload";

        let first = handle_upload(&paths, payload, "ref.png").expect("path channel");
        let second = handle_upload_bytes(&paths, payload, "ref.png").expect("bytes channel");
        assert_eq!(first.sha256, second.sha256, "两条入口必须共用同一 SHA-256 实现");
        assert_eq!(first.filename, second.filename, "落位文件名必须一致");
        assert_eq!(first.path, second.path);
        assert!(second.deduplicated, "相同字节第二次上传必须命中去重");
        assert_eq!(second.to_json()["ok"], true);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn r5_probe_payload_is_flat_and_unsupported_ext_rejected() {
        let raw = serde_json::json!({
            "streams": [{"width": 1280, "height": 720, "r_frame_rate": "30000/1001"}],
            "format": {"duration": "4.25"}
        });
        let meta = super::normalize_probe_payload(&raw, "video");
        assert_eq!(meta["probed"], true);
        assert_eq!(meta["media_type"], "video");
        assert_eq!(meta["width"], 1280);
        assert_eq!(meta["height"], 720);
        assert_eq!(meta["duration"], 4.25);
        assert_eq!(meta["suggested_aspect"], "16:9");
        assert!(meta["fps"].as_f64().unwrap_or(0.0) > 29.0);

        let root = std::env::temp_dir().join(format!("tela_media_r5_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let paths = AppPaths::from_root(root.clone());
        assert!(super::handle_upload(&paths, b"x", "voice.aac").is_err(), "aac 仍应明确拒绝");
        assert!(super::handle_upload(&paths, b"x", "doc.pdf").is_err(), "非媒体扩展名应被拒绝");
        let png = super::handle_upload(&paths, b"\x89PNG-x", "img.png").expect("png ok");
        assert_eq!(png.media_type, "image");
        assert_eq!(png.meta["media_type"], "image");
        assert!(png.meta.get("probed").is_some());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn upload_preserves_extension_and_classifies_media_type() {
        let root = std::env::temp_dir().join(format!("tela_media_ext_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = AppPaths::from_root(root.clone());

        let audio = handle_upload(&paths, b"RIFF-fake-wav", "刀马2.wav").expect("upload wav");
        assert_eq!(audio.media_type, "audio", "wav 必须识别为 audio 而非 image");
        assert!(audio.filename.ends_with(".wav"), "文件名保留 .wav：{}", audio.filename);
        assert!(audio.url.ends_with(".wav"), "URL 保留 .wav：{}", audio.url);
        assert!(audio.thumb_url.is_empty(), "音频不应生成图片缩略图");
        assert_eq!(audio.orig_name, "刀马2.wav");

        let image = handle_upload(&paths, b"\x89PNG-fake-img", "1.PNG").expect("upload png");
        assert_eq!(image.media_type, "image");
        assert!(image.filename.ends_with(".png"), "扩展名统一小写并保留：{}", image.filename);
        assert!(image.url.ends_with(".png"));

        let video = handle_upload(&paths, b"fake-mp4", "clip.MOV").expect("upload video");
        assert_eq!(video.media_type, "video");
        assert!(video.filename.ends_with(".mov"));
        assert!(video.url.ends_with(".mov"));

        // 旧索引中的 .bin 记录不得被复用（否则仍无法预览）
        let legacy_hash = {
            use sha2::{Digest, Sha256};
            let d = Sha256::digest(b"legacy-wav-payload");
            d.iter().map(|b| format!("{:02x}", b)).collect::<String>()
        };
        let legacy_path = paths.upload_dir.join("old_legacy.bin");
        fs::create_dir_all(&paths.upload_dir).unwrap();
        fs::write(&legacy_path, b"legacy-wav-payload").unwrap();
        let mut idx = std::collections::HashMap::<String, String>::new();
        idx.insert(legacy_hash, "old_legacy.bin".to_string());
        fs::write(
            paths.upload_dir.join("_upload_index.json"),
            serde_json::to_string(&idx).unwrap(),
        )
        .unwrap();
        let migrated = handle_upload(&paths, b"legacy-wav-payload", "legacy.wav").expect("upload legacy");
        assert!(!migrated.deduplicated, "旧 .bin 记录不应被复用为去重命中");
        assert_eq!(migrated.media_type, "audio");
        assert!(migrated.filename.ends_with(".wav"));
        let saved_idx: std::collections::HashMap<String, String> = serde_json::from_str(
            &fs::read_to_string(paths.upload_dir.join("_upload_index.json")).unwrap(),
        )
        .unwrap();
        assert!(saved_idx.values().any(|v| v.ends_with(".wav")));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn bytes_channel_sanitizes_file_name() {
        let root = std::env::temp_dir().join(format!("tela_media_name_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = AppPaths::from_root(root.clone());
        let result = handle_upload_bytes(&paths, b"x", "../evil.png").expect("safe name");
        assert_eq!(result.orig_name, "evil.png", "不得把路径片段写进 orig_name");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn concat_reencode_uses_bt709_matrix_and_vui_tags() {
        let list = std::path::Path::new("C:/tmp/list.txt");
        let out = std::path::Path::new("C:/tmp/out.mp4");
        let args = super::build_concat_ffmpeg_args(list, out, true);
        let val = |flag: &str| -> Option<&str> {
            args.windows(2).find(|w| w[0] == flag).map(|w| w[1].as_str())
        };
        let vf = val("-vf").unwrap_or("");
        assert!(vf.contains("scale=out_color_matrix=bt709:out_range=tv:flags=accurate_rnd+full_chroma_int"), "vf={}", vf);
        assert!(vf.contains("format=yuv420p,setparams=colorspace=bt709:color_primaries=bt709:color_trc=bt709:range=tv"), "vf={}", vf);
        assert_eq!(val("-colorspace"), Some("bt709"));
        assert_eq!(val("-color_primaries"), Some("bt709"));
        assert_eq!(val("-color_trc"), Some("bt709"));
        assert_eq!(val("-color_range"), Some("tv"));
        assert_eq!(val("-pix_fmt"), Some("yuv420p"));
        // 无损 copy 分支不得注入颜色滤镜/标签（保持既有字节）。
        let copy_args = super::build_concat_ffmpeg_args(list, out, false);
        assert!(copy_args.windows(2).any(|w| w[0] == "-c" && w[1] == "copy"));
        assert!(!copy_args.iter().any(|a| a == "-vf" || a == "-colorspace" || a == "-color_range"));
    }

    #[test]
    fn media_input_resolves_absolute_and_bucket_relative_paths() {
        let root = std::env::temp_dir().join(format!(
            "tela_media_resolve_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let paths = AppPaths::from_root(root.clone());
        let uploads = paths.output_dir.join("uploads");
        let videos = paths.output_dir.join("videos");
        let images = paths.output_dir.join("images");
        fs::create_dir_all(&uploads).unwrap();
        fs::create_dir_all(&videos).unwrap();
        fs::create_dir_all(&images).unwrap();
        fs::write(uploads.join("clip.mp4"), b"v").unwrap();
        fs::write(videos.join("out.mp4"), b"v").unwrap();
        fs::write(images.join("sub.png"), b"i").unwrap();
        let outside = root.join("outside.mp4");
        fs::write(&outside, b"x").unwrap();

        // 绝对路径（前端上传后用 d.path / state.swap.vidPath 传入）：必须成功且规范化。
        let abs = uploads.join("clip.mp4").to_string_lossy().to_string();
        let got = resolve_media_input(&paths, &abs, &[], "不在允许目录", "找不到").unwrap();
        assert_eq!(got, crate::paths::strip_verbatim_prefix(&fs::canonicalize(&abs).unwrap()));
        assert!(!got.to_string_lossy().starts_with(r"\\?\"));
        // 相对桶路径与桶内相对路径。
        let p = resolve_media_input(&paths, "uploads/clip.mp4", &[paths.upload_dir.clone(), paths.output_dir.clone()], "不在允许目录", "找不到").unwrap();
        assert_eq!(p, crate::paths::strip_verbatim_prefix(&fs::canonicalize(uploads.join("clip.mp4")).unwrap()));
        let p2 = resolve_media_input(&paths, "out.mp4", &[videos.clone()], "不在允许目录", "找不到").unwrap();
        assert_eq!(p2, crate::paths::strip_verbatim_prefix(&fs::canonicalize(videos.join("out.mp4")).unwrap()));
        // 绝对路径越界与相对穿越必须拒绝。
        let err = resolve_media_input(&paths, &outside.to_string_lossy(), &[], "不在允许目录", "找不到").unwrap_err();
        assert!(err.detail().contains("不在允许目录"), "err={}", err.detail());
        assert!(resolve_media_input(&paths, "../outside.mp4", &[videos.clone()], "不在允许目录", "找不到").is_err());

        // 末帧同名输出不冲突，且不叠加 _lastframe 后缀。
        let n1 = last_frame_output_name(&videos.join("same.mp4"));
        let n2 = last_frame_output_name(&uploads.join("same.mp4"));
        assert_ne!(n1, n2, "不同来源同名视频的末帧文件名必须区分");
        assert!(n1.starts_with("lastframe_") && n1.ends_with("_same.png"), "n1={}", n1);
        let n3 = last_frame_output_name(&videos.join("already_lastframe.mp4"));
        assert!(n3.ends_with("_already.png"), "不应叠加后缀: {}", n3);
        assert_eq!(n3.matches("_lastframe").count(), 0);
        let long_stem = "长".repeat(200);
        let long_name = last_frame_output_name(&videos.join(format!("{}.mp4", long_stem)));
        assert!(long_name.len() <= 180 && long_name.ends_with(".png"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn r6_03_concat_finalize_writes_meta_and_registers_external_and_internal_works() {
        let root = std::env::temp_dir().join(format!(
            "tela_concat_r603_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let paths = AppPaths::from_root(root.clone());
        let videos = paths.output_dir.join("videos");
        let ext = root.join("ext_concat");
        fs::create_dir_all(&videos).unwrap();
        fs::create_dir_all(&ext).unwrap();
        crate::gallery::register_external_output_dir(&paths, &ext).unwrap();
        let state = crate::AppState::new(paths);
        let body = json!({"clips": ["a.mp4", "b.mp4"], "prompt": "拼接测试", "seed": 3});

        let ext_path = crate::paths::strip_verbatim_prefix(&fs::canonicalize(&ext).unwrap()).join("ext_concat.mp4");
        fs::write(&ext_path, b"fake-video-bytes").unwrap();
        let ext_target = crate::task::OutputTarget {
            out_dir: ext_path.parent().unwrap().to_path_buf(),
            out_path: ext_path.clone(),
            rel: None,
            url: crate::gallery::outputs_external_url(&ext_path),
            external: true,
        };
        let out = finalize_concat_output(&state, &body, &ext_target, "ext_concat.mp4", 1.25);
        assert_eq!(out["external"], true);
        assert_eq!(out["name"], "ext_concat.mp4");
        let ext_meta = ext_path.with_extension("meta.json");
        assert!(ext_meta.is_file(), "外部拼接成片必须写侧车 meta");
        let meta: Value = serde_json::from_str(&fs::read_to_string(&ext_meta).unwrap()).unwrap();
        assert_eq!(meta["kind"], "video");
        assert_eq!(meta["name"], "ext_concat.mp4");
        assert_eq!(meta["elapsed_sec"], 1.25);

        let int_path = videos.join("int_concat.mp4");
        fs::write(&int_path, b"fake-video-bytes-2").unwrap();
        let int_target = crate::task::OutputTarget {
            out_dir: videos.clone(),
            out_path: int_path.clone(),
            rel: Some("videos/int_concat.mp4".to_string()),
            url: outputs_url("videos/int_concat.mp4"),
            external: false,
        };
        let out2 = finalize_concat_output(&state, &body, &int_target, "int_concat.mp4", 0.8);
        assert_eq!(out2["rel"], "int_concat.mp4");
        assert_eq!(out2["output_rel"], "videos/int_concat.mp4");
        let int_meta = int_path.with_extension("meta.json");
        assert!(int_meta.is_file(), "内置目录拼接成片必须写侧车 meta");
        let meta2: Value = serde_json::from_str(&fs::read_to_string(&int_meta).unwrap()).unwrap();
        assert_eq!(meta2["kind"], "video");
        assert_eq!(meta2["name"], "int_concat.mp4");

        // 刷新/重启后由 /api/gallery 从台账/桶扫描恢复：两份成片都应可见。
        let listing = crate::gallery::list_gallery(&state.paths, "video", 1, 20).unwrap();
        assert_eq!(listing["total"], 2, "拼接成片应出现在作品列表: {}", listing);
        let names: Vec<&str> = listing["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|it| it["name"].as_str())
            .collect();
        assert!(names.contains(&"ext_concat.mp4"));
        assert!(names.contains(&"int_concat.mp4"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn safetensors_latent_clip_is_file_media_type() {
        assert_eq!(media_type_for_ext(".safetensors"), Some("file"));
        assert_eq!(media_type_for_ext(".mp4"), Some("video"));
        assert_eq!(normalize_upload_ext("clip_v1.safetensors").unwrap(), ".safetensors");
        assert!(normalize_upload_ext("evil.exe").is_err());
    }
}
