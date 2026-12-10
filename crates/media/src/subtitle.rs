//! Converts WebVTT and TTML subtitles, standalone or inside MP4, into a single WebVTT.
//!
//! The original never reaches ffmpeg: only the text and the times are kept.

use crate::mp4::{self, MPEG_CLOCK};
use crate::{Error, Result};
use quick_xml::events::{BytesStart, Event};
use std::collections::HashMap;
use std::fmt::Write;

pub(crate) const MAX_BYTES: u64 = 64 * 1024 * 1024;
const MAX_CUES: usize = 200_000;
const MAX_TEXT: usize = 16 * 1024;
const MAX_DEPTH: usize = 64;

/// What a cue time is relative to.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Clock {
    /// Start of the presentation.
    Presentation,
    /// Internal media time.
    Media,
    /// Internal media time, which wraps every 2^33 units.
    Mpeg,
}

#[derive(Debug, Clone, PartialEq)]
struct Cue {
    start: f64,
    end: f64,
    text: String,
}

/// Part of the main track, used to align the subtitles.
#[derive(Clone)]
pub(crate) struct Anchor {
    pub timeline: u64,
    /// Where the part starts in the final file.
    pub output: f64,
    /// First media time, with the manifest offset already applied.
    pub media: Option<f64>,
    /// Start in the presentation, according to the manifest.
    pub start: Option<f64>,
}

impl Anchor {
    /// Distance from `time` to the start of the part.
    fn offset(&self, time: f64, clock: Clock) -> f64 {
        const WRAP: f64 = (1_u64 << 33) as f64 / MPEG_CLOCK;
        let origin = match clock {
            Clock::Presentation => self.start.or(self.media),
            Clock::Media | Clock::Mpeg => self.media.or(self.start),
        };
        let offset = time - origin.unwrap_or_default();
        match clock {
            Clock::Mpeg => (offset + WRAP / 2.0).rem_euclid(WRAP) - WRAP / 2.0,
            _ => offset,
        }
    }
}

/// Gathers the cues of every segment in the final file's time.
pub(crate) struct Converter {
    anchors: Vec<Anchor>,
    /// Duration of the final file, zero if unknown.
    duration: f64,
    cues: Vec<Cue>,
}

impl Converter {
    pub fn new(anchors: Vec<Anchor>, duration: f64) -> Self {
        Self {
            anchors,
            duration,
            cues: Vec::new(),
        }
    }

    pub fn add(
        &mut self,
        init: Option<&[u8]>,
        data: &[u8],
        timeline: u64,
        shift: f64,
    ) -> Result<()> {
        let mut cues = Vec::new();
        let clock = parse(init, data, &mut cues)?;
        if self.cues.len() + cues.len() > MAX_CUES {
            return Err(Error::Limit("too many cues in the subtitle"));
        }
        let same_timeline = clock != Clock::Presentation
            && self
                .anchors
                .iter()
                .any(|anchor| anchor.timeline == timeline);
        for mut cue in cues {
            let offsets = self
                .anchors
                .iter()
                .filter(|anchor| !same_timeline || anchor.timeline == timeline)
                .map(|anchor| (anchor.offset(cue.start + shift, clock), anchor.output));
            // Without a part before the cue, use the first one.
            let Some((offset, output)) = offsets
                .clone()
                .rfind(|(offset, _)| *offset > -0.01)
                .or_else(|| offsets.clone().next())
            else {
                continue;
            };
            let length = cue.end - cue.start;
            cue.start = output + offset;
            cue.end = cue.start + length;
            cue.start = cue.start.max(0.0);
            let outside = self.duration > 0.0 && cue.start >= self.duration;
            if cue.end - cue.start > 0.0005 && !outside && cue.end.is_finite() {
                self.cues.push(cue);
            }
        }
        Ok(())
    }

    /// Final WebVTT, or `None` if there are no cues.
    pub fn finish(mut self) -> Option<String> {
        self.cues.sort_by(|a, b| a.start.total_cmp(&b.start));
        // Cues that span segments are repeated in each one.
        let mut cues: Vec<Cue> = Vec::new();
        let mut last: HashMap<String, usize> = HashMap::new();
        for cue in self.cues {
            if let Some(index) = last.get(&cue.text)
                && cue.start <= cues[*index].end + 0.01
            {
                let previous = &mut cues[*index];
                previous.end = previous.end.max(cue.end);
                continue;
            }
            last.insert(cue.text.clone(), cues.len());
            cues.push(cue);
        }
        if cues.is_empty() {
            return None;
        }
        let mut output = String::from("WEBVTT\n\n");
        for cue in cues {
            let (start, end) = (timestamp(cue.start), timestamp(cue.end));
            writeln!(output, "{start} --> {end}\n{}\n", cue.text).expect("memory");
        }
        Some(output)
    }
}

