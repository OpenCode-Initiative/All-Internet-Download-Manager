//! Remembers, per origin, which HTTP versions worked or failed.

use crate::transport::Route;
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;
use tokio::time::Instant;

const MAX_ORIGINS: usize = 256;
/// A failure not yet proven to be caused by the HTTP version.
const SUSPECT_FOR: Duration = Duration::from_secs(30);
/// A failure followed by success over another route.
const AVOID_FOR: Duration = Duration::from_secs(10 * 60);
/// Segments on the same connection fail together: they count only once.
const SAME_FAILURE: Duration = Duration::from_secs(2);

#[derive(Default)]
pub(crate) struct History(Mutex<HashMap<String, Record>>);

struct Record {
    used: Instant,
    http3_until: Option<Instant>,
    http3_works: bool,
    /// When HTTP/3 failed after having worked.
    http3_lost: Option<Instant>,
    failures: Vec<Failure>,
}

struct Failure {
    route: Route,
    until: Instant,
    confirmed: bool,
}

impl History {
    /// `None` clears the previous advertisement.
    pub fn advertise_http3(&self, origin: &str, lifetime: Option<Duration>) {
        let until = lifetime.map(|lifetime| Instant::now() + lifetime);
        self.update(origin, |record| record.http3_until = until);
    }

    pub fn http3_advertised(&self, origin: &str) -> bool {
        let now = Instant::now();
        self.read(origin, |record| {
            record.http3_until.is_some_and(|until| until > now)
        })
    }

    pub fn http3_works(&self, origin: &str) -> bool {
        self.read(origin, |record| record.http3_works)
    }

    pub fn avoids(&self, origin: &str, route: Route) -> bool {
        let now = Instant::now();
        self.read(origin, |record| {
            record
                .failures
                .iter()
                .any(|failure| failure.route == route && failure.until > now)
        })
    }

    pub fn worked(&self, origin: &str, route: Route) {
        self.update(origin, |record| {
            let now = Instant::now();
            record
                .failures
                .retain(|failure| failure.route != route && failure.until > now);
            for failure in &mut record.failures {
                if !failure.confirmed {
                    failure.confirmed = true;
                    failure.until = now + AVOID_FOR;
                }
            }
            if route == Route::Http3 {
                record.http3_works = true;
                record.http3_lost = None;
            }
        });
    }

    pub fn failed(&self, origin: &str, route: Route) {
        self.update(origin, |record| {
            let now = Instant::now();
            if route == Route::Http3 {
                // A single drop does not undo the proof that it works.
                if std::mem::take(&mut record.http3_works) {
                    record.http3_lost = Some(now);
                }
                if record
                    .http3_lost
                    .is_some_and(|lost| now.duration_since(lost) < SAME_FAILURE)
                {
                    return;
                }
            }
            record.failures.retain(|failure| failure.route != route);
            record.failures.push(Failure {
                route,
                until: now + SUSPECT_FOR,
                confirmed: false,
            });
        });
    }

    /// A plain network failure: recent suspicions no longer point at the HTTP
    /// version.
    pub fn network_failed(&self, origin: &str) {
        self.update(origin, |record| {
            record.failures.retain(|failure| failure.confirmed);
        });
    }

    fn read(&self, origin: &str, query: impl FnOnce(&Record) -> bool) -> bool {
        self.0.lock().unwrap().get(origin).is_some_and(query)
    }

    fn update(&self, origin: &str, change: impl FnOnce(&mut Record)) {
        let now = Instant::now();
        let mut origins = self.0.lock().unwrap();
        if !origins.contains_key(origin)
            && origins.len() >= MAX_ORIGINS
            && let Some(oldest) = origins
                .iter()
                .min_by_key(|(_, record)| record.used)
                .map(|(origin, _)| origin.clone())
        {
            origins.remove(&oldest);
        }
        let record = origins.entry(origin.to_owned()).or_insert_with(|| Record {
            used: now,
            http3_until: None,
            http3_works: false,
            http3_lost: None,
            failures: Vec::new(),
        });
        record.used = now;
        change(record);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::advance;

    const ORIGIN: &str = "https://example.com";

    #[tokio::test(start_paused = true)]
    async fn confirmed_failure_lasts_longer_but_expires() {
        let history = History::default();
        history.failed(ORIGIN, Route::Http1);
        assert!(history.avoids(ORIGIN, Route::Http1));
        assert!(!history.avoids(ORIGIN, Route::Negotiated));
        assert!(!history.avoids("https://other.com", Route::Http1));
        history.worked(ORIGIN, Route::Negotiated);
        advance(SUSPECT_FOR * 2).await;
        assert!(history.avoids(ORIGIN, Route::Http1));
        advance(AVOID_FOR).await;
        assert!(!history.avoids(ORIGIN, Route::Http1));
    }

    #[tokio::test(start_paused = true)]
    async fn unconfirmed_failure_expires_soon() {
        let history = History::default();
        history.failed(ORIGIN, Route::Http1);
        advance(SUSPECT_FOR).await;
        assert!(!history.avoids(ORIGIN, Route::Http1));
        // Too late to prove anything.
        history.worked(ORIGIN, Route::Negotiated);
        assert!(!history.avoids(ORIGIN, Route::Http1));
    }

    #[tokio::test(start_paused = true)]
    async fn general_outage_condemns_nothing() {
        let history = History::default();
        history.failed(ORIGIN, Route::Http3);
        history.network_failed(ORIGIN);
        history.worked(ORIGIN, Route::Negotiated);
        assert!(!history.avoids(ORIGIN, Route::Http3));
    }

    #[tokio::test(start_paused = true)]
    async fn proven_http3_survives_one_failure() {
        let history = History::default();
        history.worked(ORIGIN, Route::Http3);
        // Several segments on the same connection.
        for _ in 0..4 {
            history.failed(ORIGIN, Route::Http3);
        }
        assert!(!history.avoids(ORIGIN, Route::Http3));
        assert!(!history.http3_works(ORIGIN));
        advance(SAME_FAILURE).await;
        history.failed(ORIGIN, Route::Http3);
        assert!(history.avoids(ORIGIN, Route::Http3));
        history.worked(ORIGIN, Route::Http3);
        assert!(!history.avoids(ORIGIN, Route::Http3));
    }

    #[tokio::test(start_paused = true)]
    async fn http3_advertisement_expires_and_can_be_cleared() {
        let history = History::default();
        let minute = Duration::from_secs(60);
        history.advertise_http3(ORIGIN, Some(minute));
        assert!(history.http3_advertised(ORIGIN));
        advance(minute).await;
        assert!(!history.http3_advertised(ORIGIN));
        history.advertise_http3(ORIGIN, Some(minute));
        history.advertise_http3(ORIGIN, None);
        assert!(!history.http3_advertised(ORIGIN));
    }

    #[tokio::test(start_paused = true)]
    async fn size_is_limited_and_the_least_used_leaves() {
        let history = History::default();
        history.failed("oldest", Route::Http1);
        for n in 0..MAX_ORIGINS {
            advance(Duration::from_millis(1)).await;
            history.failed("used", Route::Http1);
            history.failed(&n.to_string(), Route::Http1);
        }
        assert_eq!(history.0.lock().unwrap().len(), MAX_ORIGINS);
        assert!(!history.avoids("oldest", Route::Http1));
        assert!(history.avoids("used", Route::Http1));
    }
}
