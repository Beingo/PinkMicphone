//! 防抖状态机（backend 实现，见 docs/ARCH.md §4.1）。
//!
//! 串口采样是离散的：`update` 每个采样周期被调用一次，传入**当前时间**与
//! **当前电平**。只有电平连续稳定 `debounce_ms` 毫秒才被接受并产生一个
//! [`Edge`]；抖动（小于该时间的跳变）被吞掉。按下与松开使用同一个时间参数。
//!
//! 设计上不阻塞、不做内部计时，时间完全由调用方传入（engine 线程每 tick
//! 调用一次），因此单元测试可以用 `Instant` 构造任意时间序列。

use std::time::{Duration, Instant};

/// 一个**已接受**的电平边沿。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    /// 稳定电平从低变高（按下）。
    Pressed,
    /// 稳定电平从高变低（松开）。
    Released,
}

/// 单路信号的防抖器。一路输入一个实例。
#[derive(Debug, Clone)]
pub struct Debouncer {
    /// 最近一次被接受的稳定电平（逻辑电平，按下 = true）。
    stable: bool,
    /// 最近一次采样到的原始电平；`candidate == stable` 表示当前没有待确认跳变。
    candidate: bool,
    /// 原始电平第一次与 `stable` 不同（或再次跳变）的时间点。
    since: Instant,
}

impl Debouncer {
    /// 用初始电平创建；初始电平不产生边沿。
    pub fn new(initial: bool, now: Instant) -> Self {
        Self { stable: initial, candidate: initial, since: now }
    }

    /// 喂入原始电平与当前时间；接受新电平返回 `Some(Edge)`，否则 `None`。
    ///
    /// - 原始电平仍等于稳定电平：丢弃之前的候选跳变，返回 `None`。
    /// - 原始电平与候选电平不同（刚跳变或再次抖动）：重新计时，返回 `None`。
    /// - 候选电平已持续满 `debounce_ms`：接受为新的稳定电平并返回对应边沿。
    pub fn update(&mut self, raw: bool, debounce_ms: u32, now: Instant) -> Option<Edge> {
        if raw == self.stable {
            // 回到稳定电平：任何未确认的跳变都作废。
            self.candidate = raw;
            self.since = now;
            return None;
        }

        if self.candidate != raw {
            // 新的跳变（或抖动）：从当前时间重新计时。
            self.candidate = raw;
            self.since = now;
            return None;
        }

        // 候选电平一直保持不变，检查是否已满阈值。
        let held = now.saturating_duration_since(self.since);
        if held < Duration::from_millis(debounce_ms as u64) {
            return None;
        }

        // 接受新电平。只在这里产生边沿，因此“稳定后只触发一次”。
        self.stable = raw;
        self.since = now;
        Some(if raw { Edge::Pressed } else { Edge::Released })
    }

    /// 当前已接受的稳定电平（按下 = true）。
    #[allow(dead_code)] // 契约 API（ARCH §4.1），engine 状态快照尚未接入。
    pub fn stable(&self) -> bool {
        self.stable
    }

