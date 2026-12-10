//! Previews of completed downloads for the Tiles view and the tray menu:
//! images are reduced here, video frames and audio covers come from ffmpeg.
//! They are cached as JPEG of up to 320 px in the app data folder.
//!
//! The file path always comes from the database (never from the interface)
//! and only completed downloads qualify.

use aidm_storage::Status;
use image::{DynamicImage, ImageReader, RgbImage};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, SystemTime};
use tokio::sync::Semaphore;

/// Longest side of the preview, in pixels.
const SIZE: u32 = 320;
/// Images larger than this get only the icon.
const MAX_IMAGE: u64 = 50 * 1024 * 1024;
/// Above this, the oldest previews are deleted.
const CACHE_LIMIT: u64 = 200 * 1024 * 1024;
/// Maximum time of each ffmpeg call.
const FFMPEG_TIMEOUT: Duration = Duration::from_secs(20);
/// Previews generated at the same time.
static SLOTS: Semaphore = Semaphore::const_new(2);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Image,
    Video,
    Audio,
}

fn kind_of(path: &Path) -> Option<Kind> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    let kind = match extension.as_str() {
        "jpg" | "jpeg" | "png" | "gif" | "webp" | "bmp" => Kind::Image,
        "mp4" | "m4v" | "mkv" | "webm" | "avi" | "mov" | "wmv" | "flv" | "mpg" | "mpeg" | "ogv"
        | "3gp" | "ts" | "m2ts" => Kind::Video,
        "mp3" | "m4a" | "aac" | "flac" | "ogg" | "oga" | "opus" | "wma" | "mka" => Kind::Audio,
        _ => return None,
    };
    Some(kind)
}

/// File of a download that can have a preview: completed, named and with an
/// absolute path.
pub fn source(status: Status, directory: &str, file_name: Option<&str>) -> Option<PathBuf> {
    if status != Status::Completed {
        return None;
    }
    let path = Path::new(directory).join(file_name?);
    (path.is_absolute() && kind_of(&path).is_some()).then_some(path)
}

fn cached(cache: &Path, id: i64) -> PathBuf {
    cache.join(format!("{id}.jpg"))
}

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).ok()?.modified().ok()
}

/// Preview JPEG of the file `source` of download `id`, or `None` if there is
/// none (type without preview, missing file, ffmpeg missing or failing).
pub async fn thumbnail(
    cache: &Path,
    id: i64,
    source: &Path,
    ffmpeg: Option<PathBuf>,
) -> Option<Vec<u8>> {
    let kind = kind_of(source)?;
    let source_time = modified(source)?;
    let target = cached(cache, id);
    // The cache is valid while newer than the file (restart or replacement).
    if modified(&target).is_some_and(|time| time >= source_time)
        && let Ok(data) = tokio::fs::read(&target).await
    {
        return Some(data);
    }
    let _slot = SLOTS.acquire().await.ok()?;
    let jpeg = match kind {
        Kind::Image => {
            let path = source.to_owned();
            tokio::task::spawn_blocking(move || reduce_image(&path))
                .await
                .ok()??
        }
        Kind::Video | Kind::Audio => frame(source, kind, ffmpeg.as_deref()).await?,
    };
    store(cache, &target, &jpeg);
    Some(jpeg)
}

/// Side of the tray menu icons, in pixels.
pub const MENU_ICON: u32 = 24;

/// RGBA icon of [`MENU_ICON`] px from the preview JPEG, centered on a
/// transparent background (the preview is rarely square).
pub fn menu_icon(jpeg: &[u8]) -> Option<Vec<u8>> {
    let image = image::load_from_memory(jpeg).ok()?;
    let small = image.thumbnail(MENU_ICON, MENU_ICON).to_rgba8();
    let mut canvas = image::RgbaImage::new(MENU_ICON, MENU_ICON);
    let x = (MENU_ICON - small.width().min(MENU_ICON)) / 2;
    let y = (MENU_ICON - small.height().min(MENU_ICON)) / 2;
    image::imageops::overlay(&mut canvas, &small, i64::from(x), i64::from(y));
    Some(canvas.into_raw())
}

/// Type icon for files without a preview: a rounded square in the type color
/// (image, video, audio or other), as RGBA of [`MENU_ICON`] px.
pub fn swatch(file_name: Option<&str>) -> Vec<u8> {
    let [r, g, b] = match file_name.map(Path::new).and_then(kind_of) {
        Some(Kind::Image) => [46, 160, 90],
        Some(Kind::Video) => [124, 77, 200],
        Some(Kind::Audio) => [222, 120, 30],
        None => [120, 128, 140],
    };
    let (inset, radius) = (4i32, 3i32);
    let last = MENU_ICON as i32 - 1 - inset;
    let image = image::RgbaImage::from_fn(MENU_ICON, MENU_ICON, |x, y| {
        let (x, y) = (x as i32, y as i32);
        if x < inset || y < inset || x > last || y > last {
            return image::Rgba([0, 0, 0, 0]);
        }
        // Distance to the center of the nearest arc, only in the corners.
        let dx = (inset + radius - x).max(x - (last - radius)).max(0);
        let dy = (inset + radius - y).max(y - (last - radius)).max(0);
        let alpha = if dx * dx + dy * dy > radius * radius {
            0
        } else {
            255
        };
        image::Rgba([r, g, b, alpha])
    });
    image.into_raw()
}

