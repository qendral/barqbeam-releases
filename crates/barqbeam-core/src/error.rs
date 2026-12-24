//! Error types for BarqBeam core

use thiserror::Error;
use uuid::Uuid;

/// Errors that can occur in BarqBeam core
#[derive(Debug, Error)]
pub enum BarqBeamError {
    #[error("Network error: {0}")]
    Network(#[from] reqwest::Error),

    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),

    #[error("Download not found: {0}")]
    NotFound(Uuid),

    #[error("Invalid URL: {0}")]
    InvalidUrl(String),

    #[error("Resume not supported for this download")]
    ResumeNotSupported,

    #[error("Database error: {0}")]
    Database(#[from] sqlx::Error),

    #[error("Download was cancelled")]
    Cancelled,

    #[error("Download was paused")]
    Paused,

    #[error("Invalid operation: {0}")]
    InvalidOperation(String),

    #[error("Serialization error: {0}")]
    Serialization(String),

    #[error("Download already exists: {0}")]
    AlreadyExists(Uuid),

    #[error("Server error: {status} - {message}")]
    ServerError { status: u16, message: String },

    #[error("Authentication required for {domain} (HTTP {status})")]
    AuthenticationRequired { domain: String, url: String, status: u16 },

    #[error("Download link expired or requires address refresh (HTTP {status})")]
    LinkExpired { status: u16, url: String },

    #[error("Timeout")]
    Timeout,

    #[error("Unknown error: {0}")]
    Unknown(String),
}

impl BarqBeamError {
    /// Check if this error is retryable
    pub fn is_retryable(&self) -> bool {
        match self {
            BarqBeamError::Network(_) | BarqBeamError::Timeout => true,
            BarqBeamError::ServerError { status, .. } => *status >= 500,
            BarqBeamError::AuthenticationRequired { .. } => true, // Retryable after user provides credentials
            _ => false,
        }
    }
}

// Allow converting to String for Tauri commands
impl From<BarqBeamError> for String {
    fn from(error: BarqBeamError) -> Self {
        error.to_string()
    }
}
