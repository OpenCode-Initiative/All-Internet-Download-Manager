//! What to download, shared by HLS and DASH, with limits against hostile manifests.

use crate::http::{Range, Session, is_http};
use crate::{Error, Result};
use aidm_core::Url;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::Arc;

pub(crate) const MAX_PIECES: usize = 100_000;
const MAX_URL: usize = 8 * 1024;
const MAX_URL_TOTAL: usize = 128 * 1024 * 1024;
/// Single files are split to allow parallelism and resuming.
const CHUNK: u64 = 8 * 1024 * 1024;

#[derive(Clone, PartialEq)]
pub(crate) struct Encryption {
    pub key: Url,
    pub iv: [u8; 16],
}

/// A temporary file: initialization, segment or range of a single file.
#[derive(Clone, PartialEq)]
pub(crate) struct Piece {
    pub url: Url,
    pub range: Option<Range>,
    pub encryption: Option<Encryption>,
    /// Size and ETag of the whole file, when it was split here.
    pub whole: Option<(u64, Option<String>)>,
}

impl Piece {
    pub fn plain(url: Url, range: Option<Range>) -> Self {
        Self {
            url,
            range,
            encryption: None,
            whole: None,
        }
    }
}

/// Segment described by the manifest.
#[derive(Clone)]
pub(crate) struct Segment {
    /// Grows along the track and does not change between manifest reads.
    pub position: (u64, u64),
    /// Changes when the media timestamps restart.
    pub timeline: u64,
    pub init: Option<Arc<Piece>>,
    /// Empty for a declared gap.
    pub media: Vec<Piece>,
    /// In seconds, zero if unknown.
    pub duration: f64,
    /// Presentation start, if the manifest provides it.
    pub start: Option<f64>,
    /// Added to the media's internal time, gives the presentation time.
    pub shift: f64,
}

/// Segments from one manifest read.
#[derive(Default)]
pub(crate) struct Segments {
    pub list: Vec<Segment>,
    url_bytes: usize,
}

impl Segments {
    pub fn push(&mut self, segment: Segment) -> Result<()> {
        self.url_bytes += url_bytes(&segment.media);
        if self.list.len() >= MAX_PIECES || self.url_bytes > MAX_URL_TOTAL {
            return Err(Error::Limit("too many segments in the manifest"));
        }
        self.list.push(segment);
        Ok(())
    }
}

fn url_bytes(pieces: &[Piece]) -> usize {
    pieces.iter().map(|piece| piece.url.as_str().len()).sum()
}

/// Splits single files into ranges, if the server allows it.
pub(crate) async fn split_whole_files(segments: &mut [Segment], session: &Session) -> Result<()> {
    let mut sizes: HashMap<u64, usize> = HashMap::new();
    for segment in segments.iter() {
        *sizes.entry(segment.timeline).or_default() += 1;
    }
    for segment in segments {
        let [piece] = segment.media.as_slice() else {
            continue;
        };
        if sizes[&segment.timeline] > 1 || piece.range.is_some() || piece.encryption.is_some() {
            continue;
        }
        let Some(whole) = session.probe(&piece.url).await? else {
            continue;
        };
        let count = whole.0.div_ceil(CHUNK);
        if count > MAX_PIECES as u64 {
            return Err(Error::Limit("file too large"));
        }
        segment.media = (0..count)
            .map(|index| Piece {
                range: Some(Range {
                    start: index * CHUNK,
                    end: ((index + 1) * CHUNK).min(whole.0),
                }),
                whole: Some(whole.clone()),
                ..piece.clone()
            })
            .collect();
    }
    Ok(())
}

/// Segment already mapped to temporary files, without URLs: this is what is
/// kept on disk during live recordings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Entry {
    pub init: Option<usize>,
    /// Empty for a gap.
    pub media: Vec<usize>,
    pub duration: f64,
    pub timeline: u64,
    pub shift: f64,
    pub start: Option<f64>,
}

impl Entry {
    pub fn pieces(&self) -> impl Iterator<Item = usize> {
        self.init.into_iter().chain(self.media.iter().copied())
    }
}

#[derive(Default)]
pub(crate) struct Track {
    pub pieces: Vec<Piece>,
    pub entries: Vec<Entry>,
    init: Option<(Arc<Piece>, usize)>,
    url_bytes: usize,
}

