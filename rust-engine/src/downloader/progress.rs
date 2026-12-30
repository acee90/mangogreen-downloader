use mangogreen_extractor::MediaInfo;
use tokio::sync::watch;

use super::control::{Clock, Gate, wait_open};
use crate::models::AppState;

/// The status of an entry whose job waits for the user.
pub const PAUSED: &str = "paused";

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
    /// The URL that was added, which identifies the entry.
    pub id: &'a str,
    gate: &'a watch::Receiver<Gate>,
    share: Share,
}

/// The part of a job that one of its files makes up.
#[derive(Clone, Copy)]
struct Share {
    /// Fractions of the whole job.
    from: f64,
    to: f64,
    /// Bytes of the files before this one.
    before: u64,
}

impl<'a> Progress<'a> {
    pub fn new(state: &'a AppState, id: &'a str, gate: &'a watch::Receiver<Gate>) -> Self {
        let share = Share {
            from: 0.0,
            to: 1.0,
            before: 0,
        };
        Self {
            state,
            id,
            gate,
            share,
        }
    }

    /// Waits while the job is paused.
    pub async fn ready(&self) {
        wait_open(self.gate).await;
    }

    /// Called for all received media data: waits as the speed limit and a pause demand.
    pub async fn received(&self, bytes: usize) {
        self.state.throttle.received(bytes).await;
        self.ready().await;
    }

    pub fn clock(&self) -> Clock<'a> {
        Clock::start(self.gate)
    }

    /// Reports on one file as a part of the whole job.
    pub fn part(self, from: f64, to: f64, before: u64) -> Self {
        let share = Share { from, to, before };
        Self { share, ..self }
    }

    pub fn is_last_part(&self) -> bool {
        self.share.to >= 1.0
    }

    pub async fn report(&self, status: &str, update: Update) {
        let update = self.share.scale(update);
        let mut guard = self.state.store.write().await;
        let Some(entry) = guard.queue.get_mut(self.id) else {
            return;
        };
        // What was under way when the user paused still arrives.
        let paused = entry.status == PAUSED;
        if !paused {
            entry.status = status.to_string();
            entry.speed = update.speed;
            entry.eta = update.eta;
        }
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
        if let Some(msg) = update.msg.filter(|_| !paused) {
            entry.msg = Some(msg.to_string());
        }
    }

    /// Shows what the extractor found out about the entry.
    pub async fn describe(&self, info: &MediaInfo, title: &str) {
        let mut guard = self.state.store.write().await;
        if let Some(entry) = guard.queue.get_mut(self.id) {
            entry.title = title.to_string();
            entry.filename = None;
            entry.thumbnail = info
                .thumbnail
                .clone()
                .filter(|url| url.starts_with("https://") || url.starts_with("http://"));
        }
    }
}

impl Share {
    fn scale(&self, update: Update) -> Update {
        if self.before == 0 && self.to >= 1.0 {
            return update;
        }
        // The sizes of the files after this one are guessed from the shares.
        let rest = (1.0 - self.to) / (self.to - self.from).max(0.001);
        let after = update.total.map(|t| (t as f64 * rest) as u64);
        Update {
            percent: update
                .percent
                .map(|p| self.from * 100.0 + p * (self.to - self.from)),
            eta: update.eta.map(|eta| match (after, update.speed) {
                (Some(after), Some(speed)) if speed >= 1.0 => eta + after as f64 / speed,
                _ => eta,
            }),
            downloaded: update.downloaded.map(|n| self.before + n),
            total: update
                .total
                .map(|t| self.before + t + after.unwrap_or_default()),
            ..update
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_add_up_to_the_whole_job() {
        let update = |percent, downloaded, total| Update {
            percent: Some(percent),
            speed: Some(10.0),
            eta: Some(0.0),
            downloaded: Some(downloaded),
            total: Some(total),
            msg: None,
        };
        let share = |from, to, before| Share { from, to, before };
        let video = share(0.0, 0.8, 0).scale(update(50.0, 400, 800));
        assert_eq!(video.percent, Some(40.0));
        assert_eq!(video.total, Some(999)); // 1000, rounded down
        let audio = share(0.8, 1.0, 800).scale(update(50.0, 100, 200));
        assert_eq!(audio.percent.map(f64::round), Some(90.0));
        assert_eq!((audio.downloaded, audio.total), (Some(900), Some(1000)));
    }
}
