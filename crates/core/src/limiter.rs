use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Notify;
use tokio::time::{Instant, sleep};

/// Timer lag that may be made up for. Without it, small chunks would be bound
/// to the system timer resolution (about 15 ms on Windows).
const CATCH_UP: f64 = 0.1;
/// Caps only each individual sleep: the wait continues if budget is still short.
const MAX_SLEEP: f64 = 3600.0;
/// How many slices fit in one second of rate.
const SLICES: u64 = 20;
const MAX_SLICE: u64 = 64 * 1024;

/// A speed limit that can be shared by several connections and downloads, and
/// adjusted while in use.
pub struct Limiter {
    state: Mutex<State>,
    /// The rate or the queue changed.
    changed: Notify,
    /// The next limiter in the chain changed.
    moved: Notify,
}

/// A queue of bytes: each newcomer reserves its tail and waits for its turn.
struct State {
    rate: u64,
    reserved: f64,
    released: f64,
    updated: Instant,
    next: Option<Arc<Limiter>>,
}

impl State {
    fn update(&mut self) {
        let now = Instant::now();
        let rate = self.rate as f64;
        let elapsed = now.duration_since(self.updated).as_secs_f64();
        self.updated = now;
        // Idle time does not build up budget beyond the catch-up allowance.
        self.released = (self.released + elapsed * rate).min(self.reserved + CATCH_UP * rate);
    }
}

impl Limiter {
    /// `rate` in bytes per second. Zero means unlimited.
    pub fn new(rate: u64) -> Self {
        Self {
            state: Mutex::new(State {
                rate,
                reserved: 0.0,
                released: 0.0,
                updated: Instant::now(),
                next: None,
            }),
            changed: Notify::new(),
            moved: Notify::new(),
        }
    }

    /// Takes effect immediately, including for those already waiting.
    pub fn set_rate(&self, rate: u64) {
        let mut state = self.state.lock().unwrap();
        state.update();
        state.rate = rate;
        if rate == 0 {
            state.released = state.reserved;
        }
        drop(state);
        self.changed.notify_waiters();
    }

    pub fn rate(&self) -> u64 {
        self.state.lock().unwrap().rate
    }

    /// Chains another limiter, which then also applies here, as in download,
    /// queue, and global. Takes effect immediately, including for those waiting.
    ///
    /// The chain must not have cycles: `acquire` would never finish.
    pub fn set_next(&self, next: Option<Arc<Limiter>>) {
        let mut state = self.state.lock().unwrap();
        let same = match (&state.next, &next) {
            (Some(old), Some(new)) => Arc::ptr_eq(old, new),
            (None, None) => true,
            _ => false,
        };
        // Notifying without a change would make waiters lose their place in the queue.
        if same {
            return;
        }
        let old = std::mem::replace(&mut state.next, next);
        drop(state);
        self.moved.notify_waiters();
        drop(old);
    }

    /// Counts `bytes` already received and waits until they fit this limiter and
    /// the following ones in the chain. If the wait is abandoned, they no longer count.
    pub async fn acquire(&self, bytes: usize) {
        self.acquire_here(bytes).await;
        loop {
            // Created before the lookup, so no notification is missed.
            let moved = self.moved.notified();
            let Some(next) = self.next() else { return };
            tokio::select! {
                () = next.acquire_boxed(bytes) => return,
                () = moved => {}
            }
        }
    }

    /// How many bytes to take at a time to receive gradually, based on the
    /// lowest rate in the chain. `None` if there is no limit.
    pub fn slice(&self) -> Option<usize> {
        let mut slowest = None;
        let mut next = None;
        loop {
            let (rate, following) = {
                let limiter = next.as_deref().unwrap_or(self);
                (limiter.rate(), limiter.next())
            };
            if rate > 0 {
                slowest = Some(slowest.map_or(rate, |slowest: u64| slowest.min(rate)));
            }
            if following.is_none() {
                return slowest.map(|rate| (rate / SLICES).clamp(1, MAX_SLICE) as usize);
            }
            next = following;
        }
    }

