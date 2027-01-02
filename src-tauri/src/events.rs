//! 事件总线（架构 §8.5 / T02）：LogEvent 字段与 SSE msg 完全同名，
//! 通过 `tela://event` 广播；维护最多 450 行回放缓冲等价原 SSE 冷订阅回放。

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use tauri::Emitter;

/// SSE 消息 1:1 字段（app.py:10673-10697）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct LogEvent {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hud_lines: Option<Vec<Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hud_status: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub clear_hud: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub queue_updated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queue: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queue_event: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub done_seq: Option<u64>,
    /// 细粒度系统任务列表（Bug I / I-3，additive；旧前端忽略即可）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system_tasks: Option<Value>,
    /// 环境类系统任务完成后置 true，前端据此自动刷新检测状态（Q5）。
    #[serde(default, skip_serializing_if = "is_false")]
    pub env_changed: bool,
    /// R7-05 / P-7-2：后台缩略图预取队列排空时置 true，前端据此刷新画廊。
    #[serde(default, skip_serializing_if = "is_false")]
    pub gallery_thumbs_updated: bool,
    /// 启动/手动在线拉取模型清单完成后置 true，前端据此重载状态与模型库。
    #[serde(default, skip_serializing_if = "is_false")]
    pub model_catalog_updated: bool,
}

fn is_false(v: &bool) -> bool {
    !*v
}

impl LogEvent {
    pub fn line<S: Into<String>>(text: S) -> Self {
        LogEvent {
            line: Some(text.into()),
            ..Default::default()
        }
    }
    pub fn hud(lines: Vec<Value>, status: &str) -> Self {
        LogEvent {
            hud_lines: Some(lines),
            hud_status: Some(status.to_string()),
            ..Default::default()
        }
    }
}

/// 事件名常量。
pub const EVENT_NAME: &str = "tela://event";
pub const REPLAY_LIMIT: usize = 450;

/// 广播探针类型：单测用它模拟前端 `listen('tela://event')` 订阅。
pub type BroadcastProbe = Arc<dyn Fn(&str, &LogEvent) + Send + Sync>;

/// 事件总线：持有回放环形缓冲，可绑定 AppHandle 进行广播。
pub struct EventBus {
    history: Mutex<VecDeque<LogEvent>>,
    app_handle: Mutex<Option<tauri::AppHandle>>,
    /// 测试旁路订阅钩子；生产恒为 None，不影响真实 emit。
    probe: Mutex<Option<BroadcastProbe>>,
}

impl EventBus {
    pub fn new() -> Self {
        EventBus {
            history: Mutex::new(VecDeque::with_capacity(REPLAY_LIMIT + 64)),
            app_handle: Mutex::new(None),
            probe: Mutex::new(None),
        }
    }

    /// 由 setup 注入 AppHandle。
    pub fn bind(&self, handle: tauri::AppHandle) {
        if let Ok(mut guard) = self.app_handle.lock() {
            *guard = Some(handle);
        }
    }

    /// 注入/移除广播探针（供单测断言"前端会收到事件"，传 None 移除）。
    pub fn set_broadcast_probe(&self, probe: Option<BroadcastProbe>) {
        if let Ok(mut guard) = self.probe.lock() {
            *guard = probe;
        }
    }

    /// 追加一行纯文本日志到内存历史（供 /api/logs/full 使用）。
    pub fn push_line<S: Into<String>>(&self, text: S) {
        self.push(LogEvent::line(text));
    }

    /// 写入回放缓冲并广播到前端。
    pub fn broadcast(&self, ev: LogEvent) {
        self.push(ev.clone());
        if let Ok(guard) = self.app_handle.lock() {
            if let Some(handle) = guard.as_ref() {
                let _ = handle.emit(EVENT_NAME, ev.clone());
            }
        }
        // 测试探针：与前端 listen 等价的旁路订阅（生产为 None）。
        let probe = self.probe.lock().ok().and_then(|g| g.clone());
        if let Some(probe) = probe {
            probe(EVENT_NAME, &ev);
        }
    }

    fn push(&self, ev: LogEvent) {
        if let Ok(mut guard) = self.history.lock() {
            // 只有日志行与 HUD 帧进入回放缓冲：队列快照、缩略图通知、纯控制事件
            // （仅 system_tasks/env_changed/clear_hud 等）不占用 450 条回放额度，避免挤掉文本日志。
            let replayable = ev.line.is_some() || ev.hud_lines.is_some() || ev.hud_status.is_some();
            if replayable {
                guard.push_back(ev);
                while guard.len() > REPLAY_LIMIT {
                    guard.pop_front();
                }
            }
        }
    }

    /// 回放最近 n 条事件（默认 450）。
    pub fn replay(&self, n: usize) -> Vec<LogEvent> {
        let n = n.min(REPLAY_LIMIT);
        if let Ok(guard) = self.history.lock() {
            guard
                .iter()
                .rev()
                .take(n)
                .cloned()
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect()
        } else {
            Vec::new()
        }
    }

    /// 供 /api/logs/full 返回：{lines, log_file}。
    pub fn full_logs(&self, log_file: &str) -> Value {
        let lines: Vec<String> = self
            .replay(REPLAY_LIMIT)
            .into_iter()
            .filter_map(|e| e.line)
            .collect();
        serde_json::json!({ "lines": lines, "log_file": log_file })
    }

    /// 供 SSE 流适配层返回最近 450 行 + HUD 快照（等价 app.py:10668-10687）。
    pub fn replay_payload(&self) -> Vec<LogEvent> {
        self.replay(REPLAY_LIMIT)
    }

    pub fn len(&self) -> usize {
        self.history.lock().map(|g| g.len()).unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new()
    }
}
