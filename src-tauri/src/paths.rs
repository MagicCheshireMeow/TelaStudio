//! 路径解析（架构 §8.3）：ROOT_DIR = current_exe().parent()，exe 同级零迁移。
//! 含 safe_join 路径穿越防护，供 tela-output:// 协议与画廊删除复用。

use crate::errors::{AppError, AppResult};
use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, OnceLock};

/// 当前配置文件名称：后缀改为 `.conf`，但文件内容仍保持现有 JSON 格式。
pub const CONFIG_FILE_NAME: &str = "TelaStudio.conf";
/// 旧版配置文件名称；启动时仅在 `.conf` 不存在时一次性迁移。
pub const LEGACY_CONFIG_FILE_NAME: &str = "studio_config.json";

/// 全局路径集合，等价于 app.py:152-157,1896 的路径常量。
#[derive(Debug, Clone)]
pub struct AppPaths {
    pub root: PathBuf,
    pub config_file: PathBuf,
    pub output_dir: PathBuf,
    pub upload_dir: PathBuf,
    pub debug_log: PathBuf,
    /// 引擎根目录：`<exe_root>/tela`（解压 zip 的 bin/lib/assets/presets/include 等顶层文件）。
    pub engine_dir: PathBuf,
    /// 引擎可执行文件目录：`<exe_root>/tela/bin`（tela.exe 及引擎/CUDA 运行库 DLL）。
    pub tela_bin_dir: PathBuf,
    /// 引擎可执行文件：`<exe_root>/tela/bin/tela.exe`（绝不回落 PATH）。
    pub tela_exe: PathBuf,
    /// FFmpeg 组件目录：`<exe_root>/ffmpeg`（ffmpeg.exe / ffprobe.exe / ffplay.exe）。
    pub ffmpeg_dir: PathBuf,
    pub history_file: PathBuf,
    pub recipes_file: PathBuf,
    pub prompts_file: PathBuf,
    /// 上传哈希索引 outputs/uploads/_upload_index.json（storage 去重复用）。
    pub upload_index_file: PathBuf,
}

