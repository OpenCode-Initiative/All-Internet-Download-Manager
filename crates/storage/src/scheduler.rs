//! Single actor that decides what runs. Every download state change goes through it.

use crate::job::{self, Done};
use crate::manager::Shared;
use crate::store::{Candidate, Record};
use crate::types::*;
use crate::vault::Secret;
use crate::{Error, Result};
use aidm_core::{CancellationToken, Url};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinSet;
use tokio::time::{MissedTickBehavior, interval};

pub(crate) enum Message {
    Command(Command),
    Shutdown(oneshot::Sender<()>),
}

pub(crate) struct Command {
    pub id: i64,
    pub action: Action,
    pub reply: oneshot::Sender<Result<()>>,
}

pub(crate) enum Action {
    /// Ignores the schedule and the queue pause.
    Start,
    Resume,
    Pause,
    Restart,
    /// Ends a live recording and builds the file from what was recorded so far.
    Finish,
    Remove {
        delete_files: bool,
    },
    ReplaceUrl {
        /// Without the query, which is in `url_secret`.
        url: Url,
        url_secret: Option<Secret>,
        credentials: Option<Secret>,
    },
}

struct Running {
    cancel: CancellationToken,
    finish: CancellationToken,
    stopping: bool,
    /// Run after the engine releases the files.
    deferred: Vec<Command>,
}

impl Running {
    fn stop(&mut self) {
        self.stopping = true;
        self.cancel.cancel();
    }
}

pub(crate) struct Scheduler {
    shared: Arc<Shared>,
    running: HashMap<i64, Running>,
    jobs: JoinSet<(i64, Result<Done>)>,
    /// State of the last cycle, so only transitions are reported.
    previous: Option<(HashMap<i64, bool>, bool)>,
    failing: bool,
}

impl Scheduler {
    pub fn new(shared: Arc<Shared>) -> Self {
        Self {
            shared,
            running: HashMap::new(),
            jobs: JoinSet::new(),
            previous: None,
            failing: false,
        }
    }

    /// Ends on `Shutdown` or when every `Manager` has been dropped.
    pub async fn run(mut self, mut messages: mpsc::Receiver<Message>) {
        let shared = self.shared.clone();
        let mut tick = interval(Duration::from_secs(1));
        tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let reply = loop {
            tokio::select! {
                message = messages.recv() => match message {
                    Some(Message::Command(command)) => self.handle(command).await,
                    Some(Message::Shutdown(reply)) => break Some(reply),
                    None => break None,
                },
                Some(result) = self.jobs.join_next() => self.finish(result).await,
                () = shared.wake.notified() => {}
                _ = tick.tick() => {}
            }
            let result = self.dispatch().await;
            if let Err(error) = &result
                && !self.failing
            {
                shared.storage_error(error);
            }
            self.failing = result.is_err();
        };
        for running in self.running.values_mut() {
            running.stop();
        }
        while let Some(result) = self.jobs.join_next().await {
            self.finish(result).await;
        }
        let _ = shared
            .blocking(|shared| {
                shared.store.close();
                Ok(())
            })
            .await;
        if let Some(reply) = reply {
            let _ = reply.send(());
        }
    }

    async fn handle(&mut self, command: Command) {
        let Some(running) = self.running.get_mut(&command.id) else {
            return self.execute(command).await;
        };
        match command.action {
            Action::Start if !running.stopping => {
                let id = command.id;
                let result = self
                    .shared
                    .blocking(move |shared| shared.change(|store| store.set_forced(id)))
                    .await;
                let _ = command.reply.send(result.map(drop));
            }
            Action::Resume if !running.stopping => {
                let _ = command.reply.send(Ok(()));
            }
            Action::Finish => {
                running.finish.cancel();
                let _ = command.reply.send(Ok(()));
            }
            _ => {
                running.stop();
                running.deferred.push(command);
            }
        }
    }

    /// The download is not running.
    async fn execute(&self, command: Command) {
        let Command { id, action, reply } = command;
        let result = self
            .shared
            .blocking(move |shared| apply(shared, id, action))
            .await;
        let _ = reply.send(result);
    }

    async fn dispatch(&mut self) -> Result<()> {
        let (queues, overview, candidates) = self
            .shared
            .blocking(|shared| {
                Ok((
                    shared.store.queues()?,
                    shared.overview()?,
                    shared.store.candidates()?,
                ))
            })
            .await?;
        let is_open = |id: i64| overview.open_queues.contains(&id);
        let exhausted = overview.quota_exhausted;
        self.announce(&queues, &overview);

        let allowed = |c: &Candidate| !exhausted && (c.forced || is_open(c.queue_id));
        let mut free: HashMap<i64, i64> = queues
            .iter()
            .map(|queue| (queue.id, i64::from(queue.max_concurrent)))
            .collect();
        for candidate in &candidates {
            if let Some(running) = self.running.get_mut(&candidate.id) {
                *free.entry(candidate.queue_id).or_default() -= 1;
                if !allowed(candidate) {
                    running.stop();
                }
            }
        }
        for candidate in candidates {
            let free = free.entry(candidate.queue_id).or_default();
            if *free > 0 && allowed(&candidate) && !self.running.contains_key(&candidate.id) {
                *free -= 1;
                self.start(candidate.id).await?;
            }
        }
        Ok(())
    }

