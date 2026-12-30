// Tauri 2 入口：禁止控制台窗口（发行版），委托 lib::run() 组装窗口与命令。
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // 关键：必须在 Tauri 初始化之前检测 WebView2。缺 WebView2 时 WebView 窗口
    // 根本创建不出来，无法用应用自身 HTML 界面提示，故使用 Win32 原生弹窗。
    // 返回 false 表示缺失场景已处理（弹窗 + 下载/官网/退出），应立即结束进程。
    if !tela_studio_lib::webview2_guard::ensure_webview2() {
        return;
    }
    tela_studio_lib::run();
}
