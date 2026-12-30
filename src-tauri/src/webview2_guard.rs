//! WebView2 Runtime 启动守卫（单文件 exe 关键路径）。
//!
//! Tauri 依赖系统 WebView2 Runtime 渲染 WebView；若目标机器未安装，WebView 窗口
//! 根本无法创建，因此**不能**用应用自身的 HTML 界面提示。本模块在
//! `tauri::Builder` 初始化**之前**运行：
//!   1. 通过注册表检测 WebView2 Runtime（官方 `pv` 值）；
//!   2. 缺失时用 Win32 原生 `MessageBoxW` 弹窗，提供
//!      「立即安装 / 打开官网 / 退出」三选项；
//!   3. 「立即安装」下载官方 bootstrapper 到临时目录，以 `runas` 启动安装器
//!      （触发 UAC，由用户确认），安装完需重启本程序。
//!
//! 仅使用 windows-sys 原生 API 与项目已引入的 reqwest，不新增需要外部 DLL 的依赖。

/// WebView2 Runtime 在 EdgeUpdate\Clients 下的官方 GUID。
const WEBVIEW2_CLIENT_GUID: &str = "{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}";

/// 官方 Evergreen Runtime 引导安装器直链（约 2MB，自动安装最新运行时）。
const BOOTSTRAPPER_URL: &str = "https://go.microsoft.com/fwlink/p/?LinkId=2124703";

/// WebView2 官方下载页（弹窗「打开官网」选项）。
const WEBVIEW2_HOME_URL: &str = "https://developer.microsoft.com/microsoft-edge/webview2/";

/// 下载到本地的临时文件名（位于系统临时目录，不打入 exe，可随时删除）。
const BOOTSTRAPPER_FILE: &str = "tela_webview2_bootstrap.exe";

/// 用户在缺失弹窗中的选择（纯数据，便于单测与分发）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MissingChoice {
    /// 立即下载并安装 WebView2 Runtime。
    Install,
    /// 打开 WebView2 官网手动下载。
    OpenWebsite,
    /// 取消并退出程序。
    Exit,
}

/// 将 `MessageBoxW` 返回值映射为「缺失弹窗」的用户选择。
///
/// Win32 固定值：`IDYES = 6`、`IDNO = 7`、`IDCANCEL = 2`；
/// 其它返回值（如窗口被强制关闭）一律视为退出，避免误装。
pub fn map_dialog_choice(choice: i32) -> MissingChoice {
    match choice {
        6 => MissingChoice::Install,
        7 => MissingChoice::OpenWebsite,
        _ => MissingChoice::Exit,
    }
}

/// 解析形如 `"132.0.2957.115"` 的四段版本号为 `[u64; 4]`。
///
/// - 少于 4 段时高位补 0（如 `"1.0"` → `[1, 0, 0, 0]`）；
/// - 超过 4 段时忽略第 5 段及以后；
/// - 任一段为空、含非 ASCII 数字字符或数值溢出时返回 `None`。
pub fn parse_version(pv: &str) -> Option<[u64; 4]> {
    let pv = pv.trim();
    if pv.is_empty() {
        return None;
    }
    let mut parts = [0u64; 4];
    for (idx, seg) in pv.split('.').take(4).enumerate() {
        let seg = seg.trim();
        if seg.is_empty() || !seg.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        parts[idx] = seg.parse::<u64>().ok()?;
    }
    Some(parts)
}

/// 判断 `pv` 字符串是否代表一个**可用**的 WebView2 版本（严格大于 `0.0.0.0`）。
///
/// 按四段数字逐段比较，绝不做字符串字典序比较（否则 `"10.x"` 会小于 `"9.x"`）。
pub fn is_usable_version(pv: &str) -> bool {
    match parse_version(pv) {
        Some(version) => version > [0, 0, 0, 0],
        None => false,
    }
}

