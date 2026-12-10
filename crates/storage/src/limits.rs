//! Speed limits in effect: each download chains to its queue, and the queue to the global one.

use crate::Result;
use crate::store::Store;
use crate::types::best_rule;
use aidm_core::{Limiter, Url};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError, Weak};

pub(crate) struct Limits(Mutex<State>);

struct State {
    global: Arc<Limiter>,
    queues: HashMap<i64, Arc<Limiter>>,
    /// Only the running ones: the engine holds the strong reference.
    downloads: HashMap<i64, Weak<Limiter>>,
}

impl Limits {
    pub fn new() -> Self {
        Self(Mutex::new(State {
            global: Arc::new(Limiter::new(0)),
            queues: HashMap::new(),
            downloads: HashMap::new(),
        }))
    }

    /// Limiter for a download that is about to start.
    pub fn start(&self, store: &Store, id: i64) -> Result<Arc<Limiter>> {
        let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let limiter = Arc::new(Limiter::new(0));
        state.downloads.insert(id, Arc::downgrade(&limiter));
        state.update(store)?;
        Ok(limiter)
    }

    /// Applies what is in the database to the running downloads.
    pub fn update(&self, store: &Store) -> Result<()> {
        // The database is read under the lock, so old values never win over new ones.
        let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        state.update(store)
    }
}

impl State {
    fn update(&mut self, store: &Store) -> Result<()> {
        let (settings, _) = store.settings()?;
        self.global
            .set_rate(settings.total_speed_limit.unwrap_or(0));

        let queues = store.queues()?;
        self.queues
            .retain(|id, _| queues.iter().any(|queue| queue.id == *id));
        for queue in &queues {
            let limiter = self.queues.entry(queue.id).or_insert_with(|| {
                let limiter = Limiter::new(0);
                limiter.set_next(Some(self.global.clone()));
                Arc::new(limiter)
            });
            limiter.set_rate(queue.speed_limit.unwrap_or(0));
        }

        self.downloads
            .retain(|_, limiter| limiter.strong_count() > 0);
        if self.downloads.is_empty() {
            return Ok(());
        }
        let rules = store.rules()?;
        for (&id, limiter) in &self.downloads {
            let Some(limiter) = limiter.upgrade() else {
                continue;
            };
            let download = store.record(id)?.download;
            let url = Url::parse(&download.url).ok();
            let host = url.as_ref().and_then(Url::host_str).unwrap_or_default();
            let rule = best_rule(rules.iter().map(|stored| &stored.rule).collect(), host);
            let rate = download
                .speed_limit
                .or(rule.and_then(|rule| rule.speed_limit))
                .or(settings.speed_limit);
            limiter.set_next(self.queues.get(&download.queue_id).cloned());
            limiter.set_rate(rate.unwrap_or(0));
        }
        Ok(())
    }
}
