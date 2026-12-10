use serde::{Serialize, Serializer};

pub type Result<T> = std::result::Result<T, Error>;

/// Serializes as text, so it can be returned directly to the UI.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("database error: {0}")]
    Database(#[from] rusqlite::Error),
    #[error("the database was created by a newer version of the app")]
    NewerDatabase,
    #[error("the database is already in use by another process")]
    Busy,
    #[error("file error: {0}")]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Download(#[from] aidm_core::Error),
    #[error(transparent)]
    Media(#[from] aidm_media::Error),
    #[error("record not found")]
    NotFound,
    #[error("{0}")]
    Invalid(&'static str),
    #[error(
        "the protected data could not be read with the system keychain: \
         enter the address and credentials again"
    )]
    MissingSecret,
    #[error("could not encrypt the protected data")]
    Encryption,
    #[error("the manager has been shut down")]
    Closed,
}

impl Serialize for Error {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}
