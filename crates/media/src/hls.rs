//! HLS playlist parsing with `m3u8-rs`.

use crate::catalog::{AudioTrack, SubtitleTrack, VideoQuality, is_audio_codecs, unique_id};
use crate::http::Range;
use crate::plan::{Encryption, Piece, Segment, Segments, resolve};
use crate::{Error, Result};
use aidm_core::Url;
use m3u8_rs::{AlternativeMediaType, ByteRange, ExtTag, Key, KeyMethod, MediaPlaylistType};
use std::collections::HashMap;
use std::sync::Arc;

/// Dummy URI inserted after each `EXT-X-KEY` and `EXT-X-MAP`. The parser only
/// reports these tags along with the next segment and loses their relative
/// order, which decides whether the init section is encrypted and with which key.
const MARKER: &str = "aidm-marker:";
/// Limits for variable substitution, which can multiply the text size.
const MAX_EXPANDED: usize = 64 * 1024 * 1024;
const MAX_VALUE: usize = 8 * 1024;
const MAX_VARIABLES: usize = 1000;

/// `EXT-X-DEFINE` variables. Those from the master playlist can be imported.
pub(crate) type Variables = HashMap<String, String>;

pub(crate) enum Playlist {
    Master(Master),
    Media(Media),
}

pub(crate) struct Master {
    pub videos: Vec<(VideoQuality, Url)>,
    pub audios: Vec<(AudioTrack, Url)>,
    pub subtitles: Vec<(SubtitleTrack, Url)>,
    pub variables: Variables,
}

pub(crate) struct Media {
    pub segments: Vec<Segment>,
    pub duration: f64,
    pub live: bool,
    /// Declared target duration, which also sets the reload interval.
    pub target: u64,
}

/// `master_variables` holds the master playlist variables, for `IMPORT`.
pub(crate) fn parse(text: &str, base: &Url, master_variables: &Variables) -> Result<Playlist> {
    let (text, variables) = normalize(text, base, master_variables)?;
    match m3u8_rs::parse_playlist_res(text.as_bytes()) {
        Ok(m3u8_rs::Playlist::MasterPlaylist(playlist)) => {
            master(playlist, base, variables).map(Playlist::Master)
        }
        Ok(m3u8_rs::Playlist::MediaPlaylist(playlist)) => {
            media(playlist, base).map(Playlist::Media)
        }
        Err(_) => Err(Error::Manifest("malformed HLS playlist")),
    }
}

/// Reads an `EXT-X-DEFINE` line, without the tag name.
fn define(text: &str, base: &Url, master: &Variables) -> Result<(String, String)> {
    let invalid = || Error::Manifest("invalid HLS variable");
    let (mut attributes, mut rest) = (HashMap::new(), text.trim());
    while !rest.is_empty() {
        let (name, after) = rest.split_once("=\"").ok_or_else(invalid)?;
        let (value, after) = after.split_once('"').ok_or_else(invalid)?;
        attributes.insert(name.trim(), value);
        rest = after.trim_start();
        rest = rest.strip_prefix(',').unwrap_or(rest).trim_start();
    }
    let undefined = || Error::Manifest("HLS variable without a value");
    let get = |name| attributes.get(name).copied();
    let (name, value) = match (get("NAME"), get("IMPORT"), get("QUERYPARAM")) {
        (Some(name), None, None) => (name, get("VALUE").ok_or_else(undefined)?.to_owned()),
        (None, Some(name), None) => (name, master.get(name).ok_or_else(undefined)?.clone()),
        (None, None, Some(name)) => {
            let value = base.query_pairs().find(|(key, _)| key == name);
            (name, value.ok_or_else(undefined)?.1.into_owned())
        }
        _ => return Err(invalid()),
    };
    // A line break would create new tags.
    if !is_name(name) || value.len() > MAX_VALUE || value.contains(char::is_control) {
        return Err(invalid());
    }
    Ok((name.to_owned(), value))
}

fn is_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte))
}

/// Replaces `{$name}` with its value, in a single pass.
fn substitute(line: &str, variables: &Variables) -> Result<String> {
    let mut output = String::new();
    let mut rest = line;
    while let Some((before, after)) = rest.split_once("{$") {
        output.push_str(before);
        match after.split_once('}') {
            Some((name, after)) if is_name(name) => {
                let value = variables
                    .get(name)
                    .ok_or(Error::Manifest("undefined HLS variable"))?;
                output.push_str(value);
                rest = after;
            }
            _ => {
                output.push_str("{$");
                rest = after;
            }
        }
        if output.len() > MAX_EXPANDED {
            return Err(Error::Limit("HLS variables too large"));
        }
    }
    output.push_str(rest);
    Ok(output)
}

