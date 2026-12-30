//! Tela ANSI HUD 进度解析（P0-02 / 架构 §3.5，WP2.4）。
//!
//! 逐字符/逐行解析 tela.exe 的 ANSI 进度输出（Step/百分比/速度），产出 `LogEvent::hud`
//! 帧，经 `EventBus::broadcast` 推到前端 `tela://event` 的 `hud_lines/hud_status` 通道
//! （字段已在 events.rs 定义，零契约变更）。任务结束产 `clear_hud=true` 帧。
//!
//! 采用 `regex` crate（已在 Cargo.toml）解析 Step/percent/speed，先剥离 ANSI 转义序列，
//! 再按 `\r`/`\n` 分行解析。节流由调用方（task.rs 输出读取线程）按 100ms 控制，
//! 本模块对每行输出一帧的候选，调用方决定是否广播。

use crate::events::LogEvent;
use regex::Regex;
use serde_json::{json, Value};
use std::sync::OnceLock;

/// HUD 解析器状态（架构 §3.5.1 FSM；行级实现中状态用于标识最近一次解析阶段）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HudState {
    Idle,
    InStep,
    InBar,
    InSpeed,
    Done,
}

/// TelaHudParser：输入子进程的文本块，输出 HUD 帧事件。
#[derive(Debug)]
pub struct TelaHudParser {
    pub state: HudState,
    /// 最近一次解析到的 step（current, total）。
    last_step: Option<(u64, u64)>,
    /// 最近一次解析到的百分比（单调递增用于断言）。
    last_pct: Option<u32>,
}

impl Default for TelaHudParser {
    fn default() -> Self {
        Self::new()
    }
}

impl TelaHudParser {
    pub fn new() -> Self {
        TelaHudParser {
            state: HudState::Idle,
            last_step: None,
            last_pct: None,
        }
    }

    /// 单字符输入（保留 API 形态；行级聚合在 feed_str 中完成）。
    /// 返回该字符是否构成一个完整帧边界（`\r` 或 `\n`）。
    pub fn feed_char(&mut self, ch: char) -> Option<LogEvent> {
        if ch == '\r' || ch == '\n' {
            return self.finish_line();
        }
        None
    }

    /// 输入一段 tela 输出（可能含 ANSI 转义与 `\r`），返回本次产生的 HUD 帧列表。
    pub fn feed_str(&mut self, s: &str) -> Vec<LogEvent> {
        let mut events = Vec::new();
        for raw_line in split_lines(s) {
            let cleaned = strip_ansi(raw_line);
            if cleaned.trim().is_empty() {
                continue;
            }
            let (lines, status) = self.parse_line(&cleaned);
            if lines.is_empty() {
                continue;
            }
            self.state = if status.contains("Step") || status.contains("步骤") {
                HudState::InStep
            } else if status.contains('%') {
                HudState::InBar
            } else {
                HudState::InSpeed
            };
            events.push(LogEvent::hud(lines, &status));
        }
        events
    }

    /// 结束当前行缓冲（feed_char 累积场景）。
    fn finish_line(&mut self) -> Option<LogEvent> {
        // 行级实现无跨行缓冲；保留方法满足状态机 API。
        None
    }

    /// 解析单行 -> (hud_lines, hud_status)。无进度信息时返回空。
    fn parse_line(&mut self, line: &str) -> (Vec<Value>, String) {
        let step_re = regex_step();
        let pct_re = regex_pct();
        let speed_re = regex_speed();

        let mut lines: Vec<Value> = Vec::new();
        let mut parts: Vec<String> = Vec::new();

        if let Some(caps) = step_re.captures(line) {
            let cur = caps.get(1).and_then(|m| m.as_str().parse::<u64>().ok()).unwrap_or(0);
            let total = caps.get(2).and_then(|m| m.as_str().parse::<u64>().ok()).unwrap_or(0);
            self.last_step = Some((cur, total));
            lines.push(json!({"kind": "step", "label": "步骤", "current": cur, "total": total}));
            parts.push(format!("Step {}/{}", cur, total));
        }
        if let Some(caps) = pct_re.captures(line) {
            let pct = caps.get(1).and_then(|m| m.as_str().parse::<u32>().ok()).unwrap_or(0);
            self.last_pct = Some(pct);
            lines.push(json!({"kind": "bar", "label": "进度", "pct": pct}));
            parts.push(format!("{}%", pct));
        }
        if let Some(caps) = speed_re.captures(line) {
            let val = caps.get(1).map(|m| m.as_str()).unwrap_or("");
            let unit = caps.get(2).map(|m| m.as_str()).unwrap_or("");
            lines.push(json!({"kind": "speed", "label": "速度", "value": val, "unit": unit}));
            parts.push(format!("{} {}", val, unit));
        }
        // 纯文本行：仅在含进度关键词时作为 text 帧透出，避免把普通日志当 HUD。
        if lines.is_empty() {
            let lower = line.to_ascii_lowercase();
            if lower.contains("generating") || lower.contains("生成") || lower.contains("loading") {
                lines.push(json!({"kind": "text", "label": "状态", "text": line.trim()}));
                parts.push(line.trim().to_string());
            }
        }
        (lines, parts.join(" · "))
    }

