//! 全局共享状态（类图 AppState）：Arc 持有 config/queue/probe_cache/hw_cache/mcp，
//! 事件总线与路径集合直接持有。业务模块为无状态函数 + 状态句柄。
//! P1/P2：新增 mcp: Arc<RwLock<McpState>>（N-03），供 MCP 服务与主窗口共享状态。

use crate::config::Config;
use crate::events::EventBus;
use crate::hw::HwCache;
use crate::paths::AppPaths;
use crate::queue::BatchQueueController;
use crate::source_probe::ProbeCache;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Instant;
use tokio::sync::oneshot;

/// MCP 服务运行状态（类图 McpState）。
/// - token_holder：每请求读取，rotate-token 原子替换后旧 token 立即失效（AC-F5）。
/// - shutdown_tx：主程序退出时触发 axum graceful_shutdown（AC-F7）。
#[derive(Debug)]
pub struct McpState {
    pub running: bool,
    /// 服务代际：每次 start_service 递增；旧 serve 任务的清理仅在代际仍匹配时生效，
    /// 防止热切换后旧连接的优雅关闭任务覆盖或误关新服务。
    pub generation: u64,
    pub port: u16,
    pub token_holder: Arc<RwLock<String>>,
    pub shutdown_tx: Option<oneshot::Sender<()>>,
    pub lan_ips: Vec<String>,
    /// 记录防火墙规则是否已由本程序配置（供 status 回显）。
    pub firewall_enabled: bool,
}

impl Default for McpState {
    fn default() -> Self {
        McpState::new()
    }
}

impl McpState {
    /// 初始状态：未运行、默认端口、空 token、无 LAN IP。
    pub fn new() -> Self {
        McpState {
            running: false,
            generation: 0,
            port: 17890,
            token_holder: Arc::new(RwLock::new(String::new())),
            shutdown_tx: None,
            lan_ips: Vec::new(),
            firewall_enabled: false,
        }
    }

    /// 用配置值初始化 token holder 与端口（setup 阶段调用）。
    pub fn init_from_config(&mut self, port: u16, token: &str) {
        self.port = port;
        let mut t = self.token_holder.write().unwrap_or_else(|p| p.into_inner());
        *t = token.to_string();
    }

    /// 仅当清理回调属于当前代际时才复位运行态；返回是否实际清理。
    pub fn clear_running_if_generation(&mut self, generation: u64) -> bool {
        if self.generation != generation {
            return false;
        }
        self.running = false;
        self.shutdown_tx = None;
        true
    }

