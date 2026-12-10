//! Spotify links. Spotify audio has DRM and is never downloaded: only the
//! track data (title, artists and duration) comes from the public embed page,
//! and each track is searched on YouTube with yt-dlp. The result with the
//! closest duration goes into the list, as in a regular playlist.

use crate::http::Session;
use crate::ytdlp::{command, message, spawn_error};
use crate::{Error, PageEntry, PageFormat, PageInfo, Result};
use aidm_core::{HttpClient, Url};
use std::collections::HashMap;
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Maximum size of the embed page.
const MAX_PAGE: usize = 4 * 1024 * 1024;
const RETRIES: u32 = 2;
/// Tracks read from an album or playlist (the public page lists up to 100).
const MAX_TRACKS: usize = 200;
/// Search results compared per track.
const RESULTS: usize = 6;
/// yt-dlp processes searching at the same time.
const SEARCHES: usize = 4;
/// Each process searches several tracks, one after another.
const SEARCH_TIMEOUT: Duration = Duration::from_secs(150);
const MAX_QUERY: usize = 150;
const MAX_STDOUT: usize = 16 * 1024 * 1024;
const BROWSER: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0 Safari/537.36";

/// Kind of Spotify link, and its identifier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpotifyLink {
    pub kind: &'static str,
    pub id: String,
}

/// A track read from Spotify.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Track {
    title: String,
    artists: Vec<String>,
    duration_seconds: u64,
}

/// A YouTube search result.
#[derive(Debug, Clone)]
struct Hit {
    title: String,
    url: String,
    channel: String,
    duration_seconds: Option<u64>,
}

/// Recognizes `open.spotify.com/{track,album,playlist}/ID`, with or without
/// the language prefix (`/intl-pt/`) and the embed prefix (`/embed/`).
pub fn spotify_link(url: &Url) -> Option<SpotifyLink> {
    if !matches!(url.scheme(), "https" | "http") || url.host_str() != Some("open.spotify.com") {
        return None;
    }
    let mut parts = url.path_segments()?.filter(|p| !p.is_empty()).peekable();
    while parts
        .peek()
        .is_some_and(|p| p.starts_with("intl-") || *p == "embed")
    {
        parts.next();
    }
    let kind = match parts.next()? {
        "track" => "track",
        "album" => "album",
        "playlist" => "playlist",
        _ => return None,
    };
    let id = parts.next()?;
    let valid = (10..=40).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric());
    valid.then(|| SpotifyLink {
        kind,
        id: id.to_owned(),
    })
}

/// Reads the tracks of the link and searches each one on YouTube. Tracks
/// without a result of similar duration go to [`PageInfo::missing`].
pub async fn inspect_spotify(
    client: &Arc<HttpClient>,
    yt_dlp: Option<&std::path::Path>,
    link: &SpotifyLink,
) -> Result<PageInfo> {
    let started = Instant::now();
    let embed = Url::parse(&format!(
        "https://open.spotify.com/embed/{}/{}",
        link.kind, link.id
    ))
    .map_err(|_| Error::InvalidOption("Spotify link"))?;
    // Without a known browser, the page comes without the track data.
    let mut headers = aidm_core::header::HeaderMap::new();
    headers.insert(
        aidm_core::header::USER_AGENT,
        aidm_core::header::HeaderValue::from_static(BROWSER),
    );
    let (progress, _) = tokio::sync::watch::channel(crate::MediaProgress::default());
    let session = Session::new(client, &embed, &headers, None, RETRIES, progress)?;
    let (_, body) = session.fetch(&embed, MAX_PAGE).await?;
    let (title, tracks) = parse_embed(&String::from_utf8_lossy(&body))?;
    if tracks.is_empty() {
        return Err(Error::InvalidResponse("no tracks in the Spotify link"));
    }
    let queries: Vec<String> = tracks.iter().map(query).collect();
    let found = search(yt_dlp, &queries).await?;
    let mut entries = Vec::new();
    let mut missing = Vec::new();
    for (track, query) in tracks.iter().zip(&queries) {
        let name = display_name(track);
        match found.get(query).and_then(|hits| best(track, hits)) {
            Some(hit) => entries.push(PageEntry {
                title: name.clone(),
                url: hit.url.clone(),
                duration_seconds: hit.duration_seconds,
                file_name: Some(file_name(&name)),
                source: Some(if hit.channel.is_empty() {
                    hit.title.clone()
                } else {
                    format!("{} ({})", hit.title, hit.channel)
                }),
            }),
            None => missing.push(name),
        }
    }
    tracing::info!(
        kind = link.kind,
        tracks = tracks.len(),
        matched = entries.len(),
        ms = started.elapsed().as_millis() as u64,
        "Spotify tracks searched on YouTube"
    );
    if entries.is_empty() {
        return Err(Error::YtDlp(
            "none of the Spotify tracks were found on YouTube".into(),
        ));
    }
    Ok(PageInfo {
        title,
        formats: vec![PageFormat {
            label: "Audio only".into(),
            format: "ba[ext=m4a]/ba".into(),
            size: None,
            container: None,
        }],
        entries,
        missing,
    })
}