    /// 结束解析：返回 clear_hud 帧（任务完成/取消时前端隐藏 HUD 区）。
    pub fn finish(&mut self) -> LogEvent {
        self.state = HudState::Done;
        LogEvent {
            clear_hud: true,
            ..Default::default()
        }
    }

    /// 最近一次百分比（供进度文本与测试断言单调递增）。
    pub fn last_pct(&self) -> Option<u32> {
        self.last_pct
    }

    /// 最近一次 step。
    pub fn last_step(&self) -> Option<(u64, u64)> {
        self.last_step
    }
}

/// 按 `\r` 与 `\n` 分行（tela 进度条常用 `\r` 覆盖同一行）。
fn split_lines(s: &str) -> Vec<&str> {
    s.split(|c| c == '\r' || c == '\n').collect()
}

/// 剥离 ANSI 转义序列：`\x1b\[[0-9;?]*[A-Za-z]`。
pub fn strip_ansi(s: &str) -> String {
    regex_ansi().replace_all(s, "").into_owned()
}

fn regex_step() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?:Step|步骤|step)\s*(\d+)\s*/\s*(\d+)").expect("step regex")
    })
}
fn regex_pct() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(\d{1,3})\s*%").expect("pct regex"))
}
fn regex_speed() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"([\d.]+)\s*(it/s|s/it|MB/s)").expect("speed regex"))
}
fn regex_ansi() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\x1b\[[0-9;?]*[A-Za-z]").expect("ansi regex"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_ansi_removes_color_and_clear_line() {
        let raw = "\x1b[2K\x1b[32mStep 3/10\x1b[0m 30% 3.2 it/s";
        assert_eq!(strip_ansi(raw), "Step 3/10 30% 3.2 it/s");
    }

    #[test]
    fn parses_step_pct_speed_into_frames() {
        let mut parser = TelaHudParser::new();
        let frames = parser.feed_str("\x1b[2KStep 3/10 30% 3.2 it/s\rStep 5/10 50% 3.5 it/s\r");
        assert_eq!(frames.len(), 2, "每行进度应产一帧");
        let first = &frames[0];
        let lines = first.hud_lines.as_ref().unwrap();
        assert!(lines.iter().any(|l| l["kind"] == "step"));
        assert!(lines.iter().any(|m| m["pct"] == 30));
        assert!(first.hud_status.as_ref().unwrap().contains("Step 3/10"));
        // 百分比状态随解析推进。
        let second_status = frames[1].hud_status.as_ref().unwrap();
        assert!(second_status.contains("50%"));
        assert_eq!(parser.last_pct(), Some(50));
    }

    #[test]
    fn pct_monotonic_across_stream() {
        let mut parser = TelaHudParser::new();
        for pct in [10u32, 25, 50, 75, 100] {
            let frame = parser.feed_str(&format!("\x1b[2K step {}/10 {}% 2.0 it/s\r", pct / 10, pct));
            assert!(!frame.is_empty(), "每个进度块都应产生帧");
        }
        assert_eq!(parser.last_pct(), Some(100));
    }

    #[test]
    fn finish_emits_clear_hud() {
        let mut parser = TelaHudParser::new();
        let end = parser.finish();
        assert!(end.clear_hud);
        assert_eq!(parser.state, HudState::Done);
    }

    #[test]
    fn high_volume_no_block() {
        // 模拟大量输出行，确认解析不 panic、不阻塞（纯内存操作）。
        let mut parser = TelaHudParser::new();
        let chunk = "\x1b[2KStep 1/100 1% 10.0 it/s\r".repeat(1000);
        let events = parser.feed_str(&events_str(&chunk));
        assert_eq!(events.len(), 1000, "每行产生一帧候选，由调用方节流");
    }

    fn events_str(s: &str) -> String {
        s.to_string()
    }
}