impl Track {
    pub fn new(segments: Vec<Segment>) -> Result<Self> {
        let mut track = Self::default();
        for segment in segments {
            track.push(segment)?;
        }
        Ok(track)
    }

    pub fn push(&mut self, segment: Segment) -> Result<&Entry> {
        self.url_bytes += url_bytes(&segment.media);
        if self.pieces.len() + segment.media.len() >= MAX_PIECES
            || self.entries.len() >= MAX_PIECES
            || self.url_bytes > MAX_URL_TOTAL
        {
            return Err(Error::Limit("too many segments"));
        }
        let init = match segment.init {
            Some(init) if !segment.media.is_empty() => {
                let index = match &self.init {
                    Some((last, index)) if *last == init => *index,
                    _ => {
                        self.url_bytes += init.url.as_str().len();
                        self.pieces.push((*init).clone());
                        self.pieces.len() - 1
                    }
                };
                self.init = Some((init, index));
                Some(index)
            }
            _ => None,
        };
        let first = self.pieces.len();
        self.pieces.extend(segment.media);
        self.entries.push(Entry {
            init,
            media: (first..self.pieces.len()).collect(),
            duration: segment.duration,
            timeline: segment.timeline,
            shift: segment.shift,
            start: segment.start,
        });
        Ok(self.entries.last().expect("pushed above"))
    }
}

/// Turns whatever was not downloaded into a gap.
pub(crate) fn drop_missing(entries: &mut Vec<Entry>, present: impl Fn(usize) -> bool) {
    for entry in entries.iter_mut() {
        if !entry.pieces().all(&present) {
            entry.init = None;
            entry.media.clear();
        }
    }
    while entries.last().is_some_and(|entry| entry.media.is_empty()) {
        entries.pop();
    }
}

/// Continuous run that starts with its own initialization.
#[derive(Debug)]
pub(crate) struct Part {
    pub pieces: Vec<usize>,
    /// In seconds, zero if unknown. Includes the following gap.
    pub duration: f64,
    pub timeline: u64,
    pub shift: f64,
    pub start: Option<f64>,
}

#[derive(Debug, Default)]
pub(crate) struct Layout {
    pub parts: Vec<Part>,
    /// Gap before the first part.
    pub lead: f64,
    pub gaps: f64,
}

/// Groups the segments that can be joined byte by byte.
pub(crate) fn layout(entries: &[Entry]) -> Layout {
    let mut layout = Layout::default();
    let mut previous: Option<&Entry> = None;
    for entry in entries {
        if entry.media.is_empty() {
            layout.gaps += entry.duration;
            match layout.parts.last_mut() {
                Some(part) => part.duration += entry.duration,
                None => layout.lead += entry.duration,
            }
            previous = None;
            continue;
        }
        let same =
            previous.is_some_and(|last| (last.timeline, last.init) == (entry.timeline, entry.init));
        if !same {
            layout.parts.push(Part {
                pieces: entry.init.into_iter().collect(),
                duration: 0.0,
                timeline: entry.timeline,
                shift: entry.shift,
                start: entry.start,
            });
        }
        let part = layout.parts.last_mut().expect("pushed above");
        part.pieces.extend(&entry.media);
        part.duration += entry.duration;
        previous = Some(entry);
    }
    layout
}

/// Resolves a manifest URL, accepting only http and https.
pub(crate) fn resolve(base: &Url, reference: &str) -> Result<Url> {
    let url = base
        .join(reference.trim())
        .map_err(|_| Error::Manifest("invalid URL"))?;
    if !is_http(&url) {
        return Err(Error::Unsupported("URL that does not use http or https"));
    }
    if url.as_str().len() > MAX_URL {
        return Err(Error::Limit("URL too long"));
    }
    Ok(url)
}

/// Identifies the plan without storing URLs, keys or tokens.
///
/// The first value ignores known signatures; the second does not.
pub(crate) fn fingerprints(tracks: &[Track]) -> (String, String) {
    (
        fingerprint(tracks, unsigned),
        fingerprint(tracks, |url| url.to_string()),
    )
}

fn fingerprint(tracks: &[Track], address: impl Fn(&Url) -> String) -> String {
    // Version of the saved format. Changing it makes media downloads in progress
    // start over.
    let mut fields = vec!["aidm-media-3".to_owned()];
    for track in tracks {
        fields.push("track".into());
        for entry in &track.entries {
            let Entry { init, media, .. } = entry;
            fields.push(format!(
                "{init:?} {media:?} {} {}",
                entry.timeline, entry.duration
            ));
        }
        for piece in &track.pieces {
            fields.push(address(&piece.url));
            fields.push(format!("{:?} {:?}", piece.range, piece.whole));
            if let Some(encryption) = &piece.encryption {
                fields.push(format!("{} {:?}", address(&encryption.key), encryption.iv));
            }
        }
    }
    digest(&fields)
}

