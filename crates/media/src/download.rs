//! Resumable segment download and publication of the final file.

use crate::catalog::{Manifest, MediaInfo, SubtitleTrack, VideoQuality, is_audio_codecs};
use crate::http::{Session, content_range, strong_etag};
use crate::live::{self, Closed, LiveStop};
use crate::mp4::{MPEG_CLOCK, start_time};
use crate::mux::{self, Input, check_ffmpeg};
use crate::plan::{
    Encryption, Entry, Layout, Piece, Track, digest, fingerprints, layout, split_whole_files,
};
use crate::subtitle::{self, Anchor, Converter};
use crate::work::{Work, clean_leftovers, is_work_folder};
use crate::{Error, Result};
use aes::Aes128;
use aidm_core::header::HeaderMap;
use aidm_core::{CancellationToken, HttpClient, Limiter, Url, name};
use cbc::Decryptor;
use cbc::cipher::{Array, BlockModeDecrypt, KeyIvInit};
use futures_util::{TryStreamExt, stream};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tokio::sync::{OnceCell, watch};

/// No segment comes close to this; protects the disk from endless responses.
const MAX_PIECE: u64 = 64 * 1024 * 1024 * 1024;
const BLOCK: usize = 16;
/// Downloads abandoned for longer than this are removed.
const LEFTOVER_AGE: Duration = Duration::from_secs(30 * 24 * 3600);
/// Start of each continuous file, scanned for the first timestamp.
const HEAD: u64 = 1024 * 1024;
/// Smaller differences between audio and video are normal and unnoticeable.
const MIN_DELAY: f64 = 0.1;
const MAX_DELAY: f64 = 120.0;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "type", content = "id")]
pub enum TrackChoice {
    /// Best video, or the default audio of the chosen video.
    #[default]
    Auto,
    None,
    /// Identifier returned by [`inspect`](crate::inspect).
    Id(String),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SubtitleOutput {
    /// Inside the video file.
    #[default]
    Embedded,
    /// `.vtt` files alongside, with the language in the name.
    Separate,
}

/// User choices, meant to be stored. The identifiers come from track
/// attributes and do not change with newly signed URLs.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MediaOptions {
    pub video: TrackChoice,
    pub audio: TrackChoice,
    /// Identifiers returned by [`inspect`](crate::inspect).
    pub subtitles: Vec<String>,
    pub subtitle_output: SubtitleOutput,
    /// Maximum duration of a live recording.
    pub max_live_seconds: Option<u64>,
    /// yt-dlp selector: the address is a page, downloaded by yt-dlp.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_format: Option<String>,
    /// Final yt-dlp format, one of [`PAGE_OUTPUTS`](crate::PAGE_OUTPUTS).
    /// Without a value, the default from the settings applies.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_output: Option<String>,
}

#[derive(Clone)]
pub struct MediaRequest {
    pub url: Url,
    pub directory: PathBuf,
    /// The extension is adjusted to the generated format.
    pub file_name: Option<String>,
    /// Sent only to the origin of `url`.
    pub headers: HeaderMap,
    /// User name and password, also only for the origin of `url`.
    pub auth: Option<(String, String)>,
    pub options: MediaOptions,
    /// Segments downloaded at the same time.
    pub connections: usize,
    /// Retries per segment.
    pub max_retries: u32,
    /// Without a value, uses `ffmpeg` from the PATH.
    pub ffmpeg: Option<PathBuf>,
    /// All apply at the same time and may change during the download.
    pub limiters: Vec<Arc<Limiter>>,
    /// A live recording ends after this long without new content.
    pub live_idle: Duration,
    /// Where the work folder lives. Without a value, in the destination. Existing
    /// folders in the destination keep being used until the end.
    pub work_root: Option<PathBuf>,
}

impl MediaRequest {
    pub fn new(url: Url, directory: impl Into<PathBuf>) -> Self {
        Self {
            url,
            directory: directory.into(),
            file_name: None,
            headers: HeaderMap::new(),
            auth: None,
            options: MediaOptions::default(),
            connections: 8,
            max_retries: 5,
            ffmpeg: None,
            limiters: Vec::new(),
            live_idle: Duration::from_secs(60),
            work_root: None,
        }
    }

