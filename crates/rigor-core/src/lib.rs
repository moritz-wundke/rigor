//! Core domain types, configuration loading/merging, directive parsing,
//! closed-loop execution engine, and shared traits for Rigor.

pub mod audit;
pub mod config;
pub mod consensus;
pub mod directive;
pub mod engine;
pub mod error;
pub mod prompt_repair;
pub mod secret;
pub mod traits;
pub mod types;

pub use audit::{AttemptRecord, AuditReceipt};
pub use config::{
    AstConfig, CommandConfig, DefaultConfig, LevelPolicy, LevelsConfig, ModelsConfig,
    PartialRigorConfig, ProviderConfig, ProviderFlavor, RhaiConfig, RigorConfig, SchemaConfig,
    ValidatorsConfig,
};
pub use directive::{
    parse_fail_mode_header, parse_level_header, parse_prompt_directive, parse_schema_override,
    resolve_effective_policy, resolve_effective_policy_with_overrides, EffectivePolicy,
};
pub use engine::{ExecutionEngine, ExecutionRequest, ExecutionResult};
pub use error::{ConfigError, CoreError, EngineError, ProviderError};
pub use secret::{CredentialMap, SecretString};
pub use traits::{
    DecideRequest, GenerateRequest, GenerateResponse, LlmProvider, Validator, ValidatorRunner,
};
pub use types::{
    ChatMessage, FailMode, RigorLevel, Role, RouterAction, TokenUsage, ValidationContext,
    ValidationIssue,
};
