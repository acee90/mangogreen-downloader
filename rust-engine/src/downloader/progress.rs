use std::time::Instant;

use crate::models::AppState;

/// One change to a queue entry. `None` leaves the old value, except for speed and ETA,
/// which are cleared.
#[derive(Default)]
pub struct Update {
    pub percent: Option<f64>,
    pub speed: Option<f64>,
    pub eta: Option<f64>,
    pub downloaded: Option<u64>,
    pub total: Option<u64>,
    pub msg: Option<&'static str>,
}

/// Reports on one queue entry.
#[derive(Clone, Copy)]
pub struct Progress<'a> {
    pub state: &'a AppState,
    pub url: &'a str,
}

impl Progress<'_> {
    pub async fn report(&self, status: &str, update: Update) {
        let mut guard = self.state.store.write().await;
        let Some(entry) = guard.queue.get_mut(self.url) else {
            return;
        };
        entry.status = status.to_string();
        entry.speed = update.speed;
        entry.eta = update.eta;
        if update.percent.is_some() {
            entry.percent = update.percent;
        }
        if update.downloaded.is_some() {
            entry.downloaded_bytes = update.downloaded;
        }
        if update.total.is_some() {
            entry.estimated_size = update.total;
            entry.size = update.total;
        }
        if let Some(msg) = update.msg {
            entry.msg = Some(msg.to_string());
        }
    }
}

/// Average speed since the start, per second.
pub fn rate(amount: u64, since: Instant) -> f64 {
    amount as f64 / since.elapsed().as_secs_f64().max(0.001)
}