fn timestamp(seconds: f64) -> String {
    let total = (seconds * 1000.0).round() as u64;
    let (hours, minutes) = (total / 3_600_000, total / 60_000 % 60);
    format!(
        "{hours:02}:{minutes:02}:{:02}.{:03}",
        total / 1000 % 60,
        total % 1000
    )
}

/// Detects the format from the content.
fn parse(init: Option<&[u8]>, data: &[u8], cues: &mut Vec<Cue>) -> Result<Clock> {
    let text = String::from_utf8_lossy(data);
    let start = text.trim_start_matches('\u{feff}').trim_start();
    if start.starts_with("WEBVTT") {
        return web_vtt(start, cues);
    }
    if start.starts_with('<') {
        ttml(start, cues)?;
        return Ok(Clock::Presentation);
    }
    if start.is_empty() {
        return Ok(Clock::Presentation);
    }
    let tracks = mp4::tracks(init.unwrap_or(data));
    let track = tracks
        .iter()
        .find(|track| matches!(&track.format, b"wvtt" | b"stpp"))
        .ok_or(Error::Unsupported("unknown subtitle format"))?;
    for sample in mp4::samples(track, data) {
        let end = sample.start + sample.duration;
        if &track.format == b"wvtt" {
            for cue in mp4::children(sample.data, b"vttc") {
                for text in mp4::children(cue, b"payl") {
                    let text = String::from_utf8_lossy(text);
                    push(cues, sample.start, end, plain(text.lines()))?;
                }
            }
            continue;
        }
        let mut inside = Vec::new();
        ttml(&String::from_utf8_lossy(sample.data), &mut inside)?;
        for cue in inside {
            // The document may repeat cues from neighboring samples.
            let limit = if sample.duration > 0.0 { end } else { cue.end };
            push(
                cues,
                cue.start.max(sample.start),
                cue.end.min(limit),
                cue.text,
            )?;
        }
    }
    Ok(Clock::Media)
}

fn push(cues: &mut Vec<Cue>, start: f64, end: f64, text: String) -> Result<()> {
    if text.is_empty() || end.partial_cmp(&start) != Some(std::cmp::Ordering::Greater) {
        return Ok(());
    }
    if cues.len() >= MAX_CUES || text.len() > MAX_TEXT {
        return Err(Error::Limit("subtitle too large"));
    }
    cues.push(Cue { start, end, text });
    Ok(())
}

/// Lines that neither end the cue nor imitate another one.
fn plain<'a>(lines: impl Iterator<Item = &'a str>) -> String {
    let lines: Vec<String> = lines
        .map(|line| line.replace("-->", "->").replace(char::is_control, " "))
        .map(|line| line.trim().to_owned())
        .filter(|line| !line.is_empty())
        .collect();
    lines.join("\n")
}

fn web_vtt(text: &str, cues: &mut Vec<Cue>) -> Result<Clock> {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let (mut base, mut clock) = (0.0, Clock::Presentation);
    let mut lines = text.lines();
    for line in lines.by_ref().take_while(|line| !line.trim().is_empty()) {
        let Some(map) = line.strip_prefix("X-TIMESTAMP-MAP=") else {
            continue;
        };
        let field = |name| {
            map.split(',')
                .find_map(|field| field.trim().strip_prefix(name))
        };
        let local = field("LOCAL:").and_then(web_vtt_time);
        let mpeg = field("MPEGTS:").and_then(|value| value.parse::<u64>().ok());
        let (Some(local), Some(mpeg)) = (local, mpeg) else {
            return Err(Error::Manifest("invalid X-TIMESTAMP-MAP in the subtitle"));
        };
        base = mpeg as f64 / MPEG_CLOCK - local;
        clock = Clock::Mpeg;
    }
    while let Some(line) = lines.next() {
        let Some((start, rest)) = line.split_once("-->") else {
            // NOTE, STYLE and REGION run until the blank line.
            if ["NOTE", "STYLE", "REGION"]
                .iter()
                .any(|name| line.starts_with(name))
            {
                lines.by_ref().find(|line| line.trim().is_empty());
            }
            continue;
        };
        let end = rest.split_whitespace().next().and_then(web_vtt_time);
        let text = plain(lines.by_ref().take_while(|line| !line.trim().is_empty()));
        if let (Some(start), Some(end)) = (web_vtt_time(start.trim()), end) {
            push(cues, base + start, base + end, text)?;
        }
    }
    Ok(clock)
}

