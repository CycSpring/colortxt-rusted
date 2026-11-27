pub mod chapter;
pub mod document;
pub mod encoding;
pub mod highlight;
pub mod regex_util;
pub mod replace;
pub mod search;
pub mod utf16;

use thiserror::Error;

#[derive(Debug, Error)]
pub enum CoreError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("document not found: {0}")]
    InvalidDocumentId(u64),
    #[error("invalid regular expression: {0}")]
    InvalidRegex(String),
    #[error("invalid argument: {0}")]
    InvalidArgument(String),
    #[error("internal lock poisoned")]
    LockPoisoned,
}

pub type CoreResult<T> = Result<T, CoreError>;

pub const CORE_VERSION: &str = env!("CARGO_PKG_VERSION");
