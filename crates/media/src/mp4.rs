//! Minimal reading of fragmented MP4 and MPEG-TS: timestamps and subtitle samples.

const MAX_SAMPLES: usize = 100_000;
pub(crate) const MPEG_CLOCK: f64 = 90_000.0;

/// Boxes of one level, with their position in `data`. The last may be truncated.
fn boxes(data: &[u8]) -> impl Iterator<Item = (usize, &[u8; 4], &[u8])> {
    let mut at = 0;
    std::iter::from_fn(move || {
        let rest = data.get(at..)?;
        let (size, after) = rest.split_first_chunk::<4>()?;
        let (name, mut content) = after.split_first_chunk::<4>()?;
        let mut header = 8;
        let size = match u32::from_be_bytes(*size) {
            0 => rest.len(),
            1 => {
                let (size, after) = content.split_first_chunk::<8>()?;
                content = after;
                header = 16;
                usize::try_from(u64::from_be_bytes(*size)).ok()?
            }
            size => size as usize,
        };
        let length = size.checked_sub(header)?;
        let start = at;
        at = at.checked_add(size)?;
        Some((start, name, &content[..length.min(content.len())]))
    })
}

fn child<'a>(data: &'a [u8], path: &[&[u8; 4]]) -> Option<&'a [u8]> {
    let Some((first, rest)) = path.split_first() else {
        return Some(data);
    };
    let (.., content) = boxes(data).find(|(_, name, _)| name == first)?;
    child(content, rest)
}

/// Content of the `name` boxes of one level.
pub(crate) fn children<'a>(
    data: &'a [u8],
    name: &'a [u8; 4],
) -> impl Iterator<Item = &'a [u8]> + use<'a> {
    boxes(data)
        .filter(move |(_, found, _)| *found == name)
        .map(|(.., content)| content)
}

/// Consumes numbers in order, without trusting the declared size.
struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn u32(&mut self) -> Option<u32> {
        let (value, rest) = self.0.split_first_chunk()?;
        self.0 = rest;
        Some(u32::from_be_bytes(*value))
    }

    fn u64(&mut self) -> Option<u64> {
        Some(u64::from(self.u32()?) << 32 | u64::from(self.u32()?))
    }

    /// 64-bit number in box version 1, 32-bit in earlier versions.
    fn time(&mut self, version: u32) -> Option<u64> {
        if version == 1 {
            self.u64()
        } else {
            self.u32().map(u64::from)
        }
    }

    fn optional(&mut self, present: bool) -> Option<Option<u32>> {
        if present {
            self.u32().map(Some)
        } else {
            Some(None)
        }
    }
}

pub(crate) struct Track {
    id: u32,
    timescale: f64,
    pub format: [u8; 4],
    duration: u32,
    size: u32,
}

/// Tracks described in the initialization.
pub(crate) fn tracks(init: &[u8]) -> Vec<Track> {
    let Some(moov) = child(init, &[b"moov"]) else {
        return Vec::new();
    };
    let defaults = |id| {
        children(child(moov, &[b"mvex"])?, b"trex").find_map(|content| {
            let mut reader = Reader(content);
            reader.u32()?;
            let found = reader.u32()? == id;
            reader.u32()?;
            found.then_some((reader.u32()?, reader.u32()?))
        })
    };
    let track = |trak| {
        let mut tkhd = Reader(child(trak, &[b"tkhd"])?);
        let version = tkhd.u32()? >> 24;
        tkhd.time(version)?;
        tkhd.time(version)?;
        let id = tkhd.u32()?;
        let mut mdhd = Reader(child(trak, &[b"mdia", b"mdhd"])?);
        let version = mdhd.u32()? >> 24;
        mdhd.time(version)?;
        mdhd.time(version)?;
        let timescale = mdhd.u32().filter(|scale| *scale > 0)?.into();
        let stsd = child(trak, &[b"mdia", b"minf", b"stbl", b"stsd"])?;
        let format = *boxes(stsd.get(8..)?).next()?.1;
        let (duration, size) = defaults(id).unwrap_or_default();
        Some(Track {
            id,
            timescale,
            format,
            duration,
            size,
        })
    };
    children(moov, b"trak").filter_map(track).collect()
}

pub(crate) struct Sample<'a> {
    /// In seconds, in media time.
    pub start: f64,
    pub duration: f64,
    pub data: &'a [u8],
}

