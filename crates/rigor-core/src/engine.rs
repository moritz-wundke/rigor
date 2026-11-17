use std::sync::Arc;
use std::time::Instant;

use crate::audit::{AttemptRecord, AuditReceipt};
use crate::consensus::{run_l4_consensus, ConsensusOutcome};
use crate::directive::EffectivePolicy;
use crate::error::EngineError;
use crate::prompt_repair::{
    build_repair_message, error_signature, extract_original_prompt, format_issues,
};
use crate::secret::CredentialMap;
use crate::traits::{DecideRequest, GenerateRequest, LlmProvider, ValidatorRunner};
use crate::types::{
    ChatMessage, FailMode, RigorLevel, Role, RouterAction, ValidationContext, ValidationIssue,
};

/// Input request to [`ExecutionEngine::run`].
#[derive(Debug, Clone)]
pub struct ExecutionRequest {
    pub messages: Vec<ChatMessage>,
    pub policy: EffectivePolicy,
    pub credentials: CredentialMap,
    pub validation_ctx_template: ValidationContext,
    /// Opt-in flag to record sanitized error traces in `AuditReceipt` (default: `false`).
    pub store_error_traces: bool,
}

/// Output returned by [`ExecutionEngine::run`] on completion or `FailMode::Open` fallback.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutionResult {
    pub output: String,
    pub verified: bool,
    pub attempts: u8,
    pub escalated: bool,
    pub models_used: Vec<String>,
    pub final_issues: Vec<ValidationIssue>,
    pub audit: AuditReceipt,
}

/// Closed-loop verification engine (`Generate -> Validate -> Decide`) supporting L1–L4.
pub struct ExecutionEngine {
    llm: Arc<dyn LlmProvider>,
    validators: Arc<dyn ValidatorRunner>,
}

impl ExecutionEngine {
    /// Constructs a new `ExecutionEngine` backed by the given `LlmProvider` and `ValidatorRunner`.
    pub fn new(llm: Arc<dyn LlmProvider>, validators: Arc<dyn ValidatorRunner>) -> Self {
        Self { llm, validators }
    }