impl AppPaths {
    /// 以当前 exe 所在目录为根解析全部路径。
    pub fn resolve_exe_root() -> AppPaths {
        let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("tela-studio.exe"));
        let root = exe
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| PathBuf::from("."));
        let output_dir = root.join("outputs");
        let engine_dir = root.join("tela");
        let tela_bin_dir = engine_dir.join("bin");
        AppPaths {
            config_file: root.join(CONFIG_FILE_NAME),
            upload_dir: output_dir.join("uploads"),
            debug_log: output_dir.join("latest_debug.log"),
            tela_exe: tela_bin_dir.join(if cfg!(windows) { "tela.exe" } else { "tela" }),
            engine_dir,
            tela_bin_dir,
            ffmpeg_dir: root.join("ffmpeg"),
            history_file: output_dir.join("history.json"),
            recipes_file: output_dir.join("recipes.json"),
            prompts_file: output_dir.join("prompts.json"),
            upload_index_file: output_dir.join("uploads").join("_upload_index.json"),
            root,
            output_dir,
        }
    }

    /// 构造一个测试/内存路径集合（便于单测）。
    pub fn from_root(root: PathBuf) -> AppPaths {
        let output_dir = root.join("outputs");
        let engine_dir = root.join("tela");
        let tela_bin_dir = engine_dir.join("bin");
        AppPaths {
            config_file: root.join(CONFIG_FILE_NAME),
            upload_dir: output_dir.join("uploads"),
            debug_log: output_dir.join("latest_debug.log"),
            tela_exe: tela_bin_dir.join("tela.exe"),
            engine_dir,
            tela_bin_dir,
            ffmpeg_dir: root.join("ffmpeg"),
            history_file: output_dir.join("history.json"),
            recipes_file: output_dir.join("recipes.json"),
            prompts_file: output_dir.join("prompts.json"),
            upload_index_file: output_dir.join("uploads").join("_upload_index.json"),
            root,
            output_dir,
        }
    }

    /// v0.5.26：旧版配置文件路径（仅用于一次性迁移与迁移失败时兜底读取）。
    pub fn legacy_config_file(&self) -> PathBuf {
        self.root.join(LEGACY_CONFIG_FILE_NAME)
    }

    /// RefMod 安全拼接：清洗非法字符 + 复用 safe_join 防穿越。
    /// 输出固定为 `<models_dir>/refmods/<clean>.safetensors`。
    pub fn safe_refmods_join(models_dir: &str, name: &str) -> AppResult<PathBuf> {
        let clean: String = name
            .trim()
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let clean = clean.trim_matches('_').chars().take(80).collect::<String>();
        if clean.is_empty() {
            return Err(AppError::invalid("RefMod 名称非法（清洗后为空）"));
        }
        let base = PathBuf::from(models_dir).join("refmods");
        let rel = format!("{}.safetensors", clean);
        AppPaths::safe_join(&base, &rel)
    }

    /// 安全拼接：拒绝绝对路径、盘符、`.`/`..` 穿越组件，规范化后必须仍在 base 之内。
    pub fn safe_join(base: &Path, rel: &str) -> AppResult<PathBuf> {
        let rel = rel.trim();
        if rel.is_empty() {
            return Err(AppError::invalid("路径为空"));
        }
        // 统一 URL 反斜杠为正斜杠，处理 URL 编码后的 %2e%2e 由调用方先解码。
        let normalized = rel.replace('\\', "/");
        let rel_path = Path::new(&normalized);
        if rel_path.is_absolute() {
            return Err(AppError::invalid("禁止绝对路径"));
        }
        for comp in rel_path.components() {
            match comp {
                Component::RootDir | Component::Prefix(_) => {
                    return Err(AppError::invalid("禁止根/盘符路径"));
                }
                Component::ParentDir => {
                    return Err(AppError::invalid("禁止路径穿越 (..)"));
                }
                Component::CurDir => continue,
                Component::Normal(part) => {
                    // N6：Windows 会静默剥离组件末尾的空格/点（".. " 等价于 ".."），
                    // 且冒号可触发 NTFS 备用数据流（file.txt:stream）或盘符歧义；
                    // 纯词法 starts_with 检查无法识别这些等价形式，必须在组件层直接拒绝。
                    let name = part.to_string_lossy();
                    if name.ends_with(' ') || name.ends_with('.') {
                        return Err(AppError::invalid("路径组件不得以空格或点结尾"));
                    }
                    if name.contains(':') {
                        return Err(AppError::invalid("路径组件不得包含冒号"));
                    }
                    // 补充 Windows 文件名校验：非法字符与控制字符、保留设备名（CON/NUL/COM1…）
                    // 都会被 Win32 设备命名空间解释为设备而不是普通文件，需在拼接前拒绝。
                    if name
                        .chars()
                        .any(|c| (c as u32) < 0x20 || matches!(c, '<' | '>' | '"' | '|' | '?' | '*'))
                    {
                        return Err(AppError::invalid("路径组件包含非法字符"));
                    }
                    let stem = name
                        .split('.')
                        .next()
                        .unwrap_or("")
                        .trim_end_matches(' ')
                        .to_ascii_uppercase();
                    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
                        || (stem.len() == 4
                            && (stem.starts_with("COM") || stem.starts_with("LPT"))
                            && stem.as_bytes()[3].is_ascii_digit()
                            && stem.as_bytes()[3] != b'0');
                    if reserved {
                        return Err(AppError::invalid("路径组件不得使用 Windows 保留设备名"));
                    }
                }
            }
        }
        let joined = base.join(rel_path);
        let base_abs = absolutize(base);
        let joined_abs = absolutize(&joined);
        if !joined_abs.starts_with(&base_abs) {
            return Err(AppError::invalid("路径越界"));
        }
        Ok(joined)
    }
}

/// 工具在平台上的可执行文件名（等价 app.py:920 的 exe_name）。
fn tool_file_name(tool: &str) -> String {
    if cfg!(windows) && !tool.to_ascii_lowercase().ends_with(".exe") {
        format!("{}.exe", tool)
    } else {
        tool.to_string()
    }
}