/// Samples from the fragments in `data` that belong to the track.
pub(crate) fn samples<'a>(track: &Track, data: &'a [u8]) -> Vec<Sample<'a>> {
    let mut samples = Vec::new();
    for (at, name, moof) in boxes(data) {
        if name == b"moof" {
            for traf in children(moof, b"traf") {
                // An invalid fragment only ends itself.
                let _ = fragment(
                    track,
                    data.get(at..).unwrap_or_default(),
                    traf,
                    &mut samples,
                );
            }
        }
    }
    samples
}

fn fragment<'a>(
    track: &Track,
    from_moof: &'a [u8],
    traf: &[u8],
    samples: &mut Vec<Sample<'a>>,
) -> Option<()> {
    let mut tfhd = Reader(child(traf, &[b"tfhd"])?);
    let flags = tfhd.u32()?;
    if tfhd.u32()? != track.id {
        return None;
    }
    if flags & 1 != 0 {
        tfhd.u64()?;
    }
    tfhd.optional(flags & 2 != 0)?;
    let default_duration = tfhd.optional(flags & 8 != 0)?.unwrap_or(track.duration);
    let default_size = tfhd.optional(flags & 0x10 != 0)?.unwrap_or(track.size);
    let mut time = decode_time(traf)?;
    let mut position = 0;
    for trun in children(traf, b"trun") {
        let mut trun = Reader(trun);
        let flags = trun.u32()?;
        let count = trun.u32()?;
        if let Some(offset) = trun.optional(flags & 1 != 0)? {
            position = offset as usize;
        }
        trun.optional(flags & 4 != 0)?;
        for _ in 0..count {
            if samples.len() >= MAX_SAMPLES {
                return None;
            }
            let duration = trun
                .optional(flags & 0x100 != 0)?
                .unwrap_or(default_duration);
            let size = trun.optional(flags & 0x200 != 0)?.unwrap_or(default_size) as usize;
            trun.optional(flags & 0x400 != 0)?;
            trun.optional(flags & 0x800 != 0)?;
            let end = position.checked_add(size)?;
            samples.push(Sample {
                start: time as f64 / track.timescale,
                duration: f64::from(duration) / track.timescale,
                data: from_moof.get(position..end)?,
            });
            position = end;
            time = time.checked_add(duration.into())?;
        }
    }
    Some(())
}

fn decode_time(traf: &[u8]) -> Option<u64> {
    let mut tfdt = Reader(child(traf, &[b"tfdt"])?);
    let version = tfdt.u32()? >> 24;
    tfdt.time(version)
}

/// First media time, in seconds, from the start of the file.
pub(crate) fn start_time(head: &[u8]) -> Option<f64> {
    if head.starts_with(b"ID3") {
        return id3_time(head);
    }
    if head.first() == Some(&0x47) {
        return transport_time(head);
    }
    let tracks = tracks(head);
    let moof = child(head, &[b"moof"])?;
    children(moof, b"traf")
        .filter_map(|traf| {
            let mut tfhd = Reader(child(traf, &[b"tfhd"])?);
            tfhd.u32()?;
            let id = tfhd.u32()?;
            let track = tracks.iter().find(|track| track.id == id)?;
            Some(decode_time(traf)? as f64 / track.timescale)
        })
        .min_by(f64::total_cmp)
}

/// Audio-only HLS carries the time in an Apple PRIV frame.
fn id3_time(head: &[u8]) -> Option<f64> {
    const OWNER: &[u8] = b"com.apple.streaming.transportStreamTimestamp\0";
    let tag = &head[..head.len().min(4096)];
    let at = tag.windows(OWNER.len()).position(|part| part == OWNER)?;
    let time = Reader(&tag[at + OWNER.len()..]).u64()?;
    Some((time & 0x1_ffff_ffff) as f64 / MPEG_CLOCK)
}