    fn next(&self) -> Option<Arc<Limiter>> {
        self.state.lock().unwrap().next.clone()
    }

    /// The recursion in `acquire` needs a type with a known size.
    fn acquire_boxed(&self, bytes: usize) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(self.acquire(bytes))
    }

    async fn acquire_here(&self, bytes: usize) {
        let mut turn: Option<Turn> = None;
        loop {
            let changed = self.changed.notified();
            let wait = {
                let mut state = self.state.lock().unwrap();
                if state.rate == 0 {
                    // `set_rate` already released everyone in the queue.
                    if let Some(turn) = &mut turn {
                        turn.bytes = 0.0;
                    }
                    return;
                }
                state.update();
                let turn = turn.get_or_insert_with(|| {
                    state.reserved += bytes as f64;
                    Turn {
                        limiter: self,
                        bytes: bytes as f64,
                        end: state.reserved,
                    }
                });
                let missing = turn.end - state.released;
                // Less than one byte is just rounding.
                if missing < 1.0 {
                    turn.bytes = 0.0;
                    None
                } else {
                    Some((missing / state.rate as f64).min(MAX_SLEEP))
                }
            };
            let Some(wait) = wait else { return };
            tokio::select! {
                () = sleep(Duration::from_secs_f64(wait)) => {}
                () = changed => {}
            }
        }
    }
}

