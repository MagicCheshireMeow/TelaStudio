//! 拖拽上传分块暂存（Bug H / T02）：Rust 侧磁盘 spool，避免 WebView 持有大文件完整字节。
//!
//! 设计要点（架构 §3.1.3）：
//! - `UPLOAD_INLINE_MAX` 以内单次直传；超过则按 `UPLOAD_CHUNK_SIZE` 分块落盘。
//! - 分块拼装发生在 Rust 侧，前端只持有当前块的 base64，内存与文件大小解耦。
//! - `uploads/.spool/<upload_id>/` 存 part 文件；启动时清理超过 24h 的残留目录。
//! - `upload_id` 必须经 `sanitize_upload_id` 白名单校验，杜绝路径穿越。

use crate::errors::{AppError, AppResult};
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// 单次内联上传上限：64 MiB（base64 后约 85 MB IPC 串，桌面 WebView2 安全区）。
pub const UPLOAD_INLINE_MAX: u64 = 64 * 1024 * 1024;
/// 分块大小：8 MiB（base64 后约 11 MB/块）。
pub const UPLOAD_CHUNK_SIZE: u64 = 8 * 1024 * 1024;
/// 拖拽内容通道硬上限：2 GiB；超过引导用户改用「浏览」（dialog 零内存路径）。
pub const UPLOAD_DRAG_HARD_MAX: u64 = 2 * 1024 * 1024 * 1024;
/// 残留 spool 清理阈值：24 小时。
const SPOOL_STALE_SECS: u64 = 24 * 60 * 60;
/// 单次会话最大块数：ceil(2 GiB / 8 MiB) = 256，与拖拽硬上限一致。
pub const MAX_CHUNKS: u32 = ((UPLOAD_DRAG_HARD_MAX + UPLOAD_CHUNK_SIZE - 1) / UPLOAD_CHUNK_SIZE) as u32;
/// 单个分块允许的最大字节数（前端按 8 MiB 切片，后端容忍到 16 MiB）。
const MAX_CHUNK_BYTES: u64 = 16 * 1024 * 1024;

/// upload_id 白名单校验：仅 ascii 字母/数字/下划线/连字符，长度 1..=64。
pub fn sanitize_upload_id(raw: &str) -> Option<String> {
    let id = raw.trim();
    if id.is_empty() || id.len() > 64 {
        return None;
    }
    if !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
        return None;
    }
    Some(id.to_string())
}

/// 分块会话管理器。根目录固定为 `uploads/.spool`，不对外暴露写路径能力。
#[derive(Debug, Clone)]
pub struct UploadSpool {
    root: PathBuf,
}

impl UploadSpool {
    /// 用上传目录构造 spool（仅在本进程内使用，路径来自 AppPaths）。
    pub fn new(upload_dir: &Path) -> Self {
        UploadSpool {
            root: upload_dir.join(".spool"),
        }
    }

    /// 测试/内部使用：直接给出 spool 根目录。
    pub fn with_root(root: PathBuf) -> Self {
        UploadSpool { root }
    }

    fn session_dir(&self, id: &str) -> AppResult<PathBuf> {
        let safe = sanitize_upload_id(id)
            .ok_or_else(|| AppError::invalid("上传会话 ID 非法，请重新拖入文件"))?;
        Ok(self.root.join(safe))
    }