    /// Runs the request through the configured `RigorLevel` verification loop.
    pub async fn run(&self, req: ExecutionRequest) -> Result<ExecutionResult, EngineError> {
        let started_at = Instant::now();
        let (request_id, timestamp_unix_ms) = AuditReceipt::new_request_meta();

        if req.policy.level == RigorLevel::Off {
            return self
                .run_off_passthrough(req, started_at, request_id, timestamp_unix_ms)
                .await;
        }

        let mut conversation = req.messages.clone();
        let mut current_model = req.policy.models.generator.clone();
        let mut escalated = false;
        let mut models_used: Vec<String> = Vec::new();
        let mut attempt_records: Vec<AttemptRecord> = Vec::new();
        let mut per_attempt_issue_counts: Vec<usize> = Vec::new();
        let mut last_error_signature: Option<String> = None;
        let mut best_candidate: Option<(String, Vec<ValidationIssue>)> = None;
        let mut start_attempt: u8 = 0;

        if req.policy.level == RigorLevel::L4 {
            match run_l4_consensus(
                &self.llm,
                &self.validators,
                &req,
                started_at,
                request_id.clone(),
                timestamp_unix_ms,
            )
            .await?
            {
                ConsensusOutcome::Resolved(res) => return Ok(res),
                ConsensusOutcome::NeedsRepair(seed) => {
                    for m in seed.models_used {
                        push_unique(&mut models_used, m);
                    }
                    per_attempt_issue_counts.push(seed.issues.len());
                    last_error_signature = Some(error_signature(&seed.issues));
                    let seed_issues = seed.issues.clone();
                    let seed_output = seed.output.clone();
                    best_candidate = Some((seed.output, seed.issues));
                    attempt_records.push(seed.attempt_record);

                    if req.policy.policy.max_retries == 0 {
                        return finish_exhausted(
                            &req,
                            best_candidate,
                            1,
                            escalated,
                            models_used,
                            per_attempt_issue_counts,
                            attempt_records,
                            started_at,
                            request_id,
                            timestamp_unix_ms,
                        );
                    }

                    // Seed the repair loop directly from the best L4 sample.
                    let repair_decision = self
                        .route_failure(
                            &req,
                            &mut current_model,
                            &mut escalated,
                            &mut conversation,
                            &seed_output,
                            &seed_issues,
                            0,
                            false,
                        )
                        .await?;

                    if let Some(abort_reason) = repair_decision.abort_reason {
                        return finish_aborted(
                            &req,
                            abort_reason,
                            best_candidate,
                            1,
                            escalated,
                            models_used,
                            per_attempt_issue_counts,
                            attempt_records,
                            started_at,
                            request_id,
                            timestamp_unix_ms,
                        );
                    }
                    start_attempt = 1;
                }
            }
        }

        let max_retries = req.policy.policy.max_retries;

        for attempt in start_attempt..=max_retries {
            let attempt_start = Instant::now();
            let gen_resp = self
                .llm
                .generate(GenerateRequest {
                    model: current_model.clone(),
                    messages: conversation.clone(),
                    temperature: req.policy.policy.temperature,
                    max_tokens: None,
                    schema: req.policy.schema.clone(),
                    credentials: req.credentials.clone(),
                })
                .await?;

            push_unique(&mut models_used, gen_resp.model_used.clone());

            let mut val_ctx = req.validation_ctx_template.clone();
            val_ctx.candidate = gen_resp.content.clone();
            if val_ctx.schema_override.is_none() {
                val_ctx.schema_override = req.policy.schema.clone();
            }

            let issues = match self
                .validators
                .validate_for_level(&req.policy, &val_ctx)
                .await
            {
                Ok(()) => Vec::new(),
                Err(issues) => issues,
            };

            let issue_count = issues.len();
            per_attempt_issue_counts.push(issue_count);

            if issues.is_empty() {
                attempt_records.push(AttemptRecord {
                    attempt,
                    model: gen_resp.model_used,
                    escalated,
                    issue_count: 0,
                    decision_action: None,
                    duration_ms: attempt_start.elapsed().as_millis() as u64,
                    error_traces: None,
                });

                let audit = build_audit(
                    request_id,
                    timestamp_unix_ms,
                    &req,
                    attempt + 1,
                    escalated,
                    true,
                    models_used.clone(),
                    per_attempt_issue_counts,
                    attempt_records,
                    started_at,
                );

                return Ok(ExecutionResult {
                    output: gen_resp.content,
                    verified: true,
                    attempts: attempt + 1,
                    escalated,
                    models_used,
                    final_issues: Vec::new(),
                    audit,
                });
            }

            let should_replace = best_candidate
                .as_ref()
                .is_none_or(|(_, best_issues)| issues.len() < best_issues.len());
            if should_replace {
                best_candidate = Some((gen_resp.content.clone(), issues.clone()));
            }

            let error_traces = if req.store_error_traces {
                Some(format_issues(&issues))
            } else {
                None
            };

            if attempt == max_retries {
                attempt_records.push(AttemptRecord {
                    attempt,
                    model: gen_resp.model_used,
                    escalated,
                    issue_count,
                    decision_action: None,
                    duration_ms: attempt_start.elapsed().as_millis() as u64,
                    error_traces,
                });

                return finish_exhausted(
                    &req,
                    best_candidate,
                    attempt + 1,
                    escalated,
                    models_used,
                    per_attempt_issue_counts,
                    attempt_records,
                    started_at,
                    request_id,
                    timestamp_unix_ms,
                );
            }

            let sig = error_signature(&issues);
            let is_stuck = last_error_signature.as_deref() == Some(sig.as_str());
            last_error_signature = Some(sig);

            let decision = self
                .route_failure(
                    &req,
                    &mut current_model,
                    &mut escalated,
                    &mut conversation,
                    &gen_resp.content,
                    &issues,
                    attempt,
                    is_stuck,
                )
                .await?;

            attempt_records.push(AttemptRecord {
                attempt,
                model: gen_resp.model_used,
                escalated,
                issue_count,
                decision_action: decision.action_label,
                duration_ms: attempt_start.elapsed().as_millis() as u64,
                error_traces,
            });

            if let Some(abort_reason) = decision.abort_reason {
                return finish_aborted(
                    &req,
                    abort_reason,
                    best_candidate,
                    attempt + 1,
                    escalated,
                    models_used,
                    per_attempt_issue_counts,
                    attempt_records,
                    started_at,
                    request_id,
                    timestamp_unix_ms,
                );
            }
        }

        Err(EngineError::Internal(
            "loop exited unexpectedly".to_string(),
        ))
    }

