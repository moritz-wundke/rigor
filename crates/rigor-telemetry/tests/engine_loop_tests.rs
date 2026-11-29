use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use rigor_core::{
    resolve_effective_policy, ChatMessage, CredentialMap, DecideRequest, EffectivePolicy,
    ExecutionEngine, ExecutionRequest, GateEventInput, GenerateRequest, GenerateResponse,
    LlmProvider, ProviderError, RigorConfig, RigorLevel, Role, RouterAction, TelemetrySink,
    TokenUsage, ValidationContext, ValidationIssue, ValidatorRunner,
};
use rigor_telemetry::{ExportFormat, TelemetryStore};
use serde_json::Value;
use tempfile::TempDir;

struct EscalatingMockLlm {
    gens: Mutex<VecDeque<(String, String)>>,
    decides: Mutex<VecDeque<RouterAction>>,
    seen_system_messages: Mutex<Vec<String>>,
}

impl EscalatingMockLlm {
    fn new(gens: Vec<(&str, &str)>, decides: Vec<RouterAction>) -> Self {
        Self {
            gens: Mutex::new(
                gens.into_iter()
                    .map(|(m, c)| (m.to_string(), c.to_string()))
                    .collect(),
            ),
            decides: Mutex::new(decides.into_iter().collect()),
            seen_system_messages: Mutex::new(Vec::new()),
        }
    }
}

#[async_trait]
impl LlmProvider for EscalatingMockLlm {
    async fn generate(&self, req: GenerateRequest) -> Result<GenerateResponse, ProviderError> {
        let sys_combined = req
            .messages
            .iter()
            .filter(|m| m.role == Role::System)
            .map(|m| m.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        self.seen_system_messages.lock().unwrap().push(sys_combined);

        let (model_used, content) = self
            .gens
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| (req.model.clone(), "{}".to_string()));
        Ok(GenerateResponse {
            content,
            model_used,
            usage: Some(TokenUsage {
                input_tokens: 100,
                output_tokens: 25,
                total_tokens: 125,
            }),
        })
    }

    async fn decide(&self, _req: DecideRequest) -> Result<RouterAction, ProviderError> {
        Ok(self
            .decides
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(RouterAction::RetrySameModel {
                repair_hint: "fix".to_string(),
            }))
    }
}

struct MockJsonPositiveValidator;

#[async_trait]
impl ValidatorRunner for MockJsonPositiveValidator {
    async fn validate_for_level(
        &self,
        _policy: &EffectivePolicy,
        ctx: &ValidationContext,
    ) -> Result<(), Vec<ValidationIssue>> {
        let parsed: Value = serde_json::from_str(&ctx.candidate)
            .map_err(|e| vec![ValidationIssue::new("schema", None, e.to_string(), true)])?;
        let price = parsed.get("price").and_then(|v| v.as_f64()).unwrap_or(-1.0);
        if price < 0.0 {
            return Err(vec![ValidationIssue::new(
                "schema",
                Some("/price".to_string()),
                "-1 is less than the minimum of 0",
                false,
            )]);
        }
        Ok(())
    }
}