/// 在给定 PATH 中查找可执行文件并返回绝对路径（不启动子进程）。
fn find_in_path(path_value: Option<&std::ffi::OsStr>, name: &str) -> Option<PathBuf> {
    let raw = path_value?;
    for dir in std::env::split_paths(raw) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// 统一工具解析：exe 同级 `ffmpeg/` 目录优先，找不到再回落 PATH。
/// 与原 Python `find_tool`（app.py:919-930）语义一致；PATH 可注入便于单测。
pub fn resolve_tool_in_paths(
    paths: &AppPaths,
    tool: &str,
    path_value: Option<&std::ffi::OsStr>,
) -> Option<PathBuf> {
    let name = tool_file_name(tool);
    let local = paths.ffmpeg_dir.join(&name);
    if local.is_file() {
        return Some(local);
    }
    find_in_path(path_value, &name)
}

/// P-9-2: cache PATH-resolved tool locations so high-frequency preview preflight does not
/// re-stat every PATH directory on each keystroke. Bundled `<root>/ffmpeg` still wins and is
/// checked first; a cached hit is revalidated with `is_file()` so uninstalled tools self-heal.
fn tool_path_cache() -> &'static Mutex<HashMap<String, PathBuf>> {
    static CACHE: OnceLock<Mutex<HashMap<String, PathBuf>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 使用当前进程 PATH 解析工具（所有业务模块的入口）。
pub fn resolve_tool(paths: &AppPaths, tool: &str) -> Option<PathBuf> {
    let name = tool_file_name(tool);
    let local = paths.ffmpeg_dir.join(&name);
    if local.is_file() {
        return Some(local);
    }
    if let Ok(cache) = tool_path_cache().lock() {
        if let Some(hit) = cache.get(&name) {
            if hit.is_file() {
                return Some(hit.clone());
            }
        }
    }
    let found = find_in_path(std::env::var_os("PATH").as_deref(), &name);
    if let Some(found_path) = &found {
        if let Ok(mut cache) = tool_path_cache().lock() {
            cache.insert(name, found_path.clone());
        }
    }
    found
}

/// 解析 ffmpeg：exe 同级 `ffmpeg/ffmpeg.exe` 优先，回落 PATH。
pub fn resolve_ffmpeg(paths: &AppPaths) -> Option<PathBuf> {
    resolve_tool(paths, "ffmpeg")
}

/// 解析 ffprobe：exe 同级 `ffmpeg/ffprobe.exe` 优先，回落 PATH。
pub fn resolve_ffprobe(paths: &AppPaths) -> Option<PathBuf> {
    resolve_tool(paths, "ffprobe")
}

/// 引擎解析：只认 exe 同级 `tela/bin/tela.exe`，绝不回落 PATH（避免误用别的 tela.exe）。
pub fn resolve_tela_exe(paths: &AppPaths) -> AppResult<PathBuf> {
    if paths.tela_exe.is_file() {
        Ok(paths.tela_exe.clone())
    } else {
        Err(AppError::engine_not_found(format!(
            "请将 tela.exe 放到 exe 同级 tela/bin/ 目录（{}）后重试",
            paths.tela_exe.display()
        )))
    }
}

/// v0.5.26 配置文件改名迁移：`studio_config.json` → `TelaStudio.conf`（文件内容仍为 JSON）。
/// 仅在「新文件不存在且旧文件存在」时执行一次；优先同目录原子 rename，失败则原子复制后删除旧文件。
/// 新文件已存在时保持新文件优先且不改动旧文件；迁移失败时保留旧文件供启动兜底读取。
pub fn migrate_legacy_config(paths: &AppPaths) -> bool {
    let new_path = &paths.config_file;
    let legacy = paths.legacy_config_file();
    if new_path.exists() || !legacy.is_file() {
        return false;
    }
    if fs::rename(&legacy, new_path).is_ok() {
        return true;
    }
    // rename 失败（被占用/权限/跨卷）时先原子落盘新文件，再清理旧文件，避免半成品或丢配置。
    if let Ok(bytes) = fs::read(&legacy) {
        if crate::fsutil::atomic_write(new_path, &bytes).is_ok() {
            let _ = fs::remove_file(&legacy);
            return true;
        }
    }
    false
}

/// v0.5.26 目录布局迁移（build 2612221249+）：
/// 旧版把引擎顶层文件（`bin/lib/assets/presets/include/LICENSE` 等）直接解压在 exe 根目录、
/// FFmpeg 也放在根目录 `bin/`。新布局要求引擎位于 `<root>/tela/`、FFmpeg 位于 `<root>/ffmpeg/`。
/// 仅在「新 `tela/bin/tela.exe` 不存在且旧 `bin/tela.exe` 存在」时执行一次：
/// - 根目录引擎顶层条目 → `tela/`（目标已存在则跳过，不覆盖）
/// - 旧 `bin/` 中 ffmpeg/ffprobe/ffplay → `ffmpeg/`；其余（tela.exe、DLL、CUDA 运行库）→ `tela/bin/`
/// - `models/`、`outputs/`、`locales/`、`TelaStudio.conf`（及旧 `studio_config.json`）保持原位不动
/// 迁移尽力而为（失败保留原文件，不 panic）；返回成功移动的条目数。
pub fn migrate_legacy_layout(paths: &AppPaths) -> usize {
    let legacy_exe = paths.root.join("bin").join(
        paths
            .tela_exe
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("tela.exe"),
    );
    if paths.tela_exe.is_file() || !legacy_exe.is_file() {
        return 0;
    }
    let root = &paths.root;
    let legacy_bin = root.join("bin");
    let mut moved = 0usize;
    let move_if_absent = |src: &Path, dst: &Path| -> bool {
        if !src.exists() || dst.exists() {
            return false;
        }
        if let Some(parent) = dst.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        std::fs::rename(src, dst).is_ok()
    };

    // 1) 根目录下的引擎顶层条目 → tela/
    for name in [
        "lib",
        "assets",
        "presets",
        "include",
        "LICENSE",
        "licenses",
        "THIRD_PARTY_NOTICES.txt",
    ] {
        if move_if_absent(&root.join(name), &paths.engine_dir.join(name)) {
            moved += 1;
        }
    }
    // 2) 旧 bin/ 内容分流：FFmpeg 组件 → ffmpeg/，引擎与运行库 → tela/bin/
    if let Ok(read_dir) = std::fs::read_dir(&legacy_bin) {
        for entry in read_dir.flatten() {
            let src = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();
            let lower = name.to_ascii_lowercase();
            let dst = if lower == "ffmpeg.exe" || lower == "ffprobe.exe" || lower == "ffplay.exe" {
                paths.ffmpeg_dir.join(&name)
            } else if lower == "ffmpeg_dl.part" || lower.ends_with(".new") {
                continue;
            } else {
                paths.tela_bin_dir.join(&name)
            };
            if move_if_absent(&src, &dst) {
                moved += 1;
            }
        }
    }
    // 旧 bin/ 已空则删除，保持根目录整洁。
    if let Ok(mut rd) = std::fs::read_dir(&legacy_bin) {
        if rd.next().is_none() {
            let _ = std::fs::remove_dir(&legacy_bin);
        }
    }
    moved
}

/// 展开 `%VAR%` / `${VAR}` 形式的环境变量（REG_EXPAND_SZ 的 PATH 常见形态）。
fn expand_env_vars(input: &str) -> String {
    let mut value = input.to_string();
    for _ in 0..8 {
        let chars: Vec<char> = value.chars().collect();
        let mut out = String::with_capacity(value.len());
        let mut i = 0;
        let mut changed = false;
        while i < chars.len() {
            let mut matched = None;
            if chars[i] == '%' {
                if let Some(offset) = chars[i + 1..].iter().position(|c| *c == '%') {
                    let name: String = chars[i + 1..i + 1 + offset].iter().collect();
                    if !name.is_empty() {
                        matched = Some((name, i + offset + 2));
                    }
                }
            } else if chars[i] == '$' && chars.get(i + 1) == Some(&'{') {
                if let Some(offset) = chars[i + 2..].iter().position(|c| *c == '}') {
                    let name: String = chars[i + 2..i + 2 + offset].iter().collect();
                    if !name.is_empty() {
                        matched = Some((name, i + offset + 3));
                    }
                }
            }
            if let Some((name, next)) = matched {
                if let Ok(expanded) = std::env::var(&name) {
                    out.push_str(&expanded);
                    i = next;
                    changed = true;
                    continue;
                }
            }
            out.push(chars[i]);
            i += 1;
        }
        value = out;
        if !changed {
            break;
        }
    }
    value
}

/// 去除 Windows `std::fs::canonicalize` 返回的 verbatim 前缀（`\\?\` / `\\?\UNC\`）。
/// canonicalize 结果只用于安全边界判断，不应直接传给 CLI、协议 URL、资源管理器或 UI 展示。
pub fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{}", rest));
    }
    if let Some(rest) = raw.strip_prefix(r"\\?\") {
        return PathBuf::from(rest);
    }
    path.to_path_buf()
}