/// Collection title and tracks, from the page's `__NEXT_DATA__` JSON.
fn parse_embed(html: &str) -> Result<(String, Vec<Track>)> {
    let invalid = || Error::InvalidResponse("unexpected Spotify page");
    let start = html.find("id=\"__NEXT_DATA__\"").ok_or_else(invalid)?;
    let start = start + html[start..].find('>').ok_or_else(invalid)? + 1;
    let end = start + html[start..].find("</script>").ok_or_else(invalid)?;
    let data: serde_json::Value = serde_json::from_str(&html[start..end]).map_err(|_| invalid())?;
    let entity = &data["props"]["pageProps"]["state"]["data"]["entity"];
    let text = |value: &serde_json::Value| value.as_str().map(clean).filter(|t| !t.is_empty());
    let name = text(&entity["name"])
        .or_else(|| text(&entity["title"]))
        .ok_or_else(invalid)?;
    let seconds = |value: &serde_json::Value| value.as_u64().unwrap_or(0) / 1000;
    if entity["type"].as_str() == Some("track") {
        let artists: Vec<String> = entity["artists"]
            .as_array()
            .map(|list| list.iter().filter_map(|a| text(&a["name"])).collect())
            .unwrap_or_default();
        let track = Track {
            title: name.clone(),
            artists,
            duration_seconds: seconds(&entity["duration"]),
        };
        return Ok((display_name(&track), vec![track]));
    }
    let title = match text(&entity["subtitle"]) {
        Some(by) if entity["type"].as_str() == Some("album") => format!("{name}, {by}"),
        _ => name,
    };
    let empty = Vec::new();
    let tracks = entity["trackList"]
        .as_array()
        .unwrap_or(&empty)
        .iter()
        // Podcast episodes also show up in playlists.
        .filter(|t| t["entityType"].as_str().is_none_or(|kind| kind == "track"))
        .filter_map(|t| {
            Some(Track {
                title: text(&t["title"])?,
                artists: t["subtitle"]
                    .as_str()
                    .map(|s| s.split(',').map(clean).filter(|a| !a.is_empty()).collect())
                    .unwrap_or_default(),
                duration_seconds: seconds(&t["duration"]),
            })
        })
        .take(MAX_TRACKS)
        .collect();
    Ok((title, tracks))
}

