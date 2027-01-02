//! v0.5.2 迁移：队列完成通知（提示音 `video_done.wav` + Windows Toast）与任务结束后自动关机控制器。
//! 对齐上游 `studio/services/completion_notify.py` 与 `auto_shutdown.py`；测试环境禁用真实 OS 动作。

use crate::config::Config;
use crate::errors::{AppError, AppResult};
use base64::Engine;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const AUTO_SHUTDOWN_DELAY_OPTIONS: &[u64] = &[60, 180, 300, 600, 1800, 3600];
const DEFAULT_AUTO_SHUTDOWN_DELAY_SEC: u64 = 180;
const MIN_AUTO_SHUTDOWN_DELAY_SEC: u64 = 10;
const MAX_AUTO_SHUTDOWN_DELAY_SEC: u64 = 3600;
const VIDEO_DONE_WAV: &[u8] = include_bytes!("../../studio/static/video_done.wav");

fn now_epoch() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn os_actions_disabled() -> bool {
    cfg!(test)
        || std::env::var("TELA_STUDIO_DISABLE_OS_ACTIONS")
            .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
            .unwrap_or(false)
}

pub fn normalize_auto_shutdown_delay(raw: Option<i64>, default: u64) -> u64 {
    let Some(v) = raw else { return default };
    if v < MIN_AUTO_SHUTDOWN_DELAY_SEC as i64 {
        return MIN_AUTO_SHUTDOWN_DELAY_SEC;
    }
    if v > MAX_AUTO_SHUTDOWN_DELAY_SEC as i64 {
        return MAX_AUTO_SHUTDOWN_DELAY_SEC;
    }
    v as u64
}

/// 队列结束后自动关机控制器。
pub struct AutoShutdown {
    inner: Mutex<AutoState>,
    /// 串行化会触发 OS 命令的 arm/cancel/finish 流程，保证外部命令执行期间不持有 inner 锁。
    op: Mutex<()>,
}

struct AutoState {
    enabled: bool,
    delay_sec: u64,
    countdown_active: bool,
    shutdown_at_epoch: Option<f64>,
    reason: String,
    done_count: u64,
    failed_count: u64,
    last_error: String,
    last_failed_title: String,
    command_error: String,
    cycle_done: u64,
    cycle_failed: u64,
    cycle_canceled: u64,
    cycle_last_error: String,
    cycle_last_failed_title: String,
    /// R7-01：每次有任务入队递增，用于识别“取快照/执行 shutdown 命令期间”的新入队。
    enqueue_gen: u64,
    /// R7-01：已决定关机并正在执行外部 schedule_os_shutdown，命令尚未返回。
    arming: bool,
}

impl Default for AutoShutdown {
    fn default() -> Self {
        AutoShutdown {
            inner: Mutex::new(AutoState {
                enabled: false,
                delay_sec: DEFAULT_AUTO_SHUTDOWN_DELAY_SEC,
                countdown_active: false,
                shutdown_at_epoch: None,
                reason: String::new(),
                done_count: 0,
                failed_count: 0,
                last_error: String::new(),
                last_failed_title: String::new(),
                command_error: String::new(),
                cycle_done: 0,
                cycle_failed: 0,
                cycle_canceled: 0,
                cycle_last_error: String::new(),
                cycle_last_failed_title: String::new(),
                enqueue_gen: 0,
                arming: false,
            }),
            op: Mutex::new(()),
        }
    }
}

impl AutoShutdown {
    fn snapshot_locked(st: &AutoState) -> Value {
        let remaining = if st.countdown_active {
            st.shutdown_at_epoch
                .map(|at| ((at - now_epoch()).ceil() as i64).max(0))
                .unwrap_or(0)
        } else {
            0
        };
        json!({
            "enabled": st.enabled,
            "delay_sec": st.delay_sec,
            "delay_options": AUTO_SHUTDOWN_DELAY_OPTIONS,
            "countdown_active": st.countdown_active,
            "scheduled": st.countdown_active,
            "shutdown_at_epoch": if st.countdown_active { st.shutdown_at_epoch.map(|v| (v * 1000.0).round() / 1000.0) } else { None },
            "remaining_sec": remaining,
            "reason": st.reason,
            "done_count": st.done_count,
            "failed_count": st.failed_count,
            "last_error": st.last_error,
            "last_failed_title": st.last_failed_title,
            "command_error": st.command_error,
            "os_supported": true,
        })
    }

    pub fn snapshot(&self) -> Value {
        match self.inner.lock() {
            Ok(st) => Self::snapshot_locked(&st),
            Err(_) => json!({}),
        }
    }

    fn clear_scheduled_locked(st: &mut AutoState) {
        st.countdown_active = false;
        st.shutdown_at_epoch = None;
        st.reason.clear();
        st.done_count = 0;
        st.failed_count = 0;
        st.last_error.clear();
        st.last_failed_title.clear();
        st.command_error.clear();
    }

    fn reset_cycle_locked(st: &mut AutoState) {
        st.cycle_done = 0;
        st.cycle_failed = 0;
        st.cycle_canceled = 0;
        st.cycle_last_error.clear();
        st.cycle_last_failed_title.clear();
    }