    /// 启动会话：写入块总数元数据并清空旧块（新一轮上传从 index 0 重新开始，避免旧 part 混入）。
    pub fn begin(&self, id: &str, chunk_total: u32) -> AppResult<()> {
        if chunk_total == 0 || chunk_total > MAX_CHUNKS {
            return Err(AppError::invalid(format!(
                "分块数量超出允许范围（1~{}）",
                MAX_CHUNKS
            )));
        }
        let dir = self.session_dir(id)?;
        fs::create_dir_all(&dir)?;
        // 清掉同会话可能遗留的旧 part / 拼装临时文件，防止重放 index=0 或改 chunk_total 时混入脏块。
        if let Ok(entries) = fs::read_dir(&dir) {
            for entry in entries.filter_map(Result::ok) {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if name.starts_with("part_") || name.starts_with(".assembled-") {
                    let _ = fs::remove_file(entry.path());
                }
            }
        }
        let meta_tmp = dir.join(format!(".meta-{}.tmp", uuid::Uuid::new_v4().simple()));
        fs::write(&meta_tmp, serde_json::to_string(&json!({
            "chunk_total": chunk_total,
        }))?)?;
        crate::fsutil::atomic_replace(&meta_tmp, &dir.join("meta.json")).map_err(AppError::Io)?;
        Ok(())
    }

    /// 追加一个分块；返回当前已收到的块数。累计大小超过 2 GiB 硬上限立即拒绝并清理会话。
    pub fn append_chunk(&self, id: &str, chunk_index: u32, bytes: &[u8]) -> AppResult<u32> {
        let dir = self.session_dir(id)?;
        if !dir.is_dir() {
            return Err(AppError::invalid("上传会话不存在或已过期，请重新拖入文件"));
        }
        let total = self.read_total(id)?;
        if chunk_index >= total {
            return Err(AppError::invalid("分块序号超出范围，请重新拖入文件"));
        }
        if bytes.len() as u64 > MAX_CHUNK_BYTES {
            return Err(AppError::invalid("单个分块超过 16MB，请重新拖入文件"));
        }
        let part = dir.join(format!("part_{:06}", chunk_index));
        // 统计该会话（排除本次覆盖的同名 part）已占用字节，累计超过硬上限立即拒绝。
        let mut existing_bytes: u64 = 0;
        if let Ok(entries) = fs::read_dir(&dir) {
            for entry in entries.filter_map(Result::ok) {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if !name.starts_with("part_") || entry.path() == part {
                    continue;
                }
                if let Ok(meta) = entry.metadata() {
                    existing_bytes = existing_bytes.saturating_add(meta.len());
                }
            }
        }
        if existing_bytes.saturating_add(bytes.len() as u64) > UPLOAD_DRAG_HARD_MAX {
            let _ = fs::remove_dir_all(&dir);
            return Err(AppError::invalid("文件超过 2GB，请通过「浏览」添加"));
        }
        fs::write(&part, bytes)?;
        Ok(self.count_parts_in(&dir))
    }

    /// 已收到的块数（按 part_ 文件名计数）。
    pub fn count_parts(&self, id: &str) -> u32 {
        self.session_dir(id)
            .ok()
            .map(|dir| self.count_parts_in(&dir))
            .unwrap_or(0)
    }

    fn count_parts_in(&self, dir: &Path) -> u32 {
        fs::read_dir(dir)
            .map(|entries| {
                entries
                    .filter_map(Result::ok)
                    .filter(|e| {
                        e.file_name()
                            .to_str()
                            .map(|n| n.starts_with("part_"))
                            .unwrap_or(false)
                    })
                    .count() as u32
            })
            .unwrap_or(0)
    }

    fn read_total(&self, id: &str) -> AppResult<u32> {
        let dir = self.session_dir(id)?;
        let text = fs::read_to_string(dir.join("meta.json"))
            .map_err(|_| AppError::invalid("上传会话元数据丢失，请重新拖入文件"))?;
        let meta: serde_json::Value = serde_json::from_str(&text)
            .map_err(|_| AppError::invalid("上传会话元数据损坏，请重新拖入文件"))?;
        meta.get("chunk_total")
            .and_then(|v| v.as_u64())
            .and_then(|v| u32::try_from(v).ok())
            .filter(|v| *v > 0 && *v <= MAX_CHUNKS)
            .ok_or_else(|| AppError::invalid("上传会话元数据非法，请重新拖入文件"))
    }