    async fn run_off_passthrough(
        &self,
        req: ExecutionRequest,
        started_at: Instant,
        request_id: String,
        timestamp_unix_ms: u64,
    ) -> Result<ExecutionResult, EngineError> {
        let resp = self
            .llm
            .generate(GenerateRequest {
                model: req.policy.models.generator.clone(),
                messages: req.messages.clone(),
                temperature: req.policy.policy.temperature,
                max_tokens: None,
                schema: req.policy.schema.clone(),
                credentials: req.credentials.clone(),
            })
            .await?;

        let duration_ms = started_at.elapsed().as_millis() as u64;
        let models_used = vec![resp.model_used.clone()];
        let attempt_records = vec![AttemptRecord {
            attempt: 0,
            model: resp.model_used,
            escalated: false,
            issue_count: 0,
            decision_action: Some("bypass_off".to_string()),
            duration_ms,
            error_traces: None,
        }];

        let audit = AuditReceipt {
            request_id,
            timestamp_unix_ms,
            rigor_level: req.policy.level,
            fail_mode: req.policy.fail_mode,
            attempts: 1,
            escalated: false,
            verified: true,
            models_used: models_used.clone(),
            validators_executed: Vec::new(),
            per_attempt_issue_counts: vec![0],
            attempt_records,
            duration_ms,
        };

        Ok(ExecutionResult {
            output: resp.content,
            verified: true,
            attempts: 1,
            escalated: false,
            models_used,
            final_issues: Vec::new(),
            audit,
        })
    }

    #[allow(clippy::too_many_arguments)]
    async fn route_failure(
        &self,
        req: &ExecutionRequest,
        current_model: &mut String,
        escalated: &mut bool,
        conversation: &mut Vec<ChatMessage>,
        candidate_output: &str,
        issues: &[ValidationIssue],
        attempt: u8,
        is_stuck: bool,
    ) -> Result<RouteOutcome, EngineError> {
        let can_escalate = !*escalated
            && !req.policy.models.escalate.trim().is_empty()
            && req.policy.models.escalate != *current_model;

        let threshold_reached = req
            .policy
            .policy
            .escalation_threshold
            .is_some_and(|t| attempt + 1 >= t);

        if req.policy.policy.use_decision_model || is_stuck {
            let action = self
                .llm
                .decide(DecideRequest {
                    decision_model: req.policy.models.decision.clone(),
                    original_prompt: extract_original_prompt(&req.messages),
                    candidate_output: candidate_output.to_string(),
                    issues: issues.to_vec(),
                    attempt,
                    max_retries: req.policy.policy.max_retries,
                    can_escalate,
                    credentials: req.credentials.clone(),
                })
                .await?;

            match action {
                RouterAction::RetrySameModel { repair_hint } => {
                    conversation.push(ChatMessage::new(Role::Assistant, candidate_output));
                    conversation.push(build_repair_message(issues, Some(&repair_hint), None));
                    Ok(RouteOutcome {
                        action_label: Some("retry_same_model".to_string()),
                        abort_reason: None,
                    })
                }
                RouterAction::EscalateModel {
                    reason,
                    repair_hint,
                } => {
                    if can_escalate {
                        *current_model = req.policy.models.escalate.clone();
                        *escalated = true;
                    }
                    conversation.push(ChatMessage::new(Role::Assistant, candidate_output));
                    conversation.push(build_repair_message(
                        issues,
                        Some(&repair_hint),
                        Some(&reason),
                    ));
                    Ok(RouteOutcome {
                        action_label: Some("escalate_model".to_string()),
                        abort_reason: None,
                    })
                }
                RouterAction::Abort { reason } => Ok(RouteOutcome {
                    action_label: Some("abort".to_string()),
                    abort_reason: Some(reason),
                }),
            }
        } else {
            let mut action_label = "fast_repair".to_string();
            if threshold_reached && can_escalate {
                *current_model = req.policy.models.escalate.clone();
                *escalated = true;
                action_label = "threshold_escalate".to_string();
            }
            conversation.push(ChatMessage::new(Role::Assistant, candidate_output));
            conversation.push(build_repair_message(issues, None, None));
            Ok(RouteOutcome {
                action_label: Some(action_label),
                abort_reason: None,
            })
        }
    }
}

