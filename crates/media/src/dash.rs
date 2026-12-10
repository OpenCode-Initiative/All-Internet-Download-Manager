//! DASH manifest reading with `dash-mpd-core`.

use crate::catalog::{
    AudioTrack, MAX_MANIFEST, MediaInfo, MediaKind, SubtitleTrack, VideoQuality, is_audio_codecs,
    unique_id,
};
use crate::http::{Range, Session};
use crate::plan::{Piece, Segment, Segments, resolve};
use crate::{Error, Result};
use aidm_core::Url;
use dash_mpd_core::{
    AdaptationSet, BaseURL, Initialization, MPD, Period, Representation, S, SegmentTemplate,
};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const TRICK_MODE: &str = "http://dashif.org/guidelines/trickmode";
const XLINK_REMOVE: &str = "urn:mpeg:dash:resolve-to-zero:2013";
const MAX_REMOTE: usize = 50;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Video,
    Audio,
    Subtitle,
}

/// Description of a track, used to find it in other periods and in later
/// reads of the manifest.
#[derive(Clone)]
pub(crate) struct Traits {
    format: Format,
    id: Option<String>,
    roles: Vec<Option<String>>,
    bandwidth: u64,
}

/// What must match for two tracks to be joined by stream copy.
#[derive(Clone, PartialEq)]
struct Format {
    kind: Option<Kind>,
    size: (Option<u64>, Option<u64>),
    language: Option<String>,
    codecs: Option<String>,
    sampling_rate: Option<String>,
    channels: Option<String>,
}

pub(crate) struct Dash {
    mpd: MPD,
    base: Url,
    /// Period that describes the offered tracks.
    reference: usize,
    /// Identifier and position (set, representation) in the reference period.
    tracks: Vec<(String, usize, usize)>,
    /// Server clock minus the local one, in seconds. Only present for live streams.
    clock: Option<f64>,
}

fn read(text: &str) -> Result<MPD> {
    // Applies to any level and namespace, even where the parser would ignore it.
    if text.contains("<ContentProtection") || text.contains(":ContentProtection") {
        return Err(Error::Protected("ContentProtection in the manifest"));
    }
    dash_mpd_core::parse(text).map_err(|_| Error::Manifest("malformed DASH manifest"))
}

/// Reads the manifest, fetches the external parts and adjusts the clock. `clock`
/// carries the offset from a previous read.
pub(crate) async fn load(
    session: &Session,
    text: &str,
    url: &Url,
    clock: Option<f64>,
) -> Result<Dash> {
    let mut mpd = read(text)?;
    let base = join_base(url, &mpd.base_url)?;
    fetch_remote(session, &mut mpd, url).await?;
    if mpd.mpdtype.as_deref() != Some("dynamic") {
        return Dash::new(mpd, base, None);
    }
    let clock = match clock {
        Some(clock) => clock,
        None => server_clock(session, &mpd, &base).await,
    };
    Dash::new(mpd, base, Some(clock))
}

/// Replaces `xlink` references with their content, one level deep.
async fn fetch_remote(session: &Session, mpd: &mut MPD, base: &Url) -> Result<()> {
    let mut remaining = MAX_REMOTE;
    let mut fetch = async |href: &str| -> Result<String> {
        remaining = remaining
            .checked_sub(1)
            .ok_or(Error::Limit("too many external parts in the manifest"))?;
        let (_, body) = session.fetch(&resolve(base, href)?, MAX_MANIFEST).await?;
        let text = String::from_utf8(body).map_err(|_| Error::Manifest("the text is not UTF-8"))?;
        let text = text.trim_start_matches('\u{feff}').trim_start();
        // The declaration is only valid at the start of the document.
        Ok(match text.strip_prefix("<?xml") {
            Some(rest) => rest
                .split_once("?>")
                .map_or("", |(_, body)| body)
                .to_owned(),
            None => text.to_owned(),
        })
    };
    let mut periods = Vec::new();
    for period in std::mem::take(&mut mpd.periods) {
        match period.href.as_deref() {
            None => periods.push(period),
            Some(XLINK_REMOVE) => {}
            Some(href) => {
                let remote = read(&format!("<MPD>{}</MPD>", fetch(href).await?))?.periods;
                if remote.is_empty() {
                    return Err(Error::Manifest("empty external part"));
                }
                periods.extend(remote);
            }
        }
    }
    for period in &mut periods {
        let mut sets = Vec::new();
        for set in std::mem::take(&mut period.adaptations) {
            match set.href.as_deref() {
                None => sets.push(set),
                Some(XLINK_REMOVE) => {}
                Some(href) => {
                    let text = fetch(href).await?;
                    let remote = read(&format!("<MPD><Period>{text}</Period></MPD>"))?;
                    let remote = remote.periods.into_iter().flat_map(|p| p.adaptations);
                    let before = sets.len();
                    sets.extend(remote);
                    if sets.len() == before {
                        return Err(Error::Manifest("empty external part"));
                    }
                }
            }
        }
        period.adaptations = sets;
    }
    let nested = periods.iter().any(|period| {
        period.href.is_some() || period.adaptations.iter().any(|set| set.href.is_some())
    });
    if nested {
        return Err(Error::Unsupported("nested external parts (xlink)"));
    }
    mpd.periods = periods;
    Ok(())
}

