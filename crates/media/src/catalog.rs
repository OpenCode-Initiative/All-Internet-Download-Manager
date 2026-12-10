//! Qualities and tracks available in a manifest.

use crate::dash::Dash;
use crate::hls::Variables;
use crate::http::Session;
use crate::plan::{Segment, hex};
use crate::{Error, Result, dash, hls};
use aidm_core::{HttpClient, Url, header::HeaderMap};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::sync::Arc;

pub(crate) const MAX_MANIFEST: usize = 16 * 1024 * 1024;
const INSPECT_RETRIES: u32 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MediaKind {
    Hls,
    Dash,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaInfo {
    pub kind: MediaKind,
    /// Ongoing stream, which would be recorded from now on.
    pub live: bool,
    pub duration_seconds: Option<f64>,
    /// From best to worst.
    pub videos: Vec<VideoQuality>,
    /// Separate tracks. Empty if the audio is already muxed with the video.
    pub audios: Vec<AudioTrack>,
    pub subtitles: Vec<SubtitleTrack>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoQuality {
    /// Stable while the manifest describes the same quality.
    pub id: String,
    pub width: Option<u64>,
    pub height: Option<u64>,
    /// Bits por segundo.
    pub bandwidth: Option<u64>,
    pub codecs: Option<String>,
    pub fps: Option<f64>,
    /// Separate audio used by default, if any.
    pub default_audio_id: Option<String>,
    /// Separate audio tracks meant for this quality.
    pub audio_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioTrack {
    pub id: String,
    pub name: Option<String>,
    pub language: Option<String>,
    pub codecs: Option<String>,
    /// Bits por segundo.
    pub bandwidth: Option<u64>,
    pub channels: Option<String>,
    pub default: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubtitleTrack {
    pub id: String,
    pub name: Option<String>,
    pub language: Option<String>,
    pub default: bool,
    /// Only translates passages in another language.
    pub forced: bool,
}

/// Lists the qualities of an HLS or DASH manifest.
///
/// Refuses protected content. `headers` and `auth` (user and password) are only
/// sent to the origin of `url`.
pub async fn inspect(
    client: &Arc<HttpClient>,
    url: &Url,
    headers: &HeaderMap,
    auth: Option<&(String, String)>,
) -> Result<MediaInfo> {
    let session = Session::new(
        client,
        url,
        headers,
        auth,
        INSPECT_RETRIES,
        Default::default(),
    )?;
    let mut manifest = Manifest::load(&session, url).await?;
    // The master playlist reports no duration, live state or protection.
    if let Source::HlsMaster(sources, variables) = &manifest.source
        && let Some((_, url)) = sources.first()
    {
        let media = load_playlist(&session, url, variables).await?;
        manifest.info.live = media.live;
        manifest.info.duration_seconds = (!media.live).then_some(media.duration);
    }
    Ok(manifest.info)
}

pub(crate) struct Manifest {
    pub info: MediaInfo,
    pub url: Url,
    pub source: Source,
}

pub(crate) enum Source {
    /// Identifier and playlist of each track, best first.
    HlsMaster(Vec<(String, Url)>, Variables),
    HlsMedia(hls::Media),
    Dash(Box<Dash>),
}

impl Manifest {
    pub async fn load(session: &Session, url: &Url) -> Result<Self> {
        let (url, text) = fetch_text(session, url).await?;
        let start = text.trim_start();
        if start.starts_with("#EXTM3U") {
            let playlist = hls::parse(start, &url, &Variables::new())?;
            return Ok(Self::from_hls(playlist, url));
        }
        if !start.starts_with('<') || !start.contains("MPD") {
            return Err(Error::Manifest("the URL is not an HLS or DASH manifest"));
        }
        let dash = dash::load(session, start, &url, None).await?;
        let mut info = dash.info();
        sort_by_quality(&mut info.videos);
        Ok(Self {
            info,
            url,
            source: Source::Dash(Box::new(dash)),
        })
    }

    fn from_hls(playlist: hls::Playlist, url: Url) -> Self {
        let mut info = MediaInfo {
            kind: MediaKind::Hls,
            live: false,
            duration_seconds: None,
            videos: Vec::new(),
            audios: Vec::new(),
            subtitles: Vec::new(),
        };
        let source = match playlist {
            hls::Playlist::Media(media) => {
                info.live = media.live;
                info.duration_seconds = (!media.live).then_some(media.duration);
                info.videos.push(VideoQuality {
                    id: "main".into(),
                    width: None,
                    height: None,
                    bandwidth: None,
                    codecs: None,
                    fps: None,
                    default_audio_id: None,
                    audio_ids: Vec::new(),
                });
                Source::HlsMedia(media)
            }
            hls::Playlist::Master(master) => {
                let mut urls = Vec::new();
                for (video, url) in master.videos {
                    urls.push((video.id.clone(), url));
                    info.videos.push(video);
                }
                sort_by_quality(&mut info.videos);
                // The first one is used to find the duration.
                if let Some(best) = info.videos.first() {
                    let best = urls.iter().position(|(id, _)| *id == best.id);
                    urls.swap(0, best.expect("same list"));
                }
                for (audio, url) in master.audios {
                    urls.push((audio.id.clone(), url));
                    info.audios.push(audio);
                }
                for (subtitle, url) in master.subtitles {
                    urls.push((subtitle.id.clone(), url));
                    info.subtitles.push(subtitle);
                }
                Source::HlsMaster(urls, master.variables)
            }
        };
        Self { info, url, source }
    }

    /// Segments of the track, or `None` for a live stream.
    pub async fn segments(&self, session: &Session, id: &str) -> Result<Option<Vec<Segment>>> {
        let media = match &self.source {
            Source::HlsMaster(sources, variables) => {
                &load_playlist(session, find(sources, id)?, variables).await?
            }
            Source::HlsMedia(media) => media,
            Source::Dash(dash) if dash.clock().is_some() => return Ok(None),
            Source::Dash(dash) => return dash.segments(&dash.traits(id)?, None).map(Some),
        };
        Ok((!media.live).then(|| media.segments.clone()))
    }
}

pub(crate) fn find<'a>(sources: &'a [(String, Url)], id: &str) -> Result<&'a Url> {
    sources
        .iter()
        .find(|(source, _)| source == id)
        .map(|(_, url)| url)
        .ok_or(Error::UnknownTrack)
}

pub(crate) async fn load_playlist(
    session: &Session,
    url: &Url,
    variables: &Variables,
) -> Result<hls::Media> {
    let (url, text) = fetch_text(session, url).await?;
    match hls::parse(text.trim_start(), &url, variables)? {
        hls::Playlist::Media(media) => Ok(media),
        hls::Playlist::Master(_) => Err(Error::Manifest("expected a media playlist")),
    }
}

pub(crate) async fn fetch_text(session: &Session, url: &Url) -> Result<(Url, String)> {
    let (url, body) = session.fetch(url, MAX_MANIFEST).await?;
    let text = String::from_utf8(body).map_err(|_| Error::Manifest("the text is not UTF-8"))?;
    Ok((url, text.trim_start_matches('\u{feff}').to_owned()))
}

fn sort_by_quality(videos: &mut [VideoQuality]) {
    videos.sort_by_key(|video| std::cmp::Reverse((video.height, video.bandwidth)));
}

/// Short identifier derived from the description, so URLs are not exposed.
pub(crate) fn unique_id(prefix: &str, description: &str, seen: &mut Vec<String>) -> String {
    let hash = hex(&Sha256::digest(description)[..6]);
    let base = format!("{prefix}-{hash}");
    let repeated = seen.iter().filter(|id| **id == base).count();
    seen.push(base.clone());
    match repeated {
        0 => base,
        n => format!("{base}-{n}"),
    }
}

/// `true` if every declared codec is an audio codec.
pub(crate) fn is_audio_codecs(codecs: Option<&str>) -> bool {
    const AUDIO: [&str; 10] = [
        "mp4a", "ac-3", "ec-3", "ac-4", "opus", "vorbis", "flac", "alac", "mp3", "dts",
    ];
    codecs.is_some_and(|codecs| {
        codecs.split(',').all(|codec| {
            let codec = codec.trim().to_ascii_lowercase();
            AUDIO.iter().any(|audio| codec.starts_with(audio))
        })
    })
}