/// A place in the queue. Gives the bytes back if the wait is abandoned.
struct Turn<'a> {
    limiter: &'a Limiter,
    bytes: f64,
    end: f64,
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        if self.bytes > 0.0 {
            let mut state = self.limiter.state.lock().unwrap();
            state.released = (state.released + self.bytes).min(state.reserved);
            drop(state);
            self.limiter.changed.notify_waiters();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::timeout;

    fn assert_seconds(start: Instant, expected: f64) {
        let elapsed = start.elapsed().as_secs_f64();
        assert!((elapsed - expected).abs() < 0.15, "{elapsed} s");
    }

    fn acquire(limiter: &Arc<Limiter>, bytes: usize) -> tokio::task::JoinHandle<()> {
        let limiter = limiter.clone();
        tokio::spawn(async move { limiter.acquire(bytes).await })
    }

    #[tokio::test(start_paused = true)]
    async fn new_rate_applies_to_who_is_waiting() {
        let limiter = Arc::new(Limiter::new(1));
        let start = Instant::now();
        let waiting = acquire(&limiter, 1_000_000);
        sleep(Duration::from_secs(1)).await;
        limiter.set_rate(500_000);
        assert_eq!(limiter.rate(), 500_000);
        waiting.await.unwrap();
        assert_seconds(start, 3.0);

        let start = Instant::now();
        let waiting = acquire(&limiter, 1_000_000);
        sleep(Duration::from_secs(1)).await;
        limiter.set_rate(100_000);
        waiting.await.unwrap();
        // Half is left, now five times slower.
        assert!(start.elapsed() > Duration::from_secs(5));
        assert!(start.elapsed() < Duration::from_secs(7));
    }

    #[tokio::test(start_paused = true)]
    async fn zero_releases_everyone_and_leaves_no_debt() {
        let limiter = Arc::new(Limiter::new(1));
        let start = Instant::now();
        let waiting = [
            acquire(&limiter, 1_000_000),
            acquire(&limiter, 1_000_000_000),
        ];
        sleep(Duration::from_millis(10)).await;
        limiter.set_rate(0);
        for task in waiting {
            task.await.unwrap();
        }
        limiter.acquire(usize::MAX).await;
        limiter.set_rate(1000);
        limiter.acquire(1000).await;
        assert_seconds(start, 1.0);
    }

    #[tokio::test(start_paused = true)]
    async fn concurrent_users_share_the_rate() {
        let limiter = Arc::new(Limiter::new(1_000_000));
        let start = Instant::now();
        let mut tasks = Vec::new();
        for _ in 0..2 {
            let limiter = limiter.clone();
            tasks.push(tokio::spawn(async move {
                for _ in 0..100 {
                    limiter.acquire(10_000).await;
                }
                start.elapsed()
            }));
        }
        for task in tasks {
            let elapsed = task.await.unwrap().as_secs_f64();
            // Each one takes twice as long as it would alone.
            assert!((1.8..2.1).contains(&elapsed), "{elapsed} s");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn idle_time_is_not_saved_for_later() {
        let limiter = Limiter::new(1000);
        sleep(Duration::from_secs(60)).await;
        let start = Instant::now();
        limiter.acquire(5000).await;
        assert_seconds(start, 5.0);
    }

    #[tokio::test(start_paused = true)]
    async fn waits_longer_than_the_sleep_cap() {
        let limiter = Limiter::new(1);
        let hours = timeout(Duration::from_secs(7100), limiter.acquire(7200));
        assert!(hours.await.is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn chain_is_respected_to_the_end() {
        let limiters = [0, 1000, 100].map(|rate| Arc::new(Limiter::new(rate)));
        limiters[0].set_next(Some(limiters[1].clone()));
        limiters[1].set_next(Some(limiters[2].clone()));
        let start = Instant::now();
        for _ in 0..10 {
            limiters[0].acquire(100).await;
        }
        assert!(start.elapsed() >= Duration::from_millis(9800));
        assert!(start.elapsed() < Duration::from_millis(10300));
    }

    #[tokio::test]
    async fn slice_follows_the_slowest_of_the_chain() {
        let limiters = [0, 1_000_000, 200_000].map(|rate| Arc::new(Limiter::new(rate)));
        assert_eq!(limiters[0].slice(), None);
        limiters[0].set_next(Some(limiters[1].clone()));
        assert_eq!(limiters[0].slice(), Some(50_000));
        limiters[1].set_next(Some(limiters[2].clone()));
        assert_eq!(limiters[0].slice(), Some(10_000));
        limiters[2].set_rate(1);
        assert_eq!(limiters[0].slice(), Some(1));
        assert_eq!(Limiter::new(u64::MAX).slice(), Some(64 * 1024));
    }

    #[tokio::test(start_paused = true)]
    async fn changing_the_chain_moves_who_is_waiting() {
        let download = Arc::new(Limiter::new(0));
        let queue = Arc::new(Limiter::new(0));
        let slow = Arc::new(Limiter::new(1));
        download.set_next(Some(queue.clone()));
        queue.set_next(Some(slow.clone()));
        let start = Instant::now();
        let waiting = acquire(&download, 1_000_000);
        sleep(Duration::from_secs(1)).await;
        // The change happens in the middle of the chain.
        queue.set_next(Some(Arc::new(Limiter::new(500_000))));
        waiting.await.unwrap();
        assert_seconds(start, 3.0);

        // The waiter that left did not leave debt in the old queue.
        slow.set_rate(1000);
        let start = Instant::now();
        slow.acquire(1000).await;
        assert_seconds(start, 1.0);

        let waiting = acquire(&slow, 1_000_000);
        slow.set_next(Some(Arc::new(Limiter::new(1))));
        slow.set_rate(0);
        sleep(Duration::from_secs(1)).await;
        assert!(!waiting.is_finished());
        slow.set_next(None);
        timeout(Duration::from_secs(1), waiting)
            .await
            .expect("kept waiting on the removed limiter")
            .unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn abandoned_wait_frees_the_queue() {
        let limiter = Arc::new(Limiter::new(1000));
        let start = Instant::now();
        let abandoned = acquire(&limiter, 1_000_000);
        tokio::task::yield_now().await;
        let waiting = acquire(&limiter, 1000);
        tokio::task::yield_now().await;
        abandoned.abort();
        waiting.await.unwrap();
        assert_seconds(start, 1.0);
    }
}