/// 将 UTF-8 字符串转为 Win32 API 需要的 NUL 结尾 UTF-16 缓冲区。
#[cfg(windows)]
fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 从指定注册表根键读取给定子键下的 `pv` (REG_SZ) 值。
///
/// 分两次调用 `RegQueryValueExW`：第一次取类型/字节长度，第二次读取数据。
/// 任何一步失败、类型非 REG_SZ、值为空都返回 `None`（即「未安装」）。
#[cfg(windows)]
fn read_pv_from(
    root: windows_sys::Win32::System::Registry::HKEY,
    subkey: &str,
) -> Option<String> {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, KEY_READ, REG_SZ,
    };

    let subkey_w = to_wide(subkey);
    let value_w = to_wide("pv");
    let mut handle: HKEY = 0;
    let opened = unsafe { RegOpenKeyExW(root, subkey_w.as_ptr(), 0, KEY_READ, &mut handle) };
    if opened != 0 {
        return None;
    }

    let mut value_type = 0u32;
    let mut byte_len = 0u32;
    let queried = unsafe {
        RegQueryValueExW(
            handle,
            value_w.as_ptr(),
            std::ptr::null(),
            &mut value_type,
            std::ptr::null_mut(),
            &mut byte_len,
        )
    };
    if queried != 0 || value_type != REG_SZ || byte_len == 0 {
        unsafe { RegCloseKey(handle) };
        return None;
    }

    // byte_len 以字节计，UTF-16 每字符 2 字节；额外多分配一个 u16 容纳结尾 NUL。
    let mut buffer = vec![0u16; (byte_len as usize / 2) + 1];
    let mut actual_len = byte_len;
    let read = unsafe {
        RegQueryValueExW(
            handle,
            value_w.as_ptr(),
            std::ptr::null(),
            &mut value_type,
            buffer.as_mut_ptr() as *mut u8,
            &mut actual_len,
        )
    };
    unsafe { RegCloseKey(handle) };
    if read != 0 || value_type != REG_SZ {
        return None;
    }

    let units = (actual_len as usize / 2).min(buffer.len());
    Some(
        String::from_utf16_lossy(&buffer[..units])
            .trim_end_matches('\0')
            .trim()
            .to_string(),
    )
}

/// 按官方路径检测 WebView2 Runtime 是否已安装且版本可用。
///
/// 依次检查：
///   - `HKLM\SOFTWARE\Microsoft\EdgeUpdate\Clients\{GUID}`
///   - `HKLM\SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{GUID}`
///   - `HKCU\SOFTWARE\Microsoft\EdgeUpdate\Clients\{GUID}`
/// 任一处 `pv` 解析后大于 `0.0.0.0` 即视为已安装。
#[cfg(windows)]
pub fn is_webview2_installed() -> bool {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};

    let clients_subkey = format!(
        r"SOFTWARE\Microsoft\EdgeUpdate\Clients\{}",
        WEBVIEW2_CLIENT_GUID
    );
    let wow64_subkey = format!(
        r"SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{}",
        WEBVIEW2_CLIENT_GUID
    );

    for (root, subkey) in [
        (HKEY_LOCAL_MACHINE, clients_subkey.as_str()),
        (HKEY_LOCAL_MACHINE, wow64_subkey.as_str()),
        (HKEY_CURRENT_USER, clients_subkey.as_str()),
    ] {
        if let Some(pv) = read_pv_from(root, subkey) {
            if is_usable_version(&pv) {
                return true;
            }
        }
    }
    false
}

/// 非 Windows 平台无 WebView2 概念：跳过检测，直接放行。
#[cfg(not(windows))]
pub fn is_webview2_installed() -> bool {
    true
}

/// 启动守卫：**必须**在 `tauri::Builder` 初始化之前调用。
///
/// 返回 `true` 表示可继续执行 Tauri 初始化；返回 `false` 表示缺失场景已处理，
/// 调用方应立即退出程序（避免 Tauri 在无 WebView2 时创建窗口失败）。
pub fn ensure_webview2() -> bool {
    if is_webview2_installed() {
        return true;
    }
    #[cfg(windows)]
    handle_missing_webview2();
    false
}