fn local_time() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}

/// Difference between the clock given by the manifest and the local one. Without
/// a usable source, trusts the local clock.
async fn server_clock(session: &Session, mpd: &MPD, base: &Url) -> f64 {
    for timing in &mpd.UTCTiming {
        let Some(value) = timing.value.as_deref() else {
            continue;
        };
        let text = match timing.schemeIdUri.as_str() {
            "urn:mpeg:dash:utc:direct:2014" => value.to_owned(),
            "urn:mpeg:dash:utc:http-xsdate:2014"
            | "urn:mpeg:dash:utc:http-iso:2014"
            | "urn:mpeg:dash:utc:http-xsdate:2012"
            | "urn:mpeg:dash:utc:http-iso:2012" => {
                // The value may hold several addresses.
                let Some(Ok(url)) = value.split_whitespace().next().map(|v| resolve(base, v))
                else {
                    continue;
                };
                match session.fetch(&url, 1024).await {
                    Ok((_, body)) => String::from_utf8_lossy(&body).into_owned(),
                    Err(error) => {
                        tracing::debug!(%error, "server clock unavailable");
                        continue;
                    }
                }
            }
            _ => continue,
        };
        let text = text.trim();
        let parsed = chrono::DateTime::parse_from_rfc3339(text)
            .or_else(|_| chrono::DateTime::parse_from_rfc3339(&format!("{text}Z")));
        if let Ok(time) = parsed {
            return time.timestamp_millis() as f64 / 1000.0 - local_time();
        }
    }
    0.0
}

impl Dash {
    fn new(mpd: MPD, base: Url, clock: Option<f64>) -> Result<Self> {
        let mut dash = Self {
            mpd,
            base,
            reference: 0,
            tracks: Vec::new(),
            clock,
        };
        if clock.is_some() {
            if dash.mpd.availabilityStartTime.is_none() {
                return Err(Error::Manifest("live stream without a start time"));
            }
            // The offered tracks are those of the period currently on air.
            let now = dash.now();
            dash.reference = (0..dash.mpd.periods.len())
                .rfind(|index| dash.period_start(*index).is_some_and(|start| start <= now))
                .unwrap_or(0);
        }
        let reference = dash
            .mpd
            .periods
            .get(dash.reference)
            .ok_or(Error::Manifest("no period"))?;
        let mut seen = Vec::new();
        let mut incompatible = Vec::new();
        for (s, set) in reference.adaptations.iter().enumerate() {
            for (r, representation) in set.representations.iter().enumerate() {
                let Some(kind) = kind(set, representation) else {
                    continue;
                };
                let prefix = match kind {
                    Kind::Video => "v",
                    Kind::Audio => "a",
                    Kind::Subtitle => "s",
                };
                let description = format!(
                    "{:?}|{:?}|{:?}|{:?}|{:?}",
                    set.id,
                    language(set, representation),
                    representation.id,
                    representation.bandwidth,
                    codecs(set, representation)
                );
                let id = unique_id(prefix, &description, &mut seen);
                let wanted = traits((set, representation));
                let everywhere = dash
                    .mpd
                    .periods
                    .iter()
                    .all(|period| equivalent(period, &wanted).is_some());
                if clock.is_some() || kind == Kind::Subtitle || everywhere {
                    dash.tracks.push((id, s, r));
                } else {
                    incompatible.push((kind, wanted.format.language));
                }
            }
        }
        // Switching the type or language midway would produce a wrong file, and
        // stopping midway would produce an incomplete one.
        let lost = incompatible.iter().any(|(kind, language)| {
            !dash.tracks.iter().any(|(_, s, r)| {
                let format = dash.traits_at(*s, *r).format;
                format.kind == Some(*kind) && format.language == *language
            })
        });
        if lost {
            return Err(Error::Unsupported(
                "periods with mutually incompatible tracks",
            ));
        }
        if !dash.tracks.iter().any(|(id, ..)| !id.starts_with('s')) {
            return Err(Error::Manifest("no quality available"));
        }
        Ok(dash)
    }

    pub fn clock(&self) -> Option<f64> {
        self.clock
    }

    /// Address given for the next reads.
    pub fn location(&self) -> Option<&str> {
        self.mpd.locations.first().map(|l| l.url.as_str())
    }

    /// Minimum interval between reads. Absent if the manifest does not change.
    pub fn update_period(&self) -> Option<Duration> {
        self.mpd.minimumUpdatePeriod
    }

    /// Current instant in the live presentation.
    pub fn now(&self) -> f64 {
        let start = self
            .mpd
            .availabilityStartTime
            .map_or(0.0, |time| time.timestamp_millis() as f64 / 1000.0);
        local_time() + self.clock.unwrap_or_default() - start
    }

    /// `true` if no new segment will appear.
    pub fn ended(&self) -> bool {
        if self.clock.is_none() {
            return true;
        }
        let now = self.now();
        let past = |time: f64| now >= time;
        let closed = self.mpd.availabilityEndTime.is_some_and(|end| {
            end.timestamp_millis() as f64 / 1000.0 <= local_time() + self.clock.unwrap_or_default()
        });
        closed
            || self
                .mpd
                .mediaPresentationDuration
                .is_some_and(|duration| past(duration.as_secs_f64()))
    }

