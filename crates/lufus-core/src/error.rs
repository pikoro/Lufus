use thiserror::Error;

#[derive(Debug, Error)]
pub enum LufusError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("configuration error: {0}")]
    Config(String),

    #[error("safety check blocked operation on {device}: {reason}")]
    SafetyBlocked { device: String, reason: String },

    #[error("unsupported operation: {0}")]
    Unsupported(String),

    #[error("invalid argument: {0}")]
    InvalidArgument(String),

    #[error("external tool '{tool}' failed (exit {code:?}): {stderr}")]
    ExternalTool {
        tool: String,
        code: Option<i32>,
        stderr: String,
    },

    #[error("IPC protocol error: {0}")]
    Ipc(String),

    #[error("operation cancelled by user")]
    Cancelled,
}

pub type Result<T> = std::result::Result<T, LufusError>;
