use serde::Serialize;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum AppError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("Serialization error: {0}")]
    Serde(#[from] serde_json::Error),

    #[error("Recording state error: {0}")]
    InvalidState(String),

    #[error("Audio capture error: {0}")]
    Audio(String),

    #[error("Screen capture error: {0}")]
    Screen(String),

    #[error("Transcription error: {0}")]
    Transcription(String),

    #[error("Missing dependency: {0}")]
    MissingDependency(String),

    #[error("Network error: {0}")]
    Network(#[from] reqwest::Error),
}

impl Serialize for AppError {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_str(&self.to_string())
    }
}

pub type AppResult<T> = Result<T, AppError>;