    fn announce(&mut self, queues: &[Queue], overview: &Overview) {
        let exhausted = overview.quota_exhausted;
        let open: HashMap<i64, bool> = queues
            .iter()
            .map(|queue| (queue.id, overview.open_queues.contains(&queue.id)))
            .collect();
        if let Some((before, _)) = &self.previous {
            for (&queue_id, &open) in &open {
                if before.get(&queue_id).is_some_and(|before| *before != open) {
                    self.shared
                        .emit(Event::QueueWindowChanged { queue_id, open });
                }
            }
        }
        let was_exhausted = self.previous.as_ref().is_some_and(|(_, before)| *before);
        if exhausted && !was_exhausted {
            self.shared.emit(Event::QuotaExhausted {
                releases_at: overview.quota_releases_at,
            });
        } else if !exhausted && was_exhausted {
            self.shared.emit(Event::QuotaReleased);
        }
        self.previous = Some((open, exhausted));
    }

    async fn start(&mut self, id: i64) -> Result<()> {
        let record: Record = self
            .shared
            .blocking(move |shared| {
                let now = shared.now();
                shared.change(|store| store.begin(id, now))
            })
            .await?;
        let cancel = CancellationToken::new();
        let finish = CancellationToken::new();
        self.running.insert(
            id,
            Running {
                cancel: cancel.clone(),
                finish: finish.clone(),
                stopping: false,
                deferred: Vec::new(),
            },
        );
        // The inner task keeps the id even if the download panics.
        let task = tokio::spawn(job::run(self.shared.clone(), record, cancel, finish));
        self.jobs.spawn(async move {
            let result = task.await.map_err(std::io::Error::from);
            (id, result.unwrap_or_else(|error| Err(error.into())))
        });
        Ok(())
    }

    async fn finish(
        &mut self,
        joined: std::result::Result<(i64, Result<Done>), tokio::task::JoinError>,
    ) {
        // The outer task only awaits the inner one: it neither fails nor gets aborted.
        let Ok((id, result)) = joined else { return };
        let Some(running) = self.running.remove(&id) else {
            return;
        };
        let stopping = running.stopping;
        let saved = self
            .shared
            .blocking(move |shared| {
                let now = shared.now();
                shared.change(|store| match &result {
                    Ok(done) => store.complete(id, &done.name, done.size, now),
                    Err(_) if stopping => store.requeue(id),
                    Err(error) => store.fail(id, &error.to_string(), now),
                })?;
                if let Ok(Done {
                    temporary: Some(temporary),
                    ..
                }) = &result
                {
                    shared.store.set_temporary(id, None)?;
                    let staging = shared.store.record(id)?.staging;
                    return Ok(Some((temporary.clone(), staging)));
                }
                Ok(None)
            })
            .await;
        match saved {
            // Only after the result is in the database.
            Ok(Some((temporary, staging))) => {
                if let Err(error) = aidm_media::remove_temporary(&temporary) {
                    tracing::warn!(%error, "could not delete the media folder");
                }
                // Only if it is empty: a file from someone else keeps it.
                let _ = std::fs::remove_dir(&staging);
            }
            Ok(None) => {}
            Err(error) => self.shared.storage_error(&error),
        }
        for command in running.deferred {
            self.execute(command).await;
        }
    }
}

fn apply(shared: &Shared, id: i64, action: Action) -> Result<()> {
    let record = shared.store.record(id)?;
    match action {
        Action::Start | Action::Resume => {
            if record.download.status == Status::Completed {
                return Err(Error::Invalid("the download has already finished"));
            }
            let forced = matches!(action, Action::Start) || record.download.forced;
            shared.change(|store| store.enqueue(id, forced))?;
        }
        Action::Pause => {
            shared.change(|store| store.pause(id))?;
        }
        Action::Finish => {
            return Err(Error::Invalid("the recording is not in progress"));
        }
        Action::Restart => {
            // The media folder may be inside the partial one: remove it first, under its lock.
            drop_temporary(shared, &record)?;
            job::remove_dir(&record.staging)?;
            shared.change(|store| store.reset(id))?;
        }
        Action::Remove { delete_files } => {
            drop_temporary(shared, &record)?;
            job::remove_dir(&record.staging)?;
            if delete_files && record.download.status == Status::Completed {
                delete_final(&record.download)?;
            }
            shared.removed(|store| {
                store.remove(id)?;
                Ok(vec![id])
            })?;
        }
        Action::ReplaceUrl {
            url,
            url_secret,
            credentials,
        } => {
            shared.change(|store| {
                store.replace_url(id, &url, url_secret.as_ref(), credentials.as_ref())
            })?;
        }
    }
    Ok(())
}

/// Discards the segments of a media download for good.
fn drop_temporary(shared: &Shared, record: &Record) -> Result<()> {
    if let Some(temporary) = &record.temporary {
        // Already deleted externally: nothing to discard.
        if temporary.exists() {
            aidm_media::remove_temporary(temporary)?;
        }
        shared.store.set_temporary(record.download.id, None)?;
    }
    Ok(())
}

/// Does not delete if the file was replaced by another one of a different size.
fn delete_final(download: &Download) -> Result<()> {
    let Some(name) = &download.file_name else {
        return Ok(());
    };
    let path = Path::new(&download.directory).join(name);
    match std::fs::symlink_metadata(&path) {
        Ok(data) if data.is_file() && Some(data.len()) == download.total_bytes => {
            Ok(std::fs::remove_file(path)?)
        }
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
        _ => Ok(()),
    }
}