struct RouteOutcome {
    action_label: Option<String>,
    abort_reason: Option<String>,
}

#[allow(clippy::too_many_arguments)]
fn finish_exhausted(
    req: &ExecutionRequest,
    best_candidate: Option<(String, Vec<ValidationIssue>)>,
    attempts: u8,
    escalated: bool,
    models_used: Vec<String>,
    per_attempt_issue_counts: Vec<usize>,
    attempt_records: Vec<AttemptRecord>,
    started_at: Instant,
    request_id: String,
    timestamp_unix_ms: u64,
) -> Result<ExecutionResult, EngineError> {
    let (best_output, best_issues) = best_candidate.unwrap_or_default();
    let audit = build_audit(
        request_id,
        timestamp_unix_ms,
        req,
        attempts,
        escalated,
        false,
        models_used.clone(),
        per_attempt_issue_counts,
        attempt_records,
        started_at,
    );

    match req.policy.fail_mode {
        FailMode::Closed => Err(EngineError::MaxRetriesExceeded {
            attempts,
            issues: best_issues,
            audit: Box::new(audit),
        }),
        FailMode::Open => Ok(ExecutionResult {
            output: best_output,
            verified: false,
            attempts,
            escalated,
            models_used,
            final_issues: best_issues,
            audit,
        }),
    }
}

#[allow(clippy::too_many_arguments)]
fn finish_aborted(
    req: &ExecutionRequest,
    reason: String,
    best_candidate: Option<(String, Vec<ValidationIssue>)>,
    attempts: u8,
    escalated: bool,
    models_used: Vec<String>,
    per_attempt_issue_counts: Vec<usize>,
    attempt_records: Vec<AttemptRecord>,
    started_at: Instant,
    request_id: String,
    timestamp_unix_ms: u64,
) -> Result<ExecutionResult, EngineError> {
    let (best_output, best_issues) = best_candidate.unwrap_or_default();
    let audit = build_audit(
        request_id,
        timestamp_unix_ms,
        req,
        attempts,
        escalated,
        false,
        models_used.clone(),
        per_attempt_issue_counts,
        attempt_records,
        started_at,
    );

    match req.policy.fail_mode {
        FailMode::Closed => Err(EngineError::AbortedByDecisionModel {
            reason,
            attempts,
            issues: best_issues,
            audit: Box::new(audit),
        }),
        FailMode::Open => Ok(ExecutionResult {
            output: best_output,
            verified: false,
            attempts,
            escalated,
            models_used,
            final_issues: best_issues,
            audit,
        }),
    }
}