fn web_vtt_time(text: &str) -> Option<f64> {
    let mut total = 0.0;
    for field in text.split(':') {
        total = total * 60.0 + number(field)?;
    }
    Some(total)
}

fn number(text: &str) -> Option<f64> {
    let digits = text
        .bytes()
        .all(|byte| byte.is_ascii_digit() || byte == b'.');
    text.parse().ok().filter(|_| digits)
}

struct Rates {
    frame: f64,
    tick: f64,
}

#[derive(Clone)]
struct Scope {
    begin: f64,
    end: f64,
    paragraph: bool,
    preserve: bool,
}

fn attributes(element: &BytesStart) -> Result<HashMap<String, String>> {
    element
        .attributes()
        .map(|attribute| {
            let attribute = attribute.map_err(|_| INVALID_TTML)?;
            let value = attribute
                .normalized_value(quick_xml::XmlVersion::default())
                .map_err(|_| INVALID_TTML)?;
            let name = attribute.key.local_name().as_ref().to_owned();
            Ok((name, value.into_owned()))
        })
        .collect()
}

const INVALID_TTML: Error = Error::Manifest("invalid TTML subtitle");

fn ttml(text: &str, cues: &mut Vec<Cue>) -> Result<()> {
    let mut reader = quick_xml::Reader::from_str(text);
    let mut rates = Rates {
        frame: 30.0,
        tick: 1.0,
    };
    let root = Scope {
        begin: 0.0,
        end: f64::INFINITY,
        paragraph: false,
        preserve: false,
    };
    let mut scopes = vec![root];
    // Cues of the current paragraph, one per interval.
    let mut open: Vec<Cue> = Vec::new();
    loop {
        let event = reader.read_event().map_err(|_| INVALID_TTML)?;
        let scope = scopes.last().ok_or(INVALID_TTML)?;
        let empty = matches!(event, Event::Empty(_));
        let content = match event {
            Event::Start(element) | Event::Empty(element) => {
                let name = element.local_name();
                let attributes = attributes(&element)?;
                match name.as_ref() {
                    "tt" => rates = read_rates(&attributes)?,
                    // For example, an HTML error page.
                    _ if scopes.len() == 1 => return Err(INVALID_TTML),
                    "image" => return Err(Error::Unsupported("image subtitle")),
                    "br" => append(&mut open, scope, "\n"),
                    _ => {}
                }
                if attributes.contains_key("backgroundImage") {
                    return Err(Error::Unsupported("image subtitle"));
                }
                if attributes
                    .get("timeContainer")
                    .is_some_and(|value| value == "seq")
                {
                    return Err(Error::Unsupported("TTML subtitle with sequential timing"));
                }
                let time = |name| match attributes.get(name) {
                    Some(value) => ttml_time(value.trim(), &rates)
                        .map(Some)
                        .ok_or(INVALID_TTML),
                    None => Ok(None),
                };
                let begin = scope.begin + time("begin")?.unwrap_or_default();
                let ends = [
                    time("end")?.map(|end| scope.begin + end),
                    time("dur")?.map(|duration| begin + duration),
                ];
                let next = Scope {
                    begin,
                    end: ends.into_iter().flatten().fold(scope.end, f64::min),
                    paragraph: scope.paragraph || name.as_ref() == "p",
                    preserve: match attributes.get("space") {
                        Some(value) => value == "preserve",
                        None => scope.preserve,
                    },
                };
                if !empty {
                    if scopes.len() >= MAX_DEPTH {
                        return Err(Error::Limit("TTML subtitle too complex"));
                    }
                    scopes.push(next);
                }
                continue;
            }
            Event::End(_) => {
                let paragraph = scope.paragraph;
                scopes.pop();
                if paragraph && scopes.last().is_some_and(|scope| !scope.paragraph) {
                    for cue in open.drain(..) {
                        // Without an end, the cue cannot be displayed properly.
                        let end = if cue.end.is_finite() {
                            cue.end
                        } else {
                            cue.start + 10.0
                        };
                        push(cues, cue.start, end, plain(cue.text.lines()))?;
                    }
                }
                continue;
            }
            Event::Text(text) => text.xml10_content().into_owned(),
            Event::CData(text) => text.xml10_content().into_owned(),
            Event::GeneralRef(reference) => {
                match reference.resolve_char_ref().map_err(|_| INVALID_TTML)? {
                    Some(value) => value.to_string(),
                    None => match &*reference.xml10_content() {
                        "amp" => "&".into(),
                        "lt" => "<".into(),
                        "gt" => ">".into(),
                        "quot" => "\"".into(),
                        "apos" => "'".into(),
                        _ => return Err(INVALID_TTML),
                    },
                }
            }
            Event::Eof => return Ok(()),
            _ => continue,
        };
        let mut escaped = String::new();
        for value in content.chars() {
            match value {
                '&' => escaped.push_str("&amp;"),
                '<' => escaped.push_str("&lt;"),
                '>' => escaped.push_str("&gt;"),
                '\n' if scope.preserve => escaped.push('\n'),
                value if value.is_whitespace() => escaped.push(' '),
                value => escaped.push(value),
            }
        }
        append(&mut open, scope, &escaped);
    }
}

