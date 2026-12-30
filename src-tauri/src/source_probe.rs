//! 三源探测（T03 / F-05 / §1.6）：tokio 并发探测三源轻量端点，3s 超时，
//! 记录状态码 + 延迟，TTL 20min 缓存，手动刷新，全失败兜底。

use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// 源种类（三个端点）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SourceKind {
    ModelScope,
    HuggingFace,
    HfMirror,
}

impl SourceKind {
    pub fn all() -> [SourceKind; 3] {
        [
            SourceKind::ModelScope,
            SourceKind::HuggingFace,
            SourceKind::HfMirror,
        ]
    }

    /// 源显示名（日志/i18n 用）。
    pub fn label(&self) -> &'static str {
        match self {
            SourceKind::ModelScope => "ModelScope",
            SourceKind::HuggingFace => "HuggingFace",
            SourceKind::HfMirror => "HF-Mirror",
        }
    }

    /// 探测端点（轻量 HEAD）。
    pub fn probe_url(&self) -> &'static str {
        match self {
            SourceKind::ModelScope => "https://www.modelscope.cn/",
            SourceKind::HuggingFace => "https://huggingface.co/",
            SourceKind::HfMirror => "https://hf-mirror.com/",
        }
    }

    /// 国内源优先级（延迟差 <50ms 时用；值越小越优先）。
    pub fn domestic_priority(&self) -> u8 {
        match self {
            SourceKind::ModelScope => 0,
            SourceKind::HfMirror => 1,
            SourceKind::HuggingFace => 2,
        }
    }
}

/// 单源探测结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProbeResult {
    pub source: SourceKind,
    pub available: bool,
    pub latency_ms: u64,
    pub status: u16,
}

/// 探测缓存：TTL 20min（1200s）。
pub struct ProbeCache {
    pub results: Vec<ProbeResult>,
    pub probed_at: Option<Instant>,
    pub ttl_secs: u64,
}

impl Default for ProbeCache {
    fn default() -> Self {
        ProbeCache::new()
    }
}

impl ProbeCache {
    pub const TTL_SECS: u64 = 1200;

    pub fn new() -> Self {
        ProbeCache {
            results: Vec::new(),
            probed_at: None,
            ttl_secs: Self::TTL_SECS,
        }
    }

    /// 缓存是否新鲜（公开：供调用方在 std 锁外判断，避免跨 await 持锁导致 future 非 Send）。
    pub fn is_fresh(&self) -> bool {
        self.probed_at
            .map(|t| t.elapsed() < Duration::from_secs(self.ttl_secs))
            .unwrap_or(false)
            && !self.results.is_empty()
    }

    /// 读取当前缓存结果的克隆（同步，锁立即释放）。
    pub fn results_clone(&self) -> Vec<ProbeResult> {
        self.results.clone()
    }

    /// 获取缓存；过期或 force 或从未探测则并发探测三源。
    pub async fn get_or_probe(&mut self, force: bool) -> Vec<ProbeResult> {
        if !force && self.is_fresh() {
            return self.results.clone();
        }
        let results = probe_all().await;
        self.results = results.clone();
        self.probed_at = Some(Instant::now());
        results
    }

    /// 最快可用源（§1.6：延迟差 <50ms 国内源优先）。
    pub fn fastest_available(&self) -> Option<SourceKind> {
        fastest_available(&self.results)
    }

    pub fn set_results(&mut self, results: Vec<ProbeResult>) {
        self.results = results;
        self.probed_at = Some(Instant::now());
    }
}

/// 全局 single-flight 锁：并发请求过期/强制探测时只跑一轮三源探测，其余请求等待并复用结果。
static PROBE_FLIGHT: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
/// 探测完成代数：区分“等锁期间别人刚完成的新结果”和“force 调用前的旧缓存”。
static PROBE_GEN: AtomicU64 = AtomicU64::new(0);