    pub fn info(&self) -> MediaInfo {
        let (mut videos, mut audios, mut subtitles) = (Vec::new(), Vec::new(), Vec::new());
        for (id, s, r) in &self.tracks {
            let set = &self.mpd.periods[self.reference].adaptations[*s];
            let representation = &set.representations[*r];
            let codecs = codecs(set, representation).map(str::to_owned);
            let name = set.Label.first().map(|label| label.content.clone());
            let language = language(set, representation).map(str::to_owned);
            let has_role = |value| {
                set.Role
                    .iter()
                    .any(|role| role.value.as_deref() == Some(value))
            };
            match kind(set, representation) {
                Some(Kind::Video) => videos.push(VideoQuality {
                    id: id.clone(),
                    width: representation.width.or(set.width),
                    height: representation.height.or(set.height),
                    bandwidth: representation.bandwidth,
                    codecs,
                    fps: representation
                        .frameRate
                        .as_deref()
                        .or(set.frameRate.as_deref())
                        .and_then(parse_rate),
                    default_audio_id: None,
                    audio_ids: Vec::new(),
                }),
                Some(Kind::Audio) => audios.push(AudioTrack {
                    id: id.clone(),
                    name,
                    language,
                    codecs,
                    bandwidth: representation.bandwidth,
                    channels: channels(set, representation).map(str::to_owned),
                    default: has_role("main"),
                }),
                _ => subtitles.push(SubtitleTrack {
                    id: id.clone(),
                    name,
                    language,
                    default: has_role("main"),
                    forced: has_role("forced-subtitle") || has_role("forced_subtitle"),
                }),
            }
        }
        // Among the main tracks, or those in the first track's language, the one with
        // the highest bandwidth.
        let any_default = audios.iter().any(|audio| audio.default);
        let default = audios
            .iter()
            .filter(|audio| match any_default {
                true => audio.default,
                false => audio.language == audios[0].language,
            })
            .max_by_key(|audio| audio.bandwidth)
            .map(|audio| audio.id.clone());
        let ids: Vec<_> = audios.iter().map(|audio| audio.id.clone()).collect();
        for video in &mut videos {
            video.default_audio_id = default.clone();
            video.audio_ids = ids.clone();
        }
        let live = self.clock.is_some();
        let total = (0..self.mpd.periods.len())
            .map(|index| self.period_duration(index))
            .sum::<Option<f64>>();
        MediaInfo {
            kind: MediaKind::Dash,
            live,
            duration_seconds: self
                .mpd
                .mediaPresentationDuration
                .map(|duration| duration.as_secs_f64())
                .or(total)
                .filter(|_| !live),
            videos,
            audios,
            subtitles,
        }
    }

    fn traits_at(&self, s: usize, r: usize) -> Traits {
        let set = &self.mpd.periods[self.reference].adaptations[s];
        traits((set, &set.representations[r]))
    }

    pub fn traits(&self, id: &str) -> Result<Traits> {
        self.tracks
            .iter()
            .find(|(track, ..)| track == id)
            .map(|(_, s, r)| self.traits_at(*s, *r))
            .ok_or(Error::UnknownTrack)
    }

    /// Segments of the track. With `since`, only those already available that end
    /// after that instant of the presentation, and periods without the track are
    /// skipped.
    pub fn segments(&self, wanted: &Traits, since: Option<f64>) -> Result<Vec<Segment>> {
        let mut segments = Segments::default();
        for (index, period) in self.mpd.periods.iter().enumerate() {
            let start = self.period_start(index);
            let duration = self.period_duration(index);
            if let Some(since) = since {
                let Some(start) = start else { break };
                if duration.is_some_and(|duration| start + duration <= since) {
                    continue;
                }
                if self.clock.is_some() && start > self.now() {
                    break;
                }
            }
            let group = start.map_or(index as u64, |start| (start * 1000.0).round() as u64);
            let Some((set, representation)) = equivalent(period, wanted) else {
                if since.is_some() {
                    continue;
                }
                if wanted.format.kind != Some(Kind::Subtitle) {
                    return Err(Error::Unsupported(
                        "periods with mutually incompatible tracks",
                    ));
                }
                segments.push(Segment {
                    position: (group, 0),
                    timeline: group,
                    init: None,
                    media: Vec::new(),
                    duration: duration.unwrap_or_default(),
                    start,
                    shift: 0.0,
                })?;
                continue;
            };
            let mut base = join_base(&self.base, &period.BaseURL)?;
            base = join_base(&base, &set.BaseURL)?;
            base = join_base(&base, &representation.BaseURL)?;
            let first = segments.list.len();
            Builder {
                segments: &mut segments,
                base,
                representation,
                group,
                start,
                duration,
                since: since.map(|since| since - start.unwrap_or_default()),
                now: self.clock.map(|_| self.now() - start.unwrap_or_default()),
                init: None,
                offset: 0.0,
            }
            .add(period, set)?;
            // The sum of the segments may differ from the period, which takes precedence.
            let added = &mut segments.list[first..];
            if let (None, Some(duration)) = (since, duration)
                && let Some((last, others)) = added.split_last_mut()
            {
                let others: f64 = others.iter().map(|segment| segment.duration).sum();
                if duration > others {
                    last.duration = duration - others;
                }
            }
        }
        if segments.list.is_empty() && since.is_none() {
            return Err(Error::Manifest("track without segments"));
        }
        Ok(segments.list)
    }

