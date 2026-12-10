//! Protocol between the browser's native host and the desktop app.
//!
//! The transport is local and restricted to the user: a named pipe on Windows and
//! a Unix socket elsewhere. Each connection carries one request and one response,
//! in JSON preceded by its length.

mod client;
mod endpoint;
mod frame;
mod message;
mod server;

use std::{io, time::Duration};

pub use client::{send, send_to};
pub use endpoint::{ENDPOINT_ENV, Endpoint};
pub use frame::{MAX_MESSAGE, read_frame, write_frame};
pub use message::{
    AddBatch, AddDownload, AddMedia, Context, FileKind, InspectPage, InvalidRequest, ItemResult,
    MAX_BATCH, MEDIA_OUTPUTS, MediaKind, OpenAdd, PageFormat, Request, Response,
};
pub use server::Server;

/// Time for a whole message to be read or written.
const IO_TIMEOUT: Duration = Duration::from_secs(5);
/// Maximum handler time. After this deadline, the client gets an error.
pub const HANDLER_TIMEOUT: Duration = Duration::from_secs(25);
/// Larger than the sum of the server deadlines, so the client does not give up
/// on a request the app may still accept.
const CLIENT_TIMEOUT: Duration = Duration::from_secs(32);

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("the app is not running")]
    NotRunning,
    #[error("another instance of the app is already running")]
    AlreadyRunning,
    /// The system refused the connection. On Windows this happens when only the
    /// app is elevated.
    #[error(
        "access to the app was denied: it is running as administrator or under another account. Close it and open it normally"
    )]
    AccessDenied,
    /// No data was sent.
    #[error("the app channel belongs to another user and was refused")]
    ForeignServer,
    #[error("the app did not respond in time")]
    Timeout,
    #[error("could not determine the user folder")]
    NoUserDirectory,
    #[error(transparent)]
    Invalid(#[from] InvalidRequest),
    #[error("invalid message: {0}")]
    Json(#[from] serde_json::Error),
    #[error("local communication failed: {0}")]
    Io(#[from] io::Error),
}