pub(crate) fn digest(fields: &[String]) -> String {
    let mut hasher = Sha256::new();
    for field in fields {
        hasher.update((field.len() as u64).to_le_bytes());
        hasher.update(field);
    }
    hex(&hasher.finalize()[..16])
}

/// URL without the known signature parameters, which change on every manifest
/// read. Unknown parameters are kept.
pub(crate) fn unsigned(url: &Url) -> String {
    const SIGNATURES: [&str; 25] = [
        "token",
        "access_token",
        "auth_token",
        "authtoken",
        "auth",
        "jwt",
        "sig",
        "signature",
        "hmac",
        "hash",
        "md5",
        "expires",
        "expire",
        "expiry",
        "exp",
        "policy",
        "key-pair-id",
        "awsaccesskeyid",
        "googleaccessid",
        "hdnts",
        "hdnea",
        "hdntl",
        "verify",
        "wstoken",
        "wssecret",
    ];
    /// Only a signature when they come with `sig` (Azure).
    const AZURE: [&str; 8] = ["sv", "sr", "se", "sp", "st", "spr", "sip", "srt"];
    let names: Vec<_> = url
        .query_pairs()
        .map(|(name, _)| name.to_ascii_lowercase())
        .collect();
    let azure = names.iter().any(|name| name == "sig");
    let signature = |name: &str| {
        SIGNATURES.contains(&name)
            || name.starts_with("x-amz-")
            || name.starts_with("x-goog-")
            || (azure && AZURE.contains(&name))
    };
    // Akamai also signs in a path level.
    let path: Vec<_> = url
        .path()
        .split('/')
        .map(|level| if level.contains("hmac=") { "*" } else { level })
        .collect();
    let query: Vec<_> = url
        .query_pairs()
        .zip(&names)
        .filter(|(_, name)| !signature(name))
        .map(|((name, value), _)| format!("{name}={value}"))
        .collect();
    format!(
        "{}{}\n{}",
        url.origin().ascii_serialization(),
        path.join("/"),
        query.join("\n")
    )
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(init: Option<usize>, media: &[usize], timeline: u64) -> Entry {
        Entry {
            init,
            media: media.to_vec(),
            duration: 2.0,
            timeline,
            shift: 0.0,
            start: None,
        }
    }

    #[test]
    fn gaps_split_parts_and_keep_the_time() {
        let mut entries = vec![
            entry(None, &[], 0),
            entry(Some(0), &[1], 0),
            entry(Some(0), &[2], 0),
            entry(Some(0), &[3], 0),
            entry(Some(0), &[4], 0),
            entry(Some(0), &[5], 1),
            entry(Some(0), &[6], 1),
        ];
        drop_missing(&mut entries, |piece| piece != 3 && piece != 6);
        let layout = layout(&entries);
        assert_eq!((layout.lead, layout.gaps), (2.0, 4.0));
        let parts: Vec<_> = layout
            .parts
            .iter()
            .map(|part| (part.pieces.as_slice(), part.duration))
            .collect();
        assert_eq!(
            parts,
            [
                (&[0, 1, 2][..], 6.0),
                (&[0, 4][..], 2.0),
                (&[0, 5][..], 2.0)
            ]
        );
    }

    #[test]
    fn ignores_only_known_signatures() {
        let same = |a: &str, b: &str| {
            unsigned(&format!("https://x/{a}").parse().unwrap())
                == unsigned(&format!("https://x/{b}").parse().unwrap())
        };
        assert!(same("a?token=1&id=7", "a?id=7&token=2"));
        assert!(same("a?X-Amz-Signature=1&X-Amz-Date=2", "a?X-Amz-Date=9"));
        assert!(same("exp=1~hmac=ab/a.ts", "exp=2~hmac=cd/a.ts"));
        assert!(same("a?se=1&sig=2", "a?se=3&sig=4"));
        assert!(!same("a?se=1", "a?se=3"));
        assert!(!same("a?id=1&token=1", "a?id=2&token=1"));
        assert!(!same("a?t=1", "a?t=2"));
    }
}