    fn period_start(&self, index: usize) -> Option<f64> {
        let periods = &self.mpd.periods;
        // Without an explicit start, the period starts at the end of the previous one.
        let mut start = Some(0.0);
        for (i, period) in periods[..=index].iter().enumerate() {
            match period.start {
                Some(value) => start = Some(value.as_secs_f64()),
                None if i == 0 => {}
                None => {
                    start = start
                        .zip(periods[i - 1].duration)
                        .map(|(start, duration)| start + duration.as_secs_f64())
                }
            }
        }
        start
    }

    fn period_duration(&self, index: usize) -> Option<f64> {
        let periods = &self.mpd.periods;
        if let Some(duration) = periods[index].duration {
            return Some(duration.as_secs_f64());
        }
        let end = match periods.get(index + 1) {
            Some(next) => next.start?,
            None => self.mpd.mediaPresentationDuration?,
        };
        Some(end.as_secs_f64() - self.period_start(index)?).filter(|duration| *duration > 0.0)
    }
}

fn kind(set: &AdaptationSet, representation: &Representation) -> Option<Kind> {
    // Dependent layers and seek thumbnails do not play on their own.
    let trick_mode = set
        .essential_property
        .iter()
        .chain(&representation.essential_property)
        .any(|property| property.schemeIdUri == TRICK_MODE);
    if trick_mode || representation.dependencyId.is_some() {
        return None;
    }
    let codecs = codecs(set, representation);
    if codecs.is_some_and(|codecs| codecs.starts_with("stpp") || codecs.starts_with("wvtt")) {
        return Some(Kind::Subtitle);
    }
    let declared = [
        &representation.mimeType,
        &representation.contentType,
        &set.mimeType,
        &set.contentType,
    ];
    for value in declared.into_iter().flatten() {
        if value.starts_with("video") {
            return Some(Kind::Video);
        }
        if value.starts_with("audio") {
            return Some(Kind::Audio);
        }
        if value == "text/vtt" || value == "application/ttml+xml" {
            return Some(Kind::Subtitle);
        }
        if value.starts_with("text") || value.starts_with("image") {
            return None;
        }
    }
    if is_audio_codecs(codecs) {
        return Some(Kind::Audio);
    }
    (representation.height.or(set.height).is_some()).then_some(Kind::Video)
}

fn codecs<'a>(set: &'a AdaptationSet, representation: &'a Representation) -> Option<&'a str> {
    representation.codecs.as_deref().or(set.codecs.as_deref())
}

fn language<'a>(set: &'a AdaptationSet, representation: &'a Representation) -> Option<&'a str> {
    representation.lang.as_deref().or(set.lang.as_deref())
}

fn channels<'a>(set: &'a AdaptationSet, representation: &'a Representation) -> Option<&'a str> {
    let channels = representation
        .AudioChannelConfiguration
        .first()
        .or(set.AudioChannelConfiguration.first());
    channels.and_then(|channels| channels.value.as_deref())
}

type Chosen<'a> = (&'a AdaptationSet, &'a Representation);

fn traits((set, representation): Chosen) -> Traits {
    let sampling_rate = representation
        .audioSamplingRate
        .as_ref()
        .or(set.audioSamplingRate.as_ref());
    Traits {
        format: Format {
            kind: kind(set, representation),
            size: (
                representation.width.or(set.width),
                representation.height.or(set.height),
            ),
            language: language(set, representation).map(str::to_owned),
            codecs: codecs(set, representation).map(str::to_owned),
            sampling_rate: sampling_rate.cloned(),
            channels: channels(set, representation).map(str::to_owned),
        },
        id: representation.id.clone(),
        roles: set.Role.iter().map(|role| role.value.clone()).collect(),
        bandwidth: representation.bandwidth.unwrap_or_default(),
    }
}

/// Track of the period that can be joined to the wanted one by stream copy.
fn equivalent<'a>(period: &'a Period, wanted: &Traits) -> Option<Chosen<'a>> {
    period
        .adaptations
        .iter()
        .flat_map(|set| set.representations.iter().map(move |r| (set, r)))
        .map(|candidate| (candidate, traits(candidate)))
        .filter(|(_, traits)| traits.format == wanted.format)
        .min_by_key(|(_, traits)| {
            (
                traits.roles != wanted.roles,
                traits.id != wanted.id,
                traits.bandwidth.abs_diff(wanted.bandwidth),
            )
        })
        .map(|(candidate, _)| candidate)
}

fn join_base(base: &Url, urls: &[BaseURL]) -> Result<Url> {
    match urls.first() {
        Some(url) => resolve(base, &url.base),
        None => Ok(base.clone()),
    }
}

/// Accepts "25" and "30000/1001".
fn parse_rate(text: &str) -> Option<f64> {
    let (numerator, denominator) = text.split_once('/').unwrap_or((text, "1"));
    let rate = numerator.trim().parse::<f64>().ok()? / denominator.trim().parse::<f64>().ok()?;
    (rate.is_finite() && rate > 0.0).then_some(rate)
}

