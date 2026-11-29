use std::path::PathBuf;

use thiserror::Error;

use crate::audit::AuditReceipt;
use crate::types::ValidationIssue;

/// Top-level error type for `rigor-core`.
#[derive(Debug, Error)]
pub enum CoreError {
    #[error("invalid rigor level `{0}`; expected off|L1|L2|L3|L4")]
    InvalidRigorLevel(String),

    #[error("invalid fail mode `{0}`; expected closed|open")]
    InvalidFailMode(String),

    #[error(transparent)]
    Config(#[from] ConfigError),

    #[error("directive error: {0}")]
    Directive(String),

    #[error(transparent)]
    Engine(#[from] EngineError),

    #[error(transparent)]
    Provider(#[from] ProviderError),
}

/// Configuration loading, parsing, and validation errors.
#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("failed to read config file `{path}`: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("failed to parse TOML config `{path}`: {source}")]
    Parse {
        path: PathBuf,
        #[source]
        source: Box<toml::de::Error>,
    },

    #[error("invalid configuration: {message}")]
    Invalid { message: String },

    #[error("invalid schema configuration: {message}")]
    InvalidSchema { message: String },
}

/// Errors produced by LLM provider adapters and routers.
#[derive(Debug, Error)]
pub enum ProviderError {
    #[error("missing credentials for provider `{provider}`")]
    MissingCredentials { provider: String },

    #[error("invalid model specification `{spec}`: {reason}")]
    InvalidModelSpec { spec: String, reason: String },

    #[error("transient provider failure (status {status:?}): {message}")]
    Transient {
        status: Option<u16>,
        message: String,
        retry_after_ms: Option<u64>,
    },

    #[error("provider HTTP error {status}: {message}")]
    Http { status: u16, message: String },

    #[error("provider serialization error: {0}")]
    Serialization(String),

    #[error("provider error: {0}")]
    Other(String),
}

/// Errors produced by the closed-loop execution engine.
#[derive(Debug, Error)]
pub enum EngineError {
    #[error("validation failed after {attempts} attempt(s) with {} issue(s)", issues.len())]
    MaxRetriesExceeded {
        attempts: u8,
        issues: Vec<ValidationIssue>,
        audit: Box<AuditReceipt>,
    },

    #[error("execution aborted by decision model after {attempts} attempt(s): {reason}")]
    AbortedByDecisionModel {
        reason: String,
        attempts: u8,
        issues: Vec<ValidationIssue>,
        audit: Box<AuditReceipt>,
    },

    #[error(transparent)]
    Provider(#[from] ProviderError),

    #[error("engine internal error: {0}")]
    Internal(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_types_stay_under_clippy_large_err_threshold() {
        assert!(std::mem::size_of::<ConfigError>() < 128);
        assert!(std::mem::size_of::<CoreError>() < 128);
    }
}