/// canonicalize 并剥离 Windows verbatim 前缀，得到可安全传给外部进程/URL/UI 的规范绝对路径。
pub fn canonicalize_normalized(path: &Path) -> std::io::Result<PathBuf> {
    std::fs::canonicalize(path).map(|p| strip_verbatim_prefix(&p))
}

/// PATH 条目比较键：展开变量、统一斜杠、去尾分隔符并忽略大小写。
/// 与 `write_user_path` 实际写入的 bin 目录字符串规范化对齐，避免
/// `C:\...\bin` / `c:/.../bin/` / `%VAR%\bin` 被误判为不同目录。
pub fn path_key(path: &Path) -> String {
    let raw = strip_verbatim_prefix(path).to_string_lossy().into_owned();
    let expanded = expand_env_vars(&raw);
    let unified = expanded.replace('/', "\\");
    unified.trim_end_matches('\\').trim().to_ascii_lowercase()
}

/// 判断 `path` 是否位于 `dir` 之内（含 dir 本身，大小写不敏感、处理相对段）。
pub fn is_within_dir(path: &Path, dir: &Path) -> bool {
    let p = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let d = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    let pk = path_key(&p);
    let dk = path_key(&d);
    if pk.is_empty() || dk.is_empty() {
        return false;
    }
    if pk == dk {
        return true;
    }
    // path_key 统一为反斜杠；用分隔符边界避免 C:\data 匹配 C:\database。
    let prefix = if dk.ends_with('\\') { dk } else { format!("{}\\", dk) };
    pk.starts_with(&prefix)
}