    /// 当前 token 快照（内部使用，绝不进公开响应）。
    pub fn token_snapshot(&self) -> String {
        self.token_holder
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// token 掩码：保留前 4 后 4，中间星号（N-12）。
    pub fn masked_token(&self) -> String {
        let token = self.token_snapshot();
        let chars: Vec<char> = token.chars().collect();
        if chars.len() <= 8 {
            return if token.is_empty() {
                String::new()
            } else {
                "****".to_string()
            };
        }
        let head: String = chars[..4].iter().collect();
        let tail: String = chars[chars.len() - 4..].iter().collect();
        format!("{}****{}", head, tail)
    }

    /// 状态 JSON（不含明文 token）。
    pub fn status_json(&self, enabled: bool) -> Value {
        let port = self.port;
        let local_url = if self.running {
            format!("http://localhost:{}/mcp", port)
        } else {
            String::new()
        };
        // 每个 LAN IP 的生成 URL（前端旧字段名 lan_urls）。
        let lan_urls: Vec<String> = if self.running {
            self.lan_ips
                .iter()
                .map(|ip| format!("http://{}:{}/mcp", ip, port))
                .collect()
        } else {
            Vec::new()
        };
        json!({
            "enabled": enabled,
            "running": self.running,
            "port": port,
            "local_url": local_url,
            "lan_url": local_url,
            "lan_ips": self.lan_ips,
            "lan_urls": lan_urls,
            "masked_token": self.masked_token(),
            "has_token": !self.token_snapshot().is_empty(),
            "firewall_enabled": self.firewall_enabled,
            "tools_count": 10usize,
            "last_error": "",
        })
    }
}

#[derive(Clone)]
pub struct AppState {
    /// 配置内存镜像（RwLock 便于读多写少的状态页）。
    pub config: Arc<RwLock<Config>>,
    /// 队列与历史控制器。
    pub queue: Arc<BatchQueueController>,
    /// 三源探测缓存（TTL 20min）。
    pub probe_cache: Arc<RwLock<ProbeCache>>,
    /// 硬件/状态聚合缓存（3s）。
    pub hw_cache: Arc<RwLock<HwCache>>,
    /// 事件总线（Rust -> 前端单向）。
    pub events: Arc<EventBus>,
    /// 路径集合。
    pub paths: Arc<AppPaths>,
    /// 下载/任务取消标志（独立于队列，供进程管理读取；渲染任务继续使用）。
    pub cancel_flag: Arc<Mutex<bool>>,
    /// 系统任务 per-task 取消令牌表（Bug I / Q7）：id -> 该任务专属 AtomicBool。
    /// 全局 `cancel_flag` 仅保留给渲染任务，二者互不干扰。
    pub cancel_tokens: Arc<Mutex<HashMap<String, Arc<AtomicBool>>>>,
    /// MCP 服务共享状态（P1/P2 新增）。
    pub mcp: Arc<RwLock<McpState>>,
    /// MCP 启停/端口热切换串行锁（避免并发 config/settings 同时重启监听）。
    pub mcp_op_lock: Arc<tokio::sync::Mutex<()>>,
    /// I18N-04④：无头/系统任务（下载/更新/MCP）的用户设置语言兜底。
    /// 用户语言由前端切换语言时通过 `POST /api/settings` 的 `language` 字段写入。
    pub ui_language: Arc<RwLock<String>>,
    /// P1-3：(时间, models_dir, gpu_cc, 模型扫描摘要)，TTL 8s，变更点显式失效。
    pub models_scan_cache: Arc<RwLock<Option<(Instant, String, i32, Value)>>>,
    /// P1-3：(时间, cfg 签名, 稳定子对象)，TTL 30s，内部记忆化不改响应结构。
    pub status_static_cache: Arc<RwLock<Option<(Instant, String, Value)>>>,
    /// P2-3：ffmpeg 能力探测缓存：(ffmpeg路径, ffmpeg mtime, ffprobe路径, ffprobe mtime, 探测结果 JSON)。
    /// exe mtime 变化（升级/重装）时自动失效，避免重复拉子进程。
    pub ffmpeg_caps_cache: Arc<RwLock<Option<(String, u64, String, u64, Value)>>>,
    /// v0.5.2：队列排空后自动关机控制器。
    pub auto_shutdown: Arc<crate::notify::AutoShutdown>,
    /// v0.5.2：完成提示音/桌面通知控制器。
    pub notify: Arc<crate::notify::CompletionNotify>,
    /// 渲染 worker 单例守卫（Q1）：同一时刻只允许存在一个渲染 worker 循环。
    /// 由 `spawn_worker_if_idle` 通过 compare_exchange 占用，worker 循环退出时 Drop 复位。
    pub worker_running: Arc<AtomicBool>,
    /// 下载任务等待队列：已有下载/渲染占用资源时追加下载按 FIFO 依次执行。
    pub download_queue: Arc<crate::download::DownloadQueue>,
    /// v0.5.26：Tela 引擎自动下载/安装进度（单实例，由 engine_manager 维护）。
    pub engine_install: Arc<Mutex<crate::engine_manager::EngineInstallState>>,
    /// v0.5.26：GitHub Releases 最新发布缓存 (查询时间, 信息 JSON)，TTL 10min。
    pub engine_release_cache: Arc<RwLock<Option<(Instant, Value)>>>,
    /// v0.5.26：引擎安装硬件推荐缓存 (查询时间, 硬件推荐 JSON)，TTL 30s。
    /// 安装进度轮询（约 1s）复用缓存，避免反复拉起 nvidia-smi。
    pub engine_hw_cache: Arc<RwLock<Option<(Instant, Value)>>>,
    /// 应用自更新状态：GitHub Releases 检查、下载进度与安装暂存。
    pub app_update: Arc<Mutex<crate::self_update::AppUpdateState>>,
}

impl AppState {
    pub fn new(paths: AppPaths) -> AppState {
        // v0.5.26：启动先将旧 studio_config.json 迁移为 TelaStudio.conf（内容仍为 JSON）。
        let _ = crate::paths::migrate_legacy_config(&paths);
        // 极端情况下（rename/复制都失败）仍从旧文件读取，避免用户配置退回默认值；后续保存写新路径。
        let legacy_config = paths.legacy_config_file();
        let config_path = if !paths.config_file.is_file() && legacy_config.is_file() {
            legacy_config.as_path()
        } else {
            paths.config_file.as_path()
        };
        let config = Config::from_file(config_path);
        // FFmpeg PATH 校准结果持久化：启动先读取设置并校验，有效则恢复当前进程/用户 PATH，
        // 避免每次重开软件都因进程环境块过旧而重复提示校准。
        let _ = crate::env_fix::restore_ffmpeg_path_from_config(&paths, &config);
        let queue = BatchQueueController::new(paths.history_file.clone());
        let events = Arc::new(EventBus::new());
        // T04：系统任务 acquire/release/cancel 变更通过事件总线即时推给前端。
        queue.bind_events(events.clone());
        let mut mcp = McpState::new();
        mcp.init_from_config(config.mcp_lan_port, &config.mcp_lan_token);
        mcp.firewall_enabled = config.mcp_firewall_enabled;
        AppState {
            config: Arc::new(RwLock::new(config)),
            queue: Arc::new(queue),
            probe_cache: Arc::new(RwLock::new(ProbeCache::new())),
            hw_cache: Arc::new(RwLock::new(HwCache::new())),
            events,
            cancel_flag: Arc::new(Mutex::new(false)),
            cancel_tokens: Arc::new(Mutex::new(HashMap::new())),
            paths: Arc::new(paths),
            mcp: Arc::new(RwLock::new(mcp)),
            mcp_op_lock: Arc::new(tokio::sync::Mutex::new(())),
            ui_language: Arc::new(RwLock::new("zh-CN".to_string())),
            models_scan_cache: Arc::new(RwLock::new(None)),
            status_static_cache: Arc::new(RwLock::new(None)),
            ffmpeg_caps_cache: Arc::new(RwLock::new(None)),
            auto_shutdown: Arc::new(crate::notify::AutoShutdown::default()),
            notify: Arc::new(crate::notify::CompletionNotify::default()),
            worker_running: Arc::new(AtomicBool::new(false)),
            download_queue: Arc::new(crate::download::DownloadQueue::default()),
            engine_install: Arc::new(Mutex::new(crate::engine_manager::EngineInstallState::default())),
            engine_release_cache: Arc::new(RwLock::new(None)),
            engine_hw_cache: Arc::new(RwLock::new(None)),
            app_update: Arc::new(Mutex::new(crate::self_update::AppUpdateState::default())),
        }
    }