/// Reads "start-end", with an inclusive end.
fn parse_range(text: &Option<String>) -> Result<Option<Range>> {
    let Some(text) = text else { return Ok(None) };
    text.trim()
        .split_once('-')
        .and_then(|(start, end)| {
            let start = start.parse().ok()?;
            let end = end.parse::<u64>().ok()?.checked_add(1)?;
            (end > start).then_some(Some(Range { start, end }))
        })
        .ok_or(Error::Manifest("invalid byte range"))
}

fn check_timescale(timescale: Option<u64>) -> Result<f64> {
    match timescale.unwrap_or(1) {
        0 => Err(Error::Manifest("invalid timescale")),
        timescale => Ok(timescale as f64),
    }
}

/// Builds the segments of a period. Times are relative to its start.
struct Builder<'a> {
    segments: &'a mut Segments,
    base: Url,
    representation: &'a Representation,
    group: u64,
    start: Option<f64>,
    duration: Option<f64>,
    since: Option<f64>,
    /// Only present for live streams.
    now: Option<f64>,
    init: Option<Arc<Piece>>,
    /// Media time at the start of the period.
    offset: f64,
}

impl Builder<'_> {
    fn push(
        &mut self,
        position: u64,
        piece: Piece,
        time: Option<f64>,
        duration: f64,
    ) -> Result<()> {
        self.segments.push(Segment {
            position: (self.group, position),
            timeline: self.group,
            init: self.init.clone(),
            media: vec![piece],
            duration,
            start: self.start.zip(time).map(|(start, time)| start + time),
            shift: self.start.unwrap_or_default() - self.offset,
        })
    }

    fn set_init(&mut self, init: &Initialization) -> Result<()> {
        let url = match &init.sourceURL {
            Some(source) => resolve(&self.base, source)?,
            None => self.base.clone(),
        };
        self.init = Some(Arc::new(Piece::plain(url, parse_range(&init.range)?)));
        Ok(())
    }

    fn add(mut self, period: &Period, set: &AdaptationSet) -> Result<()> {
        let representation = self.representation;
        let lists = [
            &representation.SegmentList,
            &set.SegmentList,
            &period.SegmentList,
        ];
        let templates: Vec<_> = [
            &representation.SegmentTemplate,
            &set.SegmentTemplate,
            &period.SegmentTemplate,
        ]
        .into_iter()
        .flatten()
        .collect();

        if representation.SegmentBase.is_none() && !templates.is_empty() {
            return self.add_template(&templates);
        }
        if self.now.is_some() {
            return Err(Error::Unsupported(
                "live DASH stream without a segment template",
            ));
        }
        if representation.SegmentBase.is_none() && lists.iter().any(|list| list.is_some()) {
            let lists = || lists.into_iter().flatten();
            if lists().any(|list| list.href.is_some()) {
                return Err(Error::Unsupported("external segment list (xlink)"));
            }
            if let Some(init) = lists().find_map(|list| list.Initialization.as_ref()) {
                self.set_init(init)?;
            }
            let urls = lists()
                .map(|list| &list.segment_urls)
                .find(|urls| !urls.is_empty())
                .ok_or(Error::Manifest("empty segment list"))?;
            let timescale = check_timescale(lists().find_map(|list| list.timescale))?;
            let length = lists()
                .find_map(|list| list.duration)
                .map(|length| length as f64 / timescale);
            for (index, segment) in urls.iter().enumerate() {
                let url = match &segment.media {
                    Some(media) => resolve(&self.base, media)?,
                    None => self.base.clone(),
                };
                let piece = Piece::plain(url, parse_range(&segment.mediaRange)?);
                let time = match index {
                    0 => Some(0.0),
                    _ => length.map(|length| index as f64 * length),
                };
                self.push(index as u64, piece, time, length.unwrap_or_default())?;
            }
            return Ok(());
        }
        // Single file: initialization and index are already inside it.
        if representation.BaseURL.is_empty() && set.BaseURL.is_empty() && period.BaseURL.is_empty()
        {
            return Err(Error::Manifest("track without segments"));
        }
        if let Some(base) = &representation.SegmentBase {
            let offset = base.presentationTimeOffset.unwrap_or_default();
            self.offset = offset as f64 / check_timescale(base.timescale)?;
        }
        let piece = Piece::plain(self.base.clone(), None);
        self.push(0, piece, Some(0.0), self.duration.unwrap_or_default())
    }

    /// `levels` goes from the most specific to the most general; each attribute is
    /// inherited.
    fn add_template(&mut self, levels: &[&SegmentTemplate]) -> Result<()> {
        fn inherit<'a, T>(
            levels: &[&'a SegmentTemplate],
            field: impl Fn(&'a SegmentTemplate) -> Option<T>,
        ) -> Option<T> {
            levels.iter().find_map(|level| field(level))
        }
        if let Some(template) = inherit(levels, |level| level.initialization.as_deref()) {
            let url = resolve(&self.base, &expand(template, self.representation, None)?)?;
            self.init = Some(Arc::new(Piece::plain(url, None)));
        } else if let Some(init) = inherit(levels, |level| level.Initialization.as_ref()) {
            self.set_init(init)?;
        }
        let media = inherit(levels, |level| level.media.as_deref())
            .ok_or(Error::Manifest("segment template without an address"))?;
        let timescale = check_timescale(inherit(levels, |level| level.timescale))?;
        let first = inherit(levels, |level| level.startNumber).unwrap_or(1);
        let last = inherit(levels, |level| level.endNumber);
        let offset = inherit(levels, |level| level.presentationTimeOffset).unwrap_or(0);
        self.offset = offset as f64 / timescale;
        let add = |this: &mut Self, position, number, time: u64, length: f64| {
            let path = expand(media, this.representation, Some((number, time)))?;
            let piece = Piece::plain(resolve(&this.base, &path)?, None);
            let start = match position {
                Position::Number(index) => index as f64 * length,
                Position::Time => time as f64 / timescale - this.offset,
            };
            let position = match position {
                Position::Number(index) => index,
                Position::Time => time,
            };
            this.push(position, piece, Some(start), length)
        };

        if let Some(timeline) = inherit(levels, |level| level.SegmentTimeline.as_ref()) {
            let ticks = |time: f64| offset.saturating_add((time * timescale).round() as u64);
            let window = Window {
                first,
                last,
                from: self.since.map_or(0, ticks),
                // Live, anything past the current instant does not exist yet.
                end: match (self.duration, self.now) {
                    (Some(duration), Some(now)) => Some(ticks(duration.min(now))),
                    (duration, now) => duration.or(now).map(ticks),
                },
                live: self.now.is_some(),
            };
            return expand_timeline(&timeline.segments, &window, |number, time, length| {
                add(
                    self,
                    Position::Time,
                    number,
                    time,
                    length as f64 / timescale,
                )
            });
        }
        let Some(length) = inherit(levels, |level| level.duration) else {
            if self.now.is_some() {
                return Err(Error::Unsupported("live segments without a duration"));
            }
            // Without a duration or a timeline, the template describes a single segment.
            let length = self.duration.unwrap_or_default();
            return add(self, Position::Number(0), first, 0, length);
        };
        if !(length.is_finite() && length > 0.0) {
            return Err(Error::Manifest("invalid segment duration"));
        }
        let seconds = length / timescale;
        // The tolerance avoids an extra segment due to rounding.
        let total = self
            .duration
            .map(|duration| (duration / seconds - 1e-3).ceil().max(1.0) as u64);
        let mut count = match last {
            Some(last) if last >= first => Some(last - first + 1),
            Some(_) => return Err(Error::Manifest("unknown segment count")),
            None => total,
        };
        if let Some(now) = self.now {
            // Count only finished segments, or the last one of a finished period.
            let mut ready = (now / seconds).max(0.0) as u64;
            if self.duration.is_some_and(|duration| now >= duration) {
                ready = ready.max(total.unwrap_or_default());
            }
            count = Some(count.map_or(ready, |count| count.min(ready)));
        }
        let count = count.ok_or(Error::Manifest("unknown segment count"))?;
        let skip = self
            .since
            .map_or(0, |since| (since / seconds).max(0.0) as u64);
        // `add` stops the loop when the segment limit is reached.
        for index in skip..count {
            let time = offset.saturating_add((index as f64 * length) as u64);
            let number = first.saturating_add(index);
            add(self, Position::Number(index), number, time, seconds)?;
        }
        Ok(())
    }
}