fn is_dir_in_raw_path(dir: &Path, raw_path: &OsStr) -> bool {
    let key = path_key(dir);
    if key.is_empty() {
        return false;
    }
    std::env::split_paths(raw_path).any(|entry| path_key(&entry) == key)
}

/// 判断目录是否在 PATH 中（status 的 ffmpeg_in_path 字段）。
pub fn is_dir_in_path(dir: &Path) -> bool {
    let Some(raw) = std::env::var_os("PATH") else {
        return false;
    };
    is_dir_in_raw_path(dir, &raw)
}

/// 将路径规整为绝对形式（不要求路径存在）。
fn absolutize(p: &Path) -> PathBuf {
    if p.is_absolute() {
        normalize_components(p)
    } else {
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        normalize_components(&cwd.join(p))
    }
}

/// 纯词法消除 `.` 与 `..`，避免依赖文件系统。
fn normalize_components(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in p.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_join_accepts_normal() {
        let base = Path::new("C:/tela/outputs");
        let p = AppPaths::safe_join(base, "uploads/a.png").unwrap();
        assert!(p.to_string_lossy().ends_with("uploads/a.png"));
    }

    #[test]
    fn safe_join_rejects_traversal() {
        let base = Path::new("C:/tela/outputs");
        assert!(AppPaths::safe_join(base, "../secret.txt").is_err());
        assert!(AppPaths::safe_join(base, "a/../../secret").is_err());
        assert!(AppPaths::safe_join(base, "/etc/passwd").is_err());
        assert!(AppPaths::safe_join(base, "C:\\Windows\\system.ini").is_err());
    }

    #[test]
    fn safe_join_rejects_windows_trailing_space_dot_and_colon_components() {
        let base = Path::new("C:/tela/outputs");
        // N6：Win32 路径规范化会去掉组件末尾空格/点，".. " 等价于父目录。
        assert!(AppPaths::safe_join(base, "sub/.. /secret.txt").is_err(), "尾随空格组件必须拒绝");
        assert!(AppPaths::safe_join(base, "sub/.../secret.txt").is_err(), "尾随点组件必须拒绝");
        assert!(AppPaths::safe_join(base, r"sub\.. \secret.txt").is_err(), "反斜杠变体同样拒绝");
        assert!(AppPaths::safe_join(base, "dir /file.png").is_err());
        assert!(AppPaths::safe_join(base, "file.png:ads").is_err(), "冒号/NTFS ADS 必须拒绝");
        // 正常名称（含前导点隐藏文件、普通空格）不受影响。
        assert!(AppPaths::safe_join(base, ".hidden/file.png").is_ok());
        assert!(AppPaths::safe_join(base, "my folder/file.png").is_ok());
        assert!(AppPaths::safe_join(base, "v1.2/file.png").is_ok());
    }

    #[test]
    fn safe_join_rejects_windows_reserved_devices_and_illegal_chars() {
        let base = Path::new("C:/tela/outputs");
        for bad in ["CON", "sub/nul.txt", "com1/file.png", "LPT9.mp4", "bad?.png", "a*b.txt", "x|y.png", "quote\".png", "ctrl\x01.png"] {
            assert!(AppPaths::safe_join(base, bad).is_err(), "must reject: {}", bad);
        }
        for ok in ["console.png", "com10.txt", "lpt0.png", "aux-name/image.png", "sub/COM0"] {
            assert!(AppPaths::safe_join(base, ok).is_ok(), "must allow: {}", ok);
        }
    }

    #[test]
    fn strip_verbatim_prefix_normalizes_windows_canonical_paths() {
        assert_eq!(
            strip_verbatim_prefix(Path::new(r"\\?\D:\project\作品\a.png")),
            PathBuf::from(r"D:\project\作品\a.png")
        );
        assert_eq!(
            strip_verbatim_prefix(Path::new(r"\\?\UNC\server\share\dir\a.mp4")),
            PathBuf::from(r"\\server\share\dir\a.mp4")
        );
        assert_eq!(
            strip_verbatim_prefix(Path::new(r"D:\project\outputs")),
            PathBuf::from(r"D:\project\outputs")
        );
        // path_key 对 verbatim 与非 verbatim 同一路径给出一致键。
        assert_eq!(
            path_key(Path::new(r"\\?\D:\project\Outputs")),
            path_key(Path::new(r"D:\project\outputs"))
        );
    }

    /// 构造隔离的临时根目录，避免测试间争用环境变量或文件路径。
    fn temp_root(tag: &str) -> std::path::PathBuf {
        use std::time::{SystemTime, UNIX_EPOCH};
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "tela_resolve_{}_{}_{}",
            tag,
            std::process::id(),
            nanos
        ));
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn resolve_prefers_exe_side_tela_and_ffmpeg_dirs() {
        use std::fs;
        let root = temp_root("bin_first");
        let engine_bin = root.join("tela").join("bin");
        let ffmpeg_dir = root.join("ffmpeg");
        let sys = root.join("system_path");
        fs::create_dir_all(&engine_bin).unwrap();
        fs::create_dir_all(&ffmpeg_dir).unwrap();
        fs::create_dir_all(&sys).unwrap();
        for tool in ["ffmpeg", "ffprobe"] {
            let name = tool_file_name(tool);
            fs::write(ffmpeg_dir.join(&name), b"local").unwrap();
            fs::write(sys.join(&name), b"system").unwrap();
        }
        fs::write(engine_bin.join("tela.exe"), b"engine").unwrap();

        let paths = AppPaths::from_root(root.clone());
        assert_eq!(paths.engine_dir, root.join("tela"));
        assert_eq!(paths.tela_bin_dir, engine_bin);
        assert_eq!(paths.ffmpeg_dir, ffmpeg_dir);
        let sys_str = sys.to_string_lossy().to_string();
        let path_value = Some(std::ffi::OsStr::new(sys_str.as_str()));
        assert_eq!(
            resolve_tool_in_paths(&paths, "ffmpeg", path_value),
            Some(ffmpeg_dir.join(tool_file_name("ffmpeg")))
        );
        assert_eq!(
            resolve_tool_in_paths(&paths, "ffprobe", path_value),
            Some(ffmpeg_dir.join(tool_file_name("ffprobe")))
        );
        assert_eq!(resolve_tela_exe(&paths).unwrap(), engine_bin.join("tela.exe"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn resolve_falls_back_to_path_only() {
        use std::fs;
        let root = temp_root("path_only");
        let ffmpeg_dir = root.join("ffmpeg");
        let sys = root.join("system_path");
        fs::create_dir_all(&ffmpeg_dir).unwrap();
        fs::create_dir_all(&sys).unwrap();
        for tool in ["ffmpeg", "ffprobe"] {
            fs::write(sys.join(tool_file_name(tool)), b"system").unwrap();
        }
        let paths = AppPaths::from_root(root.clone());
        let sys_str = sys.to_string_lossy().to_string();
        let path_value = Some(std::ffi::OsStr::new(sys_str.as_str()));
        assert_eq!(
            resolve_ffmpeg_from_test(&paths, path_value),
            Some(sys.join(tool_file_name("ffmpeg")))
        );
        assert_eq!(
            resolve_ffprobe_from_test(&paths, path_value),
            Some(sys.join(tool_file_name("ffprobe")))
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn resolve_none_reports_actionable_engine_error() {
        use std::fs;
        let root = temp_root("missing");
        fs::create_dir_all(root.join("tela").join("bin")).unwrap();
        let paths = AppPaths::from_root(root.clone());
        assert_eq!(resolve_ffmpeg_from_test(&paths, None), None);
        assert_eq!(resolve_ffprobe_from_test(&paths, None), None);
        let err = resolve_tela_exe(&paths).unwrap_err();
        assert_eq!(err.code(), 1011);
        assert!(err.detail().contains("tela/bin/"));
        let _ = fs::remove_dir_all(&root);
    }

    fn resolve_ffmpeg_from_test(
        paths: &AppPaths,
        path_value: Option<&std::ffi::OsStr>,
    ) -> Option<std::path::PathBuf> {
        resolve_tool_in_paths(paths, "ffmpeg", path_value)
    }

    fn resolve_ffprobe_from_test(
        paths: &AppPaths,
        path_value: Option<&std::ffi::OsStr>,
    ) -> Option<std::path::PathBuf> {
        resolve_tool_in_paths(paths, "ffprobe", path_value)
    }

    #[test]
    fn migrate_legacy_layout_moves_engine_and_ffmpeg_once() {
        use std::fs;
        let root = temp_root("migrate_layout");
        let legacy_bin = root.join("bin");
        fs::create_dir_all(&legacy_bin).unwrap();
        fs::create_dir_all(root.join("lib")).unwrap();
        fs::create_dir_all(root.join("assets")).unwrap();
        fs::create_dir_all(root.join("presets")).unwrap();
        fs::create_dir_all(root.join("models")).unwrap();
        fs::create_dir_all(root.join("outputs")).unwrap();
        fs::write(legacy_bin.join("tela.exe"), b"engine").unwrap();
        fs::write(legacy_bin.join("tela.dll"), b"dll").unwrap();
        fs::write(legacy_bin.join("cudart64_13.dll"), b"cuda").unwrap();
        fs::write(legacy_bin.join("ffmpeg.exe"), b"ffmpeg").unwrap();
        fs::write(legacy_bin.join("ffprobe.exe"), b"ffprobe").unwrap();
        fs::write(root.join("lib/tela.lib"), b"lib").unwrap();
        fs::write(root.join("assets/a.txt"), b"asset").unwrap();
        fs::write(root.join("presets/p.txt"), b"preset").unwrap();
        fs::write(root.join("LICENSE"), b"license").unwrap();
        fs::write(root.join("models/keep.bin"), b"model").unwrap();
        fs::write(root.join("outputs/keep.mp4"), b"out").unwrap();
        fs::write(root.join("studio_config.json"), b"{}").unwrap();
        fs::write(root.join("TelaStudio.conf"), b"{\"keep\":true}").unwrap();

        let paths = AppPaths::from_root(root.clone());
        assert_eq!(paths.config_file.file_name().unwrap(), "TelaStudio.conf");
        assert!(!paths.config_file.to_string_lossy().ends_with(".json"));
        let moved = migrate_legacy_layout(&paths);
        assert_eq!(moved, 9, "应迁移 4 个根目录引擎条目 + 5 个 bin 文件");
        assert_eq!(fs::read(root.join("tela/bin/tela.exe")).unwrap(), b"engine");
        assert_eq!(fs::read(root.join("tela/bin/tela.dll")).unwrap(), b"dll");
        assert_eq!(fs::read(root.join("tela/bin/cudart64_13.dll")).unwrap(), b"cuda");
        assert_eq!(fs::read(root.join("tela/lib/tela.lib")).unwrap(), b"lib");
        assert_eq!(fs::read(root.join("tela/assets/a.txt")).unwrap(), b"asset");
        assert_eq!(fs::read(root.join("tela/presets/p.txt")).unwrap(), b"preset");
        assert_eq!(fs::read(root.join("tela/LICENSE")).unwrap(), b"license");
        assert_eq!(fs::read(root.join("ffmpeg/ffmpeg.exe")).unwrap(), b"ffmpeg");
        assert_eq!(fs::read(root.join("ffmpeg/ffprobe.exe")).unwrap(), b"ffprobe");
        assert!(!legacy_bin.exists(), "旧 bin/ 迁移后应清理");
        assert!(root.join("models/keep.bin").is_file());
        assert!(root.join("outputs/keep.mp4").is_file());
        assert!(root.join("studio_config.json").is_file(), "布局迁移不应触碰旧配置文件名");
        assert_eq!(fs::read(root.join("TelaStudio.conf")).unwrap(), b"{\"keep\":true}");
        assert_eq!(migrate_legacy_layout(&paths), 0, "迁移应幂等");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn migrate_legacy_config_renames_json_to_conf_atomically_and_preserves_content() {
        let root = temp_root("migrate_cfg");
        fs::create_dir_all(&root).unwrap();
        let old_path = root.join("studio_config.json");
        let raw = br#"{"gpu_device":2,"llm_api_key":"sk-keep","future_key":{"keep":true}}"#;
        fs::write(&old_path, raw).unwrap();

        let paths = AppPaths::from_root(root.clone());
        assert!(migrate_legacy_config(&paths), "旧配置存在且新配置不存在时应迁移");
        assert_eq!(paths.config_file, root.join("TelaStudio.conf"));
        assert!(!old_path.exists(), "迁移成功后旧 studio_config.json 应被移走");
        assert_eq!(fs::read(&paths.config_file).unwrap(), raw, "迁移必须逐字节保留内容");
        assert!(!migrate_legacy_config(&paths), "已迁移后应幂等");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn migrate_legacy_config_prefers_existing_conf_and_keeps_legacy_when_both_exist() {
        let root = temp_root("migrate_cfg_both");
        fs::create_dir_all(&root).unwrap();
        let old_path = root.join("studio_config.json");
        let new_path = root.join("TelaStudio.conf");
        fs::write(&old_path, br#"{"gpu_device":1}"#).unwrap();
        fs::write(&new_path, br#"{"gpu_device":7}"#).unwrap();

        let paths = AppPaths::from_root(root.clone());
        assert!(!migrate_legacy_config(&paths), "新配置已存在时不得覆盖");
        assert_eq!(fs::read(&new_path).unwrap(), br#"{"gpu_device":7}"#);
        assert_eq!(fs::read(&old_path).unwrap(), br#"{"gpu_device":1}"#, "旧文件保持原样供人工回退");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn path_key_normalizes_case_slashes_and_trailing_separator() {
        let a = path_key(Path::new(r"C:\Tela\Studio\bin"));
        let b = path_key(Path::new("c:/Tela/Studio/bin/"));
        assert_eq!(a, b);
        assert_eq!(a, r"c:\tela\studio\bin");
    }

    #[test]
    fn is_dir_in_raw_path_handles_mixed_separators_and_trailing_slash() {
        let raw = std::ffi::OsString::from(r"C:\Windows;C:/Tela/Studio/bin\;D:\other");
        assert!(is_dir_in_raw_path(Path::new(r"c:\tela\studio\bin"), &raw));
        assert!(!is_dir_in_raw_path(Path::new(r"C:\Tela\Studio\bin2"), &raw));
    }

    #[test]
    fn is_dir_in_raw_path_expands_percent_variables() {
        std::env::set_var("TELA_TEST_BIN_DIR", r"C:\Tela\FromVar");
        let raw = std::ffi::OsString::from(r"%TELA_TEST_BIN_DIR%;D:\other");
        assert!(is_dir_in_raw_path(Path::new(r"c:\TELA\fromvar\"), &raw));
        std::env::remove_var("TELA_TEST_BIN_DIR");
    }
}