    /// 计划延迟关机；成功返回 true。B10：子进程捕获带超时（超时杀进程树），不会无限挂起。
    fn schedule_os_shutdown(delay: u64) -> (bool, String) {
        if os_actions_disabled() {
            return (true, String::new());
        }
        #[cfg(windows)]
        {
            let args: Vec<String> = vec![
                "/s".to_string(),
                "/t".to_string(),
                delay.to_string(),
                "/c".to_string(),
                "Tela Studio 任务已全部完成，即将自动关机".to_string(),
            ];
            match crate::process::run_capture_limited("shutdown", &args, &HashMap::new(), Duration::from_secs(5)) {
                Ok((0, _, _)) => (true, String::new()),
                Ok((code, _, stderr)) => {
                    let detail = stderr.trim().to_string();
                    (false, if detail.is_empty() { format!("shutdown exited {}", code) } else { detail })
                }
                Err(e) => (false, e.detail()),
            }
        }
        #[cfg(not(windows))]
        {
            let args: Vec<String> = vec!["-h".to_string(), format!("+{}", (delay / 60).max(1))];
            match crate::process::run_capture_limited("shutdown", &args, &HashMap::new(), Duration::from_secs(5)) {
                Ok((0, _, _)) => (true, String::new()),
                Ok((code, _, _)) => (false, format!("shutdown exited {}", code)),
                Err(e) => (false, e.detail()),
            }
        }
    }

    fn cancel_os_shutdown() -> (bool, String) {
        if os_actions_disabled() {
            return (true, String::new());
        }
        #[cfg(windows)]
        {
            let args = vec!["/a".to_string()];
            match crate::process::run_capture_limited("shutdown", &args, &HashMap::new(), Duration::from_secs(5)) {
                Ok((0, _, _)) => (true, String::new()),
                Ok((code, _, stderr)) => {
                    let detail = stderr.trim().to_string();
                    (false, if detail.is_empty() { format!("shutdown exited {}", code) } else { detail })
                }
                Err(e) => (false, e.detail()),
            }
        }
        #[cfg(not(windows))]
        {
            (true, String::new())
        }
    }

    /// 武装/解除自动关机开关与延迟。`enabled=None` 只改延迟。
    /// B10：所有外部 shutdown 命令都在释放 inner 锁后执行（op 锁串行化控制面操作）。
    pub fn arm(&self, enabled: Option<bool>, delay_sec: Option<i64>) -> Value {
        let _op = self.op.lock().unwrap_or_else(|p| p.into_inner());
        let mut need_cancel_os = false;
        let mut need_reschedule_delay: Option<u64> = None;
        let mut gen_at_arm = 0u64;
        {
            let mut guard = match self.inner.lock() {
                Ok(g) => g,
                Err(_) => return json!({}),
            };
            let st = &mut *guard;
            if let Some(d) = delay_sec {
                st.delay_sec = normalize_auto_shutdown_delay(Some(d), st.delay_sec);
                if st.countdown_active && (enabled.is_none() || enabled == Some(true)) {
                    need_reschedule_delay = Some(st.delay_sec);
                }
            }
            if let Some(en) = enabled {
                if !en && st.countdown_active {
                    need_cancel_os = true;
                    need_reschedule_delay = None;
                }
                st.enabled = en;
            }
            if need_cancel_os {
                Self::clear_scheduled_locked(st);
            } else if need_reschedule_delay.is_some() {
                // 先标记非激活/arming，避免等待外部命令期间快照仍显示旧倒计时；
                // R7-01：重排延迟同样记录入队代际，期间有新任务入队则撤销新计划。
                st.countdown_active = false;
                st.shutdown_at_epoch = None;
                st.arming = true;
                gen_at_arm = st.enqueue_gen;
            }
        }
        if need_cancel_os {
            // 关闭自动关机/取消倒计时时若系统 shutdown /a 失败，必须把错误回显给前端，
            // 不能静默吞掉（系统关机计划可能仍然有效）。
            let (ok, err) = Self::cancel_os_shutdown();
            if !ok {
                if let Ok(mut guard) = self.inner.lock() {
                    guard.command_error = format!("取消系统关机计划失败：{}", err);
                }
            }
        } else if let Some(delay) = need_reschedule_delay {
            let _ = Self::cancel_os_shutdown();
            let (ok, err) = Self::schedule_os_shutdown(delay);
            let mut cancel_again = false;
            if let Ok(mut guard) = self.inner.lock() {
                let st = &mut *guard;
                let superseded = st.enqueue_gen != gen_at_arm;
                st.arming = false;
                if superseded {
                    Self::clear_scheduled_locked(st);
                    cancel_again = ok;
                } else if ok {
                    st.countdown_active = true;
                    st.shutdown_at_epoch = Some(now_epoch() + delay as f64);
                    st.command_error.clear();
                } else {
                    st.countdown_active = false;
                    st.shutdown_at_epoch = None;
                    st.command_error = err;
                }
            }
            if cancel_again {
                let (cok, cerr) = Self::cancel_os_shutdown();
                if !cok {
                    if let Ok(mut guard) = self.inner.lock() {
                        guard.command_error = cerr;
                    }
                }
            }
        }
        self.snapshot()
    }