    pub(crate) fn work_folder(&self, id: &str) -> PathBuf {
        let root = self.work_root.as_deref().unwrap_or(&self.directory);
        Work::folder(root, &self.directory, id)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MediaStage {
    #[default]
    Preparing,
    Downloading,
    /// Live stream: the segment total grows over time.
    Recording,
    Muxing,
    /// Copying the result to the destination, on another volume.
    Moving,
    Finished,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MediaProgress {
    pub stage: MediaStage,
    pub segments_done: usize,
    pub segments_total: usize,
    /// Content on disk, including reused content. Decreases if a segment fails.
    pub bytes: u64,
    /// Bytes received from the network in this run: segments, manifests and
    /// keys, including failed attempts. Never decreases.
    pub received: u64,
    /// Estimated final size, when the source reports it (yt-dlp).
    pub total: Option<u64>,
    /// Only in live recordings, including gaps.
    pub recorded_seconds: u64,
    /// Temporary folder. To abandon the download for good, pass it to
    /// [`remove_temporary`](crate::remove_temporary) after cancelling.
    pub temporary: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaOutcome {
    pub path: PathBuf,
    pub size: u64,
    /// Segments reused from a previous run.
    pub resumed_segments: usize,
    /// Subtitles saved alongside.
    pub subtitles: Vec<PathBuf>,
    /// Identifiers of the subtitles that could not be converted.
    pub skipped_subtitles: Vec<String>,
    /// Missing stretches in the main track, rounded up.
    pub gap_seconds: u64,
    /// Only in live recordings.
    pub live_stop: Option<LiveStop>,
    /// Holds only this result. See [`download_media`].
    pub temporary: PathBuf,
}

/// Files to move to the destination, under names already reserved. Saved before
/// the first move, so a crash neither loses nor repeats the result.
#[derive(Serialize, Deserialize)]
struct Publication {
    /// The same content may be requested in a different way.
    request: String,
    outcome: MediaOutcome,
    moves: Vec<(PathBuf, PathBuf)>,
}

impl Publication {
    fn id(request: &MediaRequest) -> String {
        let name = format!("{:?}", request.file_name);
        digest(&[name, format!("{:?}", request.options)])
    }

    /// Finished result of a previous run, if it still exists and belongs to this
    /// request. One from another request is completed too, since its name is
    /// already reserved.
    fn recover(work: &Work, request: &MediaRequest) -> Result<Option<MediaOutcome>> {
        let Some(text) = work.read("done")? else {
            return Ok(None);
        };
        if let Ok(publication) = serde_json::from_str::<Self>(&text) {
            let same = publication.request == Self::id(request);
            if let Some(outcome) = publication.finish(work, &|| {})?
                && same
            {
                return Ok(Some(outcome));
            }
        }
        work.clear()?;
        Ok(None)
    }

    /// Can be repeated: whatever was already moved is no longer at the source.
    /// `copying` signals that a file is about to be copied to another volume.
    fn finish(self, work: &Work, copying: &dyn Fn()) -> Result<Option<MediaOutcome>> {
        for (name, target) in &self.moves {
            let source = work.path().join(name);
            if !source.exists() {
                continue;
            }
            // After a crash, the reserved name may belong to someone else.
            if fs::metadata(target).is_ok_and(|data| data.len() > 0) {
                return Ok(None);
            }
            aidm_core::file::move_file(&source, target, copying)?;
        }
        let size = fs::metadata(&self.outcome.path).map(|data| data.len());
        if !size.is_ok_and(|size| size == self.outcome.size) {
            return Ok(None);
        }
        if let Err(error) = work.clear_except("done") {
            tracing::warn!(%error, "could not remove the temporary files");
        }
        Ok(Some(self.outcome))
    }
}

/// Finished result of this request, without using the network or ffmpeg.
///
/// Useful when the program crashed after generating the file and before
/// recording it. `temporary` comes from [`MediaProgress::temporary`]. Without a
/// result, returns `None`, and [`download_media`] can simply be called again.
pub fn finished(request: &MediaRequest, temporary: &Path) -> Result<Option<MediaOutcome>> {
    if !is_work_folder(temporary) || !temporary.join("done").is_file() {
        return Ok(None);
    }
    Publication::recover(&Work::open(temporary.to_owned())?, request)
}

/// What the downloaded tracks represent: first audio and video, then the
/// subtitles.
#[derive(Serialize, Deserialize)]
pub(crate) struct Recording {
    pub media: usize,
    video: bool,
    audio: bool,
    pub subtitles: Vec<SubtitleTrack>,
    stem: String,
}

pub(crate) struct Job {
    pub session: Session,
    limiters: Vec<Arc<Limiter>>,
    keys: Mutex<HashMap<Url, Arc<OnceCell<[u8; BLOCK]>>>>,
}

/// Downloads the chosen tracks and joins them into one file.
///
/// A live stream is recorded from now on, until it ends, reaches the maximum
/// duration or `finish` is triggered, which generates the file from what has
/// been recorded so far. Outside live streams, `finish` has no effect.
///
/// `cancel` stops without generating the file. The segments stay in a work
/// folder: the next identical call resumes the download or, for a live stream,
/// completes the interrupted recording.
///
/// After success, the folder holds only the result, and an identical call
/// returns it without downloading again while the file exists with the same
/// size. The caller should record the result and then pass
/// [`MediaOutcome::temporary`] to [`remove_temporary`](crate::remove_temporary).
pub async fn download_media(
    client: &Arc<HttpClient>,
    request: MediaRequest,
    progress: watch::Sender<MediaProgress>,
    cancel: CancellationToken,
    finish: CancellationToken,
) -> Result<MediaOutcome> {
    if request.connections == 0 {
        return Err(Error::InvalidOption("use at least one connection"));
    }
    progress.send_replace(MediaProgress::default());
    let job = Job {
        session: Session::new(
            client,
            &request.url,
            &request.headers,
            request.auth.as_ref(),
            request.max_retries,
            progress,
        )?,
        limiters: request.limiters.clone(),
        keys: Mutex::default(),
    };
    let gathered = cancel
        .run_until_cancelled(job.gather(&request, &finish))
        .await
        .ok_or(Error::Cancelled)??;
    let outcome = match gathered {
        Found::Finished(outcome) => outcome,
        Found::Gathered(gathered) => {
            job.session
                .progress
                .send_modify(|p| p.stage = MediaStage::Muxing);
            gathered
                .assemble(&request, &cancel, &job.session.progress)
                .await?
        }
    };
    job.session
        .progress
        .send_modify(|p| p.stage = MediaStage::Finished);
    Ok(outcome)
}

struct Selection {
    /// Video and audio, in that order, then the subtitles.
    ids: Vec<String>,
    media: usize,
    video: bool,
    subtitles: Vec<SubtitleTrack>,
}

fn select(info: &MediaInfo, options: &MediaOptions) -> Result<Selection> {
    let video = match &options.video {
        TrackChoice::Auto => info.videos.first(),
        TrackChoice::None => None,
        TrackChoice::Id(id) => Some(
            info.videos
                .iter()
                .find(|video| video.id == *id)
                .ok_or(Error::UnknownTrack)?,
        ),
    };
    let audio = match &options.audio {
        TrackChoice::None => None,
        TrackChoice::Id(id) => Some(
            info.audios
                .iter()
                .find(|audio| audio.id == *id)
                .ok_or(Error::UnknownTrack)?
                .id
                .clone(),
        ),
        TrackChoice::Auto => match video {
            Some(video) => video.default_audio_id.clone(),
            None => info
                .audios
                .iter()
                .max_by_key(|audio| (audio.default, audio.bandwidth))
                .map(|audio| audio.id.clone()),
        },
    };
    let mut ids: Vec<_> = video
        .map(|video| video.id.clone())
        .into_iter()
        .chain(audio)
        .collect();
    if ids.is_empty() && options.audio == TrackChoice::Auto {
        // Without a separate audio track, audio is extracted from the smallest video
        // that contains it.
        ids.extend(smallest_with_audio(&info.videos).map(|video| video.id.clone()));
    }
    if ids.is_empty() {
        return Err(Error::InvalidOption("no track selected"));
    }
    let media = ids.len();
    let subtitles = options
        .subtitles
        .iter()
        .map(|id| {
            let mut tracks = info.subtitles.iter();
            let found = tracks.find(|track| track.id == *id);
            found.cloned().ok_or(Error::UnknownTrack)
        })
        .collect::<Result<Vec<_>>>()?;
    ids.extend(subtitles.iter().map(|track| track.id.clone()));
    Ok(Selection {
        ids,
        media,
        video: video.is_some(),
        subtitles,
    })
}

fn smallest_with_audio(videos: &[VideoQuality]) -> Option<&VideoQuality> {
    let declared = |video: &&VideoQuality| {
        let codecs = video.codecs.as_deref().unwrap_or_default();
        codecs
            .split(',')
            .any(|codec| is_audio_codecs(Some(codec.trim())))
    };
    let size = |video: &&VideoQuality| video.bandwidth.unwrap_or(u64::MAX);
    let unknown = |video: &&VideoQuality| video.codecs.is_none();
    videos
        .iter()
        .filter(declared)
        .min_by_key(size)
        .or_else(|| videos.iter().filter(unknown).min_by_key(size))
}

enum Found {
    Finished(MediaOutcome),
    Gathered(Gathered),
}

/// Everything on disk, ready to become a file.
struct Gathered {
    work: Arc<Work>,
    recording: Recording,
    tracks: Vec<Vec<Entry>>,
    resumed: usize,
    stop: Option<LiveStop>,
}

impl Job {
    async fn gather(&self, request: &MediaRequest, finish: &CancellationToken) -> Result<Found> {
        check_ffmpeg(request.ffmpeg.as_deref()).await?;
        fs::create_dir_all(&request.directory)?;
        let from_live = |work, closed: Closed| {
            Found::Gathered(Gathered {
                work,
                recording: closed.recording,
                tracks: closed.tracks,
                resumed: 0,
                stop: Some(closed.stop),
            })
        };
        let live_folder = request.work_folder(&live::id(request));
        if live::exists(request) {
            let work = self.open(live_folder.clone())?;
            if let Some(outcome) = Publication::recover(&work, request)? {
                return Ok(Found::Finished(outcome));
            }
            match live::recover(&work)? {
                Some(closed) => return Ok(from_live(work, closed)),
                None => work.clear()?,
            }
        }
        // After recovery, so that a request made again is never deleted.
        let directory = request.directory.clone();
        let cleaned =
            tokio::task::spawn_blocking(move || clean_leftovers(&directory, LEFTOVER_AGE)).await?;
        if let Err(error) = cleaned {
            tracing::warn!(%error, "could not look for leftovers");
        }

        let manifest = Manifest::load(&self.session, &request.url).await?;
        let Selection {
            ids,
            media,
            video,
            subtitles,
        } = select(&manifest.info, &request.options)?;
        let recording = Recording {
            media,
            video,
            audio: request.options.audio != TrackChoice::None,
            subtitles,
            stem: file_stem(request.file_name.as_deref(), &manifest.url),
        };
        let mut tracks = Vec::new();
        for id in &ids {
            let Some(mut segments) = manifest.segments(&self.session, id).await? else {
                let work = self.open(live_folder)?;
                let recorded =
                    live::record(self, request, &work, manifest, &ids, recording, finish).await;
                if recorded.is_err() && !work.path().join("closed").exists() {
                    self.discard_empty(&work, media)?;
                }
                return Ok(from_live(work, recorded?));
            };
            split_whole_files(&mut segments, &self.session).await?;
            tracks.push(Track::new(segments)?);
        }
        let empty = |track: &Track| track.entries.iter().all(|entry| entry.media.is_empty());
        if tracks[..media].iter().any(empty) {
            return Err(Error::Manifest("the track has only gaps"));
        }

        let (stable, exact) = fingerprints(&tracks);
        let work = self.open(request.work_folder(&stable))?;
        if let Some(outcome) = Publication::recover(&work, request)? {
            return Ok(Found::Finished(outcome));
        }
        self.check_origin(&work, &tracks, &exact).await?;
        let resumed = self.download(&tracks, &work, request.connections).await?;
        Ok(Found::Gathered(Gathered {
            work,
            recording,
            tracks: tracks.into_iter().map(|track| track.entries).collect(),
            resumed,
            stop: None,
        }))
    }

    fn open(&self, path: PathBuf) -> Result<Arc<Work>> {
        let work = Work::open(path)?;
        let path = work.path().to_owned();
        self.session
            .progress
            .send_modify(|p| p.temporary = Some(path));
        Ok(Arc::new(work))
    }

    /// A recording that never got any content must not be "completed".
    fn discard_empty(&self, work: &Work, media: usize) -> Result<()> {
        for track in 0..media {
            if !work.has_pieces(track)? {
                return work.clear();
            }
        }
        Ok(())
    }

    /// Confirms that the files in the folder belong to the current content, or
    /// starts over.
    ///
    /// The folder is the same for addresses that differ only in the signature,
    /// but that does not guarantee the same content: samples are downloaded and
    /// compared.
    async fn check_origin(&self, work: &Work, tracks: &[Track], exact: &str) -> Result<()> {
        let saved = work
            .read("origin")?
            .and_then(|text| serde_json::from_str::<String>(&text).ok());
        if saved.as_deref() == Some(exact) {
            return Ok(());
        }
        if saved.is_none() || !self.same_samples(work, tracks).await? {
            work.clear()?;
        }
        work.write("origin", &exact)
    }

    async fn same_samples(&self, work: &Work, tracks: &[Track]) -> Result<bool> {
        let temporary = work.path().join("check.tmp");
        for (index, track) in tracks.iter().enumerate() {
            let stored = work.stored(index, &layout(&track.entries).parts)?;
            let mut pieces: Vec<_> = stored.keys().copied().collect();
            pieces.sort_unstable();
            let mut samples = match pieces[..] {
                [] => continue,
                [first, .., last] => vec![first, pieces[pieces.len() / 2], last],
                [only] => vec![only],
            };
            samples.dedup();
            for piece in samples {
                self.session
                    .retry(async || self.attempt(&track.pieces[piece], &temporary).await)
                    .await?;
                let (stored, fresh) = (&stored[&piece], File::open(&temporary)?);
                if fresh.metadata()?.len() != stored.length()
                    || !same_content(stored.open()?, fresh, stored.length())?
                {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    /// Downloads what is missing and returns how many segments were reused.
    async fn download(&self, tracks: &[Track], work: &Work, connections: usize) -> Result<usize> {
        let (mut missing, mut done, mut bytes) = (Vec::new(), 0, 0);
        for (index, track) in tracks.iter().enumerate() {
            let stored = work.stored(index, &layout(&track.entries).parts)?;
            done += stored.len();
            bytes += stored.values().map(|stored| stored.length()).sum::<u64>();
            let pieces = track.pieces.iter().enumerate();
            missing.extend(
                pieces
                    .filter(|(piece, _)| !stored.contains_key(piece))
                    .map(|(number, piece)| (index, number, piece)),
            );
        }
        self.session.progress.send_modify(|p| {
            p.stage = MediaStage::Downloading;
            p.segments_done = done;
            p.segments_total = done + missing.len();
            p.bytes = bytes;
        });
        stream::iter(missing.into_iter().map(Ok))
            .try_for_each_concurrent(connections, |(track, number, piece)| {
                self.piece(work, track, number, piece)
            })
            .await?;
        Ok(done)
    }

    pub async fn piece(
        &self,
        work: &Work,
        track: usize,
        index: usize,
        piece: &Piece,
    ) -> Result<()> {
        let path = work.piece(track, index);
        let temporary = path.with_extension("tmp");
        self.session
            .retry(async || self.attempt(piece, &temporary).await)
            .await?;
        fs::rename(&temporary, &path)?;
        self.session.progress.send_modify(|p| p.segments_done += 1);
        Ok(())
    }

    /// Each key is downloaded once, even with several segments waiting.
    async fn key(&self, url: &Url) -> Result<[u8; BLOCK]> {
        let cell = {
            let mut keys = self.keys.lock().unwrap_or_else(PoisonError::into_inner);
            keys.entry(url.clone()).or_default().clone()
        };
        cell.get_or_try_init(async || {
            let (_, key) = self.session.fetch(url, BLOCK).await?;
            key.try_into()
                .map_err(|_| Error::InvalidResponse("the key must be 16 bytes long"))
        })
        .await
        .copied()
    }

    /// One attempt, from the start. On failure, the progress is subtracted.
    async fn attempt(&self, piece: &Piece, path: &Path) -> Result<()> {
        let mut written = 0;
        let result = self.receive(piece, path, &mut written).await;
        if result.is_err() {
            self.session.progress.send_modify(|p| p.bytes -= written);
        }
        result
    }

    async fn receive(&self, piece: &Piece, path: &Path, written: &mut u64) -> Result<()> {
        let mut decoder = match &piece.encryption {
            Some(encryption) => {
                let key = self.key(&encryption.key).await?;
                Some(SegmentDecoder::new(&key, encryption))
            }
            None => None,
        };
        let mut response = self.session.get(&piece.url, piece.range).await?;
        if let Some((size, etag)) = &piece.whole {
            let total = content_range(&response).and_then(|(.., total)| total);
            let current = strong_etag(&response);
            if total.is_some_and(|total| total != *size)
                || matches!((etag, &current), (Some(a), Some(b)) if a != b)
            {
                return Err(Error::InvalidResponse(
                    "the file changed during the download",
                ));
            }
        }
        // Direct writes: with tokio::fs, a pending write could hit the file
        // recreated by the next attempt.
        let mut file = File::create(path)?;
        let mut received = 0;
        while let Some(mut chunk) = self.session.chunk(&mut response).await? {
            received += chunk.len() as u64;
            if received > MAX_PIECE {
                return Err(Error::Limit("segment too large"));
            }
            // One network chunk may hold several seconds of download.
            while !chunk.is_empty() {
                let slices = self.limiters.iter().filter_map(|limiter| limiter.slice());
                let length = slices.min().unwrap_or(chunk.len()).min(chunk.len());
                for limiter in &self.limiters {
                    limiter.acquire(length).await;
                }
                let slice = chunk.split_to(length);
                let decoded;
                let data: &[u8] = match &mut decoder {
                    Some(decoder) => {
                        decoded = decoder.update(&slice);
                        &decoded
                    }
                    None => &slice,
                };
                file.write_all(data)?;
                *written += data.len() as u64;
                self.session
                    .progress
                    .send_modify(|p| p.bytes += data.len() as u64);
            }
        }
        if let Some(range) = piece.range
            && received != range.end - range.start
        {
            return Err(Error::InvalidResponse("incomplete range"));
        }
        if let Some(decoder) = decoder {
            let data = decoder.finish()?;
            file.write_all(&data)?;
            *written += data.len() as u64;
            self.session
                .progress
                .send_modify(|p| p.bytes += data.len() as u64);
        }
        tokio::task::spawn_blocking(move || file.sync_data()).await??;
        Ok(())
    }
}

/// Streaming AES-128-CBC with PKCS#7. Holds back the last block because of the
/// padding.
struct SegmentDecoder {
    cipher: Decryptor<Aes128>,
    pending: Vec<u8>,
}

impl SegmentDecoder {
    fn new(key: &[u8; 16], encryption: &Encryption) -> Self {
        Self {
            cipher: Decryptor::new(&Array(*key), &Array(encryption.iv)),
            pending: Vec::new(),
        }
    }

    fn update(&mut self, data: &[u8]) -> Vec<u8> {
        self.pending.extend_from_slice(data);
        let ready = self.pending.len().saturating_sub(1) / BLOCK * BLOCK;
        let rest = self.pending.split_off(ready);
        let mut output = std::mem::replace(&mut self.pending, rest);
        self.decrypt(&mut output);
        output
    }

    fn finish(mut self) -> Result<Vec<u8>> {
        let invalid = || Error::InvalidResponse("invalid encrypted segment or wrong key");
        let mut block = std::mem::take(&mut self.pending);
        if block.len() != BLOCK {
            return Err(invalid());
        }
        self.decrypt(&mut block);
        let padding = usize::from(block[BLOCK - 1]);
        if !(1..=BLOCK).contains(&padding)
            || block[BLOCK - padding..]
                .iter()
                .any(|byte| usize::from(*byte) != padding)
        {
            return Err(invalid());
        }
        block.truncate(BLOCK - padding);
        Ok(block)
    }

    fn decrypt(&mut self, data: &mut [u8]) {
        let (blocks, _) = Array::slice_as_chunks_mut(data);
        self.cipher.decrypt_blocks(blocks);
    }
}

fn same_content(mut a: impl Read, mut b: impl Read, mut length: u64) -> io::Result<bool> {
    let (mut left, mut right) = (vec![0; 64 * 1024], vec![0; 64 * 1024]);
    while length > 0 {
        let size = length.min(left.len() as u64) as usize;
        a.read_exact(&mut left[..size])?;
        b.read_exact(&mut right[..size])?;
        if left[..size] != right[..size] {
            return Ok(false);
        }
        length -= size as u64;
    }
    Ok(true)
}

/// Joined and aligned tracks.
struct Joined {
    inputs: Vec<Input>,
    /// Converted subtitles, with the file name.
    subtitles: Vec<(String, SubtitleTrack)>,
    skipped: Vec<String>,
    gaps: f64,
}

impl Gathered {
    async fn assemble(
        self,
        request: &MediaRequest,
        cancel: &CancellationToken,
        progress: &watch::Sender<MediaProgress>,
    ) -> Result<MediaOutcome> {
        let Self {
            work,
            recording,
            tracks,
            resumed,
            stop,
        } = self;
        let Recording {
            media,
            video,
            audio,
            subtitles,
            stem,
        } = recording;
        let joined = {
            let (work, cancel) = (work.clone(), cancel.clone());
            tokio::task::spawn_blocking(move || join(&work, media, subtitles, &tracks, &cancel))
                .await??
        };
        let separate = request.options.subtitle_output == SubtitleOutput::Separate;
        let (embedded, beside) = if separate {
            (Vec::new(), joined.subtitles)
        } else {
            (joined.subtitles, Vec::new())
        };
        let (output, extension) = mux::mux(
            request.ffmpeg.as_deref(),
            work.path(),
            &joined.inputs,
            &embedded,
            (video, audio),
            cancel,
        )
        .await?;
        let file = File::options()
            .write(true)
            .open(work.path().join(&output))?;
        tokio::task::spawn_blocking(move || file.sync_all()).await??;

        let size = fs::metadata(work.path().join(&output))?.len();
        let path = reserve(&request.directory, &stem, extension)?;
        let mut moves = vec![(output, path.clone())];
        let mut skipped = joined.skipped;
        let mut subtitles = Vec::new();
        for (file, track) in beside {
            let stem = path.file_stem().unwrap_or_default().to_string_lossy();
            let label = track.language.or(track.name).unwrap_or(track.id.clone());
            let stem = format!("{stem}.{}", name::sanitize(&label));
            match reserve(&request.directory, &stem, "vtt") {
                Ok(path) => {
                    subtitles.push(path.clone());
                    moves.push((file.into(), path));
                }
                Err(error) => {
                    tracing::warn!(%error, "could not save the subtitle");
                    skipped.push(track.id);
                }
            }
        }
        let publication = Publication {
            request: Publication::id(request),
            outcome: MediaOutcome {
                path,
                size,
                resumed_segments: resumed,
                subtitles,
                skipped_subtitles: skipped,
                gap_seconds: joined.gaps.ceil() as u64,
                live_stop: stop,
                temporary: work.path().to_owned(),
            },
            moves,
        };
        if let Err(error) = work.write("done", &publication) {
            for (_, reserved) in &publication.moves {
                let _ = fs::remove_file(reserved);
            }
            return Err(error);
        }
        // Copying across volumes can take a while: keep it off the runtime thread.
        let progress = progress.clone();
        tokio::task::spawn_blocking(move || {
            let copying = || progress.send_modify(|p| p.stage = MediaStage::Moving);
            publication.finish(&work, &copying)
        })
        .await??
        .ok_or(Error::Io(io::ErrorKind::NotFound.into()))
    }
}

/// Joins the tracks, computes the alignment and converts the subtitles.
fn join(
    work: &Work,
    media: usize,
    subtitles: Vec<SubtitleTrack>,
    tracks: &[Vec<Entry>],
    cancel: &CancellationToken,
) -> Result<Joined> {
    let (tracks, subtitle_tracks) = tracks.split_at(media);
    let layouts: Vec<Layout> = tracks.iter().map(|entries| layout(entries)).collect();
    let mut anchors = Vec::new();
    for (track, layout) in layouts.iter().enumerate() {
        work.join(track, &layout.parts, cancel)?;
        let mut output = 0.0;
        let mut list = Vec::new();
        for (index, part) in layout.parts.iter().enumerate() {
            let mut head = Vec::new();
            File::open(work.path().join(Work::part_name(track, index)))?
                .take(HEAD)
                .read_to_end(&mut head)?;
            list.push(Anchor {
                timeline: part.timeline,
                output,
                media: start_time(&head).map(|time| time + part.shift),
                start: part.start,
            });
            output += part.duration;
        }
        anchors.push(list);
    }
    let delay = match &anchors[..] {
        [video, audio] => delay((&video[0], layouts[0].lead), (&audio[0], layouts[1].lead)),
        _ => 0.0,
    };
    let inputs = layouts
        .iter()
        .enumerate()
        .map(|(track, layout)| Input {
            parts: layout
                .parts
                .iter()
                .enumerate()
                .map(|(index, part)| (Work::part_name(track, index), part.duration))
                .collect(),
            delay: if track == 0 { -delay } else { delay }.max(0.0),
        })
        .collect::<Vec<_>>();

    let mut result = Joined {
        subtitles: Vec::new(),
        skipped: Vec::new(),
        gaps: layouts[0].gaps,
        inputs,
    };
    let offset = result.inputs[0].delay;
    let duration: f64 = layouts[0].parts.iter().map(|part| part.duration).sum();
    for anchor in &mut anchors[0] {
        anchor.output += offset;
    }
    for (index, track) in subtitles.into_iter().enumerate() {
        let duration = if duration > 0.0 {
            duration + offset
        } else {
            0.0
        };
        let converter = Converter::new(anchors[0].clone(), duration);
        match convert(work, media + index, &subtitle_tracks[index], converter) {
            Ok(Some(text)) => {
                let name = format!("{index}.vtt");
                fs::write(work.path().join(&name), text)?;
                result.subtitles.push((name, track));
            }
            // No cues in the downloaded stretch, so nothing to save.
            Ok(None) => {}
            // Not worth losing the video because of a subtitle.
            Err(error) => {
                tracing::warn!(%error, "subtitle skipped");
                result.skipped.push(track.id);
            }
        }
    }
    Ok(result)
}

/// How much later the audio starts than the video. ffmpeg aligns the start of
/// its inputs, which would erase this difference.
fn delay((video, video_lead): (&Anchor, f64), (audio, audio_lead): (&Anchor, f64)) -> f64 {
    const WRAP: f64 = (1_u64 << 33) as f64 / MPEG_CLOCK;
    let difference = |video: Option<f64>, audio: Option<f64>| {
        let value = audio? - video?;
        // MPEG-TS clocks wrap around.
        [value, value - WRAP, value + WRAP]
            .into_iter()
            .find(|value| value.abs() <= MAX_DELAY)
    };
    let value = difference(video.media, audio.media)
        .filter(|_| video.timeline == audio.timeline)
        .or_else(|| difference(video.start, audio.start))
        .unwrap_or(audio_lead - video_lead);
    if value.abs() < MIN_DELAY { 0.0 } else { value }
}

fn convert(
    work: &Work,
    track: usize,
    entries: &[Entry],
    mut converter: Converter,
) -> Result<Option<String>> {
    let mut total = 0;
    let mut read = |pieces: &mut dyn Iterator<Item = usize>| {
        let mut data = Vec::new();
        for piece in pieces {
            let file = File::open(work.piece(track, piece))?;
            total += file.metadata()?.len();
            if total > subtitle::MAX_BYTES {
                return Err(Error::Limit("subtitle too large"));
            }
            file.take(subtitle::MAX_BYTES).read_to_end(&mut data)?;
        }
        Ok(data)
    };
    let mut init: Option<(usize, Vec<u8>)> = None;
    for entry in entries.iter().filter(|entry| !entry.media.is_empty()) {
        if let Some(piece) = entry.init
            && init.as_ref().is_none_or(|(known, _)| *known != piece)
        {
            init = Some((piece, read(&mut [piece].into_iter())?));
        }
        let data = read(&mut entry.media.iter().copied())?;
        let init = entry.init.and(init.as_ref()).map(|(_, data)| &data[..]);
        converter.add(init, &data, entry.timeline, entry.shift)?;
    }
    Ok(converter.finish())
}

fn file_stem(requested: Option<&str>, url: &Url) -> String {
    const REPLACED: [&str; 8] = ["mp4", "m4a", "m4v", "mkv", "mka", "webm", "m3u8", "mpd"];
    let name = match requested {
        Some(requested) => name::sanitize(requested),
        None => name::from_response(None, url),
    };
    match name.rsplit_once('.') {
        Some((stem, extension))
            if !stem.is_empty() && REPLACED.contains(&extension.to_ascii_lowercase().as_str()) =>
        {
            name::sanitize(stem)
        }
        _ => name,
    }
}

/// Atomically reserves a free name with an empty file.
fn reserve(directory: &Path, stem: &str, extension: &str) -> io::Result<PathBuf> {
    for attempt in 0..10_000 {
        let path = directory.join(match attempt {
            0 => format!("{stem}.{extension}"),
            n => format!("{stem} ({n}).{extension}"),
        });
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(_) => return Ok(path),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(io::ErrorKind::AlreadyExists.into())
}