/// 供 async 命令调用：先同步判断缓存，过期时在**不持 std 锁**的情况下探测，再写回缓存。
/// 关键：std::sync::RwLockGuard 不可跨 await，否则 command future 非 Send 导致编译失败。
/// P2-7：single-flight 合并并发探测，避免多个轮询同时打三源。
pub async fn get_or_probe_shared(
    cache: &std::sync::RwLock<ProbeCache>,
    force: bool,
) -> Vec<ProbeResult> {
    let read_cached = || -> Option<Vec<ProbeResult>> {
        cache.read().ok().and_then(|g| {
            if g.is_fresh() {
                let results = g.results_clone();
                if !results.is_empty() {
                    return Some(results);
                }
            }
            None
        })
    };
    if !force {
        if let Some(results) = read_cached() {
            return results;
        }
    }
    let start_gen = PROBE_GEN.load(Ordering::SeqCst);
    let _flight = PROBE_FLIGHT.lock().await;
    // 非强制请求等锁后直接复用缓存；强制请求仅在等锁期间已有其它探测完成时合并，
    // 否则 force=true 仍发起一轮真实探测（刷新按钮语义不退化）。
    if !force || PROBE_GEN.load(Ordering::SeqCst) != start_gen {
        if let Some(results) = read_cached() {
            return results;
        }
    }
    // 不在任何 std 锁作用域内执行异步网络探测。
    let results = probe_all().await;
    if let Ok(mut g) = cache.write() {
        g.set_results(results.clone());
    }
    PROBE_GEN.fetch_add(1, Ordering::SeqCst);
    results
}

/// 可传递的全序排序键（保证 sort_by_key 满足严格弱序）：
/// 可用性优先 -> 延迟 50ms 分桶（桶内视为噪声，国内源优先）-> 延迟 -> 源名兜底。
fn probe_sort_key(r: &ProbeResult) -> (bool, u64, u8, u64, &'static str) {
    (
        !r.available,
        r.latency_ms / 50,
        r.source.domestic_priority(),
        r.latency_ms,
        r.source.as_str(),
    )
}

/// 从结果集中选最快可用源：可用性优先，延迟 50ms 分桶内国内源优先。
pub fn fastest_available(results: &[ProbeResult]) -> Option<SourceKind> {
    results
        .iter()
        .filter(|r| r.available)
        .min_by_key(|r| probe_sort_key(r))
        .map(|r| r.source)
}

/// 对指定源排序：可用性优先，然后延迟（50ms 分桶内国内源优先），使用全序键保证确定性。
pub fn rank_sources_for_model(
    results: &[ProbeResult],
    available_sources: &[SourceKind],
) -> Vec<SourceKind> {
    let mut out: Vec<SourceKind> = available_sources.to_vec();
    let result_map: std::collections::HashMap<SourceKind, &ProbeResult> =
        results.iter().map(|r| (r.source, r)).collect();
    out.sort_by_key(|kind| match result_map.get(kind) {
        Some(r) => probe_sort_key(r),
        None => (true, u64::MAX, u8::MAX, u64::MAX, kind.as_str()),
    });
    out
}

/// 并发探测三源（3s 超时）。
pub async fn probe_all() -> Vec<ProbeResult> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(3))
        .connect_timeout(Duration::from_secs(3))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());

    let handles: Vec<(SourceKind, tokio::task::JoinHandle<ProbeResult>)> = SourceKind::all()
        .iter()
        .map(|kind| {
            let client = client.clone();
            let kind = *kind;
            let handle = tokio::spawn(async move { probe_one(kind, client).await });
            (kind, handle)
        })
        .collect();

    let mut results = Vec::new();
    for (kind, handle) in handles {
        let result = handle.await.unwrap_or(ProbeResult {
            source: kind,
            available: false,
            latency_ms: 3000,
            status: 0,
        });
        results.push(result);
    }
    results
}

async fn probe_one(kind: SourceKind, client: reqwest::Client) -> ProbeResult {
    let start = Instant::now();
    let method = reqwest::Method::HEAD;
    let result = client.request(method, kind.probe_url()).send().await;
    let latency = start.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
    match result {
        Ok(resp) => {
            let status = resp.status().as_u16();
            ProbeResult {
                source: kind,
                available: (200..400).contains(&status),
                latency_ms: latency,
                status,
            }
        }
        Err(_) => ProbeResult {
            source: kind,
            available: false,
            latency_ms: latency.max(3000),
            status: 0,
        },
    }
}

