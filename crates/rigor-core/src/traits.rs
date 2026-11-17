use async_trait::async_trait;

use crate::directive::EffectivePolicy;
use crate::error::ProviderError;
use crate::secret::CredentialMap;
use crate::types::{ChatMessage, RouterAction, TokenUsage, ValidationContext, ValidationIssue};

/// Deterministic validator plugin interface implemented by `rigor-validators`.
#[async_trait]
pub trait Validator: Send + Sync {
    /// Returns the static identifier of this validator (e.g., `"schema"`, `"ast"`, `"sql"`, `"rhai"`, `"command"`).
    fn name(&self) -> &'static str;

    /// Validates the candidate in `ctx`, returning `Ok(())` on pass or all detected `ValidationIssue`s on failure.
    async fn validate(&self, ctx: &ValidationContext) -> Result<(), Vec<ValidationIssue>>;
}

/// Abstracted level-aware validator runner so `ExecutionEngine` stays decoupled
/// from `rigor-validators` internals.
#[async_trait]
pub trait ValidatorRunner: Send + Sync {
    /// Executes all configured validators for `policy` against `ctx`.
    async fn validate_for_level(
        &self,
        policy: &EffectivePolicy,
        ctx: &ValidationContext,
    ) -> Result<(), Vec<ValidationIssue>>;
}

/// Request payload sent to an `LlmProvider` for candidate generation.
#[derive(Debug, Clone)]
pub struct GenerateRequest {
    pub model: String,
    pub messages: Vec<ChatMessage>,
    pub temperature: Option<f32>,
    pub max_tokens: Option<u32>,
    pub schema: Option<serde_json::Value>,
    pub credentials: CredentialMap,
}

/// Response payload returned by `LlmProvider::generate`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GenerateResponse {
    pub content: String,
    pub model_used: String,
    pub usage: Option<TokenUsage>,
}

/// Request payload sent to the decision model router in L3/L4 or stuck-loop recovery.
#[derive(Debug, Clone)]
pub struct DecideRequest {
    pub decision_model: String,
    pub original_prompt: String,
    pub candidate_output: String,
    pub issues: Vec<ValidationIssue>,
    pub attempt: u8,
    pub max_retries: u8,
    pub can_escalate: bool,
    pub credentials: CredentialMap,
}

/// Provider-agnostic LLM execution trait implemented by `rigor-providers` and test mocks.
#[async_trait]
pub trait LlmProvider: Send + Sync {
    /// Generates a candidate completion for the provided messages and optional JSON schema.
    async fn generate(&self, req: GenerateRequest) -> Result<GenerateResponse, ProviderError>;

    /// Invokes a decision model to select a `RouterAction` given failed validation output.
    async fn decide(&self, req: DecideRequest) -> Result<RouterAction, ProviderError>;
}
