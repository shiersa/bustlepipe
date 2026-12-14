//! 运行时统计：正在处理的请求数、最近一小时的请求记录。
//!
//! 只存在内存里，进程重启就清零；`GET /status` 和 `bustlepipe status` 读的就是这里。
//! 不记请求内容，和访问日志记的是同一批字段。

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// 统计窗口：只保留最近这么久的请求记录。
pub const WINDOW: Duration = Duration::from_secs(3600);

/// 记录条数上限，防止异常高的请求量把内存吃光；超了就丢最旧的。
const MAX_RECORDS: usize = 20_000;

/// 窗口内的请求计数。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Counts {
    pub total: u64,
    /// 4xx（含未知别名的 404）。
    pub client_errors: u64,
    /// 5xx（含后端连不上的 503）。
    pub server_errors: u64,
    /// 流式响应没有正常结束：后端中途出错，或调用方中途断开。
    pub stream_broken: u64,
}

/// 最近完成的一个请求。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LastRequest {
    /// 完成时间（本地时间）。
    pub time: String,
    /// 命中的别名；没命中（未知别名、请求体无效）时为 `None`。
    pub alias: Option<String>,
    pub status: u16,
    pub secs: f64,
    /// 流式响应的结局；非流式为 `None`。
    pub stream: Option<String>,
}

/// `Stats::summary` 的结果。
#[derive(Debug, Clone, PartialEq)]
pub struct Summary {
    pub counts: Counts,
    /// 别名 → 窗口内的请求数（只含命中了别名的请求）。
    pub by_alias: BTreeMap<String, u64>,
    pub last: Option<LastRequest>,
}

/// 窗口里的一条记录。`at` 用 `Instant`（单调时钟）：系统时间被调整也不会让记录提前或推迟过期。
#[derive(Debug)]
struct Record {
    at: Instant,
    alias: Option<String>,
    status: u16,
    broken: bool,
}

#[derive(Debug, Default)]
struct Inner {
    /// 按时间先后排列：新的从尾部进，过期的从头部出。`VecDeque` 两头进出都是 O(1)。
    records: VecDeque<Record>,
    last: Option<LastRequest>,
}

/// 全进程一份，放在 `Arc` 里被所有请求共享。
///
/// 两种共享可变状态的写法都用到了：
/// - `AtomicUsize`：单个整数的加减，不需要锁；
/// - `Mutex<Inner>`：记录队列要「看一眼再改」，必须用锁保证同一时刻只有一个线程在动它。
///   锁只在内存操作期间持有，不跨 `.await`，所以用标准库的 `Mutex` 就够了，不需要 tokio 的异步锁。
#[derive(Debug)]
pub struct Stats {
    started: Instant,
    started_at: String,
    in_flight: AtomicUsize,
    inner: Mutex<Inner>,
}

impl Default for Stats {
    fn default() -> Self {
        Stats::new()
    }
}

impl Stats {
    pub fn new() -> Stats {
        Stats {
            started: Instant::now(),
            started_at: crate::log::timestamp_secs(),
            in_flight: AtomicUsize::new(0),
            inner: Mutex::new(Inner::default()),
        }
    }

    /// 启动时间（本地时间字符串）。
    pub fn started_at(&self) -> &str {
        &self.started_at
    }

    pub fn uptime(&self) -> Duration {
        self.started.elapsed()
    }

    /// 正在处理的请求数（含还在往外流的流式响应）。
    pub fn in_flight(&self) -> usize {
        self.in_flight.load(Ordering::Relaxed)
    }

    /// 记一个已完成的请求。参数和访问日志那一行是同一批信息。
    pub fn record(&self, alias: Option<&str>, status: u16, stream: Option<&str>, secs: f64) {
        self.record_at(Instant::now(), alias, status, stream, secs);
    }

    /// 窗口内的统计。
    pub fn summary(&self) -> Summary {
        self.summary_at(Instant::now())
    }

    // 下面两个 `_at` 版本把「现在」作为参数传进来：测试可以传一个一小时后的时刻来检查过期，
    // 不用真的等，也不用 sleep。

    fn record_at(
        &self,
        now: Instant,
        alias: Option<&str>,
        status: u16,
        stream: Option<&str>,
        secs: f64,
    ) {
        let broken = matches!(stream, Some("backend_error" | "client_disconnected"));
        let mut inner = self.lock();
        prune(&mut inner.records, now);
        if inner.records.len() >= MAX_RECORDS {
            inner.records.pop_front();
        }
        inner.records.push_back(Record {
            at: now,
            alias: alias.map(str::to_string),
            status,
            broken,
        });
        inner.last = Some(LastRequest {
            time: crate::log::timestamp_secs(),
            alias: alias.map(str::to_string),
            status,
            secs,
            stream: stream.map(str::to_string),
        });
    }

