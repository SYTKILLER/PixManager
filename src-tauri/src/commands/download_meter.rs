use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct DownloadMeter {
    pages: usize,
    completed: usize,
    // 只保存正在传输的页，重试时直接覆盖该页的进度。
    fractions: HashMap<usize, f64>,
    received: u64,
    samples: VecDeque<(Instant, u64)>,
}

#[derive(serde::Serialize, Debug)]
pub struct Snapshot {
    completed: usize,
    pages: usize,
    percent: Option<u8>,
    bytes_per_second: u64,
}

impl DownloadMeter {
    pub fn begin(&mut self, pages: usize, completed: usize) {
        self.pages = pages;
        self.completed = completed;
    }

    pub fn record(&mut self, page: usize, written: u64, total: Option<u64>, delta: u64) {
        if self.samples.is_empty() {
            self.samples.push_back((Instant::now(), 0));
        }
        self.received += delta;
        if let Some(size) = total.filter(|n| *n > 0) {
            self.fractions.insert(page, written as f64 / size as f64);
        } else {
            self.fractions.remove(&page);
        }
    }

    pub fn complete(&mut self, page: usize) {
        self.fractions.remove(&page);
        self.completed += 1;
    }

    pub fn snapshot(&mut self, now: Instant) -> Option<Snapshot> {
        // 等首个响应头，避免断点续传时先闪回 0%。
        if self.samples.is_empty() {
            return None;
        }
        let cutoff = Duration::from_secs(2);
        while self.samples.len() > 1 && now.duration_since(self.samples[1].0) >= cutoff {
            self.samples.pop_front();
        }
        let (start, bytes) = self.samples[0];
        let elapsed = now.duration_since(start).as_secs_f64();
        let bytes_per_second = if elapsed > 0.0 {
            ((self.received - bytes) as f64 / elapsed).round() as u64
        } else {
            0
        };
        self.samples.push_back((now, self.received));
        let percent = if self.pages == 1 && self.fractions.is_empty() && self.completed == 0 {
            None
        } else {
            let done = self.completed as f64 + self.fractions.values().sum::<f64>();
            Some(((done * 100.0 / self.pages as f64).floor() as u8).min(100))
        };
        Some(Snapshot {
            pages: self.pages,
            completed: self.completed,
            percent,
            bytes_per_second,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concurrent_pages_and_resume() {
        let mut m = DownloadMeter::default();
        m.begin(10, 3);
        assert!(m.snapshot(Instant::now()).is_none());
        m.record(3, 400, Some(1000), 0);
        m.record(3, 500, Some(1000), 100);
        m.record(4, 200, Some(1000), 200);
        let start = m.samples[0].0;
        let tick = m.snapshot(start + Duration::from_millis(500)).unwrap();
        assert_eq!(
            (tick.completed, tick.percent, tick.bytes_per_second),
            (3, Some(37), 600)
        );
        m.complete(3);
        m.record(4, 0, Some(1000), 0);
        let tick = m.snapshot(start + Duration::from_millis(2500)).unwrap();
        assert_eq!(
            (tick.completed, tick.percent, tick.bytes_per_second),
            (4, Some(40), 0)
        );
    }

    #[test]
    fn transfer_event_matches_frontend() {
        use crate::commands::online::OnlineDownloadProgress;
        let mut m = DownloadMeter::default();
        m.begin(1, 0);
        m.record(0, 180, Some(300), 0);
        let tick = m.snapshot(Instant::now()).unwrap();
        assert_eq!(
            serde_json::to_value(OnlineDownloadProgress::Transfer(tick)).unwrap(),
            serde_json::json!({
                "phase": "transfer", "completed": 0, "pages": 1, "percent": 60,
                "bytes_per_second": 0
            })
        );
    }

    #[test]
    fn unknown_size_still_has_speed() {
        let mut m = DownloadMeter::default();
        m.begin(1, 0);
        m.record(0, 250, None, 250);
        let tick = m.snapshot(m.samples[0].0 + Duration::from_secs(1)).unwrap();
        assert_eq!((tick.percent, tick.bytes_per_second), (None, 250));
    }
}