/// Applies the variables and works around parser limitations using lines
/// that are valid per the specification.
fn normalize(text: &str, base: &Url, master: &Variables) -> Result<(String, Variables)> {
    let mut output = String::with_capacity(text.len() + 1024);
    let mut variables = Variables::new();
    for line in text.split(['\r', '\n']).map(str::trim) {
        if line.is_empty() || (line.starts_with('#') && !line.starts_with("#EXT")) {
            continue;
        }
        let line = substitute(line, &variables)?;
        if output.len() + line.len() > MAX_EXPANDED {
            return Err(Error::Limit("HLS variables too large"));
        }
        if let Some(definition) = line.strip_prefix("#EXT-X-DEFINE:") {
            let (name, value) = define(definition, base, master)?;
            if variables.len() >= MAX_VARIABLES || variables.insert(name, value).is_some() {
                return Err(Error::Manifest("duplicate or too many HLS variables"));
            }
            continue;
        }
        if let Some(info) = line.strip_prefix("#EXTINF:") {
            // A comma in the title would be read as the start of a URI.
            let duration = info.split(',').next().unwrap_or_default().trim();
            let duration = duration
                .parse::<f32>()
                .ok()
                .filter(|value| value.is_finite() && *value >= 0.0)
                .unwrap_or_default();
            output.push_str(&format!("#EXTINF:{duration},\n"));
            continue;
        }
        output.push_str(&line);
        if let Some(key) = line.strip_prefix("#EXT-X-KEY:") {
            // The parser requires an IV exactly when one is forbidden.
            if key.split(',').any(|item| item.trim() == "METHOD=NONE") && !key.contains("IV=") {
                output.push_str(",IV=0x0");
            }
        }
        output.push('\n');
        if line.starts_with("#EXT-X-KEY:") || line.starts_with("#EXT-X-MAP:") {
            output.push_str(MARKER);
            output.push('\n');
        }
    }
    Ok((output, variables))
}

/// The parser treats malformed tags as unknown. Those that change the
/// result cannot be ignored.
fn reject_unknown(tags: &[ExtTag]) -> Result<()> {
    for tag in tags {
        match tag.tag.as_str() {
            "X-KEY"
            | "X-SESSION-KEY"
            | "X-MAP"
            | "X-BYTERANGE"
            | "X-MEDIA-SEQUENCE"
            | "X-DISCONTINUITY-SEQUENCE"
            | "X-DEFINE"
            | "X-STREAM-INF"
            | "X-MEDIA" => {
                return Err(Error::Manifest("malformed HLS tag"));
            }
            _ => {}
        }
    }
    Ok(())
}

