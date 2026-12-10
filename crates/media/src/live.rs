//! Live stream recording, starting from the newest segment.

use crate::catalog::{Manifest, Source, fetch_text, find, load_playlist};
use crate::dash::{self, Dash, Traits};
use crate::download::{Job, MediaRequest, MediaStage, Recording};
use crate::hls::Variables;
use crate::http::Session;
use crate::plan::{Entry, Piece, Segment, Track, digest, drop_missing, resolve, unsigned};
use crate::work::Work;
use crate::{Error, Result};
use aidm_core::{CancellationToken, Url};
use futures_util::future::join_all;
use futures_util::stream::{FuturesUnordered, StreamExt};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, Write};
use std::time::Duration;
use tokio::time::{Instant, sleep, sleep_until};

/// How much of a DASH window is examined to find the newest segment.
const DASH_WINDOW: f64 = 120.0;
const MAX_GAP: f64 = 24.0 * 3600.0;
const MAX_INTERVAL: Duration = Duration::from_secs(30);

/// Why the recording ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LiveStop {
    /// The stream ended.
    Ended,
    /// Reached the requested maximum duration.
    MaxDuration,
    /// Explicit request to finish.
    Finished,
    /// The server went too long without new segments or without responding.
    Stalled,
    /// The manifest started describing something that cannot be recorded.
    Failed,
    /// Reached the segment limit for one file.
    Limit,
    /// Recovered from an earlier run that was interrupted.
    Interrupted,
}

/// Finished recording, ready to become a file.
#[derive(Serialize, Deserialize)]
pub(crate) struct Closed {
    pub recording: Recording,
    pub tracks: Vec<Vec<Entry>>,
    pub stop: LiveStop,
}

/// Identifies the recording by the request alone: the stream may no longer
/// exist when the recording is completed.
pub(crate) fn id(request: &MediaRequest) -> String {
    let options = &request.options;
    digest(&[
        "live".into(),
        unsigned(&request.url),
        format!("{:?} {:?}", options.video, options.audio),
        format!("{:?}", options.subtitles),
    ])
}

pub(crate) fn exists(request: &MediaRequest) -> bool {
    let folder = request.work_folder(&id(request));
    ["plan", "closed", "done"]
        .iter()
        .any(|name| folder.join(name).is_file())
}

/// Recording left by an earlier run, if anything usable remains.
pub(crate) fn recover(work: &Work) -> Result<Option<Closed>> {
    if let Some(text) = work.read("closed")? {
        return Ok(serde_json::from_str(&text).ok());
    }
    let Some(text) = work.read("plan")? else {
        return Ok(None);
    };
    let mut lines = text.lines();
    let Some(recording) = lines
        .next()
        .and_then(|line| serde_json::from_str::<Recording>(line).ok())
    else {
        return Ok(None);
    };
    let mut tracks = vec![Vec::new(); recording.media + recording.subtitles.len()];
    // The last line may have been truncated.
    for (track, entry) in lines.map_while(|line| serde_json::from_str::<(usize, Entry)>(line).ok())
    {
        if let Some(entries) = tracks.get_mut(track) {
            entries.push(entry);
        }
    }
    close(work, recording, tracks, LiveStop::Interrupted)
}

/// Settles what will be joined, with lost segments as gaps.
fn close(
    work: &Work,
    recording: Recording,
    mut tracks: Vec<Vec<Entry>>,
    stop: LiveStop,
) -> Result<Option<Closed>> {
    for (index, entries) in tracks.iter_mut().enumerate() {
        drop_missing(entries, |piece| work.piece(index, piece).is_file());
    }
    if tracks.iter().take(recording.media).any(Vec::is_empty) {
        return Ok(None);
    }
    let closed = Closed {
        recording,
        tracks,
        stop,
    };
    work.write("closed", &closed)?;
    Ok(Some(closed))
}

/// Where new segments come from.
enum Feed {
    Hls(Vec<Url>, Variables),
    Dash {
        manifest: Box<Dash>,
        url: Url,
        traits: Vec<Traits>,
        loaded: Instant,
    },
}

struct Update {
    /// Per track, in the order of the identifiers.
    segments: Vec<Vec<Segment>>,
    ended: bool,
    /// Typical segment duration, in seconds.
    target: f64,
}

impl Feed {
    fn new(manifest: Manifest, ids: &[String]) -> Result<Self> {
        Ok(match manifest.source {
            Source::HlsMedia(_) => Self::Hls(vec![manifest.url], Variables::new()),
            Source::HlsMaster(sources, variables) => {
                let urls = ids.iter().map(|id| find(&sources, id).cloned());
                Self::Hls(urls.collect::<Result<_>>()?, variables)
            }
            Source::Dash(dash) => Self::Dash {
                traits: ids
                    .iter()
                    .map(|id| dash.traits(id))
                    .collect::<Result<_>>()?,
                manifest: dash,
                url: manifest.url,
                loaded: Instant::now(),
            },
        })
    }

