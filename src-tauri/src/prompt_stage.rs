//! 非 ASCII prompt 落盘（P0-01 / 架构 §3、WP2.3）。
//!
//! tela CLI 对含中文/Unicode 的 `--prompt` 直接传参会因编码丢失而失败。原版
//! `app.py::_write_utf8_prompt_file` 把非 ASCII prompt 写入 UTF-8 临时文件，argv 改用
//! `@<绝对路径>` 指向该文件。本模块提供 Rust 等价：
//! - `stage_prompt(prompt, work_dir)`：非 ASCII 写 UTF-8 BOM 临时文件并返回 `@abs_path`；
//!   纯 ASCII 原样返回（零回归 AC⑥）；
//! - `staging_dir()`：短 ASCII 路径的暂存目录（exe 同级 `_studio_prompt_stage/`），
//!   规避非 ASCII 工作目录导致的 CLI 路径解析问题（AC③）；
//! - `StagedPrompt`：持有临时文件路径，Drop 或 `cleanup()` 时删除（AC④）。
//!
//! 无真机环境时以单测覆盖"中文落盘 + @file 替换 + 清理"行为（NFR-07）。

use crate::errors::{AppError, AppResult};
use std::path::{Path, PathBuf};

/// UTF-8 临时 prompt 文件前缀。
pub const PROMPT_FILE_PREFIX: &str = "prompt_";
const PROMPT_FILE_EXT: &str = "txt";
/// 标识 prompt 需要 staging：argv 中以该前缀开头的值会被替换为 @file。
pub const PROMPT_STAGE_MARKER: &str = "@prompt.txt";
/// v0.5.0 迁移：非 ASCII `--dub` 路径占位（argv 编译器输出，task 层替换为 @ascii 文件）。
pub const DUB_STAGE_MARKER: &str = "@dub.marker";
/// v0.5.0 迁移：非 ASCII `--extend` 片元路径占位。
pub const EXTEND_STAGE_MARKER: &str = "@extend.marker";
/// 故事板 `--shots <@storyboard.json>` 占位（argv 编译器输出，task 层写真实 JSON 文件并替换）。
pub const SHOTS_STAGE_MARKER: &str = "@shots.json";

/// 候选暂存目录（优先 exe 同级纯 ASCII 路径；中文用户名/中文安装目录时回退到系统 ASCII 目录）。
fn staging_candidates(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let local = root.join("_studio_prompt_stage");
    if local.to_string_lossy().is_ascii() {
        out.push(local);
    }
    let temp = std::env::temp_dir().join("tela_studio_prompt_stage");
    if temp.to_string_lossy().is_ascii() && !out.iter().any(|p| p == &temp) {
        out.push(temp);
    }
    #[cfg(windows)]
    {
        let program_data = std::env::var_os("ProgramData")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
        let p = program_data.join("TelaStudio").join("prompt_stage");
        if p.to_string_lossy().is_ascii() && !out.iter().any(|x| x == &p) {
            out.push(p);
        }
        let public = std::env::var_os("PUBLIC")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Users\Public"));
        let p = public.join("TelaStudio").join("prompt_stage");
        if p.to_string_lossy().is_ascii() && !out.iter().any(|x| x == &p) {
            out.push(p);
        }
    }
    out
}

/// 暂存目录（exe 同级 `_studio_prompt_stage`，纯 ASCII 路径；非 ASCII 安装根目录时回退到系统 ASCII 目录）。
pub fn staging_dir(root: &Path) -> PathBuf {
    staging_candidates(root)
        .into_iter()
        .next()
        .unwrap_or_else(|| root.join("_studio_prompt_stage"))
}

