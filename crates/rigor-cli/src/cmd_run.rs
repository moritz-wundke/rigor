use std::fs;
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;

use anyhow::{bail, Context, Result};
use rigor_core::{
    parse_prompt_directive, resolve_effective_policy, ChatMessage, CredentialMap, EngineError,
    ExecutionEngine, ExecutionRequest, RigorConfig, RigorLevel, Role, TelemetrySink,
    ValidationContext,
};
use rigor_providers::MultiProviderRouter;
use rigor_validators::ValidatorRegistry;

use crate::cli::{config_base_dir, open_telemetry_store, RunArgs};

/// Executes `rigor run <PROMPT>` end-to-end through `ExecutionEngine`.
pub async fn execute(
    args: &RunArgs,
    config_path: Option<&Path>,
    db_path: Option<&Path>,
    level_override: Option<RigorLevel>,
) -> Result<ExitCode> {
    let raw_prompt = load_prompt(args)?;
    let (prompt_directive, cleaned_prompt) = parse_prompt_directive(&raw_prompt);

    let cfg = RigorConfig::load(config_path)?;
    let policy = resolve_effective_policy(&cfg, level_override, prompt_directive);

    let cwd = std::env::current_dir().ok();
    let validators = Arc::new(ValidatorRegistry::from_config_with_base(
        &cfg,
        config_base_dir(config_path),
    )?);
    let llm = Arc::new(MultiProviderRouter::new(cfg.clone())?);
    let mut engine = ExecutionEngine::new(llm, validators);
    if let Some(store) = open_telemetry_store(&cfg, db_path, cwd.as_deref())? {
        let sink: Arc<dyn TelemetrySink> = store;
        engine = engine.with_telemetry(sink, cfg.telemetry.capture_repair_pairs);
    }

    let mut val_ctx = ValidationContext {
        workspace_root: cwd,
        ..Default::default()
    };
    val_ctx.schema_override = policy.schema.clone();

    let req = ExecutionRequest {
        messages: vec![ChatMessage::new(Role::User, cleaned_prompt)],
        policy: policy.clone(),
        credentials: CredentialMap::new(),
        validation_ctx_template: val_ctx,
        max_tokens: None,
        temperature: None,
        store_error_traces: false,
    };

    match engine.run(req).await {
        Ok(res) => {
            println!("{}", res.output);
            if args.audit {
                eprintln!(
                    "[RIGOR {}] verified={} attempts={} escalated={} duration={}ms gate_us={} tokens={}/{} adaptive_hints={} models={:?}",
                    policy.level,
                    res.verified,
                    res.attempts,
                    res.escalated,
                    res.audit.duration_ms,
                    res.audit.total_gate_overhead_us,
                    res.audit.total_input_tokens,
                    res.audit.total_output_tokens,
                    res.audit.adaptive_hints_injected,
                    res.models_used
                );
                if !res.final_issues.is_empty() {
                    for issue in &res.final_issues {
                        eprintln!("  - [{}]: {}", issue.validator, issue.message);
                    }
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        Err(err) => {
            eprintln!("[RIGOR {}] ✗ {err}", policy.level);
            if let EngineError::MaxRetriesExceeded { issues, .. }
            | EngineError::AbortedByDecisionModel { issues, .. } = &err
            {
                for issue in issues {
                    match &issue.path {
                        Some(p) => eprintln!("  - [{}] {p}: {}", issue.validator, issue.message),
                        None => eprintln!("  - [{}]: {}", issue.validator, issue.message),
                    }
                }
            }
            Ok(ExitCode::from(1))
        }
    }
}

fn load_prompt(args: &RunArgs) -> Result<String> {
    if let Some(p) = &args.prompt {
        return Ok(p.clone());
    }
    if let Some(path) = &args.prompt_file {
        return fs::read_to_string(path)
            .with_context(|| format!("failed to read prompt file `{}`", path.display()));
    }
    bail!("provide a prompt argument or `--prompt-file <PATH>`")
}