enum Position {
    Number(u64),
    Time,
}

struct Window {
    first: u64,
    last: Option<u64>,
    from: u64,
    end: Option<u64>,
    live: bool,
}

fn expand_timeline(
    entries: &[S],
    window: &Window,
    mut add: impl FnMut(u64, u64, u64) -> Result<()>,
) -> Result<()> {
    let invalid = || Error::Manifest("invalid timeline");
    let (mut number, mut time) = (window.first, 0u64);
    if entries.is_empty() && !window.live {
        return Err(invalid());
    }
    for (index, entry) in entries.iter().enumerate() {
        time = entry.t.unwrap_or(time);
        number = entry.n.unwrap_or(number);
        if entry.d == 0 {
            return Err(invalid());
        }
        let count = match entry.r.unwrap_or(0) {
            repeat if repeat >= 0 => repeat as u64 + 1,
            // Negative: repeats until the next entry or the end of the period.
            _ => match entries.get(index + 1) {
                Some(next) => next
                    .t
                    .and_then(|until| until.checked_sub(time))
                    .ok_or_else(invalid)?
                    .div_ceil(entry.d),
                None if window.live => window.end.unwrap_or(0).saturating_sub(time) / entry.d,
                None => window
                    .end
                    .and_then(|until| until.checked_sub(time))
                    .ok_or_else(invalid)?
                    .div_ceil(entry.d),
            },
        };
        let skip = (window.from.saturating_sub(time) / entry.d).min(count);
        let advance = skip
            .checked_mul(entry.d)
            .and_then(|ticks| time.checked_add(ticks));
        time = advance.ok_or_else(invalid)?;
        number = number.saturating_add(skip);
        for _ in skip..count {
            if window.last.is_some_and(|last| number > last) {
                return Ok(());
            }
            add(number, time, entry.d)?;
            number = number.saturating_add(1);
            time = time.checked_add(entry.d).ok_or_else(invalid)?;
        }
    }
    Ok(())
}