#[tokio::test]
async fn engine_escalation_captures_verified_dpo_repair_pair_and_adaptive_hints() {
    let dir = TempDir::new().unwrap();
    let store = Arc::new(TelemetryStore::open(dir.path().join(".rigor/telemetry.db")).unwrap());
    let sink: Arc<dyn TelemetrySink> = store.clone();

    let mut cfg = RigorConfig::default();
    cfg.models.generator = "weak-gen".to_string();
    cfg.models.decision = "fast-decide".to_string();
    cfg.models.escalate = "strong-escalate".to_string();
    cfg.levels.l2.validators = vec!["schema".to_string()];
    let policy = resolve_effective_policy(&cfg, Some(RigorLevel::L2), None);

    // Attempt 0 fails -> Attempt 1 repeats identical error (triggers stuck detection -> decide) ->
    // decide returns EscalateModel -> Attempt 2 passes on `strong-escalate`!
    let llm = Arc::new(EscalatingMockLlm::new(
        vec![
            ("weak-gen", r#"{"price": -1}"#),
            ("weak-gen", r#"{"price": -1}"#),
            ("strong-escalate", r#"{"price": 42}"#),
        ],
        vec![RouterAction::EscalateModel {
            reason: "Stuck on negative price".to_string(),
            repair_hint: "Price must be >= 0".to_string(),
        }],
    ));
    let engine = ExecutionEngine::new(llm.clone(), Arc::new(MockJsonPositiveValidator))
        .with_telemetry(sink.clone(), true);

    let res = engine
        .run(ExecutionRequest {
            messages: vec![ChatMessage::new(Role::User, "Output valid price JSON")],
            policy: policy.clone(),
            credentials: CredentialMap::new(),
            validation_ctx_template: ValidationContext {
                file_path: Some(PathBuf::from("src/api/invoice.json")),
                ..Default::default()
            },
            max_tokens: None,
            temperature: None,
            store_error_traces: false,
        })
        .await
        .unwrap();

    assert!(res.verified);
    assert!(res.escalated);
    assert_eq!(res.attempts, 3);
    assert_eq!(res.output, r#"{"price": 42}"#);
    assert_eq!(res.audit.total_input_tokens, 300);
    assert_eq!(res.audit.total_output_tokens, 75);
    assert!(!res.audit.adaptive_hints_injected);

    let dpo_path = dir.path().join("dpo.jsonl");
    let exported = store
        .export_training_dataset(&dpo_path, ExportFormat::Dpo, None)
        .unwrap();
    assert_eq!(exported, 1);

    let row: Value =
        serde_json::from_str(std::fs::read_to_string(&dpo_path).unwrap().trim()).unwrap();
    assert_eq!(row["prompt"], "Output valid price JSON");
    assert_eq!(row["rejected"], r#"{"price": -1}"#);
    assert_eq!(row["chosen"], r#"{"price": 42}"#);
    assert_eq!(row["metadata"]["attempts_to_fix"], 2);
    assert_eq!(row["metadata"]["path_pattern"], "src/api/*.json");

    // Seed 4 more attempt-0 failures for `weak-gen` so fail rate is 5/5 (100%) >= 40%
    // and verify the next run injects `[Rigor Adaptive Process Guardrails]:` into System prompt!
    for _ in 0..4 {
        store
            .record_gate_events(&[GateEventInput {
                session_id: None,
                model_id: "weak-gen".to_string(),
                path_pattern: "src/api/*.json".to_string(),
                rule_id: "schema".to_string(),
                passed: false,
                attempt: 0,
                hint_text: Some("/price: -1 is less than the minimum of 0".to_string()),
            }])
            .unwrap();
    }

    let llm2 = Arc::new(EscalatingMockLlm::new(
        vec![("weak-gen", r#"{"price": 10}"#)],
        vec![],
    ));
    let engine2 = ExecutionEngine::new(llm2.clone(), Arc::new(MockJsonPositiveValidator))
        .with_telemetry(sink, true);
    let res2 = engine2
        .run(ExecutionRequest {
            messages: vec![ChatMessage::new(Role::User, "Output valid price JSON")],
            policy,
            credentials: CredentialMap::new(),
            validation_ctx_template: ValidationContext {
                file_path: Some(PathBuf::from("src/api/order.json")),
                ..Default::default()
            },
            max_tokens: None,
            temperature: None,
            store_error_traces: false,
        })
        .await
        .unwrap();

    assert!(res2.audit.adaptive_hints_injected);
    let sys_seen = &llm2.seen_system_messages.lock().unwrap()[0];
    assert!(sys_seen.contains("[Rigor Adaptive Process Guardrails]:"));
    assert!(sys_seen.contains("[schema]"));
}