/// Without control characters and with single spaces (Spotify uses a
/// non-breaking space between artists).
fn clean(text: &str) -> String {
    text.split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn display_name(track: &Track) -> String {
    if track.artists.is_empty() {
        track.title.clone()
    } else {
        format!("{} - {}", track.artists.join(", "), track.title)
    }
}

/// File name, without extension. Characters forbidden on Windows become their
/// full-width look-alikes, as yt-dlp does, and are restored in the tags.
pub fn file_name(name: &str) -> String {
    name.chars()
        .map(|c| match c {
            '/' => '⧸',
            '\\' => '⧹',
            ':' => '：',
            '*' => '＊',
            '?' => '？',
            '"' => '＂',
            '<' => '＜',
            '>' => '＞',
            '|' => '｜',
            c => c,
        })
        .collect()
}

/// The reverse of [`file_name`], for the tags.
pub fn from_file_name(name: &str) -> String {
    name.chars()
        .map(|c| match c {
            '⧸' => '/',
            '⧹' => '\\',
            '：' => ':',
            '＊' => '*',
            '？' => '?',
            '＂' => '"',
            '＜' => '<',
            '＞' => '>',
            '｜' => '|',
            c => c,
        })
        .collect()
}

/// Search text: the first artist and the title without "feat." and
/// "Remastered", which hurt the search.
fn query(track: &Track) -> String {
    let mut title = String::new();
    let mut depth = 0usize;
    let mut group = String::new();
    for c in track.title.chars() {
        match c {
            '(' | '[' => {
                depth += 1;
                group.push(c);
            }
            ')' | ']' if depth > 0 => {
                depth -= 1;
                group.push(c);
                if depth == 0 {
                    let lower = group.to_lowercase();
                    let noise = ["feat", "ft.", "with ", "remaster", "from "];
                    if !noise.iter().any(|n| lower.contains(n)) {
                        title.push_str(&group);
                    }
                    group.clear();
                }
            }
            c if depth > 0 => group.push(c),
            c => title.push(c),
        }
    }
    if let Some((head, tail)) = title.rsplit_once(" - ")
        && tail.to_lowercase().contains("remaster")
    {
        title = head.to_owned();
    }
    let title = clean(&title);
    let text = match track.artists.first() {
        Some(artist) => format!("{artist} - {title}"),
        None => title,
    };
    text.chars().take(MAX_QUERY).collect()
}

/// Searches the tracks in a few yt-dlp processes and returns the results by query.
async fn search(
    yt_dlp: Option<&std::path::Path>,
    queries: &[String],
) -> Result<HashMap<String, Vec<Hit>>> {
    let mut unique: Vec<&String> = Vec::new();
    for query in queries {
        if !unique.contains(&query) {
            unique.push(query);
        }
    }
    let size = unique.len().div_ceil(SEARCHES).max(1);
    let runs = unique.chunks(size).map(|chunk| search_chunk(yt_dlp, chunk));
    let mut found = HashMap::new();
    let mut failure = None;
    for result in futures_util::future::join_all(runs).await {
        match result {
            Ok(hits) => found.extend(hits),
            Err(error) => failure = Some(error),
        }
    }
    match failure {
        // With no results at all, the error tells why (missing yt-dlp, for example).
        Some(error) if found.is_empty() => Err(error),
        _ => Ok(found),
    }
}

async fn search_chunk(
    yt_dlp: Option<&std::path::Path>,
    queries: &[&String],
) -> Result<HashMap<String, Vec<Hit>>> {
    let mut command = command(yt_dlp)?;
    command
        .args(["-J", "--flat-playlist", "--no-warnings", "--ignore-errors"])
        .arg("--");
    for query in queries {
        command.arg(format!("ytsearch{RESULTS}:{query}"));
    }
    let output = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output();
    let output = tokio::time::timeout(SEARCH_TIMEOUT, output)
        .await
        .map_err(|_| Error::YtDlp("the YouTube search took too long".into()))?
        .map_err(spawn_error)?;
    if output.stdout.len() > MAX_STDOUT {
        return Err(Error::Limit("response too large"));
    }
    let mut found = HashMap::new();
    for line in output.stdout.split(|b| *b == b'\n') {
        let Ok(data) = serde_json::from_slice::<serde_json::Value>(line) else {
            continue;
        };
        // yt-dlp returns the search text as the list identifier.
        let Some(id) = data["id"].as_str() else {
            continue;
        };
        found.insert(id.to_owned(), hits(&data));
    }
    if found.is_empty() && !output.status.success() {
        return Err(Error::YtDlp(message(&output.stderr)));
    }
    Ok(found)
}

fn hits(data: &serde_json::Value) -> Vec<Hit> {
    let empty = Vec::new();
    data["entries"]
        .as_array()
        .unwrap_or(&empty)
        .iter()
        .filter_map(|entry| {
            let url = entry["url"]
                .as_str()
                .filter(|u| u.starts_with("https://www.youtube.com/watch?v="))?;
            Some(Hit {
                title: entry["title"].as_str().map(clean)?,
                url: url.to_owned(),
                channel: entry["channel"]
                    .as_str()
                    .or(entry["uploader"].as_str())
                    .map(clean)
                    .unwrap_or_default(),
                duration_seconds: entry["duration"].as_f64().map(|d| d.max(0.0) as u64),
            })
        })
        .collect()
}

/// Versions that only count when the Spotify title also mentions them
/// (some entries match Portuguese and Spanish titles).
const VARIANTS: &[&str] = &[
    "live",
    "ao vivo",
    "en vivo",
    "cover",
    "karaoke",
    "instrumental",
    "remix",
    "sped up",
    "speed up",
    "slowed",
    "reverb",
    "8d",
    "nightcore",
    "acoustic",
    "acústico",
    "reaction",
    "tutorial",
    "1 hour",
    "drumless",
    "acapella",
    "a cappella",
    "extended",
    "mashup",
    "bass boosted",
];

/// The closest result, or none if the duration does not match.
fn best<'a>(track: &Track, hits: &'a [Hit]) -> Option<&'a Hit> {
    hits.iter()
        .filter_map(|hit| score(track, hit).map(|score| (score, hit)))
        .min_by_key(|(score, _)| *score)
        .map(|(_, hit)| hit)
}