/// Fills in `$RepresentationID$`, `$Bandwidth$`, `$Number%05d$` and `$Time$`.
fn expand(
    template: &str,
    representation: &Representation,
    position: Option<(u64, u64)>,
) -> Result<String> {
    let invalid = || Error::Manifest("invalid address template");
    let mut output = String::new();
    let mut rest = template;
    while let Some((before, after)) = rest.split_once('$') {
        output.push_str(before);
        let (token, after) = after.split_once('$').ok_or_else(invalid)?;
        rest = after;
        let (name, format) = token.split_once('%').unwrap_or((token, "01d"));
        let value = match name {
            "" => {
                output.push('$');
                continue;
            }
            "RepresentationID" => {
                output.push_str(representation.id.as_deref().ok_or_else(invalid)?);
                continue;
            }
            "Bandwidth" => representation.bandwidth,
            "Number" => position.map(|(number, _)| number),
            "Time" => position.map(|(_, time)| time),
            _ => None,
        }
        .ok_or_else(invalid)?;
        let width = format
            .strip_prefix('0')
            .and_then(|format| format.strip_suffix('d'))
            .and_then(|width| width.parse::<usize>().ok())
            .filter(|width| *width <= 32)
            .ok_or_else(invalid)?;
        output.push_str(&format!("{value:0width$}"));
    }
    output.push_str(rest);
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::{Track, layout};

    const VIDEO: &str = "<AdaptationSet mimeType=\"video/mp4\" codecs=\"avc1.64\">";

    fn manifest(attributes: &str, periods: &str) -> Result<Dash> {
        let text = format!(
            "<?xml version=\"1.0\"?><MPD xmlns=\"urn:mpeg:dash:schema:mpd:2011\" \
             profiles=\"x\" minBufferTime=\"PT2S\" {attributes}>{periods}</MPD>"
        );
        let mpd = read(&text)?;
        let clock = (mpd.mpdtype.as_deref() == Some("dynamic")).then_some(0.0);
        Dash::new(mpd, "https://x/a/m.mpd?t=1".parse().unwrap(), clock)
    }

    fn urls(attributes: &str, periods: &str) -> Result<Vec<String>> {
        let dash = manifest(attributes, periods)?;
        let wanted = dash.traits(&dash.info().videos[0].id)?;
        let track = Track::new(dash.segments(&wanted, None)?)?;
        Ok(track
            .pieces
            .iter()
            .map(|piece| match piece.range {
                Some(range) => format!("{}@{}-{}", piece.url.path(), range.start, range.end),
                None => piece.url.path().to_owned(),
            })
            .collect())
    }

    fn template(attributes: &str, body: &str) -> String {
        format!(
            "<Period>{VIDEO}<SegmentTemplate {attributes}>{body}</SegmentTemplate>\
             <Representation id=\"r\" bandwidth=\"9\" width=\"2\" height=\"2\" \
             frameRate=\"30000/1001\"/></AdaptationSet></Period>"
        )
    }

    const TOTAL: &str = "type=\"static\" mediaPresentationDuration=\"PT10S\"";

    #[test]
    fn expands_numbers() {
        let period = template(
            "media=\"$RepresentationID$/$Number%03d$-$Bandwidth$$$.m4s\" \
             initialization=\"$RepresentationID$/i.mp4\" duration=\"8\" timescale=\"2\" \
             startNumber=\"5\"",
            "",
        );
        assert_eq!(
            urls(TOTAL, &period).unwrap(),
            [
                "/a/r/i.mp4",
                "/a/r/005-9$.m4s",
                "/a/r/006-9$.m4s",
                "/a/r/007-9$.m4s"
            ]
        );
        let info = manifest(TOTAL, &period).unwrap().info();
        assert_eq!(info.duration_seconds, Some(10.0));
        assert!((info.videos[0].fps.unwrap() - 29.97).abs() < 0.01);
    }

    #[test]
    fn expands_timeline() {
        let period = template(
            "media=\"$Time$\"",
            "<SegmentTimeline><S t=\"3\" d=\"2\" r=\"1\"/><S d=\"1\" r=\"-1\"/></SegmentTimeline>",
        );
        assert_eq!(
            urls(TOTAL, &period).unwrap(),
            ["/a/3", "/a/5", "/a/7", "/a/8", "/a/9"]
        );
    }

    #[test]
    fn reads_lists_single_files_and_periods() {
        let period = |id: &str, body: &str| {
            format!(
                "<Period duration=\"PT5S\">{VIDEO}<Representation id=\"{id}\" bandwidth=\"1\" \
                 width=\"2\" height=\"2\">{body}</Representation></AdaptationSet></Period>"
            )
        };
        let list = period(
            "1",
            "<BaseURL>f.mp4</BaseURL><SegmentList duration=\"1\"><Initialization range=\"0-9\"/>\
             <SegmentURL mediaRange=\"10-19\"/><SegmentURL media=\"g\"/></SegmentList>",
        );
        let single = period(
            "2",
            "<BaseURL>h.mp4</BaseURL><SegmentBase indexRange=\"1-2\"><Initialization \
             range=\"0-0\"/></SegmentBase>",
        );
        assert_eq!(
            urls("type=\"static\"", &(list.clone() + &single)).unwrap(),
            ["/a/f.mp4@0-10", "/a/f.mp4@10-20", "/a/g", "/a/h.mp4"]
        );
        let dash = manifest("type=\"static\"", &(list.clone() + &single)).unwrap();
        let wanted = dash.traits(&dash.info().videos[0].id).unwrap();
        let segments = dash.segments(&wanted, None).unwrap();
        let layout = layout(&Track::new(segments).unwrap().entries);
        let durations: Vec<_> = layout.parts.iter().map(|part| part.duration).collect();
        assert_eq!(durations, [5.0, 5.0]);

        let other = single.replace("avc1.64", "avc1.42");
        assert!(matches!(
            urls("type=\"static\"", &(list + &other)),
            Err(Error::Unsupported(_))
        ));
    }

    #[test]
    fn rejects_protected_and_hostile_manifests() {
        let simple = template("media=\"$Number$\" duration=\"1\"", "");
        let protected = simple.replace(
            "<SegmentTemplate",
            "<ContentProtection schemeIdUri=\"urn:x\"/><SegmentTemplate",
        );
        assert!(matches!(urls(TOTAL, &protected), Err(Error::Protected(_))));
        for repeat in ["999999999999", "-1"] {
            let timeline =
                format!("<SegmentTimeline><S d=\"1\" r=\"{repeat}\"/></SegmentTimeline>");
            let huge = template("media=\"$Time$\" timescale=\"1000000\"", &timeline);
            assert!(matches!(urls(TOTAL, &huge), Err(Error::Limit(_))));
        }
        let width = template("media=\"$Number%0999999999d$\" duration=\"1\"", "");
        assert!(matches!(urls(TOTAL, &width), Err(Error::Manifest(_))));
        let local = template("media=\"file:///etc/$Number$\" duration=\"1\"", "");
        assert!(matches!(urls(TOTAL, &local), Err(Error::Unsupported(_))));
    }

    fn live_attributes(seconds_ago: f64) -> String {
        let start =
            chrono::DateTime::from_timestamp_millis(((local_time() - seconds_ago) * 1000.0) as i64)
                .unwrap();
        format!(
            "type=\"dynamic\" availabilityStartTime=\"{}\"",
            start.to_rfc3339()
        )
    }

    fn live(attributes: &str, periods: &str, since: f64) -> Vec<(u64, String, f64)> {
        let dash = manifest(attributes, periods).unwrap();
        assert!(dash.info().live && !dash.ended());
        let wanted = dash.traits(&dash.info().videos[0].id).unwrap();
        dash.segments(&wanted, Some(since))
            .unwrap()
            .into_iter()
            .map(|segment| {
                let url = segment.media[0].url.path().to_owned();
                (segment.position.1, url, segment.start.unwrap())
            })
            .collect()
    }

    #[test]
    fn live_lists_only_available_segments() {
        // With a start in 1970, expanding everything would exceed the limit.
        let now = local_time();
        let number = template("media=\"$Number$\" duration=\"100\"", "");
        let epoch = "type=\"dynamic\" availabilityStartTime=\"1970-01-01T00:00:00Z\"";
        let found = live(epoch, &number, now - 250.0);
        assert!((2..=3).contains(&found.len()), "{found:?}");
        let last = found.last().unwrap();
        assert!(last.2 + 100.0 <= local_time() && last.2 + 200.0 > now);
        assert_eq!(last.1, format!("/a/{}", last.0 + 1));

        let timeline = template(
            "media=\"$Time$\" timescale=\"10\" presentationTimeOffset=\"1000\"",
            "<SegmentTimeline><S t=\"1000\" d=\"200\" r=\"-1\"/></SegmentTimeline>",
        );
        let expected = [
            (1200, "/a/1200".to_owned(), 20.0),
            (1400, "/a/1400".to_owned(), 40.0),
        ];
        assert_eq!(live(&live_attributes(70.0), &timeline, 20.0), expected);
    }

    #[test]
    fn live_skips_incompatible_periods_and_keeps_timelines_apart() {
        let period = |start: &str, codec: &str| {
            template("media=\"$Number$\" duration=\"10\"", "")
                .replace("<Period>", &format!("<Period start=\"PT{start}S\">"))
                .replace("avc1", codec)
        };
        let periods = period("0", "avc1") + &period("20", "vp09") + &period("40", "avc1");
        let starts: Vec<_> = live(&live_attributes(65.0), &periods, 0.0)
            .into_iter()
            .map(|(.., start)| start)
            .collect();
        assert_eq!(starts, [0.0, 10.0, 40.0, 50.0]);
    }

    #[test]
    fn offers_only_tracks_present_in_every_period() {
        let period = |heights: &[u32]| {
            let representations: String = heights
                .iter()
                .map(|height| {
                    format!(
                        "<Representation id=\"{height}\" bandwidth=\"1\" height=\"{height}\">\
                         <BaseURL>{height}.mp4</BaseURL></Representation>"
                    )
                })
                .collect();
            format!("<Period duration=\"PT5S\">{VIDEO}{representations}</AdaptationSet></Period>")
        };
        let dash = manifest("type=\"static\"", &(period(&[1080, 720]) + &period(&[720]))).unwrap();
        let heights: Vec<_> = dash.info().videos.iter().map(|v| v.height).collect();
        assert_eq!(heights, [Some(720)]);
    }
}