/// Appends to the current element's interval, without repeating spaces.
fn append(open: &mut Vec<Cue>, scope: &Scope, text: &str) {
    if !scope.paragraph {
        return;
    }
    let same = |cue: &Cue| (cue.start, cue.end) == (scope.begin, scope.end);
    let blank = text.trim().is_empty();
    if !open.last().is_some_and(same) && !(blank && text != "\n") {
        open.push(Cue {
            start: scope.begin,
            end: scope.end,
            text: String::new(),
        });
    }
    let Some(cue) = open.last_mut() else { return };
    for value in text.chars() {
        if value != ' ' || scope.preserve || !cue.text.ends_with([' ', '\n']) {
            cue.text.push(value);
        }
    }
}

fn read_rates(attributes: &HashMap<String, String>) -> Result<Rates> {
    let get = |name| attributes.get(name).map(|value| value.trim());
    let drops = get("dropMode").is_some_and(|mode| mode != "nonDrop");
    if !matches!(get("timeBase"), None | Some("media" | "smpte")) || drops {
        return Err(Error::Unsupported("TTML subtitle time base"));
    }
    let rate = |name| match get(name) {
        Some(value) => number(value)
            .filter(|v| *v > 0.0)
            .map(Some)
            .ok_or(INVALID_TTML),
        None => Ok(None),
    };
    let declared = rate("frameRate")?;
    let mut frame = declared.unwrap_or(30.0);
    if let Some(value) = get("frameRateMultiplier") {
        let mut parts = value.split([' ', ':']).filter_map(number);
        match (parts.next(), parts.next()) {
            (Some(a), Some(b)) if a > 0.0 && b > 0.0 => frame *= a / b,
            _ => return Err(INVALID_TTML),
        }
    }
    let sub_frames = rate("subFrameRate")?.unwrap_or(1.0);
    let tick = rate("tickRate")?.unwrap_or(declared.map_or(1.0, |_| frame * sub_frames));
    Ok(Rates { frame, tick })
}