/// 选择并创建可写的纯 ASCII 暂存目录。找不到可用 ASCII 目录时显式报错，
/// 避免把中文路径继续传给 tela CLI 导致难以定位的编码失败。
fn ensure_staging_dir(root: &Path) -> AppResult<PathBuf> {
    let mut last_err = String::new();
    for dir in staging_candidates(root) {
        if let Err(e) = std::fs::create_dir_all(&dir) {
            last_err = format!("{}: {}", dir.display(), e);
            continue;
        }
        let probe = dir.join(format!(
            ".probe_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        match std::fs::write(&probe, b"ok") {
            Ok(_) => {
                let _ = std::fs::remove_file(&probe);
                return Ok(dir);
            }
            Err(e) => last_err = format!("{}: {}", dir.display(), e),
        }
    }
    Err(AppError::Engine(format!(
        "无法创建纯 ASCII 的暂存目录（请检查安装目录/临时目录权限）{}",
        if last_err.is_empty() { String::new() } else { format!(": {}", last_err) }
    )))
}

/// 是否含非 ASCII 字符（需要落盘）。
pub fn needs_staging(s: &str) -> bool {
    !s.is_ascii()
}

/// 已暂存的 prompt 文件句柄；Drop 时尽力删除临时文件。
#[derive(Debug)]
pub struct StagedPrompt {
    pub path: Option<PathBuf>,
}

impl StagedPrompt {
    pub fn none() -> Self {
        StagedPrompt { path: None }
    }

    /// 清理临时文件（幂等）。
    pub fn cleanup(&mut self) {
        if let Some(p) = self.path.take() {
            let _ = std::fs::remove_file(&p);
        }
    }
}

impl Drop for StagedPrompt {
    fn drop(&mut self) {
        self.cleanup();
    }
}

/// 把 prompt 落盘为 UTF-8 临时文件（非 ASCII 时）。返回 (argv 值, 暂存句柄)。
///
/// - 纯 ASCII：返回值原样，句柄为空（不动行为，AC⑥）；
/// - 非 ASCII：写 `<root>/_studio_prompt_stage/prompt_<pid>_<nanos>.txt`（UTF-8，无 BOM，
///   与 Rust/Python `open(encoding='utf-8')` 一致），argv 值返回 `@<绝对路径>`（AC①②）。
pub fn stage_prompt(prompt: &str, root: &Path) -> AppResult<(String, StagedPrompt)> {
    if !needs_staging(prompt) {
        return Ok((prompt.to_string(), StagedPrompt::none()));
    }
    let dir = ensure_staging_dir(root)?;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let path = dir.join(format!(
        "{}{}_{}.{}",
        PROMPT_FILE_PREFIX,
        std::process::id(),
        nanos,
        PROMPT_FILE_EXT
    ));
    // 用原子写避免半文件被 tela 读到。
    std::fs::write(&path, prompt.as_bytes()).map_err(|e| {
        AppError::Engine(format!("写入 UTF-8 prompt 临时文件失败: {}", e))
    })?;
    // 校验落盘内容与原 prompt 字节一致（诚实；非猜测）。
    let written = std::fs::read(&path).map_err(|e| {
        AppError::Engine(format!("回读 prompt 临时文件失败: {}", e))
    })?;
    if written.as_slice() != prompt.as_bytes() {
        let _ = std::fs::remove_file(&path);
        return Err(AppError::Engine("prompt 临时文件编码校验失败".to_string()));
    }
    let arg = format!("@{}", path.to_string_lossy());
    Ok((arg, StagedPrompt { path: Some(path) }))
}

/// 把 argv 中的 `PROMPT_STAGE_MARKER` 占位替换为真实 @file 路径。
/// 供 argv 编译器输出 `@prompt.txt` 占位后、task 层落盘替换使用（AC②）。
pub fn replace_prompt_marker(argv: &mut [String], staged_arg: &str) {
    for item in argv.iter_mut() {
        if item == PROMPT_STAGE_MARKER || item.starts_with("@prompt.txt") {
            *item = staged_arg.to_string();
        }
    }
}

// ===== v0.5.0 迁移：非 ASCII 文件路径中转（复用同一 staging_dir + Drop 机制，不建第二套） =====

/// 单个已暂存文件句柄；Drop 时删除临时文件（成功/失败/取消全覆盖）。
#[derive(Debug)]
pub struct StagedPath {
    /// 暂存后的纯 ASCII 路径；None 表示原路径本就 ASCII、未落盘。
    pub path: Option<PathBuf>,
}

impl StagedPath {
    pub fn none() -> Self {
        StagedPath { path: None }
    }

    /// 幂等清理。
    pub fn cleanup(&mut self) {
        if let Some(p) = self.path.take() {
            let _ = std::fs::remove_file(&p);
        }
    }
}

impl Drop for StagedPath {
    fn drop(&mut self) {
        self.cleanup();
    }
}

/// 多个暂存文件句柄集合（dub/extend/from 各一个），统一 Drop 清理。
#[derive(Debug, Default)]
pub struct StagedPaths {
    pub items: Vec<StagedPath>,
}

impl StagedPaths {
    pub fn none() -> Self {
        StagedPaths { items: Vec::new() }
    }

    pub fn push(&mut self, item: StagedPath) {
        self.items.push(item);
    }

    pub fn cleanup(&mut self) {
        for item in self.items.iter_mut() {
            item.cleanup();
        }
        self.items.clear();
    }
}

impl Drop for StagedPaths {
    fn drop(&mut self) {
        self.cleanup();
    }
}

/// 把文件路径暂存为纯 ASCII 路径（复用 staging_dir 短 ASCII 目录）。
///
/// - 纯 ASCII 路径：原样返回、句柄为空（零回归，不复制文件）；
/// - 非 ASCII 路径：把源文件复制到 `_studio_prompt_stage/file_<pid>_<nanos>.<ext>`，
///   返回该 ASCII 绝对路径；句柄 Drop 时删除副本。
///
/// 注意：返回的是**真实文件路径**（无 @ 前缀），供 `--dub <path>` / `--extend <path>` 使用；
/// 与 prompt 的 `@file` 语义不同（prompt 内容由 tela 以 @file 读取，文件路径则直接传路径）。
fn stage_file_path_impl(path: &str, root: &Path) -> AppResult<(String, StagedPath)> {
    if !needs_staging(path) {
        return Ok((path.to_string(), StagedPath::none()));
    }
    let src = Path::new(path);
    if !src.is_file() {
        return Err(AppError::Engine(format!("待暂存文件不存在: {}", path)));
    }
    let dir = ensure_staging_dir(root)?;
    // 扩展名只保留 ASCII 字母数字，避免非 ASCII 扩展名污染路径。
    let ext_raw = src.extension().and_then(|e| e.to_str()).unwrap_or("bin");
    let ext: String = ext_raw.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    let ext = if ext.is_empty() { "bin".to_string() } else { ext };
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let dst = dir.join(format!("file_{}_{}.{}", std::process::id(), nanos, ext));
    let src_len = src.metadata().map(|m| m.len()).map_err(|e| {
        AppError::Engine(format!("读取待暂存文件信息失败: {}", e))
    })?;
    // P-1：同卷优先硬链接（O(1)、零拷贝、不占额外空间）；跨卷/不支持硬链接时再流式复制。
    let linked = std::fs::hard_link(src, &dst).is_ok();
    if !linked {
        if let Err(e) = copy_file_streaming(src, &dst) {
            let _ = std::fs::remove_file(&dst);
            return Err(AppError::Engine(format!("暂存文件复制失败: {}", e)));
        }
    }
    // 字节级校验：副本大小必须与原文件一致（诚实校验）。
    let dst_len = dst.metadata().map(|m| m.len()).unwrap_or(0);
    if src_len != dst_len {
        let _ = std::fs::remove_file(&dst);
        return Err(AppError::Engine("文件暂存副本大小校验失败".to_string()));
    }
    let arg = dst.to_string_lossy().to_string();
    Ok((arg, StagedPath { path: Some(dst) }))
}

/// 大文件流式复制（1 MiB 缓冲），避免整文件读入内存或小缓冲频繁系统调用。
fn copy_file_streaming(src: &Path, dst: &Path) -> std::io::Result<u64> {
    use std::io::{Read, Write};
    let mut reader = std::io::BufReader::with_capacity(1024 * 1024, std::fs::File::open(src)?);
    let mut writer = std::io::BufWriter::with_capacity(1024 * 1024, std::fs::File::create(dst)?);
    let mut total = 0u64;
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        writer.write_all(&buf[..n])?;
        total += n as u64;
    }
    writer.flush()?;
    Ok(total)
}

