use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use anyhow::{bail, Context, Result};
use rigor_core::{
    resolve_effective_policy, EffectivePolicy, RigorConfig, RigorLevel, ValidationContext,
    ValidationIssue,
};
use rigor_validators::{extract::language_from_context, ValidatorRegistry};
use serde_json::json;

use crate::cli::{config_base_dir, ValidateArgs};

const SKIPPED_DIRS: &[&str] = &[
    ".git",
    ".rigor",
    "target",
    "node_modules",
    "dist",
    "build",
    "Library",
    "Temp",
    "Obj",
    "obj",
    "__pycache__",
    ".venv",
];

const SUPPORTED_EXTENSIONS: &[&str] = &[
    "rs", "py", "ts", "tsx", "cs", "sql", "json", "jsonc", "asmdef",
];

struct TargetPayload {
    file_path: Option<PathBuf>,
    candidate: String,
}

struct LoadedTargets {
    payloads: Vec<TargetPayload>,
    expanded_dir: bool,
}

/// Executes `rigor validate` / `rigor check` across files, directories, or stdin
/// and returns the explicit process `ExitCode`.
pub async fn execute(
    args: &ValidateArgs,
    config_path: Option<&Path>,
    level_override: Option<RigorLevel>,
) -> Result<ExitCode> {
    let cfg = RigorConfig::load(config_path)?;
    let mut policy = resolve_effective_policy(&cfg, level_override, None);

    if policy.level == RigorLevel::Off {
        if args.json {
            let out = json!({
                "passed": true,
                "level": policy.level.as_str(),
                "elapsed_us": 0,
                "issues": [],
            });
            println!("{}", serde_json::to_string_pretty(&out)?);
        } else {
            eprintln!("[RIGOR {}] ✓ Verified (0µs)", policy.level);
        }
        return Ok(ExitCode::SUCCESS);
    }

    let targets = load_payloads(args)?;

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

    let started = Instant::now();
    let multi_mode = targets.expanded_dir || targets.payloads.len() > 1;
    let mut all_issues: Vec<ValidationIssue> = Vec::new();
    let mut labeled_issues: Vec<(String, ValidationIssue)> = Vec::new();
    let mut file_reports: Vec<serde_json::Value> = Vec::new();
    let mut failed_files = 0usize;

    for (idx, payload) in targets.payloads.into_iter().enumerate() {
        let ctx = ValidationContext {
            candidate: payload.candidate,
            language: args.lang.clone(),
            file_path: payload.file_path.clone(),
            workspace_root: cwd.clone(),
            schema_override: schema_override.clone(),
            content_type: None,
        };

        let effective_policy = scope_policy_for_target(&policy, &ctx, idx > 0);
        let result = registry.validate_for_level(&effective_policy, &ctx).await;

        let label = payload
            .file_path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "<stdin>".to_string());

        let (file_passed, issues) = match result {
            Ok(()) => (true, Vec::new()),
            Err(issues) => {
                failed_files += 1;
                (false, issues)
            }
        };

        if multi_mode {
            file_reports.push(json!({
                "file": label,
                "passed": file_passed,
                "issues": issues,
            }));
        }
        for issue in issues {
            labeled_issues.push((label.clone(), issue.clone()));
            all_issues.push(issue);
        }
    }

    let elapsed_us = started.elapsed().as_micros();
    let total_files = if multi_mode { file_reports.len() } else { 1 };
    let passed = all_issues.is_empty();

    if args.json {
        let mut out = json!({
            "passed": passed,
            "level": policy.level.as_str(),
            "elapsed_us": elapsed_us,
            "issues": all_issues,
        });
        if multi_mode {
            out["files"] = json!(file_reports);
        }
        println!("{}", serde_json::to_string_pretty(&out)?);
    } else if passed {
        if multi_mode {
            eprintln!(
                "[RIGOR {}] ✓ Verified {total_files} file(s) ({elapsed_us}µs)",
                policy.level
            );
        } else {
            eprintln!("[RIGOR {}] ✓ Verified ({elapsed_us}µs)", policy.level);
        }
    } else {
        if multi_mode {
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
        for (file_label, issue) in &labeled_issues {
            match &issue.path {
                Some(p) if multi_mode && !p.contains(file_label.as_str()) => {
                    eprintln!(
                        "  - [{}] {file_label} ({p}): {}",
                        issue.validator, issue.message
                    );
                }
                Some(p) => {
                    eprintln!("  - [{}] {p}: {}", issue.validator, issue.message);
                }
                None if multi_mode => {
                    eprintln!("  - [{}] {file_label}: {}", issue.validator, issue.message);
                }
                None => {
                    eprintln!("  - [{}]: {}", issue.validator, issue.message);
                }
            }
        }
    }

    if passed {
        Ok(ExitCode::SUCCESS)
    } else {
        let code = if args.hook_style { 2 } else { 1 };
        Ok(ExitCode::from(code))
    }
}

