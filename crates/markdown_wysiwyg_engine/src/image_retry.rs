//! 图片加载失败的 TTL / 退避 / 次数上限状态机（D1）。
//!
//! 以稳定图片源（`ShapedImage.src`）为键共享同一失败记录：同一 src 多行/多块只看一条记录，
//! 退避到期且未超上限时只失效 gpui 图片缓存一次（`RetainAllImageCache::remove`），防每帧
//! 反复 `remove` / 重试风暴；成功后清记录、允许真实尺寸写回。
//! 时钟由调用方传入（生产 `Instant::now()`，测试注入假时钟），不依赖 sleep/真实墙钟。

use std::collections::HashMap;
use std::time::{Duration, Instant};

use gpui::SharedString;

/// 首次失败后的退避时长（第 0 次重试前等待）。
pub const IMAGE_RETRY_BASE_DELAY: Duration = Duration::from_millis(500);
/// 连续失败允许的最大重试 / 缓存失效次数（达到后不再自动重试）。
pub const IMAGE_RETRY_MAX_ATTEMPTS: u32 = 3;

/// 单张图片的失败恢复状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageRetryEntry {
    /// 最近一次观察到失败的时刻。
    pub failed_at: Instant,
    /// 已派发的重试（缓存失效）次数；0 = 初始失败尚未重试。
    pub attempts: u32,
    /// 下一次允许重试的时刻（`attempts >= IMAGE_RETRY_MAX_ATTEMPTS` 时不再生效）。
    pub next_retry: Instant,
    /// 已失效缓存并重新发起加载、等待结果（期间只轮询不重复失效）。
    pub retry_inflight: bool,
}

/// 本帧对该图片源应执行的加载策略。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageRetryAction {
    /// 无失败记录：正常发起 / 命中缓存加载。
    Load,
    /// 重试在途：调用 `load` 观察结果（缓存已含新任务，不会新建任务/再次失效）。
    Poll,
    /// 退避到期且未达上限：失效缓存一次后重新加载。
    Retry,
    /// 退避未到期或次数已耗尽：不碰缓存、不发起加载，直接画占位。
    Wait,
}

/// 退避时长：第 `attempts` 次重试失败后的等待 = base × 2^attempts（有界，attempts ≤ max）。
pub fn retry_backoff(attempts: u32) -> Duration {
    let shift = attempts.min(IMAGE_RETRY_MAX_ATTEMPTS);
    IMAGE_RETRY_BASE_DELAY.saturating_mul(1u32 << shift)
}

/// 按图片源共享的失败恢复状态表（key = 稳定 `img.src`）。
#[derive(Debug, Default)]
pub struct ImageRetryState {
    entries: HashMap<SharedString, ImageRetryEntry>,
}

impl ImageRetryState {
    pub fn new() -> Self {
        Self::default()
    }

    /// 决定本帧对该 src 的加载策略（不修改状态）。
    pub fn action(&self, src: &str, now: Instant) -> ImageRetryAction {
        let Some(e) = self.entries.get(src) else {
            return ImageRetryAction::Load;
        };
        if e.retry_inflight {
            return ImageRetryAction::Poll;
        }
        if e.attempts >= IMAGE_RETRY_MAX_ATTEMPTS {
            return ImageRetryAction::Wait;
        }
        if now < e.next_retry {
            return ImageRetryAction::Wait;
        }
        ImageRetryAction::Retry
    }

    /// 观察到加载失败：首次失败建记录（attempts=0，base 退避后重试）；重试失败则清
    /// `retry_inflight` 并按已派发次数（attempts）安排下一次退避。
    pub fn on_failure(&mut self, src: &str, now: Instant) {
        match self.entries.get_mut(src) {
            Some(e) => {
                e.retry_inflight = false;
                e.failed_at = now;
                e.next_retry = now + retry_backoff(e.attempts);
            }
            None => {
                self.entries.insert(
                    SharedString::from(src),
                    ImageRetryEntry {
                        failed_at: now,
                        attempts: 0,
                        next_retry: now + retry_backoff(0),
                        retry_inflight: false,
                    },
                );
            }
        }
    }

    /// 已到期：失效缓存前登记一次重试派发（attempts+1、inflight 置位），同帧后续行
    /// 看到 `retry_inflight` 走 `Poll`，不会重复 remove。
    pub fn on_retry_dispatched(&mut self, src: &str, now: Instant) {
        if let Some(e) = self.entries.get_mut(src) {
            e.attempts = e.attempts.saturating_add(1);
            e.retry_inflight = true;
            e.next_retry = now + retry_backoff(e.attempts);
        }
    }

    /// 加载成功：清除该 src 的失败记录。
    pub fn on_success(&mut self, src: &str) {
        self.entries.remove(src);
    }