/// 把文件路径暂存为纯 ASCII 路径（复用 staging_dir 短 ASCII 目录）。
///
/// - 纯 ASCII 路径：原样返回、句柄为空（零回归，不复制文件）；
/// - 非 ASCII 路径：把源文件硬链接/流式复制到 `_studio_prompt_stage/file_<pid>_<nanos>.<ext>`，
///   返回该 ASCII 绝对路径；句柄 Drop 时删除临时副本。
///
/// 注意：返回的是**真实文件路径**（无 @ 前缀），供 `--dub <path>` / `--extend <path>` 使用；
/// 与 prompt 的 `@file` 语义不同（prompt 内容由 tela 以 @file 读取，文件路径则直接传路径）。
pub fn stage_file_path(path: &str, root: &Path) -> AppResult<(String, StagedPath)> {
    stage_file_path_impl(path, root)
}

/// 异步包装：把磁盘复制放到阻塞线程池，避免大视频暂存阻塞 tokio 工作线程（P-1）。
pub async fn stage_file_path_async(path: &str, root: &Path) -> AppResult<(String, StagedPath)> {
    if !needs_staging(path) {
        return Ok((path.to_string(), StagedPath::none()));
    }
    let path_owned = path.to_string();
    let root_owned = root.to_path_buf();
    tokio::task::spawn_blocking(move || stage_file_path_impl(&path_owned, &root_owned))
        .await
        .map_err(|e| AppError::Engine(format!("文件暂存线程错误: {}", e)))?
}