/// Deletes the preview of a removed download.
pub fn forget(cache: &Path, id: i64) {
    let _ = std::fs::remove_file(cached(cache, id));
}

fn store(cache: &Path, target: &Path, jpeg: &[u8]) {
    if std::fs::create_dir_all(cache).is_err() {
        return;
    }
    let temporary = target.with_extension("tmp");
    if std::fs::write(&temporary, jpeg).is_ok() && std::fs::rename(&temporary, target).is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    prune(cache, CACHE_LIMIT);
}

/// Keeps the cache below `limit`, deleting the oldest previews.
fn prune(cache: &Path, limit: u64) {
    let Ok(entries) = std::fs::read_dir(cache) else {
        return;
    };
    let mut files: Vec<(SystemTime, u64, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let meta = entry.metadata().ok()?;
            if !meta.is_file() {
                return None;
            }
            Some((meta.modified().ok()?, meta.len(), entry.path()))
        })
        .collect();
    let mut total: u64 = files.iter().map(|(_, len, _)| len).sum();
    if total <= limit {
        return;
    }
    files.sort_by_key(|(time, _, _)| *time);
    for (_, len, path) in files {
        if total <= limit {
            break;
        }
        if std::fs::remove_file(&path).is_ok() {
            total -= len;
        }
    }
}

fn reduce_image(path: &Path) -> Option<Vec<u8>> {
    if std::fs::metadata(path).ok()?.len() > MAX_IMAGE {
        return None;
    }
    let image = ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?
        .decode()
        .ok()?;
    let small = image.thumbnail(SIZE, SIZE);
    encode(&flatten(&small))
}

/// JPEG has no transparency: transparent parts become light gray.
fn flatten(image: &DynamicImage) -> RgbImage {
    if !image.color().has_alpha() {
        return image.to_rgb8();
    }
    let rgba = image.to_rgba8();
    let background = 230u32;
    RgbImage::from_fn(rgba.width(), rgba.height(), |x, y| {
        let [r, g, b, a] = rgba.get_pixel(x, y).0;
        let a = u32::from(a);
        let mix = |c: u8| ((u32::from(c) * a + background * (255 - a)) / 255) as u8;
        image::Rgb([mix(r), mix(g), mix(b)])
    })
}

fn encode(image: &RgbImage) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 80)
        .encode_image(image)
        .ok()?;
    Some(out)
}

