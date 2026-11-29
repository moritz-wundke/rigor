use std::sync::Arc;
use std::time::Instant;

use serde::Deserialize;
use serde_json::json;
use tokio::task::JoinSet;

use crate::audit::{AttemptRecord, AuditReceipt};
use crate::engine::{ExecutionRequest, ExecutionResult};
use crate::error::EngineError;
use crate::prompt_repair::{extract_original_prompt, format_issues};
use crate::traits::{GenerateRequest, LlmProvider, ValidatorRunner};
use crate::types::{ChatMessage, Role, TokenUsage, ValidationIssue};

#[derive(Debug, Clone, Deserialize)]
struct ConsensusPick {
    selected_index: usize,
    #[allow(dead_code)]
    rationale: Option<String>,
}

pub(crate) struct ConsensusFallbackSeed {
    pub output: String,
    pub issues: Vec<ValidationIssue>,
    pub models_used: Vec<String>,
    pub attempt_record: AttemptRecord,
}

pub(crate) enum ConsensusOutcome {
    Resolved(ExecutionResult),
    NeedsRepair(ConsensusFallbackSeed),
}

struct SampleResult {
    index: usize,
    output: String,
    model_used: String,
    issues: Vec<ValidationIssue>,
    gate_overhead_us: u64,
    usage: Option<TokenUsage>,
}

/// Executes L4 consensus mode:
/// 1. Generates `N` parallel candidates and runs deterministic validators on each.
/// 2. Returns immediately if 1 valid candidate exists or all valid candidates canonicalize identically.
/// 3. Invokes the judge model when >= 2 valid candidates diverge.
/// 4. Returns the least-broken candidate as a repair seed if 0 candidates pass.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_l4_consensus(
    llm: &Arc<dyn LlmProvider>,
    validators: &Arc<dyn ValidatorRunner>,
    req: &ExecutionRequest,
    initial_messages: &[ChatMessage],
    adaptive_hints_injected: bool,
    started_at: Instant,
    request_id: String,
    timestamp_unix_ms: u64,
) -> Result<ConsensusOutcome, EngineError> {
    let n = req.policy.policy.consensus_samples.unwrap_or(3).max(1);
    let mut join_set: JoinSet<Result<SampleResult, EngineError>> = JoinSet::new();

    for idx in 0..n {
        let llm = Arc::clone(llm);
        let validators = Arc::clone(validators);
        let policy = req.policy.clone();
        let messages = initial_messages.to_vec();
        let credentials = req.credentials.clone();
        let req_temperature = req.effective_temperature();
        let req_max_tokens = req.max_tokens;
        let mut ctx = req.validation_ctx_template.clone();
        if ctx.schema_override.is_none() {
            ctx.schema_override = policy.schema.clone();
        }

        join_set.spawn(async move {
            let gen_resp = llm
                .generate(GenerateRequest {
                    model: policy.models.generator.clone(),
                    messages,
                    temperature: req_temperature,
                    max_tokens: req_max_tokens,
                    schema: policy.schema.clone(),
                    credentials,
                })
                .await?;

            ctx.candidate = gen_resp.content.clone();
            let gate_start = Instant::now();
            let issues = match validators.validate_for_level(&policy, &ctx).await {
                Ok(()) => Vec::new(),
                Err(issues) => issues,
            };
            let gate_overhead_us = gate_start.elapsed().as_micros() as u64;

            Ok(SampleResult {
                index: idx,
                output: gen_resp.content,
                model_used: gen_resp.model_used,
                issues,
                gate_overhead_us,
                usage: gen_resp.usage,
            })
        });
    }

    let mut samples = Vec::with_capacity(n);
    while let Some(joined) = join_set.join_next().await {
        let sample =
            joined.map_err(|e| EngineError::Internal(format!("L4 task panicked: {e}")))??;
        samples.push(sample);
    }
    samples.sort_by_key(|s| s.index);

    let mut models_used = Vec::new();
    let mut total_gate_overhead_us: u64 = 0;
    let mut total_input_tokens: u64 = 0;
    let mut total_output_tokens: u64 = 0;
    for s in &samples {
        if !models_used.contains(&s.model_used) {
            models_used.push(s.model_used.clone());
        }
        total_gate_overhead_us = total_gate_overhead_us.saturating_add(s.gate_overhead_us);
        if let Some(u) = s.usage {
            total_input_tokens = total_input_tokens.saturating_add(u.input_tokens);
            total_output_tokens = total_output_tokens.saturating_add(u.output_tokens);
        }
    }

    let valid: Vec<&SampleResult> = samples.iter().filter(|s| s.issues.is_empty()).collect();

    if valid.is_empty() {
        let best = samples
            .into_iter()
            .min_by_key(|s| s.issues.len())
            .ok_or_else(|| EngineError::Internal("L4 produced zero samples".to_string()))?;

        let issue_count = best.issues.len();
        let error_traces = if req.store_error_traces {
            Some(format_issues(&best.issues))
        } else {
            None
        };
        let attempt_record = AttemptRecord {
            attempt: 0,
            model: best.model_used,
            escalated: false,
            issue_count,
            decision_action: Some("l4_consensus_seed".to_string()),
            duration_ms: started_at.elapsed().as_millis() as u64,
            gate_overhead_us: total_gate_overhead_us,
            usage: (total_input_tokens > 0 || total_output_tokens > 0).then_some(TokenUsage {
                input_tokens: total_input_tokens,
                output_tokens: total_output_tokens,
                total_tokens: total_input_tokens.saturating_add(total_output_tokens),
            }),
            error_traces,
        };

        return Ok(ConsensusOutcome::NeedsRepair(ConsensusFallbackSeed {
            output: best.output,
            issues: best.issues,
            models_used,
            attempt_record,
        }));
    }

    let selected_output = if valid.len() == 1 {
        valid[0].output.clone()
    } else {
        let canonical_first = canonicalize_candidate(&valid[0].output);
        let all_identical = valid
            .iter()
            .skip(1)
            .all(|s| canonicalize_candidate(&s.output) == canonical_first);

        if all_identical {
            valid[0].output.clone()
        } else {
            let judge_model = req
                .policy
                .models
                .judge
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(&req.policy.models.decision);
            let (picked_idx, judge_usage) = invoke_judge(llm, req, judge_model, &valid).await?;
            if let Some(u) = judge_usage {
                total_input_tokens = total_input_tokens.saturating_add(u.input_tokens);
                total_output_tokens = total_output_tokens.saturating_add(u.output_tokens);
            }
            if !models_used.contains(&judge_model.to_string()) {
                models_used.push(judge_model.to_string());
            }
            valid[picked_idx].output.clone()
        }
    };

    let duration_ms = started_at.elapsed().as_millis() as u64;
    let attempt_record = AttemptRecord {
        attempt: 0,
        model: req.policy.models.generator.clone(),
        escalated: false,
        issue_count: 0,
        decision_action: Some("l4_consensus_pass".to_string()),
        duration_ms,
        gate_overhead_us: total_gate_overhead_us,
        usage: (total_input_tokens > 0 || total_output_tokens > 0).then_some(TokenUsage {
            input_tokens: total_input_tokens,
            output_tokens: total_output_tokens,
            total_tokens: total_input_tokens.saturating_add(total_output_tokens),
        }),
        error_traces: None,
    };

    let audit = AuditReceipt {
        request_id,
        timestamp_unix_ms,
        rigor_level: req.policy.level,
        fail_mode: req.policy.fail_mode,
        attempts: 1,
        escalated: false,
        verified: true,
        models_used: models_used.clone(),
        validators_executed: req.policy.policy.validators.clone(),
        per_attempt_issue_counts: vec![0],
        attempt_records: vec![attempt_record],
        duration_ms,
        total_gate_overhead_us,
        total_input_tokens,
        total_output_tokens,
        adaptive_hints_injected,
    };

    Ok(ConsensusOutcome::Resolved(ExecutionResult {
        output: selected_output,
        verified: true,
        attempts: 1,
        escalated: false,
        models_used,
        final_issues: Vec::new(),
        audit,
    }))
}

