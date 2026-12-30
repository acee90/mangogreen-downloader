use std::sync::{Arc, Mutex};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// Limits how many downloads run at once, first come first served. The limit can change
/// while downloads run.
#[derive(Clone)]
pub struct JobLimiter {
    semaphore: Arc<Semaphore>,
    limit: Arc<Mutex<Limit>>,
}

struct Limit {
    max: usize,
    /// Running jobs above a lowered limit. Their places disappear when they finish.
    excess: usize,
}

/// A place among the running downloads, given back on drop.
pub struct JobPermit {
    permit: Option<OwnedSemaphorePermit>,
    limit: Arc<Mutex<Limit>>,
}

impl JobLimiter {
    pub fn new(max: usize) -> Self {
        Self {
            semaphore: Arc::new(Semaphore::new(max)),
            limit: Arc::new(Mutex::new(Limit { max, excess: 0 })),
        }
    }

    pub async fn acquire(&self) -> JobPermit {
        let permit = Arc::clone(&self.semaphore)
            .acquire_owned()
            .await
            .expect("the semaphore is never closed");
        JobPermit {
            permit: Some(permit),
            limit: Arc::clone(&self.limit),
        }
    }

    pub fn set_max(&self, max: usize) {
        let mut limit = self.limit.lock().unwrap();
        if max > limit.max {
            let added = max - limit.max;
            let kept = added.min(limit.excess);
            limit.excess -= kept;
            self.semaphore.add_permits(added - kept);
        } else {
            let removed = limit.max - max;
            limit.excess += removed - self.semaphore.forget_permits(removed);
        }
        limit.max = max;
    }
}

impl Drop for JobPermit {
    fn drop(&mut self) {
        let mut limit = self.limit.lock().unwrap();
        if limit.excess > 0 {
            limit.excess -= 1;
            if let Some(permit) = self.permit.take() {
                permit.forget();
            }
        } else {
            self.permit = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::FutureExt;

    #[tokio::test]
    async fn a_lowered_limit_counts_running_jobs() {
        let limiter = JobLimiter::new(3);
        let first = limiter.acquire().await;
        let second = limiter.acquire().await;
        limiter.set_max(1);
        assert!(limiter.acquire().now_or_never().is_none());
        drop(first);
        assert!(limiter.acquire().now_or_never().is_none());
        drop(second);
        let third = limiter.acquire().now_or_never().expect("a free place");
        assert!(limiter.acquire().now_or_never().is_none());

        limiter.set_max(2);
        let _fourth = limiter.acquire().now_or_never().expect("a free place");
        limiter.set_max(1);
        limiter.set_max(2);
        assert!(limiter.acquire().now_or_never().is_none());
        drop(third);
        assert!(limiter.acquire().now_or_never().is_some());
    }
}