/// Smallest of the first PTS of the audio and video tracks.
fn transport_time(head: &[u8]) -> Option<f64> {
    let mut seen = Vec::new();
    let mut first: Option<u64> = None;
    for packet in head.as_chunks::<188>().0 {
        let pid = u16::from_be_bytes([packet[1] & 0x1f, packet[2]]);
        if packet[0] != 0x47
            || packet[1] & 0x40 == 0
            || packet[3] & 0x10 == 0
            || seen.contains(&pid)
        {
            continue;
        }
        let skip = if packet[3] & 0x20 != 0 {
            5 + usize::from(packet[4])
        } else {
            4
        };
        let Some([0, 0, 1, stream, _, _, _, flags, _, a, b, c, d, e, ..]) = packet.get(skip..)
        else {
            continue;
        };
        if !matches!(stream, 0xbd | 0xc0..=0xef) || flags & 0x80 == 0 {
            continue;
        }
        seen.push(pid);
        let [a, b, c, d, e] = [a, b, c, d, e].map(|byte| u64::from(*byte));
        let time = (a >> 1 & 7) << 30 | b << 22 | (c >> 1) << 15 | d << 7 | e >> 1;
        first = Some(first.map_or(time, |first| first.min(time)));
    }
    Some(first? as f64 / MPEG_CLOCK)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn atom(name: &str, content: &[&[u8]]) -> Vec<u8> {
        let content = content.concat();
        let mut data = (content.len() as u32 + 8).to_be_bytes().to_vec();
        data.extend(name.as_bytes());
        data.extend(content);
        data
    }

    fn words(values: &[u32]) -> Vec<u8> {
        values
            .iter()
            .flat_map(|value| value.to_be_bytes())
            .collect()
    }

    /// Initialization with one track, at a thousand units per second.
    pub fn init(format: &str) -> Vec<u8> {
        let stsd = atom("stsd", &[&words(&[0, 1]), &atom(format, &[])]);
        let minf = atom("minf", &[&atom("stbl", &[&stsd])]);
        let mdhd = atom("mdhd", &[&words(&[0, 0, 0, 1000, 0])]);
        let mdia = atom("mdia", &[&mdhd, &minf]);
        let trak = atom("trak", &[&atom("tkhd", &[&words(&[0, 0, 0, 1])]), &mdia]);
        let trex = atom("trex", &[&words(&[0, 1, 1, 0, 0, 0])]);
        atom("moov", &[&trak, &atom("mvex", &[&trex])])
    }

    /// Fragment whose samples are (duration in ms, content).
    pub fn fragment(time: u32, samples: &[(u32, &[u8])]) -> Vec<u8> {
        let tfhd = atom("tfhd", &[&words(&[0x2_0000, 1])]);
        let tfdt = atom("tfdt", &[&words(&[0, time])]);
        let moof = |offset| {
            let mut run = words(&[0x301, samples.len() as u32, offset]);
            for (duration, data) in samples {
                run.extend(words(&[*duration, data.len() as u32]));
            }
            atom(
                "moof",
                &[&atom("traf", &[&tfhd, &tfdt, &atom("trun", &[&run])])],
            )
        };
        let offset = moof(0).len() as u32 + 8;
        let data: Vec<_> = samples.iter().map(|(_, data)| *data).collect();
        [moof(offset), atom("mdat", &data)].concat()
    }

    /// MPEG-TS packet with a PTS in 90 kHz units.
    pub fn transport(pts: u64) -> Vec<u8> {
        let mut packet = vec![0x47, 0x41, 0, 0x10, 0, 0, 1, 0xe0, 0, 0, 0x80, 0x80, 5];
        packet.extend([
            0x21 | (pts >> 29 & 0xe) as u8,
            (pts >> 22) as u8,
            1 | (pts >> 14 & 0xfe) as u8,
            (pts >> 7) as u8,
            1 | (pts << 1) as u8,
        ]);
        packet.resize(188, 0xff);
        packet
    }

    #[test]
    fn finds_the_first_time_of_each_container() {
        let mp4 = [init("avc1"), fragment(12_500, &[(1000, b"x")])].concat();
        assert_eq!(start_time(&mp4), Some(12.5));
        let pts = 0x1_2345_6789;
        assert_eq!(start_time(&transport(pts)), Some(pts as f64 / MPEG_CLOCK));
        let mut id3 = b"ID3\x04\0\0\0\0\0\x3fPRIV\0\0\0\x35\0\0".to_vec();
        id3.extend(b"com.apple.streaming.transportStreamTimestamp\0");
        id3.extend(180_000_u64.to_be_bytes());
        assert_eq!(start_time(&id3), Some(2.0));
        for data in [
            &b""[..],
            b"ID3",
            b"\x47",
            b"\0\0\0\x08moof",
            b"\x1a\x45\xdf\xa3",
        ] {
            assert_eq!(start_time(data), None);
        }
    }

    #[test]
    fn reads_samples_and_survives_truncation() {
        let track = &tracks(&init("wvtt"))[0];
        let data = fragment(2000, &[(500, b"one"), (1500, b"two")]);
        let found = samples(track, &data);
        assert_eq!(found.len(), 2);
        assert_eq!(
            (found[1].start, found[1].duration, found[1].data),
            (2.5, 1.5, &b"two"[..])
        );
        for length in 0..data.len() {
            assert!(samples(track, &data[..length]).len() < 2);
        }
    }
}