/// Frame at 10% of the video, or the embedded audio cover, from ffmpeg.
async fn frame(source: &Path, kind: Kind, ffmpeg: Option<&Path>) -> Option<Vec<u8>> {
    let mut command = aidm_media::ffmpeg_command(ffmpeg).ok()?;
    command.args(["-hide_banner", "-nostdin", "-loglevel", "error"]);
    if kind == Kind::Video
        && let Some(seconds) = duration(source, ffmpeg).await
    {
        command.args(["-ss", &format!("{:.2}", seconds / 10.0)]);
    }
    command
        .arg("-i")
        .arg(source)
        .args(["-an", "-sn", "-frames:v", "1"])
        .args(["-vf", &format!("scale={SIZE}:-2")])
        .args(["-f", "image2pipe", "-c:v", "mjpeg", "-q:v", "5", "-"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let output = tokio::time::timeout(FFMPEG_TIMEOUT, command.output())
        .await
        .ok()?
        .ok()?;
    let jpeg = output.stdout;
    (output.status.success() && jpeg.starts_with(&[0xFF, 0xD8])).then_some(jpeg)
}

/// Duration in seconds, read from the "Duration:" line ffmpeg prints on open.
async fn duration(source: &Path, ffmpeg: Option<&Path>) -> Option<f64> {
    let mut command = aidm_media::ffmpeg_command(ffmpeg).ok()?;
    command
        .args(["-hide_banner", "-nostdin", "-i"])
        .arg(source)
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    // Without an output, ffmpeg exits with an error after printing the info.
    let output = tokio::time::timeout(FFMPEG_TIMEOUT, command.output())
        .await
        .ok()?
        .ok()?;
    parse_duration(&String::from_utf8_lossy(&output.stderr))
}

fn parse_duration(text: &str) -> Option<f64> {
    let rest = &text[text.find("Duration: ")? + "Duration: ".len()..];
    let clock = rest.split(',').next()?.trim();
    let mut parts = clock.split(':');
    let hours: f64 = parts.next()?.parse().ok()?;
    let minutes: f64 = parts.next()?.parse().ok()?;
    let seconds: f64 = parts.next()?.parse().ok()?;
    let total = hours * 3600.0 + minutes * 60.0 + seconds;
    (total.is_finite() && total > 0.0).then_some(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(dir: &Path, name: &str) -> PathBuf {
        let path = dir.join(name);
        let image =
            image::RgbaImage::from_fn(640, 360, |x, _| image::Rgba([(x % 256) as u8, 0, 0, 128]));
        image.save(&path).unwrap();
        path
    }

    #[tokio::test]
    async fn reduces_a_png() {
        let dir = tempfile::tempdir().unwrap();
        let source = png(dir.path(), "a.png");
        let cache = dir.path().join("previews");
        let jpeg = thumbnail(&cache, 7, &source, None).await.unwrap();
        assert!(jpeg.starts_with(&[0xFF, 0xD8]));
        let decoded = image::load_from_memory(&jpeg).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (320, 180));
        assert!(cache.join("7.jpg").is_file());
        forget(&cache, 7);
        assert!(!cache.join("7.jpg").exists());
    }

    #[tokio::test]
    async fn reuses_the_cache() {
        let dir = tempfile::tempdir().unwrap();
        let source = png(dir.path(), "a.png");
        let cache = dir.path().join("previews");
        thumbnail(&cache, 1, &source, None).await.unwrap();
        std::fs::write(cache.join("1.jpg"), b"mark").unwrap();
        assert_eq!(thumbnail(&cache, 1, &source, None).await.unwrap(), b"mark");
    }

    #[test]
    fn only_completed_downloads() {
        let dir = std::env::temp_dir();
        let directory = dir.to_str().unwrap();
        assert!(source(Status::Completed, directory, Some("a.png")).is_some());
        assert!(source(Status::Running, directory, Some("a.png")).is_none());
        assert!(source(Status::Failed, directory, Some("a.mp4")).is_none());
        assert!(source(Status::Completed, directory, None).is_none());
        assert!(source(Status::Completed, directory, Some("a.pdf")).is_none());
        assert!(source(Status::Completed, "relative/folder", Some("a.png")).is_none());
    }

    #[tokio::test]
    async fn missing_ffmpeg_means_no_preview() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("v.mp4");
        std::fs::write(&source, b"nothing").unwrap();
        let ffmpeg = dir.path().join("missing").join("ffmpeg");
        let cache = dir.path().join("previews");
        assert!(thumbnail(&cache, 2, &source, Some(ffmpeg)).await.is_none());
    }

    #[tokio::test]
    async fn small_icons_for_the_tray() {
        let dir = tempfile::tempdir().unwrap();
        let source = png(dir.path(), "a.png");
        let jpeg = thumbnail(&dir.path().join("previews"), 4, &source, None)
            .await
            .unwrap();
        let side = MENU_ICON as usize;
        let icon = menu_icon(&jpeg).unwrap();
        assert_eq!(icon.len(), side * side * 4);
        // 16:9 sits in the middle: the first row is transparent.
        assert_eq!(icon[3], 0);
        assert_eq!(icon[(side * side / 2) * 4 + 3], 255);
        assert!(menu_icon(b"nothing").is_none());

        let video = swatch(Some("movie.MKV"));
        let other = swatch(Some("a.zip"));
        assert_eq!(video.len(), side * side * 4);
        let center = (side * side / 2 + side / 2) * 4;
        assert_eq!(video[center..center + 4], [124, 77, 200, 255]);
        assert_ne!(video[center..center + 3], other[center..center + 3]);
        assert_eq!(swatch(None), other);
        // Transparent rounded corner.
        assert_eq!(video[(4 * side + 4) * 4 + 3], 0);
    }

    #[test]
    fn reads_the_duration() {
        let text = "Input #0, mov\n  Duration: 00:01:40.50, start: 0.000000, bitrate: 1 kb/s";
        assert_eq!(parse_duration(text), Some(100.5));
        assert_eq!(parse_duration("  Duration: N/A, bitrate: N/A"), None);
    }

    #[test]
    fn prunes_the_oldest() {
        let dir = tempfile::tempdir().unwrap();
        for id in 0..4 {
            std::fs::write(dir.path().join(format!("{id}.jpg")), [0u8; 100]).unwrap();
            std::thread::sleep(Duration::from_millis(20));
        }
        prune(dir.path(), 250);
        assert!(!dir.path().join("0.jpg").exists());
        assert!(!dir.path().join("1.jpg").exists());
        assert!(dir.path().join("3.jpg").exists());
    }

    /// Needs the real ffmpeg in PATH.
    #[tokio::test]
    #[ignore]
    async fn video_frame_with_real_ffmpeg() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("v.mp4");
        let status = std::process::Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc=duration=2:size=640x360:rate=10",
            ])
            .arg(&source)
            .status()
            .unwrap();
        assert!(status.success());
        let jpeg = thumbnail(&dir.path().join("previews"), 3, &source, None)
            .await
            .unwrap();
        assert!(jpeg.starts_with(&[0xFF, 0xD8]));
    }
}
