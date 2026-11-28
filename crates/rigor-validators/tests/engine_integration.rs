use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use rigor_core::{
    resolve_effective_policy, ChatMessage, CredentialMap, DecideRequest, ExecutionEngine,
    ExecutionRequest, GenerateRequest, GenerateResponse, LlmProvider, ProviderError, RigorConfig,
    RigorLevel, Role, RouterAction, ValidationContext,
};
use rigor_validators::ValidatorRegistry;

struct MockProvider {
    responses: Mutex<VecDeque<String>>,
}

impl MockProvider {
    fn new(responses: Vec<&str>) -> Self {
        Self {
            responses: Mutex::new(responses.into_iter().map(str::to_string).collect()),
        }
    }
}

#[async_trait]
impl LlmProvider for MockProvider {
    async fn generate(&self, req: GenerateRequest) -> Result<GenerateResponse, ProviderError> {
        let content = self
            .responses
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| "{}".to_string());
        Ok(GenerateResponse {
            content,
            model_used: req.model,
            usage: None,
        })
    }

    async fn decide(&self, _req: DecideRequest) -> Result<RouterAction, ProviderError> {
        Ok(RouterAction::RetrySameModel {
            repair_hint: "Include vat_rate when currency is EUR".to_string(),
        })
    }
}

#[tokio::test]
async fn execution_engine_heals_schema_and_rhai_violations_with_real_registry() {
    let mut cfg = RigorConfig::default();
    cfg.validators.schema.inline = Some(serde_json::json!({
        "type": "object",
        "required": ["total_amount", "currency"],
        "properties": {
            "total_amount": { "type": "number" },
            "currency": { "type": "string" },
            "vat_rate": { "type": ["number", "null"] }
        }
    }));
    cfg.validators.rhai.script = Some(
        r#"
        if output.currency == "EUR" && output.vat_rate == () {
            throw "EUR invoices require an explicit vat_rate";
        }
        true
        "#
        .to_string(),
    );

    let registry = Arc::new(ValidatorRegistry::from_config(&cfg).unwrap());
    let llm = Arc::new(MockProvider::new(vec![
        r#"{"total_amount": 50.0, "currency": "EUR"}"#,
        r#"{"total_amount": 50.0, "currency": "EUR", "vat_rate": 0.19}"#,
    ]));
    let engine = ExecutionEngine::new(llm, registry);

    let policy = resolve_effective_policy(&cfg, Some(RigorLevel::L2), None);
    let res = engine
        .run(ExecutionRequest {
            messages: vec![ChatMessage::new(Role::User, "Generate invoice JSON")],
            policy,
            credentials: CredentialMap::new(),
            validation_ctx_template: ValidationContext::default(),
            max_tokens: None,
            temperature: None,
            store_error_traces: false,
        })
        .await
        .unwrap();

    assert!(res.verified);
    assert_eq!(res.attempts, 2);
    assert_eq!(
        res.output,
        r#"{"total_amount": 50.0, "currency": "EUR", "vat_rate": 0.19}"#
    );
}
