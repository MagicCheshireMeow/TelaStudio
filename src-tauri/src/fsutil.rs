//! 文件系统小工具：原子落盘、原子替换、流式哈希。
//! 持久化状态（配置、队列、画廊、提示词、上传索引、引擎/FFmpeg 二进制）
//! 统一先写同目录临时文件并 fsync，再原子替换，避免 remove+rename 窗口丢数据。

use crate::errors::{AppError, AppResult};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn temp_sibling(path: &Path, tag: &str) -> PathBuf {
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_string());
    let tmp_name = format!(".{}.{}.{}.{}.tmp", name, tag, pid, seq);
    match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir.join(tmp_name),
        _ => PathBuf::from(tmp_name),
    }
}

/// 原子替换文件：Windows 用 MoveFileExW(REPLACE_EXISTING|WRITE_THROUGH)，
/// 其它平台用 rename。失败时保留 `src` 供调用方清理。
pub fn atomic_replace(src: &Path, dst: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::{
            MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
        };
        let widen = |p: &Path| -> Vec<u16> {
            OsStr::new(p)
                .encode_wide()
                .chain(std::iter::once(0))
                .collect()
        };
        let s: Vec<u16> = widen(src);
        let d: Vec<u16> = widen(dst);
        // SAFETY: 两个缓冲区均以 NUL 结尾且在调用期间存活。
        let ok = unsafe {
            MoveFileExW(
                s.as_ptr(),
                d.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        };
        if ok == 0 {
            Err(std::io::Error::last_os_error())
        } else {
            Ok(())
        }
    }
    #[cfg(not(windows))]
    {
        fs::rename(src, dst)
    }
}

/// 写临时文件 -> fsync -> 原子替换到 `path`。
pub fn atomic_write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let tmp = temp_sibling(path, "atomic");
    let write_res = (|| -> std::io::Result<()> {
        let mut f = File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    if let Err(e) = atomic_replace(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

pub fn atomic_write_string(path: &Path, text: &str) -> std::io::Result<()> {
    atomic_write(path, text.as_bytes())
}

/// 流式计算文件 SHA-256（小写十六进制），不整文件读入内存。
pub fn sha256_file_hex(path: &Path) -> AppResult<String> {
    sha256_file_hex_cancellable(path, || false)
}

/// P-7-3：分块计算 SHA-256，每个 64KB 块前检查取消，便于大引擎包安装中途取消。
pub fn sha256_file_hex_cancellable<F: FnMut() -> bool>(
    path: &Path,
    mut is_cancelled: F,
) -> AppResult<String> {
    let mut f = File::open(path).map_err(|e| {
        AppError::Io(std::io::Error::new(
            std::io::ErrorKind::Other,
            format!("打开校验文件失败 {}: {}", path.display(), e),
        ))
    })?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        if is_cancelled() {
            return Err(AppError::Cancelled);
        }
        let n = f.read(&mut buf).map_err(|e| {
            AppError::Io(std::io::Error::new(
                std::io::ErrorKind::Other,
                format!("读取校验文件失败 {}: {}", path.display(), e),
            ))
        })?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex_lower(&hasher.finalize()))
}

pub fn sha256_bytes_hex(bytes: &[u8]) -> String {
    hex_lower(&Sha256::digest(bytes))
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn p7_3_sha256_cancellable_honors_cancel() {
        let path = std::env::temp_dir().join(format!(
            "tela_fsutil_sha_{}_{}.bin",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        std::fs::write(&path, vec![7u8; 128 * 1024]).unwrap();
        let err = sha256_file_hex_cancellable(&path, || true).unwrap_err();
        assert!(matches!(err, AppError::Cancelled));
        let digest = sha256_file_hex(&path).unwrap();
        assert_eq!(digest.len(), 64);
        let _ = std::fs::remove_file(&path);
    }
}