    /// 校验并收集按序号排列的 part 路径；缺块/重块/序号越界都会明确报错。
    fn ordered_parts(&self, dir: &Path, total: u32) -> AppResult<Vec<PathBuf>> {
        let mut parts = Vec::with_capacity(total as usize);
        for i in 0..total {
            let p = dir.join(format!("part_{:06}", i));
            if !p.is_file() {
                return Err(AppError::invalid(format!(
                    "分块不完整（缺少第 {} / {} 块），请重新拖入文件",
                    i,
                    total
                )));
            }
            parts.push(p);
        }
        Ok(parts)
    }

    /// 拼装全部分块为完整字节（小文件/兼容旧调用）。
    pub fn assemble(&self, id: &str) -> AppResult<Vec<u8>> {
        let dir = self.session_dir(id)?;
        let total = self.read_total(id)?;
        let parts = self.ordered_parts(&dir, total)?;
        let mut out = Vec::new();
        for part in parts {
            let bytes = fs::read(&part)?;
            out.extend_from_slice(&bytes);
        }
        Ok(out)
    }

    /// 流式拼装分块到指定文件（大文件不整包进内存）。
    pub fn assemble_to_file(&self, id: &str, dest: &Path) -> AppResult<u64> {
        use std::io::{Read, Write};
        let dir = self.session_dir(id)?;
        let total = self.read_total(id)?;
        let parts = self.ordered_parts(&dir, total)?;
        let mut out = fs::File::create(dest)?;
        let mut buf = vec![0u8; 1024 * 1024];
        let mut written = 0u64;
        for part in parts {
            let mut f = fs::File::open(&part)?;
            loop {
                let n = f.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                out.write_all(&buf[..n])?;
                written = written.saturating_add(n as u64);
            }
        }
        out.sync_all()?;
        Ok(written)
    }

    /// 拼装到会话目录内的临时完整文件，返回其路径。
    pub fn assemble_temp_file(&self, id: &str) -> AppResult<(PathBuf, u64)> {
        let dir = self.session_dir(id)?;
        let dest = dir.join(format!(".assembled-{}.bin", uuid::Uuid::new_v4().simple()));
        let written = self.assemble_to_file(id, &dest)?;
        Ok((dest, written))
    }

    /// 完成/失败后清理会话目录（失败保留块供重试时不要调用此方法）。
    pub fn finish(&self, id: &str) {
        if let Ok(dir) = self.session_dir(id) {
            let _ = fs::remove_dir_all(dir);
        }
    }