#[allow(clippy::too_many_arguments)]
fn build_audit(
    request_id: String,
    timestamp_unix_ms: u64,
    req: &ExecutionRequest,
    attempts: u8,
    escalated: bool,
    verified: bool,
    models_used: Vec<String>,
    per_attempt_issue_counts: Vec<usize>,
    attempt_records: Vec<AttemptRecord>,
    started_at: Instant,
) -> AuditReceipt {
    AuditReceipt {
        request_id,
        timestamp_unix_ms,
        rigor_level: req.policy.level,
        fail_mode: req.policy.fail_mode,
        attempts,
        escalated,
        verified,
        models_used,
        validators_executed: req.policy.policy.validators.clone(),
        per_attempt_issue_counts,
        attempt_records,
        duration_ms: started_at.elapsed().as_millis() as u64,
    }
}

fn push_unique(vec: &mut Vec<String>, item: String) {
    if !vec.contains(&item) {
        vec.push(item);
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::Mutex;

    use async_trait::async_trait;

    use super::*;
    use crate::config::RigorConfig;
    use crate::directive::{resolve_effective_policy_with_overrides, EffectivePolicy};
    use crate::error::ProviderError;
    use crate::traits::GenerateResponse;
    use crate::types::TokenUsage;

    struct MockLlm {
        gen_queue: Mutex<VecDeque<String>>,
        decide_queue: Mutex<VecDeque<RouterAction>>,
        gen_calls: Mutex<Vec<String>>,
        decide_calls: Mutex<usize>,
    }

    impl MockLlm {
        fn new(gens: Vec<&str>, decides: Vec<RouterAction>) -> Self {
            Self {
                gen_queue: Mutex::new(gens.into_iter().map(str::to_string).collect()),
                decide_queue: Mutex::new(decides.into_iter().collect()),
                gen_calls: Mutex::new(Vec::new()),
                decide_calls: Mutex::new(0),
            }
        }
    }

    #[async_trait]
    impl LlmProvider for MockLlm {
        async fn generate(&self, req: GenerateRequest) -> Result<GenerateResponse, ProviderError> {
            self.gen_calls.lock().unwrap().push(req.model.clone());
            let content = self
                .gen_queue
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| "{}".to_string());
            Ok(GenerateResponse {
                content,
                model_used: req.model,
                usage: Some(TokenUsage::default()),
            })
        }

        async fn decide(&self, _req: DecideRequest) -> Result<RouterAction, ProviderError> {
            *self.decide_calls.lock().unwrap() += 1;
            Ok(self.decide_queue.lock().unwrap().pop_front().unwrap_or(
                RouterAction::RetrySameModel {
                    repair_hint: "fix".to_string(),
                },
            ))
        }
    }

    struct JsonObjectValidator;

    #[async_trait]
    impl ValidatorRunner for JsonObjectValidator {
        async fn validate_for_level(
            &self,
            _policy: &EffectivePolicy,
            ctx: &ValidationContext,
        ) -> Result<(), Vec<ValidationIssue>> {
            match serde_json::from_str::<serde_json::Value>(&ctx.candidate) {
                Ok(v) if v.get("ok") == Some(&serde_json::Value::Bool(true)) => Ok(()),
                Ok(_) => Err(vec![ValidationIssue::new(
                    "schema",
                    Some("/ok".into()),
                    "must be true",
                    false,
                )]),
                Err(e) => Err(vec![ValidationIssue::new(
                    "schema",
                    None,
                    format!("invalid json: {e}"),
                    true,
                )]),
            }
        }
    }

    fn base_req(level: RigorLevel, fail_mode: FailMode) -> ExecutionRequest {
        let cfg = RigorConfig::default();
        let policy =
            resolve_effective_policy_with_overrides(&cfg, Some(level), None, Some(fail_mode), None);
        ExecutionRequest {
            messages: vec![ChatMessage::new(Role::User, "Produce valid JSON")],
            policy,
            credentials: CredentialMap::new(),
            validation_ctx_template: ValidationContext::default(),
            store_error_traces: false,
        }
    }

    #[tokio::test]
    async fn l1_l2_self_healing_passes_on_attempt_2() {
        let llm = Arc::new(MockLlm::new(vec!["not-json", r#"{"ok": true}"#], vec![]));
        let engine = ExecutionEngine::new(llm.clone(), Arc::new(JsonObjectValidator));

        let res = engine
            .run(base_req(RigorLevel::L2, FailMode::Closed))
            .await
            .unwrap();
        assert!(res.verified);
        assert_eq!(res.attempts, 2);
        assert!(!res.escalated);
        assert_eq!(res.output, r#"{"ok": true}"#);
        assert_eq!(*llm.decide_calls.lock().unwrap(), 0);
    }

    #[tokio::test]
    async fn stuck_detection_triggers_decision_model_in_l2() {
        let llm = Arc::new(MockLlm::new(
            vec![r#"{"ok": false}"#, r#"{"ok": false}"#, r#"{"ok": true}"#],
            vec![RouterAction::RetrySameModel {
                repair_hint: "Set ok to true".to_string(),
            }],
        ));
        let engine = ExecutionEngine::new(llm.clone(), Arc::new(JsonObjectValidator));

        let res = engine
            .run(base_req(RigorLevel::L2, FailMode::Closed))
            .await
            .unwrap();
        assert!(res.verified);
        assert_eq!(res.attempts, 3);
        assert_eq!(*llm.decide_calls.lock().unwrap(), 1);
    }

    #[tokio::test]
    async fn l3_escalation_switches_to_escalate_model_and_passes() {
        let llm = Arc::new(MockLlm::new(
            vec![r#"{"ok": false}"#, r#"{"ok": true}"#],
            vec![RouterAction::EscalateModel {
                reason: "generator failed".to_string(),
                repair_hint: "Return ok=true".to_string(),
            }],
        ));
        let engine = ExecutionEngine::new(llm.clone(), Arc::new(JsonObjectValidator));

        let res = engine
            .run(base_req(RigorLevel::L3, FailMode::Closed))
            .await
            .unwrap();
        assert!(res.verified);
        assert!(res.escalated);
        assert_eq!(res.attempts, 2);
        let calls = llm.gen_calls.lock().unwrap();
        assert_eq!(calls[0], "anthropic/claude-sonnet-4-6");
        assert_eq!(calls[1], "anthropic/claude-opus-4-6");
    }

    #[tokio::test]
    async fn l3_abort_respects_fail_mode_closed_and_open() {
        let llm_closed = Arc::new(MockLlm::new(
            vec![r#"{"ok": false}"#],
            vec![RouterAction::Abort {
                reason: "impossible".to_string(),
            }],
        ));
        let engine_closed = ExecutionEngine::new(llm_closed, Arc::new(JsonObjectValidator));
        let err = engine_closed
            .run(base_req(RigorLevel::L3, FailMode::Closed))
            .await
            .unwrap_err();
        assert!(matches!(err, EngineError::AbortedByDecisionModel { .. }));

        let llm_open = Arc::new(MockLlm::new(
            vec![r#"{"ok": false}"#],
            vec![RouterAction::Abort {
                reason: "impossible".to_string(),
            }],
        ));
        let engine_open = ExecutionEngine::new(llm_open, Arc::new(JsonObjectValidator));
        let res = engine_open
            .run(base_req(RigorLevel::L3, FailMode::Open))
            .await
            .unwrap();
        assert!(!res.verified);
        assert_eq!(res.output, r#"{"ok": false}"#);
        assert!(!res.final_issues.is_empty());
    }

    #[tokio::test]
    async fn l4_consensus_filters_invalid_and_judge_picks_among_valid_only() {
        // Sample 0 is invalid, Sample 1 and Sample 2 are valid but different.
        // Judge call (4th generate call) selects index 1 among the 2 valid candidates -> Sample 2.
        let llm = Arc::new(MockLlm::new(
            vec![
                r#"{"ok": false, "v": 0}"#,
                r#"{"ok": true, "v": 1}"#,
                r#"{"ok": true, "v": 2}"#,
                r#"{"selected_index": 1, "rationale": "v=2 is more complete"}"#,
            ],
            vec![],
        ));
        let engine = ExecutionEngine::new(llm.clone(), Arc::new(JsonObjectValidator));

        let res = engine
            .run(base_req(RigorLevel::L4, FailMode::Closed))
            .await
            .unwrap();
        assert!(res.verified);
        assert_eq!(res.output, r#"{"ok": true, "v": 2}"#);
    }

    #[tokio::test]
    async fn off_level_bypasses_validators() {
        let llm = Arc::new(MockLlm::new(vec!["raw-unvalidated-text"], vec![]));
        let engine = ExecutionEngine::new(llm, Arc::new(JsonObjectValidator));

        let res = engine
            .run(base_req(RigorLevel::Off, FailMode::Closed))
            .await
            .unwrap();
        assert!(res.verified);
        assert_eq!(res.attempts, 1);
        assert_eq!(res.output, "raw-unvalidated-text");
    }

    #[tokio::test]
    async fn l4_consensus_skips_judge_when_valid_candidates_are_canonically_identical() {
        let llm = Arc::new(MockLlm::new(
            vec![
                r#"{"ok": true, "a": 1}"#,
                r#"{"a": 1, "ok": true}"#,
                r#"{"ok": false}"#,
            ],
            vec![],
        ));
        let engine = ExecutionEngine::new(llm.clone(), Arc::new(JsonObjectValidator));

        let res = engine
            .run(base_req(RigorLevel::L4, FailMode::Closed))
            .await
            .unwrap();
        assert!(res.verified);
        // Exactly 3 sample calls, 0 judge calls.
        assert_eq!(llm.gen_calls.lock().unwrap().len(), 3);
    }

    #[tokio::test]
    async fn l4_consensus_falls_back_to_repair_when_all_samples_fail() {
        let llm = Arc::new(MockLlm::new(
            vec![
                r#"{"ok": false}"#,
                r#"{"ok": false}"#,
                r#"{"ok": false}"#,
                r#"{"ok": true}"#,
            ],
            vec![RouterAction::RetrySameModel {
                repair_hint: "Set ok=true".to_string(),
            }],
        ));
        let engine = ExecutionEngine::new(llm.clone(), Arc::new(JsonObjectValidator));

        let res = engine
            .run(base_req(RigorLevel::L4, FailMode::Closed))
            .await
            .unwrap();
        assert!(res.verified);
        assert_eq!(res.attempts, 2);
        assert_eq!(res.output, r#"{"ok": true}"#);
    }

    #[tokio::test]
    async fn audit_receipt_omits_secrets_and_error_traces_by_default() {
        let mut req = base_req(RigorLevel::L1, FailMode::Closed);
        req.credentials.insert(
            "anthropic".to_string(),
            crate::SecretString::new("sk-ant-never-serialize-me"),
        );

        let llm = Arc::new(MockLlm::new(vec!["bad", "also-bad"], vec![]));
        let engine = ExecutionEngine::new(llm, Arc::new(JsonObjectValidator));

        let err = engine.run(req).await.unwrap_err();
        let EngineError::MaxRetriesExceeded { audit, .. } = err else {
            panic!("expected MaxRetriesExceeded");
        };
        assert_eq!(audit.attempts, 2);
        assert!(!audit.verified);
        let serialized = serde_json::to_string(&audit).unwrap();
        assert!(!serialized.contains("sk-ant-never-serialize-me"));
        assert!(!serialized.contains("Produce valid JSON"));
        assert!(audit
            .attempt_records
            .iter()
            .all(|r| r.error_traces.is_none()));
    }
}