/// 缺失 WebView2 时弹出原生三按钮对话框并分发处理。
#[cfg(windows)]
fn handle_missing_webview2() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        MessageBoxW, MB_DEFBUTTON1, MB_ICONWARNING, MB_SETFOREGROUND, MB_TOPMOST, MB_YESNOCANCEL,
    };

    const CAPTION: &str = "Tela Studio - 缺少 WebView2 运行时";
    const MESSAGE: &str = concat!(
        "未检测到 Microsoft WebView2 Runtime，Tela Studio 无法启动。\n",
        "（本程序依赖系统 WebView2 渲染界面，缺失时无法进入主界面。）\n\n",
        "请选择：\n",
        "  [是 / Yes]          立即下载并安装 WebView2（推荐；安装后请重新打开本程序）\n",
        "  [否 / No]           打开 WebView2 官网手动下载\n",
        "  [取消 / Cancel]     退出程序\n\n",
        "English: Microsoft WebView2 Runtime was not found and is required to run ",
        "Tela Studio.\nYes = install now (recommended), No = open official download ",
        "page, Cancel = exit."
    );

    let text_w = to_wide(MESSAGE);
    let caption_w = to_wide(CAPTION);
    // MB_TOPMOST | MB_SETFOREGROUND 保证弹窗不被其它窗口遮挡；默认按钮为「是」。
    let flags = MB_YESNOCANCEL | MB_ICONWARNING | MB_TOPMOST | MB_SETFOREGROUND | MB_DEFBUTTON1;
    let choice = unsafe { MessageBoxW(0, text_w.as_ptr(), caption_w.as_ptr(), flags) };

    match map_dialog_choice(choice) {
        MissingChoice::Install => install_flow(),
        MissingChoice::OpenWebsite => {
            open_website();
            show_info(
                concat!(
                    "已打开 WebView2 官网。请在浏览器中下载并安装运行时，\n",
                    "然后重新打开 Tela Studio。\n\n",
                    "官网 / URL:\n",
                    "https://developer.microsoft.com/microsoft-edge/webview2/\n\n",
                    "The official download page has been opened. Install the runtime ",
                    "and then restart Tela Studio."
                ),
                CAPTION,
            );
        }
        MissingChoice::Exit => {}
    }
}

/// 「立即安装」流程：提示 → 下载 → 以管理员权限启动安装器 → 提示重启。
#[cfg(windows)]
fn install_flow() {
    const CAPTION: &str = "Tela Studio - 安装 WebView2";
    show_info(
        concat!(
            "即将下载 WebView2 安装程序（约 2MB）。\n",
            "点击「确定」开始下载，期间请稍候……\n\n",
            "Downloading the WebView2 installer (~2MB). Click OK to start; please wait."
        ),
        CAPTION,
    );

    match download_bootstrapper() {
        Ok(path) => {
            if launch_installer(&path) {
                show_info(
                    concat!(
                        "已启动 WebView2 安装程序（可能弹出系统 UAC 提示，请确认）。\n",
                        "安装完成后，请重新打开 Tela Studio。\n\n",
                        "Installer launched. Please restart Tela Studio after the ",
                        "installation completes."
                    ),
                    CAPTION,
                );
            } else {
                show_download_failed(CAPTION);
            }
        }
        Err(_) => show_download_failed(CAPTION),
    }
}

/// 下载失败或安装器启动失败时的兜底提示（给出官网 URL 并尝试打开官网）。
#[cfg(windows)]
fn show_download_failed(caption: &str) {
    show_info(
        concat!(
            "自动下载或启动安装程序失败。请手动访问官网下载并安装 WebView2 Runtime，\n",
            "然后重新打开 Tela Studio。\n\n",
            "官网 / URL:\n",
            "https://developer.microsoft.com/microsoft-edge/webview2/\n\n",
            "Automatic download failed. Please install WebView2 Runtime manually ",
            "from the URL above."
        ),
        caption,
    );
    open_website();
}

/// 显示一个置顶的原生提示框（MB_OK），用于状态反馈。
#[cfg(windows)]
fn show_info(message: &str, caption: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        MessageBoxW, MB_ICONWARNING, MB_OK, MB_SETFOREGROUND, MB_TOPMOST,
    };
    let text_w = to_wide(message);
    let caption_w = to_wide(caption);
    unsafe {
        MessageBoxW(
            0,
            text_w.as_ptr(),
            caption_w.as_ptr(),
            MB_OK | MB_ICONWARNING | MB_TOPMOST | MB_SETFOREGROUND,
        );
    }
}

/// 使用 reqwest 同步客户端下载 bootstrapper 到系统临时目录。
///
/// 此时 tokio runtime 尚未建立，故使用 `reqwest::blocking`（内部自带最小 runtime）。
#[cfg(windows)]
fn download_bootstrapper() -> Result<std::path::PathBuf, String> {
    use std::time::Duration;

    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(120))
        .build()
        .map_err(|e| format!("构建 HTTP 客户端失败: {e}"))?;
    let bytes = client
        .get(BOOTSTRAPPER_URL)
        .send()
        .map_err(|e| format!("网络请求失败: {e}"))?
        .error_for_status()
        .map_err(|e| format!("HTTP 状态错误: {e}"))?
        .bytes()
        .map_err(|e| format!("读取下载内容失败: {e}"))?;
    if bytes.is_empty() {
        return Err("下载内容为空".to_string());
    }

    let target = std::env::temp_dir().join(BOOTSTRAPPER_FILE);
    std::fs::write(&target, &bytes).map_err(|e| format!("写入临时文件失败: {e}"))?;
    Ok(target)
}

