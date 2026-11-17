//! Core domain types, configuration loading/merging, directive parsing,
//! and shared traits for Rigor.

pub mod config;
pub mod directive;
pub mod error;
pub mod secret;
pub mod traits;
pub mod types;

pub use config::{
    AstConfig, CommandConfig, DefaultConfig, LevelPolicy, LevelsConfig, ModelsConfig,
    PartialRigorConfig, ProviderConfig, ProviderFlavor, RhaiConfig, RigorConfig, SchemaConfig,
    ValidatorsConfig,
};
pub use directive::{
    parse_fail_mode_header, parse_level_header, parse_prompt_directive, parse_schema_override,
    resolve_effective_policy, resolve_effective_policy_with_overrides, EffectivePolicy,
};
pub use error::{ConfigError, CoreError, EngineError, ProviderError};
pub use secret::{CredentialMap, SecretString};
pub use traits::{DecideRequest, GenerateRequest, GenerateResponse, LlmProvider, Validator};
pub use types::{
    ChatMessage, FailMode, RigorLevel, Role, RouterAction, TokenUsage, ValidationContext,
    ValidationIssue,
};
