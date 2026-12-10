pub type Result<T> = std::result::Result<T, Error>;

/// No message includes URLs, headers or manifest excerpts.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Network or protocol failure, including error statuses.
    #[error(transparent)]
    Network(#[from] aidm_core::Error),
    #[error("invalid server response: {0}")]
    InvalidResponse(&'static str),
    #[error("invalid manifest: {0}")]
    Manifest(&'static str),
    #[error("protected content is not supported: {0}")]
    Protected(&'static str),
    #[error("unsupported media feature: {0}")]
    Unsupported(&'static str),
    #[error("safety limit exceeded: {0}")]
    Limit(&'static str),
    #[error("the chosen quality or track does not exist in the manifest")]
    UnknownTrack,
    #[error("no part of the stream was recorded")]
    NothingRecorded,
    #[error("ffmpeg not found: reinstall the app or set its path in Settings")]
    FfmpegMissing,
    #[error("ffmpeg failed: {0}")]
    Ffmpeg(String),
    #[error("yt-dlp not found: reinstall the app or set its path in Settings")]
    YtDlpMissing,
    /// The technical message is kept, but the displayed text is simple.
    #[error("{}", crate::ytdlp::friendly(.0))]
    YtDlp(String),
    #[error("file error: {0}")]
    Io(#[from] std::io::Error),
    #[error("this media is already being downloaded to this folder")]
    Busy,
    #[error("download interrupted")]
    Cancelled,
    #[error("invalid option: {0}")]
    InvalidOption(&'static str),
}

impl From<tokio::task::JoinError> for Error {
    fn from(error: tokio::task::JoinError) -> Self {
        Self::Io(error.into())
    }
}

impl Error {
    /// HTTP status, if the server refused the request.
    pub fn status(&self) -> Option<u16> {
        match self {
            Self::Network(aidm_core::Error::Status { code, .. }) => Some(*code),
            _ => None,
        }
    }
}
