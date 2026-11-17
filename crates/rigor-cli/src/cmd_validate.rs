use std::fs;
use std::io::Read;
use std::process::ExitCode;
use std::time::Instant;

use anyhow::{bail, Context, Result};
use rigor_core::{resolve_effective_policy, RigorConfig, RigorLevel, ValidationContext};
use rigor_validators::ValidatorRegistry;
use serde_json::json;

use crate::cli::{config_base_dir, ValidateArgs};

/// Executes `rigor validate` / `rigor check` and returns the explicit process `ExitCode`.
pub async fn execute(
    args: &ValidateArgs,
    config_path: Option<&std::path::Path>,
    level_override: Option<RigorLevel>,
) -> Result<ExitCode> {
    let candidate = read_candidate(args)?;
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
    let ctx = ValidationContext {
        candidate,
        language: args.lang.clone(),
        file_path: args.file.clone(),
        workspace_root: cwd,
        schema_override,
        content_type: None,
    };

    let registry = ValidatorRegistry::from_config_with_base(&cfg, config_base_dir(config_path))?;
    let started = Instant::now();
    let result = registry.validate_for_level(&policy, &ctx).await;
    let elapsed_us = started.elapsed().as_micros();

    match result {
        Ok(()) => {
            if args.json {
                let out = json!({
                    "passed": true,
                    "level": policy.level.as_str(),
                    "elapsed_us": elapsed_us,
                    "issues": [],
                });
                println!("{}", serde_json::to_string_pretty(&out)?);
            } else {
                eprintln!("[RIGOR {}] ✓ Verified ({elapsed_us}µs)", policy.level);
            }
            Ok(ExitCode::SUCCESS)
        }
        Err(issues) => {
            if args.json {
                let out = json!({
                    "passed": false,
                    "level": policy.level.as_str(),
                    "elapsed_us": elapsed_us,
                    "issues": issues,
                });
                println!("{}", serde_json::to_string_pretty(&out)?);
            } else {
                eprintln!(
                    "[RIGOR {}] ✗ Failed ({} issue(s), {elapsed_us}µs):",
                    policy.level,
                    issues.len()
                );
                for issue in &issues {
                    match &issue.path {
                        Some(p) => {
                            eprintln!("  - [{}] {p}: {}", issue.validator, issue.message);
                        }
                        None => {
                            eprintln!("  - [{}]: {}", issue.validator, issue.message);
                        }
                    }
                }
            }
            let code = if args.hook_style { 2 } else { 1 };
            Ok(ExitCode::from(code))
        }
    }
}

fn read_candidate(args: &ValidateArgs) -> Result<String> {
    if let Some(path) = &args.file {
        return fs::read_to_string(path)
            .with_context(|| format!("failed to read `{}`", path.display()));
    }
    if args.stdin {
        let mut buf = String::new();
        std::io::stdin()
            .read_to_string(&mut buf)
            .context("failed to read candidate from stdin")?;
        return Ok(buf);
    }
    bail!("specify either `--file <PATH>` or `--stdin`")
}