    pub fn cancel(&self, disable: bool, _reason: &str) -> Value {
        let _op = self.op.lock().unwrap_or_else(|p| p.into_inner());
        let was_active = {
            let mut guard = match self.inner.lock() {
                Ok(g) => g,
                Err(_) => return json!({}),
            };
            let st = &mut *guard;
            let was_active = st.countdown_active;
            if disable {
                st.enabled = false;
            }
            // 先撤下倒计时状态，再在锁外取消系统关机计划。
            st.countdown_active = false;
            st.shutdown_at_epoch = None;
            st.arming = false;
            was_active
        };
        let (ok, err) = Self::cancel_os_shutdown();
        if let Ok(mut guard) = self.inner.lock() {
            let st = &mut *guard;
            Self::clear_scheduled_locked(st);
            if !ok && was_active {
                st.command_error = err;
            }
        }
        self.snapshot()
    }

    /// R7-01：读取当前入队代际。调用方须在 queue.snapshot() **之前**取得，
    /// 这样“取完快照后到调度关机完成前”的任何入队都能被识别出来。
    pub fn enqueue_generation(&self) -> u64 {
        self.inner
            .lock()
            .map(|g| g.enqueue_gen)
            .unwrap_or(0)
    }

    /// 新任务入队时若正在倒计时则中止本次定时关机（保留开关状态）。
    /// R7-01：即使用户是在 `schedule_os_shutdown` 执行期间入队，也会递增代际，
    /// 由 `on_task_finished` 在命令返回后撤销刚排入的关机计划。
    pub fn on_queue_enqueue(&self) -> Option<Value> {
        let (active, arming) = match self.inner.lock() {
            Ok(mut g) => {
                g.enqueue_gen = g.enqueue_gen.wrapping_add(1);
                (g.countdown_active, g.arming)
            }
            Err(_) => return None,
        };
        if active {
            return Some(self.cancel(false, "new_task"));
        }
        if arming {
            // 调度命令仍在执行：不阻塞入队，on_task_finished 返回后会按代际变化撤销。
            return Some(self.snapshot());
        }
        None
    }

    pub fn on_queue_cleared(&self) {
        if let Ok(mut st) = self.inner.lock() {
            Self::reset_cycle_locked(&mut st);
        }
    }

    /// R7-01：`enqueue_gen_at_snapshot` 必须由调用方在取得 `queue_snap` 之前调用
    /// `enqueue_generation()` 获得，避免“快照 -> 入队 -> 调度”的漏判。
    pub fn on_task_finished(
        &self,
        completed_item: &Value,
        queue_snap: &Value,
        enqueue_gen_at_snapshot: u64,
    ) -> Option<Value> {
        self.on_task_finished_with_hooks(
            completed_item,
            queue_snap,
            enqueue_gen_at_snapshot,
            Self::schedule_os_shutdown,
            Self::cancel_os_shutdown,
        )
    }

    /// 内部实现：schedule/cancel 可注入，供 R7-01 并发回归测试使用（生产传 OS 实现）。
    fn on_task_finished_with_hooks<FS, FC>(
        &self,
        completed_item: &Value,
        queue_snap: &Value,
        enqueue_gen_at_snapshot: u64,
        schedule: FS,
        mut cancel: FC,
    ) -> Option<Value>
    where
        FS: FnOnce(u64) -> (bool, String),
        FC: FnMut() -> (bool, String),
    {
        let raw_status = completed_item
            .get("status")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let status = if raw_status == "cancelled" { "canceled" } else { raw_status.as_str() };
        let _op = self.op.lock().unwrap_or_else(|p| p.into_inner());
        let title = completed_item.get("title").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
        let err_text = completed_item.get("error").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
        let (delay, reason, done_cnt, failed_cnt, last_err, last_failed_title, gen_at_arm) = {
            let mut guard = self.inner.lock().ok()?;
            let st = &mut *guard;
            match status {
                "done" => st.cycle_done += 1,
                "failed" => {
                    st.cycle_failed += 1;
                    st.cycle_last_error = if err_text.is_empty() { title.clone() } else { err_text };
                    st.cycle_last_failed_title = title;
                }
                "canceled" => st.cycle_canceled += 1,
                _ => {}
            }
            let has_active = queue_snap.get("active").map(|v| !v.is_null()).unwrap_or(false);
            let pending_count = queue_snap.get("pending_count").and_then(|v| v.as_i64()).unwrap_or(0);
            let paused = queue_snap.get("paused").and_then(|v| v.as_bool()).unwrap_or(false);
            let system_busy = queue_snap.get("system_busy").and_then(|v| v.as_bool()).unwrap_or(false);
            // 快照之后已有新任务入队：不算排空，保留本轮累计计数给下一次完成时判断。
            if has_active
                || pending_count > 0
                || paused
                || system_busy
                || st.enqueue_gen != enqueue_gen_at_snapshot
            {
                return None;
            }
            let done_cnt = st.cycle_done;
            let failed_cnt = st.cycle_failed;
            let last_err = st.cycle_last_error.clone();
            let last_failed_title = st.cycle_last_failed_title.clone();
            Self::reset_cycle_locked(st);
            if !st.enabled {
                return None;
            }
            if status == "canceled" || (done_cnt == 0 && failed_cnt == 0) {
                return None;
            }
            let delay = st.delay_sec;
            let reason = if failed_cnt > 0 { "completed_with_errors" } else { "completed" };
            st.arming = true;
            let gen_at_arm = st.enqueue_gen;
            (
                delay,
                reason,
                done_cnt,
                failed_cnt,
                last_err,
                last_failed_title,
                gen_at_arm,
            )
        };
        // B10：释放 inner 锁后再执行外部 shutdown 命令，避免阻塞状态查询/快照。
        // R7-01：执行期间若 enqueue_gen 变化（新任务在窗口内入队），撤销这次关机计划。
        let (ok, err) = schedule(delay);
        let mut need_cancel_os = false;
        {
            let mut guard = self.inner.lock().ok()?;
            let st = &mut *guard;
            st.arming = false;
            let superseded = st.enqueue_gen != gen_at_arm;
            if superseded {
                Self::clear_scheduled_locked(st);
                need_cancel_os = ok;
            } else {
                st.reason = reason.to_string();
                st.done_count = done_cnt;
                st.failed_count = failed_cnt;
                st.last_error = last_err;
                st.last_failed_title = last_failed_title;
                if ok {
                    st.countdown_active = true;
                    st.shutdown_at_epoch = Some(now_epoch() + delay as f64);
                    st.command_error.clear();
                } else {
                    st.countdown_active = false;
                    st.shutdown_at_epoch = None;
                    st.command_error = err;
                }
            }
        }
        if need_cancel_os {
            let (cok, cerr) = cancel();
            if !cok {
                if let Ok(mut guard) = self.inner.lock() {
                    guard.command_error = cerr;
                }
            }
        }
        Some(self.snapshot())
    }
}

