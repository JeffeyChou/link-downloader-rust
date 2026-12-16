//! Per-file adaptive upstream limit. A permit belongs to a network read,
//! never to an idle Gopeed connection or a cache hit.
use crate::model::Fault;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

#[derive(Clone, Default)]
pub(crate) struct Limits(Arc<Mutex<HashMap<String, Arc<Window>>>>);
pub(super) struct Window {
    state: Mutex<Rate>,
    notify: Notify,
}
struct Rate {
    fixed: u8,
    limit: u8,
    active: u8,
    started: Instant,
    bytes: u64,
    baseline: Option<(u8, f64)>,
    hold_until: Instant,
    last: f64,
    last_block: Option<Instant>,
}
impl Rate {
    fn new(fixed: u8, now: Instant) -> Self {
        Self {
            fixed,
            limit: if fixed == 0 { 2 } else { fixed },
            active: 0,
            started: now,
            bytes: 0,
            baseline: None,
            hold_until: now,
            last: 0.,
            last_block: None,
        }
    }
    fn observe(&mut self, now: Instant, bytes: u64, throttled: bool) {
        if bytes > 0 {
            self.last_block = Some(now);
        }
        if throttled && self.fixed == 0 {
            self.limit = (self.limit / 2).max(1);
            self.baseline = None;
            self.hold_until = now + Duration::from_secs(45);
            self.started = now;
            self.bytes = 0;
            return;
        }
        self.bytes = self.bytes.saturating_add(bytes);
        let elapsed = now.duration_since(self.started);
        if elapsed < Duration::from_secs(6)
            || self.bytes < super::gopeed::BLOCK * u64::from(self.limit)
        {
            return;
        }
        self.last = self.bytes as f64 / elapsed.as_secs_f64();
        self.started = now;
        self.bytes = 0;
        if self.fixed != 0 || now < self.hold_until {
            return;
        }
        if let Some((previous, rate)) = self.baseline.take()
            && self.last < rate * 1.12
        {
            self.limit = previous;
            self.hold_until = now + Duration::from_secs(90);
            return;
        }
        if self.limit < 16 {
            self.baseline = Some((self.limit, self.last));
            self.limit = (self.limit * 2).min(16);
        }
    }
    // Gopeed times out an idle HTTP body after 15 seconds. A completed
    // adaptive window can be minutes old while slow reads are still active.
    fn reported_rate(&self, now: Instant) -> u64 {
        if self
            .last_block
            .is_none_or(|at| now.duration_since(at) >= Duration::from_secs(15))
        {
            return 0;
        }
        let elapsed = now.duration_since(self.started);
        if elapsed >= Duration::from_secs(6) {
            (self.bytes as f64 / elapsed.as_secs_f64()) as u64
        } else {
            self.last as u64
        }
    }
}
impl Limits {
    pub(super) fn active(&self) -> Vec<serde_json::Value> {
        self.0
            .lock()
            .unwrap()
            .values()
            .filter_map(|w| {
                let v = w.status();
                (v["active"] != 0).then_some(v)
            })
            .collect()
    }
    pub(super) fn get(&self, id: &str) -> Arc<Window> {
        let mut map = self.0.lock().unwrap();
        if map.len() > 512 {
            map.retain(|_, w| {
                Arc::strong_count(w) > 1
                    || w.state.lock().unwrap().started.elapsed() < Duration::from_secs(900)
            })
        }
        map.entry(id.into())
            .or_insert_with(|| {
                Arc::new(Window {
                    state: Mutex::new(Rate::new(0, Instant::now())),
                    notify: Notify::new(),
                })
            })
            .clone()
    }
}
impl Window {
    pub(super) fn configure(&self, fixed: u8) {
        let mut s = self.state.lock().unwrap();
        if s.fixed != fixed {
            let active = s.active;
            *s = Rate::new(fixed, Instant::now());
            s.active = active;
            self.notify.notify_waiters();
        }
    }
    pub(super) fn status(&self) -> serde_json::Value {
        let s = self.state.lock().unwrap();
        serde_json::json!({"automatic":s.fixed==0,"limit":s.limit,"active":s.active,"bytes_per_second":s.reported_rate(Instant::now())})
    }
    pub(super) async fn enter(&self, cancel: &CancellationToken) -> Result<Permit<'_>, Fault> {
        loop {
            let notified = self.notify.notified();
            {
                let mut s = self.state.lock().unwrap();
                let cancelled = cancel.is_cancelled();
                if crate::safety::upstream_admit(s.active.into(), s.limit.into(), cancelled) {
                    s.active += 1;
                    return Ok(Permit(self));
                }
                if cancelled {
                    return Err(Fault::cancelled());
                }
            }
            tokio::select! {_=notified=>{},_=cancel.cancelled()=>return Err(Fault::cancelled())}
        }
    }
    pub(super) fn record(&self, bytes: u64, throttled: bool) {
        self.state
            .lock()
            .unwrap()
            .observe(Instant::now(), bytes, throttled);
    }
}
pub(super) struct Permit<'a>(&'a Window);
impl Drop for Permit<'_> {
    fn drop(&mut self) {
        self.0.state.lock().unwrap().active -= 1;
        self.0.notify.notify_waiters()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ramp_plateau_and_throttle() {
        let start = Instant::now();
        let mut s = Rate::new(0, start);
        for (secs, mib, expected) in [(10, 40, 4), (20, 70, 8), (30, 74, 4), (40, 40, 4)] {
            s.observe(start + Duration::from_secs(secs), mib << 20, false);
            assert_eq!(s.limit, expected)
        }
        s.observe(start + Duration::from_secs(41), 0, true);
        assert_eq!(s.limit, 2);
        let mut fixed = Rate::new(6, start);
        fixed.observe(start + Duration::from_secs(10), 100 << 20, false);
        assert_eq!(fixed.limit, 6);
    }
    #[tokio::test]
    async fn cancellation_returns_capacity() {
        let limits = Limits::default();
        let window = limits.get("test");
        window.configure(1);
        let token = CancellationToken::new();
        let permit = window.enter(&token).await.unwrap();
        let stop = token.child_token();
        stop.cancel();
        assert!(window.enter(&stop).await.is_err());
        drop(permit);
        assert!(window.enter(&stop).await.is_err());
        assert!(window.enter(&token).await.is_ok());
    }
    #[test]
    fn old_window_does_not_report_progress_during_a_stall() {
        let start = Instant::now();
        let mut s = Rate::new(2, start);
        let at = |seconds| start + Duration::from_secs(seconds);
        s.observe(at(8), 16 << 20, false);
        assert_eq!(s.reported_rate(at(10)), 2 << 20);
        assert_eq!(s.reported_rate(at(28)), 0);
        s.observe(at(40), 4 << 20, false);
        assert_eq!(s.reported_rate(at(40)), 1 << 17);
    }
}