    /// `since` is the time, per track, from which DASH segments are wanted.
    async fn update(
        &mut self,
        session: &Session,
        media: usize,
        since: &[Option<f64>],
    ) -> Result<Update> {
        match self {
            Self::Hls(urls, variables) => {
                let playlists = urls
                    .iter()
                    .map(|url| load_playlist(session, url, variables));
                let mut update = Update {
                    segments: Vec::new(),
                    ended: true,
                    target: 1.0,
                };
                for (index, playlist) in join_all(playlists).await.into_iter().enumerate() {
                    match playlist {
                        Ok(playlist) => {
                            update.segments.push(playlist.segments);
                            if index < media {
                                update.ended &= !playlist.live;
                                update.target = update.target.max(playlist.target as f64);
                            }
                        }
                        // An unavailable subtitle does not stop the recording.
                        Err(_) if index >= media => update.segments.push(Vec::new()),
                        Err(error) => return Err(error),
                    }
                }
                Ok(update)
            }
            Self::Dash {
                manifest,
                url,
                traits,
                loaded,
            } => {
                if manifest
                    .update_period()
                    .is_some_and(|period| loaded.elapsed() >= period)
                {
                    if let Some(location) = manifest.location() {
                        *url = resolve(url, location)?;
                    }
                    let (base, text) = fetch_text(session, url).await?;
                    let text = text.trim_start();
                    **manifest = dash::load(session, text, &base, manifest.clock()).await?;
                    *loaded = Instant::now();
                }
                let newest = manifest.now() - DASH_WINDOW;
                let segments = traits
                    .iter()
                    .zip(since)
                    .map(|(wanted, since)| manifest.segments(wanted, Some(since.unwrap_or(newest))))
                    .collect::<Result<Vec<_>>>()?;
                let target = segments[0].last().map_or(1.0, |segment| segment.duration);
                Ok(Update {
                    segments,
                    ended: manifest.ended(),
                    target: target.max(1.0),
                })
            }
        }
    }
}

#[derive(Default)]
struct Progress {
    track: Track,
    last: Option<(u64, u64)>,
    /// End of the last segment in the presentation.
    end: Option<f64>,
    since: Option<f64>,
    duration: f64,
}

/// File to download: track, index, piece and attempts.
type Pending = (usize, usize, Piece, u32);

struct Recorder {
    tracks: Vec<Progress>,
    media: usize,
    started: bool,
    max: f64,
    plan: File,
    queue: VecDeque<Pending>,
}

impl Recorder {
    /// Records the new segments and tells whether any were audio or video.
    fn add(&mut self, mut update: Update) -> Result<bool> {
        if !self.started {
            if update.segments[..self.media].iter().any(Vec::is_empty) {
                return Ok(false);
            }
            from_newest(&mut update.segments, self.media);
            self.started = true;
        }
        let mut news = false;
        let mut lines = Vec::new();
        for (index, segments) in update.segments.into_iter().enumerate() {
            for segment in segments {
                let state = &mut self.tracks[index];
                if state.last.is_some_and(|last| segment.position <= last)
                    || state.duration >= self.max
                {
                    continue;
                }
                let gap = state.gap_before(&segment, update.target);
                if gap > 0.0 {
                    let hole = Segment {
                        init: None,
                        media: Vec::new(),
                        duration: gap,
                        start: state.end,
                        ..segment.clone()
                    };
                    let entry = state.track.push(hole)?;
                    line(&mut lines, index, entry)?;
                }
                state.last = Some(segment.position);
                state.end = segment.start.map(|start| start + segment.duration);
                // The segment itself comes back on the next reload and is skipped.
                state.since = segment.start.map(|start| start + segment.duration / 2.0);
                state.duration += gap + segment.duration;

                let known = state.track.pieces.len();
                let entry = state.track.push(segment)?;
                line(&mut lines, index, entry)?;
                let init = entry.init;
                for (piece, found) in state.track.pieces.iter().enumerate().skip(known) {
                    // Without the init section, every segment is lost.
                    let tries = if init == Some(piece) { 10 } else { 3 };
                    self.queue.push_back((index, piece, found.clone(), tries));
                }
                news |= index < self.media;
            }
        }
        // Before the files: an unrecorded segment would be lost.
        self.plan.write_all(&lines)?;
        self.plan.sync_data()?;
        Ok(news)
    }

    fn full(&self) -> bool {
        let media = &self.tracks[..self.media];
        media.iter().all(|state| state.duration >= self.max)
    }
}