    /// 换源 / 缓存 clear：整表清空（旧文档失败记录不落新文档）。
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// 查询某 src 当前记录（测试 / 诊断）。
    pub fn get(&self, src: &str) -> Option<&ImageRetryEntry> {
        self.entries.get(src)
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.entries.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// a/b：TTL 前不重试；到期且 attempts < max 才 Retry 一次；在途只 Poll 不重复
    /// Retry；连续失败按 base×2^attempts 退避；达到 max 后永久 Wait（无每帧风暴）。
    #[test]
    fn ttl_backoff_and_max_attempts_stop_retry_storm() {
        let mut st = ImageRetryState::new();
        let t0 = Instant::now();
        // 无失败记录：正常加载。
        assert_eq!(st.action("a.png", t0), ImageRetryAction::Load);

        // 首次失败：attempts=0，500ms 内 Wait；恰到期 Retry。
        st.on_failure("a.png", t0);
        assert_eq!(st.action("a.png", t0), ImageRetryAction::Wait);
        assert_eq!(
            st.action("a.png", t0 + Duration::from_millis(499)),
            ImageRetryAction::Wait,
            "TTL 未到绝不重试"
        );
        assert_eq!(
            st.action("a.png", t0 + Duration::from_millis(500)),
            ImageRetryAction::Retry
        );

        // 派发第 1 次重试：attempts=1、inflight；在途期间无论时间多久都只 Poll 不 Retry。
        st.on_retry_dispatched("a.png", t0 + Duration::from_millis(500));
        let e = st.get("a.png").expect("记录仍在");
        assert_eq!(e.attempts, 1);
        assert!(e.retry_inflight);
        assert_eq!(
            st.action("a.png", t0 + Duration::from_secs(10)),
            ImageRetryAction::Poll,
            "重试在途不得再次失效缓存"
        );

        // 第 1 次重试失败（t0+600ms）：退避 1000ms → t0+1600ms 才可再试。
        let t1 = t0 + Duration::from_millis(600);
        st.on_failure("a.png", t1);
        assert!(!st.get("a.png").unwrap().retry_inflight);
        assert_eq!(st.action("a.png", t1 + Duration::from_millis(999)), ImageRetryAction::Wait);
        assert_eq!(st.action("a.png", t1 + Duration::from_millis(1000)), ImageRetryAction::Retry);

        // 第 2 次重试失败（t2=t0+2000ms）：退避 2000ms → t0+4000ms 可再试。
        let t2 = t0 + Duration::from_millis(2000);
        st.on_retry_dispatched("a.png", t1 + Duration::from_millis(1000));
        assert_eq!(st.get("a.png").unwrap().attempts, 2);
        st.on_failure("a.png", t2);
        assert_eq!(st.action("a.png", t2 + Duration::from_millis(1999)), ImageRetryAction::Wait);
        assert_eq!(st.action("a.png", t2 + Duration::from_millis(2000)), ImageRetryAction::Retry);

        // 第 3 次重试（最后一次）失败 → attempts=max，此后任何时候都 Wait。
        let t3 = t0 + Duration::from_millis(4000);
        st.on_retry_dispatched("a.png", t3);
        assert_eq!(st.get("a.png").unwrap().attempts, IMAGE_RETRY_MAX_ATTEMPTS);
        st.on_failure("a.png", t3);
        assert_eq!(
            st.action("a.png", t3 + Duration::from_secs(86_400)),
            ImageRetryAction::Wait,
            "达到次数上限后不再重试"
        );
        assert_eq!(st.get("a.png").unwrap().attempts, IMAGE_RETRY_MAX_ATTEMPTS);
    }

    /// d：同一 src 多行共享一条记录；其它 src 互不影响；成功/clear 清空记录。
    #[test]
    fn failure_record_shared_by_src_and_cleared_on_success_or_clear() {
        let mut st = ImageRetryState::new();
        let t0 = Instant::now();
        st.on_failure("shared.png", t0);
        assert_eq!(st.len(), 1, "同一 src 只记一条（多行共享）");
        assert_eq!(st.action("shared.png", t0), ImageRetryAction::Wait);
        assert_eq!(st.action("other.png", t0), ImageRetryAction::Load);
        st.on_success("shared.png");
        assert!(st.get("shared.png").is_none());
        assert_eq!(st.action("shared.png", t0), ImageRetryAction::Load);

        st.on_failure("a.png", t0);
        st.on_failure("b.png", t0);
        assert_eq!(st.len(), 2);
        st.clear();
        assert_eq!(st.len(), 0);
        assert_eq!(st.action("a.png", t0), ImageRetryAction::Load);
    }
}
