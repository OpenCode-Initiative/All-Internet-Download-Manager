//! Inspection and download of DRM-free HLS and DASH media.
//!
//! Every manifest is treated as untrusted input.

mod catalog;
mod dash;
mod download;
mod error;
mod hls;
mod http;
mod live;
mod mp4;
mod mux;
mod plan;
mod spotify;
mod subtitle;
mod tools;
mod work;
mod ytdlp;

pub use catalog::{AudioTrack, MediaInfo, MediaKind, SubtitleTrack, VideoQuality, inspect};
pub use download::{
    MediaOptions, MediaOutcome, MediaProgress, MediaRequest, MediaStage, SubtitleOutput,
    TrackChoice, download_media, finished,
};
pub use error::{Error, Result};
pub use live::LiveStop;
pub use mux::{check_ffmpeg, ffmpeg_command};
pub use spotify::{SpotifyLink, from_file_name, inspect_spotify, spotify_link};
pub use work::{clean_leftovers, remove_temporary};
pub use ytdlp::{
    PAGE_OUTPUTS, PageEntry, PageFormat, PageInfo, PageRequest, audio_only, check_yt_dlp,
    download_page, inspect_page, valid_format,
};
