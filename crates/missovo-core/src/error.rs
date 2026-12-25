/// `Display` output is shown to the user, so keep messages plain.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0} was not found")]
    NotFound(&'static str),
    /// The server refused the credentials; retrying will not help.
    #[error("Sign-in failed: {0}")]
    Auth(String),
    #[error("Could not reach the server: {0}")]
    Network(String),
    #[error("{0}")]
    Invalid(String),
    #[error("Mail server error: {0}")]
    Server(String),
    #[error("Storage error: {0}")]
    Storage(String),
}

pub type Result<T> = std::result::Result<T, Error>;

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Error::Storage(e.to_string())
    }
}

impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Error::Storage(e.to_string())
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Network(e.to_string())
    }
}
