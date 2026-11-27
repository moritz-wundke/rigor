use std::fs;
use std::io::{IsTerminal, Read};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use anyhow::{bail, Context, Result};
use rigor_core::{
    build_gate_events, normalize_path_pattern, resolve_effective_policy, EffectivePolicy,
    RigorConfig, RigorLevel, ValidationContext, ValidationIssue,
};
use rigor_validators::{extract::language_from_context, ValidatorRegistry};
use serde_json::json;

use crate::cli::{config_base_dir, format_issue, open_telemetry_store, ValidateArgs};

struct TargetPayload {
    file_path: Option<PathBuf>,
    candidate: String,
}

/// Executes `rigor validate` / `rigor check` and returns the explicit process `ExitCode`.
pub async fn execute(
    args: &ValidateArgs,
    config_path: Option<&Path>,
    db_path: Option<&Path>,
    level_override: Option<RigorLevel>,
) -> Result<ExitCode> {
    let payloads = load_payloads(args)?;
    let cfg = RigorConfig::load(config_path)?;
    let mut policy = resolve_effective_policy(&cfg, level_override, None);

    let schema_override = if let Some(schema_path) = &args.schema {
        let raw = fs::read_to_string(schema_path)
            .with_context(|| format!("failed to read schema `{}`", schema_path.display()))?;
        let val: serde_json::Value = serde_json::from_str(&raw)
            .with_context(|| format!("invalid JSON in schema `{}`", schema_path.display()))?;
        policy.schema = Some(val.clone());
        Some(val)
    } else {
        None
    };

    let cwd = std::env::current_dir().ok();
    let registry = ValidatorRegistry::from_config_with_base(&cfg, config_base_dir(config_path))?;
    let telemetry = if !args.no_telemetry && policy.level != RigorLevel::Off {
        open_telemetry_store(&cfg, db_path, cwd.as_deref())
            .ok()
            .flatten()
    } else {
        None
    };

    let started = Instant::now();
    let multi_target = payloads.len() > 1;
    let mut all_issues: Vec<ValidationIssue> = Vec::new();
    let mut file_reports: Vec<serde_json::Value> = Vec::new();
    let mut failed_files = 0usize;

    for payload in payloads {
        let ctx = ValidationContext {
            candidate: payload.candidate,
            language: args.lang.clone(),
            file_path: payload.file_path.clone(),
            workspace_root: cwd.clone(),
            schema_override: schema_override.clone(),
            content_type: None,
        };

        let result = registry.validate_for_level(&policy, &ctx).await;

        if let Some(ref store) = telemetry {
            record_validate_telemetry(
                store,
                &cfg,
                &policy,
                &ctx,
                cwd.as_deref(),
                result.as_ref().err().map(Vec::as_slice).unwrap_or(&[]),
            );
        }

        let label = payload
            .file_path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "<stdin>".to_string());

        match result {
            Ok(()) => {
                if multi_target {
                    file_reports.push(json!({
                        "file": label,
                        "passed": true,
                        "issues": [],
                    }));
                }
            }
            Err(issues) => {
                failed_files += 1;
                if multi_target {
                    file_reports.push(json!({
                        "file": label,
                        "passed": false,
                        "issues": issues,
                    }));
                }
                all_issues.extend(issues);
            }
        }
    }

    let elapsed_us = started.elapsed().as_micros();
    let total_files = if multi_target { file_reports.len() } else { 1 };

    if all_issues.is_empty() {
        if args.json {
            let mut out = json!({
                "passed": true,
                "level": policy.level.as_str(),
                "elapsed_us": elapsed_us,
                "issues": [],
            });
            if multi_target {
                out["files"] = json!(file_reports);
            }
            println!("{}", serde_json::to_string_pretty(&out)?);
        } else if multi_target {
            eprintln!(
                "[RIGOR {}] ✓ Verified {total_files} file(s) ({elapsed_us}µs)",
                policy.level
            );
        } else {
            eprintln!("[RIGOR {}] ✓ Verified ({elapsed_us}µs)", policy.level);
        }
        Ok(ExitCode::SUCCESS)
    } else {
        if args.json {
            let mut out = json!({
                "passed": false,
                "level": policy.level.as_str(),
                "elapsed_us": elapsed_us,
                "issues": all_issues,
            });
            if multi_target {
                out["files"] = json!(file_reports);
            }
            println!("{}", serde_json::to_string_pretty(&out)?);
        } else {
            if multi_target {
                eprintln!(
                    "[RIGOR {}] ✗ Failed {failed_files}/{total_files} file(s) ({} issue(s), {elapsed_us}µs):",
                    policy.level,
                    all_issues.len()
                );
            } else {
                eprintln!(
                    "[RIGOR {}] ✗ Failed ({} issue(s), {elapsed_us}µs):",
                    policy.level,
                    all_issues.len()
                );
            }
            for issue in &all_issues {
                eprintln!("  - {}", format_issue(issue));
            }
        }
        let code = if args.hook_style { 2 } else { 1 };
        Ok(ExitCode::from(code))
    }
}

fn record_validate_telemetry(
    store: &rigor_telemetry::TelemetryStore,
    cfg: &RigorConfig,
    policy: &EffectivePolicy,
    ctx: &ValidationContext,
    cwd: Option<&Path>,
    issues: &[ValidationIssue],
) {
    let rel_or_raw = ctx
        .file_path
        .as_deref()
        .and_then(|p| cwd.and_then(|root| p.strip_prefix(root).ok()).or(Some(p)))
        .and_then(|p| p.to_str());
    let path_pattern = normalize_path_pattern(rel_or_raw);

    let is_non_json = language_from_context(ctx).is_some_and(|lang| lang != "json");
    let effective_validators: Vec<String> = policy
        .policy
        .validators
        .iter()
        .filter(|name| {
            if is_non_json {
                if name.as_str() == "rhai" {
                    return false;
                }
                if name.as_str() == "schema" && ctx.schema_override.is_none() {
                    return false;
                }
            }
            true
        })
        .cloned()
        .collect();

    let events = build_gate_events(
        None,
        &cfg.models.generator,
        &path_pattern,
        &effective_validators,
        issues,
        0,
    );
    let _ = store.record_gate_events(&events);
}

fn load_payloads(args: &ValidateArgs) -> Result<Vec<TargetPayload>> {
    let file_paths: Vec<PathBuf> = if let Some(ref f) = args.file {
        vec![f.clone()]
    } else if !args.targets.is_empty() {
        args.targets.clone()
    } else {
        Vec::new()
    };

    if !file_paths.is_empty() {
        let mut payloads = Vec::with_capacity(file_paths.len());
        for path in file_paths {
            let candidate = fs::read_to_string(&path)
                .with_context(|| format!("failed to read `{}`", path.display()))?;
            payloads.push(TargetPayload {
                file_path: Some(path),
                candidate,
            });
        }
        return Ok(payloads);
    }

    if args.stdin || !std::io::stdin().is_terminal() {
        let mut buf = String::new();
        std::io::stdin()
            .read_to_string(&mut buf)
            .context("failed to read candidate from stdin")?;
        return Ok(vec![TargetPayload {
            file_path: None,
            candidate: buf,
        }]);
    }

    bail!("specify file path(s) (`rigor validate <PATH>...`), `--file <PATH>`, `--stdin`, or pipe input on stdin")
}