fn scope_policy_for_target(
    policy: &EffectivePolicy,
    ctx: &ValidationContext,
    skip_workspace_validators: bool,
) -> EffectivePolicy {
    let mut scoped = policy.clone();
    let lang = language_from_context(ctx);
    let is_asmdef = lang.as_deref() == Some("asmdef");
    let is_non_json = lang
        .as_deref()
        .is_some_and(|l| !matches!(l, "json" | "asmdef"));

    scoped.policy.validators.retain(|name| {
        if skip_workspace_validators {
            if name == "command" {
                return false;
            }
            if name == "unity-asmdef" && !is_asmdef {
                return false;
            }
        }
        if is_non_json {
            if name == "rhai" {
                return false;
            }
            if name == "schema" && ctx.schema_override.is_none() {
                return false;
            }
        }
        true
    });
    scoped
}

fn load_payloads(args: &ValidateArgs) -> Result<LoadedTargets> {
    let raw_targets: Vec<PathBuf> = if let Some(ref p) = args.file {
        vec![p.clone()]
    } else if !args.targets.is_empty() {
        args.targets.clone()
    } else {
        Vec::new()
    };

    if !raw_targets.is_empty() {
        let mut expanded_dir = false;
        let mut files = Vec::new();
        for target in raw_targets {
            if target.is_dir() {
                expanded_dir = true;
                collect_directory_files(&target, &mut files)?;
            } else {
                files.push(target);
            }
        }
        files.sort();
        files.dedup();
        if files.is_empty() {
            bail!("no verifiable source files found in target directory");
        }

        let mut payloads = Vec::with_capacity(files.len());
        for path in files {
            let candidate = fs::read_to_string(&path)
                .with_context(|| format!("failed to read `{}`", path.display()))?;
            payloads.push(TargetPayload {
                file_path: Some(path),
                candidate,
            });
        }
        return Ok(LoadedTargets {
            payloads,
            expanded_dir,
        });
    }

    if args.stdin {
        let mut buf = String::new();
        std::io::stdin()
            .read_to_string(&mut buf)
            .context("failed to read candidate from stdin")?;
        return Ok(LoadedTargets {
            payloads: vec![TargetPayload {
                file_path: None,
                candidate: buf,
            }],
            expanded_dir: false,
        });
    }

    bail!("specify file/directory path(s), `--file <PATH>`, or `--stdin`")
}

fn collect_directory_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    let entries = fs::read_dir(dir)
        .with_context(|| format!("failed to read directory `{}`", dir.display()))?;
    for entry in entries {
        let entry = entry?;
        let file_type = entry.file_type()?;
        if file_type.is_symlink() {
            continue;
        }
        let path = entry.path();
        let file_name = entry.file_name();
        let name = file_name.to_string_lossy();
        if file_type.is_dir() {
            if SKIPPED_DIRS.iter().any(|skip| *skip == name) {
                continue;
            }
            collect_directory_files(&path, out)?;
        } else if file_type.is_file() && is_supported_source_file(&path) {
            out.push(path);
        }
    }
    Ok(())
}

fn is_supported_source_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|ext| ext.to_ascii_lowercase())
        .is_some_and(|ext| SUPPORTED_EXTENSIONS.iter().any(|s| *s == ext))
}
