//! Application errors and their JSON-RPC codes.

use jsonrpsee::types::ErrorObjectOwned;

/// Application error codes, in the JSON-RPC server-defined range.
pub mod codes {
    pub const FORBIDDEN: i32 = -32003;
    pub const NOT_FOUND: i32 = -32004;
    pub const INVALID: i32 = -32602;
    pub const INTERNAL: i32 = -32603;
}

/// What a method can fail with. The service maps its errors into one of these.
#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    #[error("{0} not found")]
    NotFound(String),
    /// The caller is known but may not do this (a paired phone starting a pairing, say).
    #[error("not allowed: {0}")]
    Forbidden(String),
    #[error("invalid input: {0}")]
    Invalid(String),
    #[error("internal error: {0}")]
    Internal(String),
}

impl From<ApiError> for ErrorObjectOwned {
    fn from(err: ApiError) -> Self {
        let code = match err {
            ApiError::Forbidden(_) => codes::FORBIDDEN,
            ApiError::NotFound(_) => codes::NOT_FOUND,
            ApiError::Invalid(_) => codes::INVALID,
            ApiError::Internal(_) => codes::INTERNAL,
        };
        Self::owned(code, err.to_string(), None::<()>)
    }
}