/// 以 `runas` 动词启动安装器（触发 UAC）。`ShellExecuteW` 返回值 > 32 表示成功。
#[cfg(windows)]
fn launch_installer(path: &std::path::Path) -> bool {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let Some(file_str) = path.to_str() else {
        return false;
    };
    let file_w = to_wide(file_str);
    let verb_w = to_wide("runas");
    let result = unsafe {
        ShellExecuteW(
            0,
            verb_w.as_ptr(),
            file_w.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    result > 32
}

/// 用系统默认浏览器打开 WebView2 官网。
#[cfg(windows)]
fn open_website() {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let verb_w = to_wide("open");
    let url_w = to_wide(WEBVIEW2_HOME_URL);
    unsafe {
        ShellExecuteW(
            0,
            verb_w.as_ptr(),
            url_w.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_version_handles_four_segments() {
        assert_eq!(parse_version("132.0.2957.115"), Some([132, 0, 2957, 115]));
        assert_eq!(parse_version(" 132.0.2957.115 "), Some([132, 0, 2957, 115]));
    }

    #[test]
    fn parse_version_pads_and_ignores_extra_segments() {
        assert_eq!(parse_version("1.0"), Some([1, 0, 0, 0]));
        assert_eq!(parse_version("132.0.2957.115.9"), Some([132, 0, 2957, 115]));
    }

    #[test]
    fn parse_version_rejects_invalid_input() {
        assert_eq!(parse_version(""), None);
        assert_eq!(parse_version("   "), None);
        assert_eq!(parse_version("132..115"), None);
        assert_eq!(parse_version("132.0.x.115"), None);
        assert_eq!(parse_version("132.0.-1.115"), None);
    }

    #[test]
    fn is_usable_version_treats_zero_and_garbage_as_not_installed() {
        assert!(!is_usable_version("0.0.0.0"));
        assert!(!is_usable_version(""));
        assert!(!is_usable_version("garbage"));
        assert!(!is_usable_version("0"));
    }

    #[test]
    fn is_usable_version_accepts_positive_versions() {
        assert!(is_usable_version("132.0.2957.115"));
        assert!(is_usable_version("0.0.0.1"));
        assert!(is_usable_version("1.0.0.0"));
        assert!(is_usable_version("100.0.0.0"));
        assert!(is_usable_version("132.0.2957"));
    }

    /// 版本必须按段数值比较，不能按字符串字典序（`"10"` 应大于 `"9"`）。
    #[test]
    fn version_compare_is_numeric_not_lexicographic() {
        assert!(
            parse_version("10.0.0.0").unwrap() > parse_version("9.999.999.999").unwrap()
        );
        assert!(
            parse_version("132.0.2957.115").unwrap() > parse_version("99.0.0.0").unwrap()
        );
        assert!(is_usable_version("10.0.0.0"));
    }

    #[test]
    fn map_dialog_choice_covers_three_outcomes_and_fallback() {
        assert_eq!(map_dialog_choice(6), MissingChoice::Install);
        assert_eq!(map_dialog_choice(7), MissingChoice::OpenWebsite);
        assert_eq!(map_dialog_choice(2), MissingChoice::Exit);
        assert_eq!(map_dialog_choice(0), MissingChoice::Exit);
        assert_eq!(map_dialog_choice(-1), MissingChoice::Exit);
    }

    /// 「缺注册表 → 未安装」：读取一个确定不存在的键，应返回 None。
    #[cfg(windows)]
    #[test]
    fn missing_registry_key_returns_none() {
        let subkey = r"SOFTWARE\TelaStudio\__definitely_missing_registry_key__";
        assert!(
            read_pv_from(
                windows_sys::Win32::System::Registry::HKEY_CURRENT_USER,
                subkey
            )
            .is_none()
        );
    }

    /// 真实注册表检测：本机通常已安装 WebView2。用 `cargo test --lib -- --nocapture`
    /// 可观察实际返回值；不断言具体值以保证跨机器可重复。
    #[test]
    fn real_registry_detection_is_callable() {
        let installed = is_webview2_installed();
        eprintln!("[webview2_guard] is_webview2_installed() = {installed}");
        let _ = installed;
    }
}