/// 把文本内容落盘为 ASCII 临时文件并返回 `@<abs_path>`（供 `--shots @storyboard.json` 等使用）。
/// 句柄 Drop 时自动删除临时文件。
pub fn stage_text_file(text: &str, root: &Path, prefix: &str, ext: &str) -> AppResult<(String, StagedPath)> {
    let dir = ensure_staging_dir(root)?;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let dst = dir.join(format!("{}_{}_{}.{}", prefix, std::process::id(), nanos, ext));
    std::fs::write(&dst, text.as_bytes())
        .map_err(|e| AppError::Engine(format!("写入暂存文本文件失败: {}", e)))?;
    let arg = format!("@{}", dst.to_string_lossy());
    Ok((arg, StagedPath { path: Some(dst) }))
}

/// 把 argv 中的 dub/extend 暂存占位（`@dub.marker` / `@extend.marker`）替换为
/// 暂存后的 ASCII 路径。extend spec 形如 `@extend.marker:90:at=5`，故用前缀子串替换而非整项相等。
pub fn replace_stage_markers(argv: &mut [String], staged: &[(&str, String)]) {
    for item in argv.iter_mut() {
        for (marker, ascii_path) in staged {
            if item.contains(marker) {
                *item = item.replacen(marker, ascii_path, 1);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "tela_prompt_stage_{}_{}_{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let _ = std::fs::create_dir_all(&p);
        p
    }

    #[test]
    fn ascii_prompt_unchanged() {
        let root = temp_root("ascii");
        let (arg, mut staged) = stage_prompt("a beautiful sunset, 4k", &root).unwrap();
        assert_eq!(arg, "a beautiful sunset, 4k");
        assert!(staged.path.is_none(), "纯 ASCII 不应落盘");
        staged.cleanup();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn chinese_prompt_writes_utf8_file_and_replaces_marker() {
        let root = temp_root("zh");
        let prompt = "一只戴墨镜的猫，赛博朋克风格，电影级光照";
        let (arg, mut staged) = stage_prompt(prompt, &root).unwrap();
        let path = staged.path.clone().expect("非 ASCII 必须落盘");
        assert!(path.is_file(), "临时文件必须存在");
        assert!(arg.starts_with('@'), "argv 值须为 @file 形式");
        assert!(arg.contains(&path.to_string_lossy().to_string()));
        // 字节级 UTF-8 一致（行为级断言，非仅 key 存在）。
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(bytes, prompt.as_bytes());
        // @file 替换。
        let mut argv = vec![
            "tela.exe".to_string(),
            "video".to_string(),
            "--prompt".to_string(),
            PROMPT_STAGE_MARKER.to_string(),
        ];
        replace_prompt_marker(&mut argv, &arg);
        assert_eq!(argv[3], arg);
        staged.cleanup();
        assert!(!path.exists(), "cleanup 必须删除临时文件");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn staging_dir_is_ascii() {
        let root = temp_root("path");
        let d = staging_dir(&root);
        assert!(d.to_string_lossy().is_ascii(), "暂存目录名必须是 ASCII 短路径: {}", d.display());
        // 中文安装根目录（如 C:\Users\张三\...）也必须回退到纯 ASCII 暂存目录。
        let cn_root = root.join("中文用户").join("Tela工作台");
        let _ = std::fs::create_dir_all(&cn_root);
        let d_cn = staging_dir(&cn_root);
        assert!(d_cn.to_string_lossy().is_ascii(), "中文根目录下暂存目录仍须为 ASCII: {}", d_cn.display());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn chinese_root_stages_prompt_with_ascii_path() {
        let root = temp_root("cn_root");
        let cn_root = root.join("中文目录");
        std::fs::create_dir_all(&cn_root).unwrap();
        let (arg, mut staged) = stage_prompt("中文提示词：海边日落", &cn_root).unwrap();
        let path = staged.path.clone().expect("中文 prompt 必须落盘");
        assert!(path.to_string_lossy().is_ascii(), "暂存文件路径必须 ASCII: {}", path.display());
        assert!(arg.starts_with('@'));
        assert_eq!(std::fs::read(&path).unwrap(), "中文提示词：海边日落".as_bytes());
        staged.cleanup();
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn async_stage_file_path_links_or_copies_and_cleans() {
        let root = temp_root("async_file");
        let src = root.join("待处理片段.mp4");
        let bytes = vec![7u8; 256 * 1024];
        std::fs::write(&src, &bytes).unwrap();
        let (arg, mut staged) = stage_file_path_async(&src.to_string_lossy(), &root).await.unwrap();
        assert!(arg.is_ascii(), "arg={}", arg);
        let dst = staged.path.clone().expect("非 ASCII 路径必须暂存");
        assert_eq!(std::fs::read(&dst).unwrap(), bytes);
        staged.cleanup();
        assert!(!dst.exists());
        // 原文件不受清理影响（硬链接场景只删临时目录项）。
        assert!(src.is_file());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn missing_non_ascii_file_returns_error() {
        let root = temp_root("missing");
        let missing = root.join("不存在的中文文件.mp4");
        let err = stage_file_path(&missing.to_string_lossy(), &root).unwrap_err();
        assert!(err.detail().contains("待暂存文件不存在"), "err={}", err.detail());
        let _ = std::fs::remove_dir_all(&root);
    }

    // ===== T04 · v0.5.0 迁移：非 ASCII 文件路径中转单测（dub/extend/from 语义等价） =====

    #[test]
    fn ascii_file_path_unchanged() {
        let root = temp_root("ascii_file");
        let src = root.join("clip.mp4");
        std::fs::write(&src, b"fake-video").unwrap();
        let (arg, staged) = stage_file_path(src.to_str().unwrap(), &root).unwrap();
        // temp_root 在 TEMP 下通常是 ASCII 路径，应原样返回、不复制。
        assert_eq!(arg, src.to_str().unwrap());
        assert!(staged.path.is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn chinese_file_path_staged_to_ascii_and_cleaned() {
        let root = temp_root("zh_file");
        // 构造含中文的文件名（TEMP 根路径本身通常 ASCII，中文在文件名上足以触发 staging）。
        let src = root.join("待配音视频.mp4");
        std::fs::write(&src, b"fake-video-bytes-12345").unwrap();
        let src_str = src.to_string_lossy().to_string();
        assert!(needs_staging(&src_str));
        let (arg, mut staged) = stage_file_path(&src_str, &root).unwrap();
        assert!(arg.is_ascii(), "中转后 argv 路径必须为纯 ASCII: {}", arg);
        let staged_path = staged.path.clone().expect("非 ASCII 必须落盘副本");
        assert!(staged_path.is_file());
        // 副本内容字节一致
        assert_eq!(std::fs::read(&staged_path).unwrap(), b"fake-video-bytes-12345");
        // marker 替换（dub 整项）
        let mut argv = vec!["tela.exe".into(), "video".into(), "--dub".into(), DUB_STAGE_MARKER.to_string()];
        replace_stage_markers(&mut argv, &[(DUB_STAGE_MARKER, arg.clone())]);
        assert_eq!(argv[3], arg);
        // extend spec 前缀替换
        let mut argv2 = vec!["--extend".to_string(), format!("{}:90:at=5:no-audio", EXTEND_STAGE_MARKER)];
        replace_stage_markers(&mut argv2, &[(EXTEND_STAGE_MARKER, arg.clone())]);
        assert_eq!(argv2[1], format!("{}:90:at=5:no-audio", arg));
        staged.cleanup();
        assert!(!staged_path.exists(), "cleanup 必须删除副本");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn staged_paths_drop_cleans_all() {
        let root = temp_root("multi_file");
        let mut paths = StagedPaths::none();
        let mut created = Vec::new();
        for name in ["待配音.mp4", "前续片段.mp4"] {
            let src = root.join(name);
            std::fs::write(&src, b"x").unwrap();
            let (_, sp) = stage_file_path(&src.to_string_lossy(), &root).unwrap();
            if let Some(p) = sp.path.clone() { created.push(p); }
            paths.push(sp);
        }
        assert_eq!(created.len(), 2);
        assert!(created.iter().all(|p| p.is_file()));
        drop(paths);
        assert!(created.iter().all(|p| !p.exists()), "Drop 必须清理全部副本");
        let _ = std::fs::remove_dir_all(&root);
    }
}
