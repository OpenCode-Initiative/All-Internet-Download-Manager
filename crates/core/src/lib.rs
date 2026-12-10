//! Download engine, independent of the user interface and of the HTTP version.

mod engine;
mod error;
pub mod file;
mod history;
mod limiter;
pub mod name;
pub mod segment;
mod state;
mod transport;

pub use engine::{DownloadRequest, Outcome, Progress, download};
pub use error::{Error, Result};
pub use limiter::Limiter;
pub use reqwest::{Response, StatusCode, Url, Version, header};
pub use tokio_util::sync::CancellationToken;
pub use transport::{ClientOptions, HttpClient, ProtocolMode};