fn format_elapsed(sec: f64) -> String {
    if sec <= 0.0 {
        return String::new();
    }
    if sec < 60.0 {
        return format!("{:.1} 秒", sec);
    }
    let total = sec.round() as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        if s > 0 {
            format!("{} 小时 {:02} 分 {:02} 秒", h, m, s)
        } else {
            format!("{} 小时 {:02} 分", h, m)
        }
    } else {
        format!("{} 分 {:02} 秒", m, s)
    }
}

fn truncate_line(text: &str, limit: usize) -> String {
    let cleaned = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let chars: Vec<char> = cleaned.chars().collect();
    if chars.len() <= limit {
        return cleaned;
    }
    let mut out: String = chars[..limit.saturating_sub(1)].iter().collect();
    out.push('…');
    out
}

fn build_queue_summary_notification(
    done: u64,
    failed: u64,
    canceled: u64,
    elapsed_sec: f64,
    last_error: &str,
    last_failed_title: &str,
) -> (String, Vec<String>) {
    let total = done + failed + canceled;
    let elapsed_text = format_elapsed(elapsed_sec);
    let suffix = if elapsed_text.is_empty() {
        String::new()
    } else {
        format!(" · 总耗时 {}", elapsed_text)
    };
    if failed > 0 {
        let title = "任务队列已完成（含失败）".to_string();
        let mut summary = format!("共 {} 个任务：成功 {} 个，失败 {} 个", total, done, failed);
        if canceled > 0 {
            summary.push_str(&format!("，取消 {} 个", canceled));
        }
        summary.push_str(&suffix);
        let mut lines = vec![summary];
        let detail = truncate_line(if !last_error.is_empty() { last_error } else { last_failed_title }, 90);
        if !detail.is_empty() {
            lines.push(format!("最近失败：{}", detail));
        }
        return (title, lines);
    }
    if canceled > 0 {
        return (
            "任务队列已结束".to_string(),
            vec![format!("共 {} 个任务：成功 {} 个，失败 0 个，取消 {} 个{}", total, done, canceled, suffix)],
        );
    }
    (
        "任务队列已完成".to_string(),
        vec![format!("共 {} 个任务全部完成：成功 {} 个，失败 0 个{}", total, done, suffix)],
    )
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn build_windows_toast_xml(title: &str, lines: &[String], duration_long: bool, silent: bool) -> String {
    let mut parts = vec![format!("<text>{}</text>", xml_escape(title))];
    for line in lines {
        let txt = line.trim();
        if !txt.is_empty() {
            parts.push(format!("<text>{}</text>", xml_escape(txt)));
        }
    }
    let body = parts.concat();
    let open = if duration_long { "<toast duration=\"long\">" } else { "<toast>" };
    let audio = if silent {
        "<audio silent=\"true\"/>"
    } else {
        "<audio src=\"ms-winsoundevent:Notification.Default\" />"
    };
    format!(
        "{}<visual><binding template=\"ToastGeneric\">{}</binding></visual>{}</toast>",
        open, body, audio
    )
}

fn build_toast_ps_script(toast_xml: &str, primary_aumid: &str, fallback_aumid: &str) -> String {
    let b64 = |s: &str| base64::engine::general_purpose::STANDARD.encode(s.as_bytes());
    let xml_b64 = b64(toast_xml);
    let primary_b64 = b64(primary_aumid);
    let fallback_b64 = b64(fallback_aumid);
    format!(
        "$ErrorActionPreference = 'Stop'\n\
[void][Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime]\n\
[void][Windows.Data.Xml.Dom.XmlDocument, Windows.Data.Xml.Dom.XmlDocument, ContentType = WindowsRuntime]\n\
$xmlText = [System.Text.Encoding]::UTF8.GetString([System.Convert]::FromBase64String('{xml_b64}'))\n\
$appPrimary = [System.Text.Encoding]::UTF8.GetString([System.Convert]::FromBase64String('{primary_b64}'))\n\
$appFallback = [System.Text.Encoding]::UTF8.GetString([System.Convert]::FromBase64String('{fallback_b64}'))\n\
$doc = New-Object Windows.Data.Xml.Dom.XmlDocument\n\
$doc.LoadXml($xmlText)\n\
$toast = New-Object Windows.UI.Notifications.ToastNotification $doc\n\
try {{\n\
  $notifier = [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier($appPrimary)\n\
  $notifier.Show($toast)\n\
}} catch {{\n\
  $notifier = [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier($appFallback)\n\
  $notifier.Show($toast)\n\
}}\n"
    )
}

fn send_os_desktop_notification(title: &str, lines: &[String], silent: bool) -> (bool, String) {
    if os_actions_disabled() {
        return (true, String::new());
    }
    #[cfg(windows)]
    {
        let xml = build_windows_toast_xml(title, lines, true, silent);
        let script = build_toast_ps_script(
            &xml,
            "{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\\WindowsPowerShell\\v1.0\\powershell.exe",
            "{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\\WindowsPowerShell\\v1.0\\powershell.exe",
        );
        let encoded: Vec<u8> = script.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
        let encoded = base64::engine::general_purpose::STANDARD.encode(encoded);
        let args: Vec<String> = vec![
            "-NoProfile".to_string(),
            "-NonInteractive".to_string(),
            "-WindowStyle".to_string(),
            "Hidden".to_string(),
            "-ExecutionPolicy".to_string(),
            "Bypass".to_string(),
            "-EncodedCommand".to_string(),
            encoded,
        ];
        // B10：PowerShell toast 带 10s 超时（超时杀进程树），避免异常环境无限阻塞通知链路。
        match crate::process::run_capture_limited("powershell.exe", &args, &HashMap::new(), Duration::from_secs(10)) {
            Ok((0, _, _)) => (true, String::new()),
            Ok((code, _, stderr)) => {
                (false, if stderr.trim().is_empty() { format!("powershell exited with code {}", code) } else { stderr.trim().to_string() })
            }
            Err(e) => (false, e.detail()),
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (title, lines, silent);
        (false, "unsupported platform".to_string())
    }
}

fn play_completion_chime() -> bool {
    if os_actions_disabled() {
        return true;
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};
        if VIDEO_DONE_WAV.len() < 44 {
            return false;
        }
        unsafe {
            let ok = PlaySoundW(
                VIDEO_DONE_WAV.as_ptr() as *const u16,
                0,
                SND_ASYNC | SND_MEMORY | SND_NODEFAULT,
            );
            ok != 0
        }
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// 完成通知控制器（提示音 + 桌面 Toast）。
pub struct CompletionNotify {
    inner: Arc<Mutex<NotifyState>>,
}

struct NotifyState {
    cycle_done: u64,
    cycle_failed: u64,
    cycle_cancelled: u64,
    cycle_elapsed_sec: f64,
    cycle_last_kind: String,
    cycle_last_title: String,
    cycle_last_error: String,
    cycle_last_failed_title: String,
    last_sent_at: f64,
    last_sound_at: f64,
    last_title: String,
    last_body: String,
    last_done_count: u64,
    last_failed_count: u64,
    last_cancelled_count: u64,
    last_elapsed_sec: f64,
    last_elapsed_text: String,
    last_kind: String,
    last_task_title: String,
    last_error: String,
}

impl Default for CompletionNotify {
    fn default() -> Self {
        CompletionNotify {
            inner: Arc::new(Mutex::new(NotifyState {
                cycle_done: 0,
                cycle_failed: 0,
                cycle_cancelled: 0,
                cycle_elapsed_sec: 0.0,
                cycle_last_kind: String::new(),
                cycle_last_title: String::new(),
                cycle_last_error: String::new(),
                cycle_last_failed_title: String::new(),
                last_sent_at: 0.0,
                last_sound_at: 0.0,
                last_title: String::new(),
                last_body: String::new(),
                last_done_count: 0,
                last_failed_count: 0,
                last_cancelled_count: 0,
                last_elapsed_sec: 0.0,
                last_elapsed_text: String::new(),
                last_kind: String::new(),
                last_task_title: String::new(),
                last_error: String::new(),
            })),
        }
    }
}

impl CompletionNotify {
    fn snapshot_locked(st: &NotifyState) -> Value {
        json!({
            "os_supported": true,
            "sound_file_ok": !VIDEO_DONE_WAV.is_empty(),
            "last_sent_at": if st.last_sent_at > 0.0 { (st.last_sent_at * 1000.0).round() / 1000.0 } else { 0.0 },
            "last_sound_at": if st.last_sound_at > 0.0 { (st.last_sound_at * 1000.0).round() / 1000.0 } else { 0.0 },
            "last_title": st.last_title,
            "last_body": st.last_body,
            "last_done_count": st.last_done_count,
            "last_failed_count": st.last_failed_count,
            "last_cancelled_count": st.last_cancelled_count,
            "last_canceled_count": st.last_cancelled_count,
            "last_elapsed_sec": st.last_elapsed_sec,
            "last_elapsed_text": st.last_elapsed_text,
            "last_kind": st.last_kind,
            "last_task_title": st.last_task_title,
            "last_error": st.last_error,
        })
    }

    pub fn snapshot(&self) -> Value {
        match self.inner.lock() {
            Ok(st) => Self::snapshot_locked(&st),
            Err(_) => json!({}),
        }
    }

    fn reset_cycle(st: &mut NotifyState) {
        st.cycle_done = 0;
        st.cycle_failed = 0;
        st.cycle_cancelled = 0;
        st.cycle_elapsed_sec = 0.0;
        st.cycle_last_kind.clear();
        st.cycle_last_title.clear();
        st.cycle_last_error.clear();
        st.cycle_last_failed_title.clear();
    }

    fn dispatch_drain(
        &self,
        done: u64,
        failed: u64,
        cancelled: u64,
        elapsed: f64,
        kind: String,
        title: String,
        last_error: String,
        last_failed_title: String,
        cfg: &Config,
    ) {
        {
            if let Ok(mut st) = self.inner.lock() {
                st.last_done_count = done;
                st.last_failed_count = failed;
                st.last_cancelled_count = cancelled;
                st.last_elapsed_sec = elapsed.max(0.0);
                st.last_elapsed_text = format_elapsed(elapsed);
                st.last_kind = kind;
                st.last_task_title = title;
            }
        }
        if cfg.queue_notify_sound && done > 0 {
            let ok = play_completion_chime();
            if ok {
                if let Ok(mut st) = self.inner.lock() {
                    st.last_sound_at = now_epoch();
                }
            }
        }
        if !cfg.queue_notify_desktop {
            return;
        }
        let (notif_title, lines) = build_queue_summary_notification(
            done, failed, cancelled, elapsed, &last_error, &last_failed_title,
        );
        let silent = cfg.queue_notify_sound;
        // B10/P2-6：生产环境把 PowerShell toast 放到后台线程（带超时），任务收尾线程不阻塞；
        // 测试环境（os_actions_disabled）保持同步，便于断言 last_sent_at/last_title。
        if os_actions_disabled() {
            let (ok, err) = send_os_desktop_notification(&notif_title, &lines, silent);
            if let Ok(mut st) = self.inner.lock() {
                if ok {
                    st.last_sent_at = now_epoch();
                    st.last_title = notif_title;
                    st.last_body = lines.join("\n");
                    st.last_error.clear();
                } else {
                    st.last_error = if err.is_empty() { "desktop notification failed".to_string() } else { err };
                }
            }
            return;
        }
        let inner = Arc::clone(&self.inner);
        let body = lines.join("\n");
        let _ = std::thread::Builder::new()
            .name("tela-toast".to_string())
            .spawn(move || {
                let (ok, err) = send_os_desktop_notification(&notif_title, &lines, silent);
                if let Ok(mut st) = inner.lock() {
                    if ok {
                        st.last_sent_at = now_epoch();
                        st.last_title = notif_title;
                        st.last_body = body;
                        st.last_error.clear();
                    } else {
                        st.last_error = if err.is_empty() { "desktop notification failed".to_string() } else { err };
                    }
                }
            });
    }

    pub fn on_task_finished(&self, completed_item: &Value, queue_snap: &Value, cfg: &Config) -> Option<Value> {
        let raw_status = completed_item.get("status").and_then(|v| v.as_str()).unwrap_or("").trim().to_ascii_lowercase();
        let status = if raw_status == "cancelled" { "canceled" } else { raw_status.as_str() };
        let kind = completed_item.get("kind").and_then(|v| v.as_str()).unwrap_or("").trim().to_ascii_lowercase();
        let title = completed_item.get("title").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
        let err_text = completed_item.get("error").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
        let item_elapsed = completed_item.get("elapsed_sec").and_then(|v| v.as_f64()).unwrap_or(0.0).max(0.0);
        let (
            done,
            failed,
            cancelled,
            elapsed,
            last_kind,
            last_title,
            last_err,
            last_failed_title,
        );
        {
            let mut guard = self.inner.lock().ok()?;
            let st = &mut *guard;
            match status {
                "done" => st.cycle_done += 1,
                "failed" => {
                    st.cycle_failed += 1;
                    st.cycle_last_error = if err_text.is_empty() { title.clone() } else { err_text };
                    st.cycle_last_failed_title = title.clone();
                }
                "canceled" => st.cycle_cancelled += 1,
                _ => {}
            }
            st.cycle_elapsed_sec += item_elapsed;
            if !kind.is_empty() {
                st.cycle_last_kind = kind;
            }
            if !title.is_empty() {
                st.cycle_last_title = title;
            }
            let has_active = queue_snap.get("active").map(|v| !v.is_null()).unwrap_or(false);
            let pending_count = queue_snap.get("pending_count").and_then(|v| v.as_i64()).unwrap_or(0);
            let paused = queue_snap.get("paused").and_then(|v| v.as_bool()).unwrap_or(false);
            let system_busy = queue_snap.get("system_busy").and_then(|v| v.as_bool()).unwrap_or(false);
            if has_active || pending_count > 0 || paused || system_busy {
                return None;
            }
            done = st.cycle_done;
            failed = st.cycle_failed;
            cancelled = st.cycle_cancelled;
            elapsed = st.cycle_elapsed_sec;
            last_kind = st.cycle_last_kind.clone();
            last_title = st.cycle_last_title.clone();
            last_err = st.cycle_last_error.clone();
            last_failed_title = st.cycle_last_failed_title.clone();
            Self::reset_cycle(st);
            if done + failed == 0 {
                return None;
            }
        }
        self.dispatch_drain(
            done, failed, cancelled, elapsed, last_kind, last_title, last_err, last_failed_title, cfg,
        );
        Some(self.snapshot())
    }

    pub fn on_queue_cleared(&self, cleared_count: u64, queue_snap: &Value, cfg: &Config) {
        let dispatch = {
            let Ok(mut guard) = self.inner.lock() else { return };
            let st = &mut *guard;
            if cleared_count > 0 && (st.cycle_done + st.cycle_failed + st.cycle_cancelled) > 0 {
                st.cycle_cancelled += cleared_count;
            }
            let has_active = queue_snap.get("active").map(|v| !v.is_null()).unwrap_or(false);
            let pending_count = queue_snap.get("pending_count").and_then(|v| v.as_i64()).unwrap_or(0);
            let system_busy = queue_snap.get("system_busy").and_then(|v| v.as_bool()).unwrap_or(false);
            if has_active || pending_count > 0 || system_busy {
                return;
            }
            let done = st.cycle_done;
            let failed = st.cycle_failed;
            let cancelled = st.cycle_cancelled;
            let elapsed = st.cycle_elapsed_sec;
            let last_kind = st.cycle_last_kind.clone();
            let last_title = st.cycle_last_title.clone();
            let last_err = st.cycle_last_error.clone();
            let last_failed_title = st.cycle_last_failed_title.clone();
            Self::reset_cycle(st);
            if done + failed == 0 {
                return;
            }
            Some((done, failed, cancelled, elapsed, last_kind, last_title, last_err, last_failed_title))
        };
        if let Some((d, f, c, el, k, t, e, ft)) = dispatch {
            self.dispatch_drain(d, f, c, el, k, t, e, ft, cfg);
        }
    }

    pub fn send_test(&self, kind: &str, cfg: &Config) -> AppResult<Value> {
        let k = if kind.trim().is_empty() {
            "both".to_string()
        } else {
            kind.trim().to_ascii_lowercase()
        };
        if !["both", "desktop", "sound"].contains(&k.as_str()) {
            return Err(AppError::invalid("无效的通知测试类型（仅支持 both / desktop / sound）"));
        }
        let mut desktop_ok = true;
        let mut sound_ok = true;
        let mut err = String::new();
        if k == "sound" || k == "both" {
            sound_ok = play_completion_chime();
            if sound_ok {
                if let Ok(mut st) = self.inner.lock() {
                    st.last_sound_at = now_epoch();
                }
            }
        }
        if k == "desktop" || k == "both" {
            let title = "Tela Studio 通知测试";
            let lines = vec!["任务全部完成后，将在此提示成功与失败数量及总耗时".to_string()];
            let silent = if k == "both" { true } else { cfg.queue_notify_sound };
            let (ok, e) = send_os_desktop_notification(title, &lines, silent);
            desktop_ok = ok;
            err = e.clone();
            if let Ok(mut st) = self.inner.lock() {
                if ok {
                    st.last_sent_at = now_epoch();
                    st.last_title = title.to_string();
                    st.last_body = lines.join("\n");
                    st.last_error.clear();
                } else if !e.is_empty() {
                    st.last_error = e;
                }
            }
        }
        let overall = (if k == "desktop" || k == "both" { desktop_ok } else { true })
            && (if k == "sound" || k == "both" { sound_ok } else { true });
        Ok(json!({
            "ok": overall,
            "kind": k,
            "desktop_ok": if k == "desktop" || k == "both" { Some(desktop_ok) } else { None },
            "sound_ok": if k == "sound" || k == "both" { Some(sound_ok) } else { None },
            "error": err,
            "notify": self.snapshot(),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn auto_shutdown_delay_normalization() {
        assert_eq!(normalize_auto_shutdown_delay(Some(1), 180), 10);
        assert_eq!(normalize_auto_shutdown_delay(Some(99999), 180), 3600);
        assert_eq!(normalize_auto_shutdown_delay(Some(300), 180), 300);
        assert_eq!(normalize_auto_shutdown_delay(None, 180), 180);
    }

    #[test]
    fn auto_shutdown_arms_after_drain_and_cancels_on_new_task() {
        let ctrl = AutoShutdown::default();
        let snap = ctrl.arm(Some(true), Some(120));
        assert_eq!(snap["enabled"], true);
        assert_eq!(snap["delay_sec"], 120);
        assert_eq!(snap["countdown_active"], false);

        let enqueue_gen = ctrl.enqueue_generation();
        let item = json!({"status": "failed", "kind": "video", "title": "clip", "error": "boom"});
        let q_snap = json!({"active": null, "pending_count": 0, "paused": false, "system_busy": false});
        let out = ctrl
            .on_task_finished(&item, &q_snap, enqueue_gen)
            .expect("队列排空应触发定时关机");
        assert_eq!(out["countdown_active"], true);
        assert_eq!(out["reason"], "completed_with_errors");
        assert_eq!(out["done_count"], 0);
        assert_eq!(out["failed_count"], 1);
        assert!(out["remaining_sec"].as_i64().unwrap_or(0) > 0);

        // 新任务入队自动取消倒计时，但保留 enabled
        let after = ctrl.on_queue_enqueue().expect("应取消倒计时");
        assert_eq!(after["countdown_active"], false);
        assert_eq!(after["enabled"], true);

        // 用户手动取消（任务被取消）不触发自动关机
        let canceled = json!({"status": "canceled", "kind": "video", "title": "clip"});
        let gen2 = ctrl.enqueue_generation();
        assert!(ctrl.on_task_finished(&canceled, &q_snap, gen2).is_none());

        // 取消并关闭开关
        let off = ctrl.cancel(true, "user");
        assert_eq!(off["enabled"], false);
        assert_eq!(off["countdown_active"], false);
    }

    #[test]
    fn r7_01_enqueue_after_snapshot_prevents_shutdown_arming() {
        let ctrl = AutoShutdown::default();
        ctrl.arm(Some(true), Some(30));
        let enqueue_gen = ctrl.enqueue_generation();
        let q_snap = json!({"active": null, "pending_count": 0, "paused": false, "system_busy": false});
        // 模拟：workflow 已捕获 enqueue_gen 并取到空快照，随后新任务入队。
        ctrl.on_queue_enqueue();
        let scheduled = std::sync::atomic::AtomicUsize::new(0);
        let out = ctrl.on_task_finished_with_hooks(
            &json!({"status": "done", "kind": "video", "title": "clip"}),
            &q_snap,
            enqueue_gen,
            |_| {
                scheduled.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                (true, String::new())
            },
            || (true, String::new()),
        );
        assert!(out.is_none(), "快照后已有入队，不应触发关机");
        assert_eq!(scheduled.load(std::sync::atomic::Ordering::SeqCst), 0, "不应调度外部关机命令");
        assert_eq!(ctrl.snapshot()["countdown_active"], false);
    }

    #[test]
    fn r7_01_enqueue_during_slow_schedule_cancels_after_command_returns() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let ctrl = std::sync::Arc::new(AutoShutdown::default());
        ctrl.arm(Some(true), Some(30));
        let enqueue_gen = ctrl.enqueue_generation();
        let q_snap = json!({"active": null, "pending_count": 0, "paused": false, "system_busy": false});
        let (started_tx, started_rx) = std::sync::mpsc::channel::<()>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let cancelled = std::sync::Arc::new(AtomicUsize::new(0));
        let ctrl_thread = ctrl.clone();
        let cancelled_thread = cancelled.clone();
        let handle = std::thread::spawn(move || {
            ctrl_thread.on_task_finished_with_hooks(
                &json!({"status": "done", "kind": "video", "title": "clip"}),
                &q_snap,
                enqueue_gen,
                move |_| {
                    let _ = started_tx.send(());
                    let _ = release_rx.recv_timeout(Duration::from_secs(3));
                    (true, String::new())
                },
                move || {
                    cancelled_thread.fetch_add(1, Ordering::SeqCst);
                    (true, String::new())
                },
            )
        });
        started_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("外部关机命令应已开始执行");
        // 命令执行窗口内新任务入队：不得阻塞，且必须让 finish 在命令返回后撤销计划。
        let during = ctrl.on_queue_enqueue().expect("arming 期间入队应返回快照");
        assert_eq!(during["countdown_active"], false);
        release_tx.send(()).unwrap();
        let out = handle.join().unwrap().expect("应返回最终快照");
        assert_eq!(out["countdown_active"], false, "调度期间入队后不能激活倒计时");
        assert_eq!(cancelled.load(Ordering::SeqCst), 1, "命令成功后须调用取消关机");
        assert_eq!(ctrl.snapshot()["countdown_active"], false);
    }

    #[test]
    fn completion_notify_drains_once_and_sound_updates_timestamp() {
        let notify = CompletionNotify::default();
        let mut cfg = Config::default();
        cfg.queue_notify_desktop = true;
        let q = json!({"active": null, "pending_count": 0, "paused": false, "system_busy": false});
        // 有待跑任务时不触发
        let q_pending = json!({"active": null, "pending_count": 1, "paused": false, "system_busy": false});
        assert!(notify.on_task_finished(&json!({"status":"done","kind":"video","title":"a","elapsed_sec":2.0}), &q_pending, &cfg).is_none());
        // 第一次完成时仍有 pending 任务，累计到下一项完成后才排空（共 2 项成功）。
        let out = notify
            .on_task_finished(&json!({"status":"done","kind":"video","title":"b","elapsed_sec":3.0}), &q, &cfg)
            .expect("队列排空应触发通知");
        assert_eq!(out["last_done_count"], 2);
        assert_eq!(out["last_failed_count"], 0);
        assert_eq!(out["last_title"], "任务队列已完成");
        assert!(out["last_body"].as_str().unwrap_or("").contains("成功 2 个"));
        assert!(out["last_sound_at"].as_f64().unwrap_or(0.0) > 0.0);
        assert!(out["sound_file_ok"].as_bool().unwrap_or(false));

        // 测试通知：有效/无效类型
        let test_ok = notify.send_test("sound", &cfg).unwrap();
        assert_eq!(test_ok["ok"], true);
        assert!(notify.send_test("bogus", &cfg).is_err());
    }
}