async fn invoke_judge(
    llm: &Arc<dyn LlmProvider>,
    req: &ExecutionRequest,
    judge_model: &str,
    valid: &[&SampleResult],
) -> Result<(usize, Option<TokenUsage>), EngineError> {
    let original_prompt = extract_original_prompt(&req.messages);
    let mut candidates_section = String::new();
    for (idx, sample) in valid.iter().enumerate() {
        candidates_section.push_str(&format!("--- Candidate {idx} ---\n{}\n\n", sample.output));
    }

    let prompt = format!(
        "Original user request:\n{original_prompt}\n\n\
         All {count} candidates below passed deterministic validation, but their outputs differ.\n\
         Select the single most accurate and complete candidate index (0..={max_idx}).\n\n\
         {candidates_section}",
        count = valid.len(),
        max_idx = valid.len() - 1,
    );

    let resp = llm
        .generate(GenerateRequest {
            model: judge_model.to_string(),
            messages: vec![
                ChatMessage::new(
                    Role::System,
                    "You are an impartial rubric judge. Output ONLY valid JSON matching the schema.",
                ),
                ChatMessage::new(Role::User, prompt),
            ],
            temperature: Some(0.0),
            max_tokens: Some(256),
            schema: Some(consensus_pick_schema(valid.len() - 1)),
            credentials: req.credentials.clone(),
        })
        .await?;

    let trimmed = strip_json_fence(&resp.content);
    let picked = match serde_json::from_str::<ConsensusPick>(trimmed) {
        Ok(pick) if pick.selected_index < valid.len() => pick.selected_index,
        Ok(pick) => {
            tracing::warn!(
                selected_index = pick.selected_index,
                valid_count = valid.len(),
                "judge returned out-of-range index; defaulting to candidate 0"
            );
            0
        }
        Err(err) => {
            tracing::warn!(
                error = %err,
                "judge returned malformed JSON; defaulting to candidate 0"
            );
            0
        }
    };
    Ok((picked, resp.usage))
}

/// Canonicalizes JSON values (sorted object keys, normalized whitespace) or trims plain text.
pub fn canonicalize_candidate(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) {
        if let Ok(canonical) = serde_json::to_string(&val) {
            return canonical;
        }
    }
    trimmed.to_string()
}

fn consensus_pick_schema(max_index: usize) -> serde_json::Value {
    json!({
        "type": "object",
        "required": ["selected_index", "rationale"],
        "properties": {
            "selected_index": {
                "type": "integer",
                "minimum": 0,
                "maximum": max_index
            },
            "rationale": { "type": "string" }
        },
        "additionalProperties": false
    })
}

fn strip_json_fence(raw: &str) -> &str {
    let t = raw.trim();
    if let Some(rest) = t.strip_prefix("```json") {
        if let Some(inner) = rest.strip_suffix("```") {
            return inner.trim();
        }
    } else if let Some(rest) = t.strip_prefix("```") {
        if let Some(inner) = rest.strip_suffix("```") {
            return inner.trim();
        }
    }
    t
}