/// 探测结果的 JSON 表现（供 /api/probe 或 UI 徽标）。
pub fn results_json(results: &[ProbeResult]) -> serde_json::Value {
    let arr: Vec<serde_json::Value> = results
        .iter()
        .map(|r| {
            serde_json::json!({
                "source": r.source.as_str(),
                "label": r.source.label(),
                "available": r.available,
                "latency_ms": r.latency_ms,
                "status": r.status,
            })
        })
        .collect();
    serde_json::Value::Array(arr)
}

impl SourceKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            SourceKind::ModelScope => "modelscope",
            SourceKind::HuggingFace => "huggingface",
            SourceKind::HfMirror => "hf-mirror",
        }
    }

    /// 从配置 model_source 字符串映射到具体源（Auto 返回 None）。
    pub fn from_config(s: &str) -> Option<SourceKind> {
        match s.to_ascii_lowercase().as_str() {
            "modelscope" => Some(SourceKind::ModelScope),
            "huggingface" => Some(SourceKind::HuggingFace),
            "hf-mirror" => Some(SourceKind::HfMirror),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fastest_respects_latency() {
        let results = vec![
            ProbeResult {
                source: SourceKind::ModelScope,
                available: true,
                latency_ms: 800,
                status: 200,
            },
            ProbeResult {
                source: SourceKind::HuggingFace,
                available: true,
                latency_ms: 120,
                status: 200,
            },
            ProbeResult {
                source: SourceKind::HfMirror,
                available: false,
                latency_ms: 3000,
                status: 0,
            },
        ];
        assert_eq!(fastest_available(&results), Some(SourceKind::HuggingFace));
    }

    #[test]
    fn fastest_noise_prefers_domestic() {
        let results = vec![
            ProbeResult {
                source: SourceKind::HuggingFace,
                available: true,
                latency_ms: 100,
                status: 200,
            },
            ProbeResult {
                source: SourceKind::ModelScope,
                available: true,
                latency_ms: 130,
                status: 200,
            },
        ];
        assert_eq!(fastest_available(&results), Some(SourceKind::ModelScope));
    }

    #[test]
    fn all_unavailable_returns_none() {
        let results = vec![ProbeResult {
            source: SourceKind::ModelScope,
            available: false,
            latency_ms: 3000,
            status: 0,
        }];
        assert_eq!(fastest_available(&results), None);
    }

    #[test]
    fn b11_triangle_order_is_total_and_deterministic() {
        // 100/130/170 三角：100 与 130 同属 50ms 分桶（国内优先级决定），170 在更高桶；
        // 任意输入顺序的 winner 与 rank_sources_for_model 输出必须一致且不 panic。
        let base = [
            ProbeResult { source: SourceKind::HuggingFace, available: true, latency_ms: 100, status: 200 },
            ProbeResult { source: SourceKind::ModelScope, available: true, latency_ms: 130, status: 200 },
            ProbeResult { source: SourceKind::HfMirror, available: true, latency_ms: 170, status: 200 },
        ];
        let orders: [[usize; 3]; 6] = [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]];
        let mut winners = std::collections::HashSet::new();
        let mut ranks = std::collections::HashSet::new();
        for order in orders {
            let results: Vec<ProbeResult> = order.iter().map(|&i| base[i].clone()).collect();
            let winner = fastest_available(&results).unwrap();
            assert_eq!(winner, SourceKind::ModelScope, "同 50ms 桶内国内源优先");
            winners.insert(winner.as_str());
            let ranked = rank_sources_for_model(&results, &SourceKind::all());
            ranks.insert(ranked.iter().map(|k| k.as_str()).collect::<Vec<_>>().join(","));
        }
        assert_eq!(winners.len(), 1, "winner 不受输入顺序影响");
        assert_eq!(ranks.len(), 1, "rank 排序必须确定且唯一");
    }
}