    /// 读取配置快照。
    pub fn config_snapshot(&self) -> Config {
        self.config.read().map(|g| g.clone()).unwrap_or_default()
    }

    /// I18N-04④：当前用户界面语言（无头/系统任务兜底源）。
    pub fn language(&self) -> String {
        self.ui_language
            .read()
            .map(|g| g.clone())
            .unwrap_or_else(|_| "zh-CN".to_string())
    }

    /// 设置用户界面语言（前端切换语言时写入；仅接受受支持语言）。
    pub fn set_language(&self, raw: &str) {
        let lang = crate::i18n::request_language(Some(raw));
        if let Ok(mut g) = self.ui_language.write() {
            *g = lang;
        }
    }

    /// 注册系统任务的专属取消令牌（occupier 在 acquire_task 后调用）。
    pub fn register_cancel_token(&self, id: &str, token: Arc<AtomicBool>) {
        if let Ok(mut map) = self.cancel_tokens.lock() {
            map.insert(id.to_string(), token);
        }
    }

    /// 任务结束/释放后移除令牌，避免长期累积。
    pub fn unregister_cancel_token(&self, id: &str) {
        if let Ok(mut map) = self.cancel_tokens.lock() {
            map.remove(id);
        }
    }

    /// 判断指定系统任务是否已被取消（占有人在长流程循环内调用）。
    pub fn is_task_cancelled(&self, id: &str) -> bool {
        let token = self
            .cancel_tokens
            .lock()
            .ok()
            .and_then(|map| map.get(id).cloned());
        token
            .map(|t| t.load(Ordering::SeqCst))
            .unwrap_or_else(|| self.queue.is_task_cancelled(id))
    }

    /// P1-3：模型扫描缓存失效钩子。模型安装/删除/扫描目录变更后调用，
    /// 确保 /api/status 立即反映真实模型状态（不等待 TTL 自然过期）。
    pub fn invalidate_models_scan(&self) {
        if let Ok(mut g) = self.models_scan_cache.write() {
            *g = None;
        }
    }

    /// v0.5.26：引擎文件变化（自动安装/更新完成）后失效版本、CLI 能力与状态聚合缓存，
    /// 让 `/api/status` 与 `/api/engine/status` 立即反映新版本。
    pub fn invalidate_engine_cache(&self) {
        if let Ok(cache) = self.hw_cache.read() {
            cache.clear_tela_caches();
        }
        if let Ok(mut g) = self.engine_hw_cache.write() {
            *g = None;
        }
        if let Ok(mut g) = self.engine_release_cache.write() {
            *g = None;
        }
        if let Ok(mut g) = self.status_static_cache.write() {
            *g = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masked_token_hides_middle() {
        let mut s = McpState::new();
        s.init_from_config(17890, "abcdefghijklmnop");
        assert_eq!(s.masked_token(), "abcd****mnop");
        assert!(s.status_json(true)["masked_token"].as_str().unwrap().contains("****"));
        assert!(s.status_json(true).get("token").is_none(), "明文 token 禁止出现在状态");
        assert_eq!(s.status_json(true)["tools_count"], 10);
    }

    #[test]
    fn empty_token_mask() {
        assert_eq!(McpState::new().masked_token(), "");
    }
}