impl Progress {
    /// Seconds lost between the last segment and this one.
    fn gap_before(&self, segment: &Segment, target: f64) -> f64 {
        let gap = match (self.last, self.end, segment.start) {
            (Some(_), Some(end), Some(start)) if start - end > segment.duration / 2.0 => {
                start - end
            }
            (Some(last), None, _) if last.0 == segment.position.0 => {
                (segment.position.1 - last.1 - 1) as f64 * target
            }
            _ => 0.0,
        };
        gap.min(MAX_GAP)
    }
}

fn line(lines: &mut Vec<u8>, track: usize, entry: &Entry) -> Result<()> {
    serde_json::to_writer(&mut *lines, &(track, entry)).map_err(io::Error::from)?;
    lines.push(b'\n');
    Ok(())
}

/// Drops everything before the newest segment shared by audio and video.
fn from_newest(segments: &mut [Vec<Segment>], media: usize) {
    let last: Vec<_> = segments[..media]
        .iter()
        .filter_map(|list| list.last())
        .collect();
    if let Some(time) = last
        .iter()
        .filter_map(|segment| segment.start)
        .reduce(f64::min)
    {
        for list in segments {
            list.retain(|segment| {
                segment
                    .start
                    .is_none_or(|start| start + segment.duration > time + 0.01)
            });
        }
        return;
    }
    let Some(common) = last.iter().map(|segment| segment.position).min() else {
        return;
    };
    let has = |list: &Vec<Segment>| list.iter().any(|segment| segment.position == common);
    let aligned = segments[..media].iter().all(has);
    for list in segments {
        let first = list
            .iter()
            .position(|segment| segment.position == common)
            .filter(|_| aligned)
            .unwrap_or(list.len().saturating_sub(1));
        list.drain(..first);
    }
}

/// A loss becomes a gap; only a disk failure stops the recording.
async fn fetch(job: &Job, work: &Work, pending: Pending, wait: Duration) -> Result<()> {
    let (track, index, piece, tries) = pending;
    for attempt in 1..=tries {
        match job.piece(work, track, index, &piece).await {
            Err(Error::Io(error)) => return Err(error.into()),
            Err(error) if attempt == tries => tracing::warn!(%error, "segment lost"),
            // It may have been announced before it was available.
            Err(_) => sleep(wait).await,
            Ok(()) => break,
        }
    }
    Ok(())
}