    /// 强制重置到指定电平（换端口 / 改取反时调用），不产生边沿。
    #[allow(dead_code)] // 契约 API（ARCH §4.1），换端口/改取反的接入点。
    pub fn reset(&mut self, level: bool, now: Instant) {
        self.stable = level;
        self.candidate = level;
        self.since = now;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    /// 构造一个固定基准时间，配合 `at` 生成确定的时间序列。
    fn base() -> Instant {
        Instant::now()
    }

    fn at(base: Instant, ms: u64) -> Instant {
        base + Duration::from_millis(ms)
    }

    /// 抖动序列（每次跳变都小于 15ms）不应触发任何边沿。
    #[test]
    fn jitter_never_triggers() {
        let base = base();
        let mut d = Debouncer::new(false, base);

        assert_eq!(d.update(true, 15, at(base, 0)), None);
        assert_eq!(d.update(false, 15, at(base, 3)), None);
        assert_eq!(d.update(true, 15, at(base, 6)), None);
        assert_eq!(d.update(false, 15, at(base, 9)), None);
        assert_eq!(d.update(true, 15, at(base, 12)), None);
        assert_eq!(d.update(false, 15, at(base, 14)), None);

        assert!(!d.stable(), "抖动结束后应保持初始稳定电平");
    }

    /// 电平稳定越过阈值只触发一次；之后持续采样不再触发。
    #[test]
    fn stable_edge_fires_once() {
        let base = base();
        let mut d = Debouncer::new(false, base);

        assert_eq!(d.update(true, 15, at(base, 0)), None);
        assert_eq!(d.update(true, 15, at(base, 14)), None);
        assert_eq!(d.update(true, 15, at(base, 15)), Some(Edge::Pressed));
        assert_eq!(d.update(true, 15, at(base, 16)), None);
        assert_eq!(d.update(true, 15, at(base, 100)), None);

        assert!(d.stable());
    }

    /// 按住不放（原始电平一直为高）不重复触发。
    #[test]
    fn holding_does_not_repeat() {
        let base = base();
        let mut d = Debouncer::new(false, base);

        assert_eq!(d.update(true, 15, at(base, 0)), None);
        assert_eq!(d.update(true, 15, at(base, 15)), Some(Edge::Pressed));
        for step in 1..=20u64 {
            assert_eq!(d.update(true, 15, at(base, 15 + step * 2)), None);
        }

        assert!(d.stable());
    }

    /// 松开同样要防抖：中间的短促回弹不能产生 Released。
    #[test]
    fn release_is_debounced() {
        let base = base();
        let mut d = Debouncer::new(true, base);

        // 先稳定按下。
        assert_eq!(d.update(false, 15, at(base, 0)), None);
        assert_eq!(d.update(false, 15, at(base, 15)), Some(Edge::Released));

        // 再制造一次按下抖动，最终稳定在松开。
        assert_eq!(d.update(true, 15, at(base, 20)), None);
        assert_eq!(d.update(false, 15, at(base, 23)), None);
        assert_eq!(d.update(false, 15, at(base, 30)), None);
        assert_eq!(d.update(false, 15, at(base, 38)), Some(Edge::Released));

        assert!(!d.stable());
    }

    /// debounce_ms = 1 的边界：恰好在 1ms 时接受，0ms 时不接受。
    #[test]
    fn one_millisecond_boundary() {
        let base = base();
        let mut d = Debouncer::new(false, base);

        assert_eq!(d.update(true, 1, at(base, 0)), None);
        assert_eq!(d.update(true, 1, at(base, 0)), None, "同一时刻不应接受");
        assert_eq!(d.update(true, 1, at(base, 1)), Some(Edge::Pressed));
        assert_eq!(d.update(true, 1, at(base, 1)), None);

        assert_eq!(d.update(false, 1, at(base, 1)), None);
        assert_eq!(d.update(false, 1, at(base, 2)), Some(Edge::Released));
    }

    /// reset 立即切换稳定电平且不产生边沿，之后的防抖从新时间点开始。
    #[test]
    fn reset_is_silent_and_restarts_timer() {
        let base = base();
        let mut d = Debouncer::new(false, base);

        assert_eq!(d.update(true, 10, at(base, 0)), None);
        assert_eq!(d.update(true, 10, at(base, 10)), Some(Edge::Pressed));

        d.reset(false, at(base, 20));
        assert!(!d.stable());

        // reset 后第一次采样仍按“从该采样点重新计时”处理。
        assert_eq!(d.update(true, 10, at(base, 21)), None);
        assert_eq!(d.update(true, 10, at(base, 30)), None);
        assert_eq!(d.update(true, 10, at(base, 31)), Some(Edge::Pressed));
    }
}