fn master(playlist: m3u8_rs::MasterPlaylist, base: &Url, variables: Variables) -> Result<Master> {
    reject_unknown(&playlist.unknown_tags)?;
    // Several keys may be alternatives. Refuse now only if none is usable;
    // the chosen playlist is checked again.
    let mut session_keys = playlist.session_key.iter().map(|key| check_key(&key.0));
    if let Some(Err(error)) = session_keys.next()
        && session_keys.all(|result| result.is_err())
    {
        return Err(error);
    }

    let mut seen = Vec::new();
    let (mut audios, mut subtitles) = (Vec::new(), Vec::new());
    // Group, identifier (`None` if the audio is muxed into the video) and default.
    let mut groups: Vec<(&str, Option<String>, bool)> = Vec::new();
    for media in &playlist.alternatives {
        let description = format!("{}|{}|{:?}", media.group_id, media.name, media.language);
        if media.media_type == AlternativeMediaType::Subtitles {
            let uri = media
                .uri
                .as_deref()
                .ok_or(Error::Manifest("subtitle without a URI"))?;
            let track = SubtitleTrack {
                id: unique_id("s", &description, &mut seen),
                name: Some(media.name.clone()),
                language: media.language.clone(),
                default: media.default,
                forced: media.forced,
            };
            subtitles.push((track, resolve(base, uri)?));
        }
        if media.media_type != AlternativeMediaType::Audio {
            continue;
        }
        let id = match &media.uri {
            None => None,
            Some(uri) => {
                let id = unique_id("a", &description, &mut seen);
                let track = AudioTrack {
                    id: id.clone(),
                    name: Some(media.name.clone()),
                    language: media.language.clone(),
                    codecs: None,
                    bandwidth: None,
                    channels: media.channels.clone(),
                    default: media.default,
                };
                audios.push((track, resolve(base, uri)?));
                Some(id)
            }
        };
        groups.push((&media.group_id, id, media.default));
    }

    let mut videos = Vec::new();
    for variant in playlist.variants.iter().filter(|v| !v.is_i_frame) {
        if variant.uri.is_empty() || variant.uri.starts_with("#EXT") {
            return Err(Error::Manifest("variant without a URI"));
        }
        let url = resolve(base, &variant.uri)?;
        let description = format!(
            "{:?}|{}|{:?}|{:?}|{:?}",
            variant.resolution,
            variant.bandwidth,
            variant.codecs,
            variant.frame_rate,
            variant.audio
        );
        if variant.resolution.is_none() && is_audio_codecs(variant.codecs.as_deref()) {
            let track = AudioTrack {
                id: unique_id("a", &description, &mut seen),
                name: None,
                language: None,
                codecs: variant.codecs.clone(),
                bandwidth: Some(variant.bandwidth),
                channels: None,
                default: false,
            };
            audios.push((track, url));
            continue;
        }
        let group: Vec<_> = groups
            .iter()
            .filter(|(group, ..)| Some(*group) == variant.audio.as_deref())
            .collect();
        let default = group
            .iter()
            .find(|(.., default)| *default)
            .or(group.first());
        let quality = VideoQuality {
            id: unique_id("v", &description, &mut seen),
            width: variant.resolution.map(|resolution| resolution.width),
            height: variant.resolution.map(|resolution| resolution.height),
            bandwidth: Some(variant.bandwidth),
            codecs: variant.codecs.clone(),
            fps: variant.frame_rate,
            default_audio_id: default.and_then(|(_, id, _)| id.clone()),
            audio_ids: group.iter().filter_map(|(_, id, _)| id.clone()).collect(),
        };
        videos.push((quality, url));
    }
    if videos.is_empty() && audios.is_empty() {
        return Err(Error::Manifest("no quality available"));
    }
    Ok(Master {
        videos,
        audios,
        subtitles,
        variables,
    })
}

/// Returns `true` if the content is encrypted with plain AES-128.
fn check_key(key: &Key) -> Result<bool> {
    if key
        .keyformat
        .as_deref()
        .is_some_and(|format| !format.eq_ignore_ascii_case("identity"))
    {
        return Err(Error::Protected("DRM system declared in KEYFORMAT"));
    }
    match &key.method {
        KeyMethod::None => Ok(false),
        KeyMethod::AES128 => Ok(true),
        KeyMethod::SampleAES => Err(Error::Protected("SAMPLE-AES")),
        KeyMethod::Other(_) => Err(Error::Protected("unknown encryption method")),
    }
}

/// Current key and explicit IV.
type CurrentKey = Option<(Url, Option<[u8; 16]>)>;

fn read_key(key: &Key, base: &Url) -> Result<CurrentKey> {
    if !check_key(key)? {
        return Ok(None);
    }
    let uri = key
        .uri
        .as_deref()
        .ok_or(Error::Manifest("key without a URI"))?;
    let iv = match &key.iv {
        None => None,
        Some(iv) => Some(parse_iv(iv).ok_or(Error::Manifest("invalid IV"))?),
    };
    Ok(Some((resolve(base, uri)?, iv)))
}

fn parse_iv(text: &str) -> Option<[u8; 16]> {
    let digits = text
        .strip_prefix("0x")
        .or_else(|| text.strip_prefix("0X"))?;
    Some(u128::from_str_radix(digits, 16).ok()?.to_be_bytes())
}

fn read_range(range: &ByteRange, implicit_start: Option<u64>) -> Result<Range> {
    range
        .offset
        .or(implicit_start)
        .and_then(|start| {
            let end = start.checked_add(range.length)?;
            (end > start).then_some(Range { start, end })
        })
        .ok_or(Error::Manifest("invalid BYTERANGE"))
}