fn ttml_time(text: &str, rates: &Rates) -> Option<f64> {
    if text.contains(':') {
        let fields: Vec<_> = text.split(':').map(number).collect::<Option<_>>()?;
        return match fields[..] {
            [hours, minutes, seconds] => Some(hours * 3600.0 + minutes * 60.0 + seconds),
            [hours, minutes, seconds, frames] => {
                Some(hours * 3600.0 + minutes * 60.0 + seconds + frames / rates.frame)
            }
            _ => None,
        };
    }
    let unit = text.find(|value: char| value.is_ascii_alphabetic())?;
    let value = number(&text[..unit])?;
    Some(match &text[unit..] {
        "h" => value * 3600.0,
        "m" => value * 60.0,
        "s" => value,
        "ms" => value / 1000.0,
        "f" => value / rates.frame,
        "t" => value / rates.tick,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mp4::tests::{atom, fragment, init};

    fn anchor(output: f64, media: Option<f64>, start: Option<f64>) -> Anchor {
        Anchor {
            timeline: 0,
            output,
            media,
            start,
        }
    }

    fn convert(anchors: Vec<Anchor>, init: Option<&[u8]>, segments: &[&[u8]]) -> String {
        let mut converter = Converter::new(anchors, 100.0);
        for segment in segments {
            converter.add(init, segment, 0, 0.0).unwrap();
        }
        converter.finish().unwrap()
    }

    #[test]
    fn joins_segmented_web_vtt_by_the_media_clock() {
        // The cue spans the segments, and the 33-bit clock wraps.
        let wrap = 1_u64 << 33;
        let first = format!(
            "WEBVTT\nX-TIMESTAMP-MAP=LOCAL:00:00:00.000,MPEGTS:{}\n\nNOTE a\n00:01.000 --> 00:02.000\nnote\n\nid\n00:01.000 --> 00:04.000 line:0\nhello <i>you</i>\n\n",
            wrap - 180_000
        );
        let second = "WEBVTT\r\nX-TIMESTAMP-MAP=MPEGTS:180000,LOCAL:00:00:04.000\r\n\r\n00:00:04.000 --> 00:00:06.500\r\nhello <i>you</i>\r\n\r\n00:07.000 --> 00:08.000\r\nend\r\n";
        let origin = (wrap - 180_000) as f64 / MPEG_CLOCK;
        assert_eq!(
            convert(
                vec![anchor(0.5, Some(origin), Some(0.0))],
                None,
                &[first.as_bytes(), second.as_bytes()],
            ),
            "WEBVTT\n\n00:00:01.500 --> 00:00:07.000\nhello <i>you</i>\n\n00:00:07.500 --> 00:00:08.500\nend\n\n"
        );
    }

    #[test]
    fn web_vtt_without_map_follows_the_playlist_across_parts() {
        let text = "WEBVTT\n\n00:01.000 --> 00:02.000\na\n\n00:12.000 --> 00:13.000\nb\n";
        let anchors = vec![
            anchor(0.0, Some(700.0), Some(0.0)),
            anchor(10.0, Some(3.0), Some(10.0)),
        ];
        let output = convert(anchors, None, &[text.as_bytes()]);
        assert!(output.contains("00:00:01.000 --> 00:00:02.000\na\n"));
        assert!(output.contains("00:00:12.000 --> 00:00:13.000\nb\n"));
    }

    #[test]
    fn converts_ttml_times_and_text() {
        let text = r#"<?xml version="1.0"?><tt xmlns="http://www.w3.org/ns/ttml"
            xmlns:ttp="x" ttp:frameRate="25" ttp:tickRate="1000"><head><title>no</title></head>
            <body><div begin="1s">
            <p begin="00:00:01:05" end="00:00:03.5">A &amp; B<br/>  &#60;c&gt;
               --&gt; d</p>
            <p><span begin="4000t" dur="500ms">one</span> <span begin="5s" end="6s">two</span></p>
            </div></body></tt>"#;
        assert_eq!(
            convert(vec![anchor(0.0, None, None)], None, &[text.as_bytes()]),
            "WEBVTT\n\n00:00:02.200 --> 00:00:04.500\nA &amp; B\n&lt;c&gt; --&gt; d\n\n\
             00:00:05.000 --> 00:00:05.500\none\n\n00:00:06.000 --> 00:00:07.000\ntwo\n\n"
        );
        for text in [
            "<html><p>error</p></html>",
            "<tt timeBase=\"clock\"/>",
            "<tt><body><div backgroundImage=\"#a\"/></body></tt>",
            "<tt><body timeContainer=\"seq\"/></tt>",
            "<tt><p begin=\"-1s\">x</p></tt>",
            "<tt><p>&x;</p></tt>",
        ] {
            assert!(ttml(text, &mut Vec::new()).is_err(), "{text}");
        }
    }

    #[test]
    fn reads_subtitles_inside_mp4() {
        let cue = |text: &str| atom("vttc", &[&atom("payl", &[text.as_bytes()])]);
        let data = fragment(60_000, &[(1000, &atom("vtte", &[])), (2000, &cue("hello"))]);
        let anchors = || vec![anchor(0.0, Some(60.0), None)];
        assert_eq!(
            convert(anchors(), Some(&init("wvtt")), &[&data]),
            "WEBVTT\n\n00:00:01.000 --> 00:00:03.000\nhello\n\n"
        );
        let document = b"<tt><body><div><p begin=\"61s\" end=\"70s\">hi</p></div></body></tt>";
        let data = fragment(60_000, &[(4000, document)]);
        assert_eq!(
            convert(anchors(), Some(&init("stpp")), &[&data]),
            "WEBVTT\n\n00:00:01.000 --> 00:00:04.000\nhi\n\n"
        );
        let mut converter = Converter::new(anchors(), 0.0);
        assert!(converter.add(Some(&init("avc1")), &data, 0, 0.0).is_err());
        assert!(converter.add(None, b"#EXTM3U", 0, 0.0).is_err());
    }
}