/// Records until the stream ends, a limit is reached or `finish` is requested.
pub(crate) async fn record(
    job: &Job,
    request: &MediaRequest,
    work: &Work,
    manifest: Manifest,
    ids: &[String],
    recording: Recording,
    finish: &CancellationToken,
) -> Result<Closed> {
    let media = recording.media;
    let mut plan = File::create(work.path().join("plan"))?;
    let mut header = serde_json::to_vec(&recording).map_err(io::Error::from)?;
    header.push(b'\n');
    plan.write_all(&header)?;
    let mut recorder = Recorder {
        tracks: ids.iter().map(|_| Progress::default()).collect(),
        media,
        started: false,
        max: request
            .options
            .max_live_seconds
            .map_or(f64::INFINITY, |seconds| seconds as f64),
        plan,
        queue: VecDeque::new(),
    };
    job.session
        .progress
        .send_modify(|p| p.stage = MediaStage::Recording);

    // Changes owner on every reload, which runs alongside the downloads.
    let refresh = |feed: Option<Feed>, since: Vec<Option<f64>>, wait| async move {
        sleep(wait).await;
        let load = async {
            match feed {
                Some(feed) => Ok(feed),
                None => Feed::new(Manifest::load(&job.session, &request.url).await?, ids),
            }
        };
        let mut feed = match load.await {
            Ok(feed) => feed,
            Err(error) => return (None, Err(error)),
        };
        let update = feed.update(&job.session, media, &since).await;
        // Signed URLs expire: start over from the main manifest.
        let expired = matches!(&update, Err(error) if error.status().is_some());
        ((!expired).then_some(feed), update)
    };
    let mut downloads = FuturesUnordered::new();
    let mut target = 1.0;
    let mut news = Instant::now();
    let mut failure = None;
    let feed = Feed::new(manifest, ids)?;
    let mut refreshing = Box::pin(refresh(Some(feed), vec![None; ids.len()], Duration::ZERO));
    let stop = loop {
        let wait = Duration::from_secs_f64(target / 2.0).min(MAX_INTERVAL);
        while downloads.len() < request.connections
            && let Some(pending) = recorder.queue.pop_front()
        {
            downloads.push(fetch(job, work, pending, wait));
        }
        tokio::select! {
            () = finish.cancelled() => break LiveStop::Finished,
            () = sleep_until(news + request.live_idle) => break LiveStop::Stalled,
            Some(result) = downloads.next() => result?,
            (feed, update) = &mut refreshing => {
                let mut interval = wait;
                match update {
                    Ok(update) => {
                        target = update.target;
                        let (ended, dash) = (update.ended, matches!(feed, Some(Feed::Dash { .. })));
                        let added = match recorder.add(update) {
                            Err(Error::Limit(_)) => break LiveStop::Limit,
                            added => added?,
                        };
                        if added {
                            news = Instant::now();
                            let seconds = recorder.tracks[0].duration as u64;
                            let total = recorder.tracks.iter().map(|t| t.track.pieces.len()).sum();
                            job.session.progress.send_modify(|p| {
                                p.segments_total = total;
                                p.recorded_seconds = seconds;
                            });
                        }
                        // DASH by number announces one segment per duration.
                        if added && !dash {
                            interval = Duration::from_secs_f64(target).min(MAX_INTERVAL);
                        }
                        if recorder.full() {
                            break LiveStop::MaxDuration;
                        }
                        if ended {
                            break LiveStop::Ended;
                        }
                    }
                    Err(error) => {
                        tracing::debug!(%error, "failed to reload the manifest");
                        let fatal = matches!(
                            error,
                            Error::Protected(_) | Error::Unsupported(_) | Error::Limit(_)
                                | Error::UnknownTrack | Error::Io(_)
                        );
                        failure = Some(error);
                        if fatal {
                            break LiveStop::Failed;
                        }
                    }
                }
                let since = recorder.tracks.iter().map(|state| state.since).collect();
                refreshing.set(refresh(feed, since, interval));
            }
        }
    };
    // What was already announced still gets in, within a deadline.
    let rest = async {
        let wait = Duration::from_secs_f64(target / 2.0).min(MAX_INTERVAL);
        loop {
            while downloads.len() < request.connections
                && let Some(pending) = recorder.queue.pop_front()
            {
                downloads.push(fetch(job, work, pending, wait));
            }
            match downloads.next().await {
                Some(result) => result?,
                None => return Ok::<_, Error>(()),
            }
        }
    };
    if let Ok(result) = tokio::time::timeout(request.live_idle, rest).await {
        result?;
    }
    drop(downloads);
    let tracks = recorder.tracks.into_iter().map(|state| state.track.entries);
    match close(work, recording, tracks.collect(), stop)? {
        Some(closed) => Ok(closed),
        None => Err(failure.unwrap_or(Error::NothingRecorded)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn segment(position: u64, start: Option<f64>) -> Segment {
        let url = Url::parse("https://a.example/x").unwrap();
        Segment {
            position: (0, position),
            timeline: 0,
            init: None,
            media: vec![Piece::plain(url, None)],
            duration: 2.0,
            start,
            shift: 0.0,
        }
    }

    fn positions(lists: &[Vec<Segment>]) -> Vec<Vec<u64>> {
        let list = |list: &Vec<Segment>| list.iter().map(|segment| segment.position.1).collect();
        lists.iter().map(list).collect()
    }

    #[test]
    fn starts_at_the_newest_common_segment() {
        let list = |range: std::ops::RangeInclusive<u64>| range.map(|n| segment(n, None)).collect();
        let mut lists = [list(1..=5), list(1..=4), list(1..=5)];
        from_newest(&mut lists, 2);
        assert_eq!(positions(&lists), [vec![4, 5], vec![4], vec![4, 5]]);
        // Unrelated numbering: each track uses its own newest.
        let mut lists = [list(1..=5), list(90..=94)];
        from_newest(&mut lists, 2);
        assert_eq!(positions(&lists), [vec![5], vec![94]]);
        let timed = |range: std::ops::RangeInclusive<u64>| {
            range.map(|n| segment(n, Some(n as f64 * 2.0))).collect()
        };
        let mut lists = [timed(1..=5), timed(2..=4)];
        from_newest(&mut lists, 2);
        assert_eq!(positions(&lists), [vec![4, 5], vec![4]]);
    }

    #[test]
    fn measures_missing_segments() {
        let state = |end| Progress {
            last: Some((0, 10)),
            end,
            ..Progress::default()
        };
        assert_eq!(state(None).gap_before(&segment(11, None), 2.0), 0.0);
        assert_eq!(state(None).gap_before(&segment(14, None), 2.0), 6.0);
        // A list that ends starts having times.
        assert_eq!(state(None).gap_before(&segment(14, Some(26.0)), 2.0), 6.0);
        assert_eq!(
            state(None).gap_before(&segment(u64::MAX, None), 2.0),
            MAX_GAP
        );
        assert_eq!(
            state(Some(20.0)).gap_before(&segment(14, Some(20.1)), 2.0),
            0.0
        );
        assert_eq!(
            state(Some(20.0)).gap_before(&segment(14, Some(26.0)), 2.0),
            6.0
        );
    }
}