fn media(playlist: m3u8_rs::MediaPlaylist, base: &Url) -> Result<Media> {
    if playlist.i_frames_only {
        return Err(Error::Unsupported("I-frame only playlist"));
    }
    let live = !playlist.end_list && playlist.playlist_type != Some(MediaPlaylistType::Vod);
    let mut segments = Segments::default();
    let mut total = 0.0;
    let mut key: CurrentKey = None;
    let mut map: Option<Arc<Piece>> = None;
    let mut sequence = playlist.media_sequence;
    let mut timeline = playlist.discontinuity_sequence;
    let mut previous: Option<(Url, u64)> = None;
    // Tags that the marker separated from the segment they belong to.
    let (mut gap, mut byte_range, mut duration) = (false, None, 0.0);

    for segment in playlist.segments {
        reject_unknown(&segment.unknown_tags)?;
        if let Some(new) = &segment.key {
            key = read_key(new, base)?;
        }
        if let Some(new) = &segment.map {
            let encryption = match &key {
                None => None,
                Some((url, Some(iv))) => Some(Encryption {
                    key: url.clone(),
                    iv: *iv,
                }),
                Some((_, None)) => {
                    return Err(Error::Manifest(
                        "encrypted init section without an explicit IV",
                    ));
                }
            };
            let range = new
                .byte_range
                .as_ref()
                .map(|range| read_range(range, Some(0)))
                .transpose()?;
            map = Some(Arc::new(Piece {
                encryption,
                ..Piece::plain(resolve(base, &new.uri)?, range)
            }));
        }
        timeline = timeline.saturating_add(segment.discontinuity.into());
        gap |= segment.unknown_tags.iter().any(|tag| tag.tag == "X-GAP");
        byte_range = segment.byte_range.or(byte_range);
        duration += f64::from(segment.duration);
        if segment.uri == MARKER {
            continue;
        }
        if segment.uri.is_empty() || segment.uri.starts_with("#EXT") {
            return Err(Error::Manifest("malformed HLS tag"));
        }

        let url = resolve(base, &segment.uri)?;
        let range = match byte_range.take() {
            None => None,
            Some(range) => {
                let implicit = previous
                    .as_ref()
                    .filter(|(previous, _)| *previous == url)
                    .map(|(_, end)| *end);
                Some(read_range(&range, implicit)?)
            }
        };
        previous = range.map(|range| (url.clone(), range.end));

        let piece = Piece {
            encryption: key.as_ref().map(|(url, iv)| Encryption {
                key: url.clone(),
                iv: iv.unwrap_or(u128::from(sequence).to_be_bytes()),
            }),
            ..Piece::plain(url, range)
        };
        segments.push(Segment {
            position: (0, sequence),
            timeline,
            init: map.clone(),
            media: if gap { Vec::new() } else { vec![piece] },
            duration,
            // For live streams, the sum changes on every reload.
            start: (!live).then_some(total),
            shift: 0.0,
        })?;
        total += duration;
        sequence = sequence.saturating_add(1);
        (gap, duration) = (false, 0.0);
    }
    if segments.list.is_empty() && !live {
        return Err(Error::Manifest("playlist without segments"));
    }
    Ok(Media {
        segments: segments.list,
        duration: total,
        live,
        target: playlist.target_duration,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::{Track, layout};

    fn parse_media(text: &str) -> Result<Media> {
        let variables = Variables::from([("host".into(), "https://cdn".into())]);
        match parse(
            text,
            &"https://x/a/b.m3u8?t=1%2F".parse().unwrap(),
            &variables,
        )? {
            Playlist::Media(media) => Ok(media),
            Playlist::Master(_) => panic!("expected a media playlist"),
        }
    }

    #[test]
    fn keeps_order_of_keys_maps_and_ranges() {
        let media = parse_media(
            "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE:7\n\
             #EXT-X-MAP:URI=\"init.mp4\",BYTERANGE=\"10\"\n\
             #EXT-X-KEY:METHOD=AES-128,URI=\"k\"\n\
             #EXTINF:4,title, with a comma\n#EXT-X-BYTERANGE:5@10\ns.mp4\n\
             #EXTINF:4.5,\n#EXT-X-BYTERANGE:6\ns.mp4\n\
             #EXT-X-KEY:METHOD=NONE\n#EXT-X-DISCONTINUITY\n#EXTINF:1,\nc.mp4\n#EXT-X-ENDLIST",
        )
        .unwrap();
        let track = Track::new(media.segments).unwrap();
        let parts = layout(&track.entries).parts;
        assert_eq!(parts.len(), 2);
        assert_eq!((parts[0].duration, media.duration), (8.5, 9.5));
        assert_eq!(parts[0].pieces, [0, 1, 2]);
        assert_eq!(parts[1].pieces, [0, 3]);
        let pieces = &track.pieces;
        assert!(pieces[0].encryption.is_none());
        assert_eq!(pieces[0].range, Some(Range { start: 0, end: 10 }));
        assert_eq!(pieces[1].url.as_str(), "https://x/a/s.mp4");
        assert_eq!(pieces[2].range, Some(Range { start: 15, end: 21 }));
        assert_eq!(pieces[2].encryption.as_ref().unwrap().iv[15], 8);
        assert!(pieces[3].encryption.is_none());
    }

    #[test]
    fn applies_variables_and_gaps() {
        let media = parse_media(
            "#EXTM3U\n#EXT-X-DEFINE:NAME=\"dir\",VALUE=\"d,1\"\n#EXT-X-DEFINE:IMPORT=\"host\"\n\
             #EXT-X-DEFINE:QUERYPARAM=\"t\"\n#EXTINF:2,\n{$host}/{$dir}/a?{$t}{$\n\
             #EXTINF:2,\n#EXT-X-GAP\n#EXT-X-KEY:METHOD=NONE\nb\n#EXTINF:2,\nc\n#EXT-X-ENDLIST",
        )
        .unwrap();
        let track = Track::new(media.segments).unwrap();
        assert_eq!(track.pieces[0].url.as_str(), "https://cdn/d,1/a?1/{$");
        let layout = layout(&track.entries);
        assert_eq!((layout.gaps, layout.parts.len()), (2.0, 2));
        assert_eq!(layout.parts[0].duration, 4.0);
        for line in [
            "{$missing}",
            "#EXT-X-DEFINE:IMPORT=\"missing\"",
            "#EXT-X-DEFINE:QUERYPARAM=\"missing\"",
            "#EXT-X-DEFINE:NAME=\"a\"",
        ] {
            let text = format!("#EXTM3U\n{line}\n#EXTINF:1,\ns\n#EXT-X-ENDLIST");
            assert!(
                matches!(parse_media(&text), Err(Error::Manifest(_))),
                "{line}"
            );
        }
    }

    #[test]
    fn encrypted_map_uses_previous_key() {
        let media = parse_media(
            "#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI=\"k1\",IV=0x01\n#EXT-X-MAP:URI=\"i\"\n\
             #EXT-X-KEY:METHOD=AES-128,URI=\"k2\",IV=0x02\n#EXTINF:1,\ns\n#EXT-X-ENDLIST\n",
        )
        .unwrap();
        let keys: Vec<_> = Track::new(media.segments)
            .unwrap()
            .pieces
            .iter()
            .map(|piece| piece.encryption.as_ref().unwrap().key.path().to_owned())
            .collect();
        assert_eq!(keys, ["/a/k1", "/a/k2"]);
    }

    #[test]
    fn rejects_protected_and_hostile_playlists() {
        let check = |tags: &str, end: &str| {
            parse_media(&format!("#EXTM3U\n{tags}\n#EXTINF:1,\ns\n{end}"))
                .err()
                .unwrap_or_else(|| panic!("accepted {tags}"))
        };
        let end = "#EXT-X-ENDLIST";
        for key in [
            "METHOD=SAMPLE-AES,URI=\"k\"",
            "METHOD=SAMPLE-AES-CTR,URI=\"k\"",
            "METHOD=AES-128,URI=\"k\",KEYFORMAT=\"com.apple.streamingkeydelivery\"",
            // The following alternative does not hide the DRM.
            "METHOD=SAMPLE-AES,URI=\"k\"\n#EXT-X-KEY:METHOD=AES-128,URI=\"k\"",
        ] {
            let error = check(&format!("#EXT-X-KEY:{key}"), end);
            assert!(matches!(error, Error::Protected(_)), "{key}: {error}");
        }
        let live = parse_media("#EXTM3U\n#EXTINF:1,\ns").unwrap();
        assert!(live.live && live.segments[0].start.is_none());
        for tag in [
            "#EXT-X-KEY:URI=\"k\"",
            "#EXT-X-KEY:METHOD=AES-128",
            "#EXT-X-MAP:BYTERANGE=\"1\"",
            "#EXT-X-BYTERANGE:0@0",
            "#EXT-X-BYTERANGE:5",
            "#EXT-X-BYTERANGE:18446744073709551615@9",
        ] {
            let error = check(tag, end);
            assert!(matches!(error, Error::Manifest(_)), "{tag}: {error}");
        }
        let error = check("#EXTINF:1,\nfile:///etc/passwd", end);
        assert!(matches!(error, Error::Unsupported(_)));
    }

    #[test]
    fn limits_segment_count() {
        let segments = "#EXTINF:1,\ns\n".repeat(100_001);
        let text = format!("#EXTM3U\n{segments}#EXT-X-ENDLIST");
        assert!(matches!(parse_media(&text), Err(Error::Limit(_))));
    }
}