    /// 启动期清理超过 24h 的残留 spool 会话目录。
    pub fn cleanup_stale(&self) -> usize {
        let entries = match fs::read_dir(&self.root) {
            Ok(v) => v,
            Err(_) => return 0,
        };
        let cutoff = SystemTime::now()
            .checked_sub(Duration::from_secs(SPOOL_STALE_SECS))
            .unwrap_or(SystemTime::UNIX_EPOCH);
        let mut removed = 0usize;
        for entry in entries.filter_map(Result::ok) {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            // 目录 mtime 只在增删文件时变化；续传覆盖 part 文件不会更新目录 mtime，
            // 因此取目录自身与其直接子项（part/meta）的最大 mtime 作为最近活跃时间。
            let mut latest = fs::metadata(&path).and_then(|m| m.modified()).ok();
            if let Ok(children) = fs::read_dir(&path) {
                for child in children.filter_map(Result::ok) {
                    if let Ok(modified) = child.metadata().and_then(|m| m.modified()) {
                        latest = Some(match latest {
                            Some(prev) if prev >= modified => prev,
                            _ => modified,
                        });
                    }
                }
            }
            let stale = latest.map(|t| t < cutoff).unwrap_or(false);
            if stale {
                if fs::remove_dir_all(&path).is_ok() {
                    removed += 1;
                }
            }
        }
        removed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("tela_spool_{}_{}", tag, std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("创建 spool 测试目录");
        root
    }

    #[test]
    fn upload_id_whitelist_rejects_traversal() {
        assert_eq!(sanitize_upload_id("u123_abc-DEF"), Some("u123_abc-DEF".to_string()));
        assert_eq!(sanitize_upload_id(" ../evil "), None);
        assert_eq!(sanitize_upload_id("a/b"), None);
        assert_eq!(sanitize_upload_id(""), None);
        assert_eq!(sanitize_upload_id(&"x".repeat(65)), None);
    }

    #[test]
    fn chunked_spool_assembles_exact_bytes() {
        let root = temp_root("assemble");
        let spool = UploadSpool::with_root(root.join(".spool"));
        let payload: Vec<u8> = (0..(3 * 16 + 7)).map(|i| (i % 251) as u8).collect();
        let chunk_len = 16usize;
        let total = ((payload.len() + chunk_len - 1) / chunk_len) as u32;
        spool.begin("u_test", total).expect("begin");
        for (idx, chunk) in payload.chunks(chunk_len).enumerate() {
            let received = spool.append_chunk("u_test", idx as u32, chunk).expect("append");
            assert_eq!(received, idx as u32 + 1);
        }
        let assembled = spool.assemble("u_test").expect("assemble");
        assert_eq!(assembled, payload, "分块拼装必须与原始字节完全一致");
        spool.finish("u_test");
        assert!(!spool.session_dir("u_test").expect("valid id").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn assemble_rejects_missing_chunk() {
        let root = temp_root("missing");
        let spool = UploadSpool::with_root(root.join(".spool"));
        spool.begin("u_missing", 3).expect("begin");
        spool.append_chunk("u_missing", 0, b"aaa").expect("append");
        spool.append_chunk("u_missing", 2, b"ccc").expect("append");
        let err = spool.assemble("u_missing").expect_err("缺块必须报错");
        assert!(err.detail().contains("分块不完整"), "错误需明确: {}", err.detail());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn cleanup_stale_keeps_fresh_sessions() {
        let root = temp_root("stale");
        let spool = UploadSpool::with_root(root.join(".spool"));
        spool.begin("u_new", 1).expect("begin");
        let removed = spool.cleanup_stale();
        assert_eq!(removed, 0, "刚创建的会话不得被清理");
        assert!(spool.session_dir("u_new").expect("valid id").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn b19_begin_clears_stale_parts_and_rejects_oversize_session() {
        let root = temp_root("b19");
        let spool = UploadSpool::with_root(root.join(".spool"));
        assert_eq!(MAX_CHUNKS, 256, "2GiB / 8MiB = 256 块上限");
        spool.begin("u_reuse", 4).expect("begin 4");
        for i in 0..4u32 {
            spool.append_chunk("u_reuse", i, b"old").expect("append");
        }
        assert_eq!(spool.count_parts("u_reuse"), 4);
        // 缩小 chunk_total 重放 begin(2) 后旧 part 不得残留/计入
        spool.begin("u_reuse", 2).expect("rebegin 2");
        assert_eq!(spool.count_parts("u_reuse"), 0, "多余旧 part 必须被清理");
        assert!(spool.append_chunk("u_reuse", 2, b"x").is_err(), "旧序号超范围");
        spool.append_chunk("u_reuse", 0, b"new").expect("append new 0");
        assert_eq!(spool.count_parts("u_reuse"), 1);

        // 累计大小超过 2GiB：append 阶段即拒绝并清理会话，不再等拼装。
        spool.begin("u_big", 2).expect("begin big");
        let big = spool.session_dir("u_big").unwrap().join("part_000001");
        let f = fs::File::create(&big).unwrap();
        f.set_len(UPLOAD_DRAG_HARD_MAX).unwrap();
        drop(f);
        let err = spool.append_chunk("u_big", 0, b"tiny").expect_err("must reject >2GiB");
        assert!(err.detail().contains("2GB"), "错误应提示 2GB 上限: {}", err.detail());
        assert!(!spool.session_dir("u_big").unwrap().exists(), "超限会话应被清理");
        let _ = fs::remove_dir_all(&root);
    }
}
