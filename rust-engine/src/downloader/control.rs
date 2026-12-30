//! Cancelling and pausing a job from outside.

use std::time::{Duration, Instant};
use tokio::sync::watch;

use super::limiter::JobLimiter;

/// The switches of one job, kept with its queue entry.
pub struct JobControl {
    pub cancel: watch::Sender<bool>,
    pub pause: watch::Sender<bool>,
}

/// The job's side of `JobControl`.
pub struct JobSignals {
    pub cancel: watch::Receiver<bool>,
    pub pause: watch::Receiver<bool>,
}

pub fn job_control() -> (JobControl, JobSignals) {
    let (cancel, cancelled) = watch::channel(false);
    let (pause, paused) = watch::channel(false);
    let signals = JobSignals {
        cancel: cancelled,
        pause: paused,
    };
    (JobControl { cancel, pause }, signals)
}

/// Waits forever if the switch is gone.
pub async fn wait_until(rx: &mut watch::Receiver<bool>, value: bool) {
    if rx.wait_for(|current| *current == value).await.is_err() {
        std::future::pending::<()>().await;
    }
}

/// Whether the job may transfer data now.
#[derive(Clone, Copy, Default)]
pub struct Gate {
    open: bool,
    /// How long the gate has been closed in all, which does not count for the speed.
    idle: Duration,
}

#[cfg(test)]
impl Gate {
    pub fn opened() -> Self {
        Self {
            open: true,
            ..Self::default()
        }
    }
}

pub async fn wait_open(gate: &watch::Receiver<Gate>) {
    // The sender lives as long as the job.
    let _ = gate.clone().wait_for(|gate| gate.open).await;
}

/// Keeps the gate open while the job has a place among the running downloads. A paused job gives
/// its place to the next one. Never returns; the place is given back on drop.
pub async fn hold_place(
    limiter: &JobLimiter,
    pause: &mut watch::Receiver<bool>,
    gate: watch::Sender<Gate>,
) {
    let mut closed = Instant::now();
    loop {
        wait_until(pause, false).await;
        let _permit = tokio::select! {
            permit = limiter.acquire() => permit,
            _ = wait_until(pause, true) => continue,
        };
        gate.send_modify(|gate| {
            gate.open = true;
            gate.idle += closed.elapsed();
        });
        wait_until(pause, true).await;
        gate.send_modify(|gate| gate.open = false);
        closed = Instant::now();
    }
}

/// Measures the time that a job was not paused.
pub struct Clock<'a> {
    gate: &'a watch::Receiver<Gate>,
    start: Instant,
    idle: Duration,
}

impl<'a> Clock<'a> {
    pub fn start(gate: &'a watch::Receiver<Gate>) -> Self {
        let idle = gate.borrow().idle;
        let start = Instant::now();
        Self { gate, start, idle }
    }

    /// Average speed since the start, per second.
    pub fn rate(&self, amount: u64) -> f64 {
        let paused = self.gate.borrow().idle - self.idle;
        let active = self.start.elapsed().saturating_sub(paused);
        amount as f64 / active.as_secs_f64().max(0.001)
    }
}
