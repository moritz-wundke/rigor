use std::fs::{self, OpenOptions};
use std::io::{IsTerminal, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use anyhow::{bail, Context, Result};
use rigor_core::{
    parse_prompt_directive, resolve_effective_policy_with_overrides, AuditReceipt, ChatMessage,
    CredentialMap, EngineError, ExecutionEngine, ExecutionRequest, RigorConfig, RigorLevel, Role,
    TelemetrySink, ValidationContext,
};
use rigor_providers::MultiProviderRouter;
use rigor_validators::ValidatorRegistry;

use crate::cli::{config_base_dir, load_schema_file, open_telemetry_store, RunArgs};

/// Executes `rigor run <PROMPT>` end-to-end through `ExecutionEngine`.
pub async fn execute(
    args: &RunArgs,
    config_path: Option<&Path>,
    db_path: Option<&Path>,
    level_override: Option<RigorLevel>,
) -> Result<ExitCode> {
    let target_path = validate_target_path(args.target_path.as_deref())?;
    let raw_prompt = load_prompt(args)?;
    let (prompt_directive, cleaned_prompt) = parse_prompt_directive(&raw_prompt);

    let cfg = RigorConfig::load(config_path)?;
    let schema_override = args.schema.as_deref().map(load_schema_file).transpose()?;

    let policy = resolve_effective_policy_with_overrides(
        &cfg,
        level_override,
        prompt_directive,
        args.fail_mode,
        schema_override,
    );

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
        file_path: target_path,
        workspace_root: cwd.clone(),
        ..Default::default()
    };
    val_ctx.schema_override = policy.schema.clone();

    let mut messages = Vec::new();
    if let Some(sys) = args
        .system
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        messages.push(ChatMessage::new(Role::System, sys));
    }
    messages.push(ChatMessage::new(Role::User, cleaned_prompt));

    let req = ExecutionRequest {
        messages,
        policy: policy.clone(),
        credentials: CredentialMap::new(),
        validation_ctx_template: val_ctx,
        max_tokens: None,
        temperature: None,
        store_error_traces: false,
    };

    match engine.run(req).await {
        Ok(res) => {
            persist_audit_receipt(&cfg, cwd.as_deref(), &res.audit);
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
            if let EngineError::MaxRetriesExceeded { audit, issues, .. }
            | EngineError::AbortedByDecisionModel { audit, issues, .. } = &err
            {
                persist_audit_receipt(&cfg, cwd.as_deref(), audit);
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

fn validate_target_path(raw: Option<&Path>) -> Result<Option<PathBuf>> {
    let Some(path) = raw else {
        return Ok(None);
    };
    let trimmed = path.to_string_lossy().trim().to_string();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let clean = PathBuf::from(&trimmed);
    if clean.is_absolute()
        || clean.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        bail!("--target-path must be a relative workspace path without `..` traversal");
    }
    Ok(Some(clean))
}

fn persist_audit_receipt(cfg: &RigorConfig, cwd: Option<&Path>, receipt: &AuditReceipt) {
    let Some(ref raw_path) = cfg.default.audit_log_path else {
        return;
    };
    let path = if raw_path.is_relative() {
        cwd.map(|root| root.join(raw_path))
            .unwrap_or_else(|| raw_path.clone())
    } else {
        raw_path.clone()
    };
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        if let Err(err) = fs::create_dir_all(parent) {
            tracing::error!(path = %path.display(), error = %err, "failed to create audit log directory");
            return;
        }
    }
    let line = match serde_json::to_string(receipt) {
        Ok(line) => line,
        Err(err) => {
            tracing::error!(error = %err, "failed to serialize audit receipt");
            return;
        }
    };
    match OpenOptions::new().create(true).append(true).open(&path) {
        Ok(mut file) => {
            if let Err(err) = writeln!(file, "{line}") {
                tracing::error!(path = %path.display(), error = %err, "failed to write audit receipt");
            }
        }
        Err(err) => {
            tracing::error!(path = %path.display(), error = %err, "failed to open audit log file");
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
    if args.stdin || !std::io::stdin().is_terminal() {
        let mut buf = String::new();
        std::io::stdin()
            .read_to_string(&mut buf)
            .context("failed to read prompt from stdin")?;
        if !buf.trim().is_empty() {
            return Ok(buf);
        }
    }
    bail!("provide a prompt argument, `--prompt-file <PATH>`, `--stdin`, or pipe a prompt on stdin")
}
