//! Core domain types, configuration loading/merging, directive parsing,
//! closed-loop execution engine, and shared traits for Rigor.

pub mod audit;
pub mod config;
pub mod consensus;
pub mod directive;
pub mod engine;
pub mod error;
pub mod kernel;
pub mod prompt_repair;
pub mod secret;
pub mod traits;
pub mod types;

pub use audit::{normalize_path_pattern, AttemptRecord, AuditReceipt};
pub use config::{
    ArchAstConfig, ArchAstRuleConfig, AstConfig, CommandConfig, CustomValidatorConfig,
    DefaultConfig, LevelPolicy, LevelsConfig, ModelsConfig, PartialRigorConfig, ProviderConfig,
    ProviderFlavor, RhaiConfig, RigorConfig, SchemaConfig, TelemetryConfig, ValidatorsConfig,
};
pub use directive::{
    parse_fail_mode_header, parse_level_header, parse_prompt_directive, parse_schema_override,
    resolve_effective_policy, resolve_effective_policy_with_overrides, EffectivePolicy,
};
pub use engine::{build_gate_events, ExecutionEngine, ExecutionRequest, ExecutionResult};
pub use error::{ConfigError, CoreError, EngineError, ProviderError};
pub use kernel::{
    Artifact, ArtifactKind, Diagnostic, DiagnosticSeverity, Gate, ProcessStage,
    ProcessStateMachine, StageError, StageExecutionOutcome, Verdict,
};
pub use secret::{CredentialMap, SecretString};
pub use traits::{
    DecideRequest, GateEventInput, GenerateRequest, GenerateResponse, LlmProvider,
    RepairTraceInput, TelemetrySink, Validator, ValidatorRunner,
};
pub use types::{
    ChatMessage, FailMode, RigorLevel, Role, RouterAction, TokenUsage, ValidationContext,
    ValidationIssue,
};