    fn summary_at(&self, now: Instant) -> Summary {
        let mut inner = self.lock();
        prune(&mut inner.records, now);
        let mut counts = Counts::default();
        let mut by_alias: BTreeMap<String, u64> = BTreeMap::new();
        for r in &inner.records {
            counts.total += 1;
            match r.status {
                400..=499 => counts.client_errors += 1,
                500..=599 => counts.server_errors += 1,
                _ => {}
            }
            if r.broken {
                counts.stream_broken += 1;
            }
            if let Some(alias) = &r.alias {
                // `entry(..).or_insert(0)`：键不存在就先放个 0，再拿到它的可变引用加一。
                *by_alias.entry(alias.clone()).or_insert(0) += 1;
            }
        }
        Summary {
            counts,
            by_alias,
            last: inner.last.clone(),
        }
    }

    /// 拿锁。别的线程若在持锁时 panic，锁会被标记为「中毒」，`lock()` 返回 Err；
    /// 这里的数据只是统计，坏了也无妨，所以直接取出里面的数据继续用，而不是跟着 panic。
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// 丢掉窗口之外的旧记录。
fn prune(records: &mut VecDeque<Record>, now: Instant) {
    while let Some(front) = records.front() {
        if now.duration_since(front.at) > WINDOW {
            records.pop_front();
        } else {
            break;
        }
    }
}

/// 「有一个请求正在处理」的凭证：创建时计数 +1，被丢弃时 -1。
///
/// 把减一写在 `Drop` 里，而不是写在处理流程的末尾：请求不管怎么结束——正常返回、出错提前返回、
/// 调用方断开导致整个 future 被丢弃、流式响应很久以后才流完——这个值最终都会被丢弃恰好一次，
/// 计数不会漏减。这种「靠析构做收尾」的写法在 Rust 里叫 RAII 守卫。
#[derive(Debug)]
pub struct InFlight {
    stats: Arc<Stats>,
}

impl InFlight {
    pub fn new(stats: Arc<Stats>) -> InFlight {
        stats.in_flight.fetch_add(1, Ordering::Relaxed);
        InFlight { stats }
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        self.stats.in_flight.fetch_sub(1, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_by_status_alias_and_stream_outcome() {
        let stats = Stats::new();
        stats.record(Some("local-main"), 200, None, 0.5);
        stats.record(Some("local-main"), 200, Some("done"), 1.0);
        stats.record(Some("local-think"), 200, Some("client_disconnected"), 2.0);
        stats.record(Some("local-think"), 200, Some("backend_error"), 2.0);
        stats.record(None, 404, None, 0.0);
        stats.record(Some("local-main"), 503, None, 0.1);

        let s = stats.summary();
        assert_eq!(
            s.counts,
            Counts {
                total: 6,
                client_errors: 1,
                server_errors: 1,
                stream_broken: 2
            }
        );
        assert_eq!(s.by_alias.get("local-main"), Some(&3));
        assert_eq!(s.by_alias.get("local-think"), Some(&2));
        assert_eq!(s.by_alias.len(), 2, "没命中别名的请求不进按别名的统计");

        let last = s.last.unwrap();
        assert_eq!(last.alias.as_deref(), Some("local-main"));
        assert_eq!(last.status, 503);
        assert_eq!(last.stream, None);
    }

    #[test]
    fn records_older_than_window_expire_but_last_request_stays() {
        let stats = Stats::new();
        let t0 = Instant::now();
        stats.record_at(t0, Some("a"), 200, None, 0.1);
        stats.record_at(t0 + Duration::from_secs(1800), Some("b"), 500, None, 0.1);

        // 第一条记录后 59 分钟：两条都在窗口里。
        let s = stats.summary_at(t0 + Duration::from_secs(3540));
        assert_eq!(s.counts.total, 2);

        // 第一条记录后 61 分钟：第一条过期，第二条还在。
        let s = stats.summary_at(t0 + Duration::from_secs(3660));
        assert_eq!(s.counts.total, 1);
        assert_eq!(s.counts.server_errors, 1);
        assert_eq!(s.by_alias.get("a"), None);

        // 两条都过期：计数清零，但「最近一条」仍然保留。
        let s = stats.summary_at(t0 + Duration::from_secs(3 * 3600));
        assert_eq!(s.counts, Counts::default());
        assert_eq!(s.last.unwrap().alias.as_deref(), Some("b"));
    }

    #[test]
    fn in_flight_guard_counts_up_and_down() {
        let stats = Arc::new(Stats::new());
        assert_eq!(stats.in_flight(), 0);
        let a = InFlight::new(stats.clone());
        let b = InFlight::new(stats.clone());
        assert_eq!(stats.in_flight(), 2);
        drop(a);
        assert_eq!(stats.in_flight(), 1);
        drop(b);
        assert_eq!(stats.in_flight(), 0);
    }
}