/// Lower is better. `None` when the result does not fit.
fn score(track: &Track, hit: &Hit) -> Option<i64> {
    let wanted = track.duration_seconds;
    let got = hit.duration_seconds?;
    let difference = wanted.abs_diff(got);
    // Music videos often have an intro: they are left out and the audio remains.
    if wanted > 0 && difference > (wanted / 25).max(7) {
        return None;
    }
    let title = hit.title.to_lowercase();
    let channel = hit.channel.to_lowercase();
    let wanted_title = track.title.to_lowercase();
    // Half of the title words must appear in the result.
    let words: Vec<String> = words(&query_title(&wanted_title));
    let present = words
        .iter()
        .filter(|w| title.contains(w.as_str()) || channel.contains(w.as_str()))
        .count();
    if !words.is_empty() && present * 2 < words.len() {
        return None;
    }
    let mut score = difference as i64 * 4;
    for &variant in VARIANTS {
        if has_word(&title, variant) && !has_word(&wanted_title, variant) {
            score += 60;
        }
    }
    if channel.ends_with(" - topic") {
        score -= 15;
    }
    if let Some(artist) = track.artists.first()
        && channel.contains(&artist.to_lowercase())
    {
        score -= 10;
    }
    if title.contains("official audio") || title.contains("audio oficial") {
        score -= 5;
    }
    Some(score)
}

/// The title without what is inside parentheses or brackets.
fn query_title(title: &str) -> String {
    let mut depth = 0usize;
    title
        .chars()
        .filter(|c| match c {
            '(' | '[' => {
                depth += 1;
                false
            }
            ')' | ']' => {
                depth = depth.saturating_sub(1);
                false
            }
            _ => depth == 0,
        })
        .collect()
}

fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_owned)
        .collect()
}

