//! One speed limit that all downloads share.

use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::watch;
use tokio::time::Instant;

#[derive(Clone)]
pub struct Throttle {
    /// Bytes per second. 0 means no limit.
    limit: Arc<watch::Sender<u64>>,
    /// When everything received so far is paid for.
    paid: Arc<Mutex<Instant>>,
}

impl Throttle {
    pub fn new(kilobytes: u64) -> Self {
        Self {
            limit: Arc::new(watch::Sender::new(kilobytes * 1024)),
            paid: Arc::new(Mutex::new(Instant::now())),
        }
    }

    /// Also applies at once to downloads that are waiting under the old limit.
    pub fn set(&self, kilobytes: u64) {
        let mut paid = self.paid.lock().unwrap();
        *paid = Instant::now();
        self.limit.send_replace(kilobytes * 1024);
    }

    /// Waits as long as the received bytes should have taken. Not reading in the meantime makes
    /// the server slow down.
    pub async fn received(&self, bytes: usize) {
        let mut limit = self.limit.subscribe();
        let until = {
            let mut paid = self.paid.lock().unwrap();
            let rate = *limit.borrow_and_update();
            if rate == 0 {
                return;
            }
            // Unused time is not saved up for a burst.
            *paid =
                (*paid).max(Instant::now()) + Duration::from_secs_f64(bytes as f64 / rate as f64);
            *paid
        };
        tokio::select! {
            _ = tokio::time::sleep_until(until) => {}
            _ = limit.changed() => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn parallel_downloads_share_the_limit() {
        let throttle = Throttle::new(1000);
        let start = Instant::now();
        let download = || async {
            for _ in 0..10 {
                throttle.received(10 * 1024).await;
            }
        };
        tokio::join!(download(), download(), download());
        // 300 KB at 1000 KB/s.
        let taken = start.elapsed().as_secs_f64();
        assert!((0.29..0.6).contains(&taken), "{taken}");
    }

    #[tokio::test]
    async fn a_new_limit_applies_to_waiting_downloads() {
        let throttle = Throttle::new(1);
        let start = Instant::now();
        let raise = async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            throttle.set(0);
        };
        // Would take 100 seconds.
        tokio::join!(throttle.received(100 * 1024), raise);
        throttle.received(100 * 1024).await;
        assert!(start.elapsed() < Duration::from_secs(5));
    }
}
