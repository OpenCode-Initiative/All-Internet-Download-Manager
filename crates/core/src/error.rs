use std::time::Duration;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("network error: {}", describe(.0))]
    Http(#[source] reqwest::Error),
    #[error("the server responded with status {code}")]
    Status {
        code: u16,
        retry_after: Option<Duration>,
    },
    #[error("the server took too long to respond")]
    Timeout,
    #[error("the connection ended before the end of the range")]
    Truncated,
    #[error("invalid server response: {0}")]
    InvalidResponse(&'static str),
    #[error("the file changed on the server during the download")]
    Changed,
    #[error("file error: {0}")]
    Io(#[from] std::io::Error),
    #[error("SHA-256 mismatch: expected {expected}, got {actual}")]
    Checksum { expected: String, actual: String },
    #[error("this file is already being downloaded by another process")]
    Busy,
    #[error("download interrupted")]
    Cancelled,
    #[error("invalid option: {0}")]
    InvalidOption(String),
}

impl From<reqwest::Error> for Error {
    /// Strips the URL, which may contain credentials or tokens.
    fn from(error: reqwest::Error) -> Self {
        Self::Http(error.without_url())
    }
}

impl Error {
    /// Whether retrying the same request may succeed.
    pub fn is_transient(&self) -> bool {
        match self {
            Self::Http(error) => !error.is_builder() && !error.is_redirect(),
            Self::Status { code, .. } => {
                matches!(code, 408 | 421 | 425 | 429 | 500 | 502 | 503 | 504)
            }
            Self::Timeout | Self::Truncated => true,
            _ => false,
        }
    }

    /// Whether another HTTP version may succeed.
    pub(crate) fn suggests_other_protocol(&self) -> bool {
        match self {
            Self::Http(error) => !error.is_body() && !error.is_decode(),
            Self::Timeout => true,
            Self::Status { code, .. } => refuses_version(*code),
            _ => false,
        }
    }

    /// Delay after failure number `attempt`, counting from 1. Honors `Retry-After`.
    pub fn retry_delay(&self, attempt: u32) -> Duration {
        if let Self::Status {
            retry_after: Some(delay),
            ..
        } = self
        {
            return (*delay).min(Duration::from_secs(300));
        }
        Duration::from_millis(500 * (1 << attempt.saturating_sub(1).min(6)))
    }
}

/// The server refuses this request over this version or connection.
pub(crate) fn refuses_version(status: u16) -> bool {
    matches!(status, 421 | 426 | 505)
}

fn describe(error: &reqwest::Error) -> String {
    let mut text = error.to_string();
    let mut source = std::error::Error::source(error);
    while let Some(cause) = source {
        text.push_str(": ");
        text.push_str(&cause.to_string());
        source = cause.source();
    }
    text
}