/// `word` appears as a whole word (or word sequence) in `text`.
fn has_word(text: &str, word: &str) -> bool {
    let text = format!(" {} ", words(text).join(" "));
    text.contains(&format!(" {} ", words(word).join(" ")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(text: &str) -> Option<SpotifyLink> {
        spotify_link(&Url::parse(text).unwrap())
    }

    #[test]
    fn recognizes_links() {
        let found = link("https://open.spotify.com/intl-pt/album/4m2880jivSbbyEGAKfITCa?si=x");
        assert_eq!(
            found,
            Some(SpotifyLink {
                kind: "album",
                id: "4m2880jivSbbyEGAKfITCa".into()
            })
        );
        assert_eq!(
            link("https://open.spotify.com/embed/track/0DiWol3AO6WpXZgp0goxAV")
                .unwrap()
                .kind,
            "track"
        );
        assert!(link("https://open.spotify.com/artist/4tZwfgrHOc3mvqYlEYSvVi").is_none());
        assert!(link("https://open.spotify.com.evil.com/track/0DiWol3AO6WpXZgp0goxAV").is_none());
        assert!(link("https://open.spotify.com/track/../x").is_none());
    }

    #[test]
    fn reads_the_embed_page() {
        let html = r#"<html><script id="__NEXT_DATA__" type="application/json">{"props":{"pageProps":{"state":{"data":{"entity":{
            "type":"album","name":"Random Access Memories","subtitle":"Daft Punk","trackList":[
            {"title":"Get Lucky","subtitle":"Daft Punk, Pharrell Williams","duration":369626,"entityType":"track"},
            {"title":"Episode","subtitle":"Someone","duration":1000,"entityType":"episode"}]}}}}}}</script></html>"#;
        let (title, tracks) = parse_embed(html).unwrap();
        assert_eq!(title, "Random Access Memories, Daft Punk");
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].artists, ["Daft Punk", "Pharrell Williams"]);
        assert_eq!(tracks[0].duration_seconds, 369);
        assert_eq!(
            display_name(&tracks[0]),
            "Daft Punk, Pharrell Williams - Get Lucky"
        );
        assert!(parse_embed("<html></html>").is_err());
    }

    #[test]
    fn reads_a_single_track() {
        let html = r#"<script id="__NEXT_DATA__" type="application/json">{"props":{"pageProps":{"state":{"data":{"entity":{
            "type":"track","name":"One More Time","duration":320357,"artists":[{"name":"Daft Punk"}]}}}}}}</script>"#;
        let (title, tracks) = parse_embed(html).unwrap();
        assert_eq!(title, "Daft Punk - One More Time");
        assert_eq!(tracks[0].duration_seconds, 320);
    }

    #[test]
    fn builds_the_query() {
        let track = Track {
            title: "Flower (feat. SZA) [From GTA: Score] - Remastered 2011".into(),
            artists: vec!["Justice".into(), "SZA".into()],
            duration_seconds: 200,
        };
        assert_eq!(query(&track), "Justice - Flower");
        let track = Track {
            title: "Song (Radio Edit)".into(),
            artists: vec![],
            duration_seconds: 200,
        };
        assert_eq!(query(&track), "Song (Radio Edit)");
    }

    #[test]
    fn keeps_names_reversible() {
        let name = "AC/DC - What? <Live>: \"Yes\"|*";
        let file = file_name(name);
        assert!(!file.contains(['/', '?', '<', ':', '"', '|', '*']));
        assert_eq!(from_file_name(&file), name);
    }

    fn hit(title: &str, channel: &str, seconds: u64) -> Hit {
        Hit {
            title: title.into(),
            url: format!("https://www.youtube.com/watch?v={seconds}"),
            channel: channel.into(),
            duration_seconds: Some(seconds),
        }
    }

    #[test]
    fn picks_the_closest_audio() {
        let track = Track {
            title: "Get Lucky".into(),
            artists: vec!["Daft Punk".into()],
            duration_seconds: 248,
        };
        let hits = [
            hit("Daft Punk - Get Lucky (Official Video)", "Daft Punk", 278),
            hit("Daft Punk - Get Lucky (Live)", "Fan", 249),
            hit("Get Lucky", "Daft Punk - Topic", 250),
            hit("Another Song", "Someone", 248),
        ];
        assert_eq!(best(&track, &hits).unwrap().title, "Get Lucky");
        assert!(best(&track, &hits[..1]).is_none());
        assert!(best(&track, &hits[3..]).is_none());
        // Live only when nothing better shows up.
        assert_eq!(best(&track, &hits[..2]).unwrap().channel, "Fan");
    }

    #[test]
    fn matches_whole_words() {
        assert!(has_word("song (live at x)", "live"));
        assert!(!has_word("delivery", "live"));
        assert!(has_word("song - sped up version", "sped up"));
    }
}
