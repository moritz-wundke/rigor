use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::Result;
use rigor_core::{ProviderFlavor, RigorConfig};
use rigor_validators::ValidatorRegistry;
use serde::Serialize;

use crate::cli::{config_base_dir, DoctorArgs};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum CheckStatus {
    Ok,
    Warn,
    Error,
}

impl CheckStatus {
    fn icon(self) -> &'static str {
        match self {
            Self::Ok => "✓",
            Self::Warn => "!",
            Self::Error => "✗",
        }
    }
}

#[derive(Debug, Serialize)]
struct CheckItem {
    name: String,
    status: CheckStatus,
    message: String,
}

/// Executes `rigor doctor`, verifying binary PATH availability, config, compiled
/// validators (JSON Schema, Rhai, Wasm, level policies), command binaries,
/// provider credentials, and installed agent hooks.
pub fn execute(args: &DoctorArgs, config_path: Option<&Path>) -> Result<ExitCode> {
    let cwd = std::env::current_dir()?;
    let mut checks: Vec<CheckItem> = Vec::new();

    // 1. Check `rigor` binary availability on PATH (needed by agent hooks & MCP configs)
    if binary_exists_on_path("rigor") {
        checks.push(CheckItem {
            name: "binary".to_string(),
            status: CheckStatus::Ok,
            message: "`rigor` found on PATH".to_string(),
        });
    } else {
        checks.push(CheckItem {
            name: "binary".to_string(),
            status: CheckStatus::Warn,
            message: "`rigor` not found on PATH (agent hooks & MCP require it; run `make install` or `cargo install --path crates/rigor-cli`)".to_string(),
        });
    }

    // 2. Check rigor.toml loading & validity
    let effective_cfg_path = config_path.map(Path::to_path_buf).or_else(|| {
        let local = cwd.join("rigor.toml");
        local.exists().then_some(local)
    });

    let loaded_cfg = match RigorConfig::load(config_path) {
        Ok(cfg) => {
            if let Some(ref p) = effective_cfg_path {
                checks.push(CheckItem {
                    name: "config".to_string(),
                    status: CheckStatus::Ok,
                    message: format!(
                        "Loaded `{}` (default level: {}, fail_mode: {})",
                        display_clean_path(p),
                        cfg.default.level,
                        cfg.default.fail_mode
                    ),
                });
            } else {
                checks.push(CheckItem {
                    name: "config".to_string(),
                    status: CheckStatus::Warn,
                    message: "No `./rigor.toml` found; using built-in defaults (run `rigor init` to scaffold)".to_string(),
                });
            }
            Some(cfg)
        }
        Err(err) => {
            checks.push(CheckItem {
                name: "config".to_string(),
                status: CheckStatus::Error,
                message: format!("Invalid configuration: {err}"),
            });
            None
        }
    };

    if let Some(ref cfg) = loaded_cfg {
        let base_dir = config_base_dir(effective_cfg_path.as_deref()).unwrap_or(&cwd);

        // 3. Compile full ValidatorRegistry (validates JSON Schema spec, Rhai scripts, Wasm packs)
        //    and verify every validator name referenced in [levels.L1..L4] is known.
        match ValidatorRegistry::from_config_with_base(cfg, Some(base_dir)) {
            Ok(registry) => {
                if let Some(ref schema_path) = cfg.validators.schema.path {
                    let resolved = resolve_clean_path(base_dir, schema_path);
                    checks.push(CheckItem {
                        name: "schema".to_string(),
                        status: CheckStatus::Ok,
                        message: format!("Compiled JSON Schema `{}`", resolved.display()),
                    });
                }

                let unknown = registry.unknown_level_validators(cfg);
                if unknown.is_empty() {
                    checks.push(CheckItem {
                        name: "validators".to_string(),
                        status: CheckStatus::Ok,
                        message:
                            "All configured validators, schemas, scripts & packs compiled cleanly"
                                .to_string(),
                    });
                } else {
                    let summary = unknown
                        .iter()
                        .map(|(lvl, name)| format!("{lvl}:{name}"))
                        .collect::<Vec<_>>()
                        .join(", ");
                    checks.push(CheckItem {
                        name: "validators".to_string(),
                        status: CheckStatus::Error,
                        message: format!(
                            "Unknown validator(s) referenced in rigor.toml: {summary}"
                        ),
                    });
                }
            }
            Err(err) => {
                checks.push(CheckItem {
                    name: "validators".to_string(),
                    status: CheckStatus::Error,
                    message: format!("Validator initialization failed: {err}"),
                });
            }
        }

        // 4. Command validator binary check (when configured)
        if let Some(ref cmd_line) = cfg.validators.command.cmd {
            if let Some(bin) = extract_command_binary(cmd_line) {
                if binary_exists_on_path(bin) {
                    checks.push(CheckItem {
                        name: "command_validator".to_string(),
                        status: CheckStatus::Ok,
                        message: format!("Command validator binary `{bin}` found on PATH"),
                    });
                } else {
                    checks.push(CheckItem {
                        name: "command_validator".to_string(),
                        status: CheckStatus::Error,
                        message: format!(
                            "Command validator binary `{bin}` not found on PATH (from `[validators.command].cmd`)"
                        ),
                    });
                }
            }
        }

        // 5. Provider credentials check across generator/decision/escalate/fallback/judge (never logs secret values)
        let mut providers = BTreeSet::new();
        let mut model_specs: Vec<&str> = vec![
            &cfg.models.generator,
            &cfg.models.decision,
            &cfg.models.escalate,
        ];
        for fb in &cfg.models.fallback {
            model_specs.push(fb);
        }
        if let Some(ref judge) = cfg.models.judge {
            model_specs.push(judge);
        }
        for model_spec in model_specs {
            if let Some((provider, _)) = model_spec.split_once('/') {
                providers.insert(provider.to_ascii_lowercase());
            }
        }
        for provider in providers {
            checks.push(check_provider_credential(&provider, cfg));
        }
    }

    // 6. Agent hooks & MCP installation status (local workspace and optional global HOME)
    let local_integrations = detect_rigor_integrations(&cwd);
    let global_integrations = resolve_home_dir()
        .filter(|home| home != &cwd)
        .map(|home| detect_rigor_integrations(&home))
        .unwrap_or_default();

    if local_integrations.is_empty() && global_integrations.is_empty() {
        checks.push(CheckItem {
            name: "integrations".to_string(),
            status: CheckStatus::Warn,
            message: "No Rigor agent hooks or MCP entries detected (run `rigor install` to wire up Claude, Cursor, Codex, Gemini & MCP)".to_string(),
        });
    } else {
        let mut parts = Vec::new();
        if !local_integrations.is_empty() {
            parts.push(format!("workspace: {}", local_integrations.join(", ")));
        }
        if !global_integrations.is_empty() {
            parts.push(format!("global: {}", global_integrations.join(", ")));
        }
        checks.push(CheckItem {
            name: "integrations".to_string(),
            status: CheckStatus::Ok,
            message: format!("Active Rigor integrations ({})", parts.join("; ")),
        });
    }

    let has_errors = checks.iter().any(|c| c.status == CheckStatus::Error);
    let warnings = checks
        .iter()
        .filter(|c| c.status == CheckStatus::Warn)
        .count();

    if args.json {
        let out = serde_json::json!({
            "healthy": !has_errors,
            "warnings": warnings,
            "checks": checks,
        });
        println!("{}", serde_json::to_string_pretty(&out)?);
    } else {
        let col_width = checks.iter().map(|c| c.name.len()).max().unwrap_or(12);
        println!("Rigor Doctor Report");
        println!("{}", "-".repeat(60));
        for item in &checks {
            println!(
                "  {} [{:<width$}] {}",
                item.status.icon(),
                item.name,
                item.message,
                width = col_width
            );
        }
    }

    if has_errors {
        Ok(ExitCode::from(1))
    } else {
        Ok(ExitCode::SUCCESS)
    }
}

fn check_provider_credential(provider: &str, cfg: &RigorConfig) -> CheckItem {
    let name = format!("provider:{provider}");

    if provider == "ollama"
        || cfg
            .providers
            .get(provider)
            .and_then(|p| p.flavor)
            .is_some_and(|f| f == ProviderFlavor::Ollama)
    {
        return CheckItem {
            name,
            status: CheckStatus::Ok,
            message: "Local Ollama provider configured (no API key required)".to_string(),
        };
    }

    if let Some(env_name) = cfg
        .providers
        .get(provider)
        .and_then(|p| p.api_key_env.as_deref())
    {
        return if env_var_is_set(env_name) {
            CheckItem {
                name,
                status: CheckStatus::Ok,
                message: format!("`{env_name}` is set"),
            }
        } else {
            CheckItem {
                name,
                status: CheckStatus::Warn,
                message: format!(
                    "`{env_name}` is not set (required for `rigor run` / `rigor proxy` with `{provider}`)"
                ),
            }
        };
    }

    let expected_vars: &[&str] = match provider {
        "anthropic" => &["ANTHROPIC_API_KEY"],
        "openai" => &["OPENAI_API_KEY"],
        "gemini" | "google" => &["GEMINI_API_KEY", "GOOGLE_API_KEY"],
        _ => &[],
    };

    if expected_vars.is_empty() {
        return CheckItem {
            name,
            status: CheckStatus::Warn,
            message: format!(
                "Custom provider `{provider}` has no `api_key_env` configured in rigor.toml"
            ),
        };
    }

    if let Some(found) = expected_vars.iter().find(|var| env_var_is_set(var)) {
        CheckItem {
            name,
            status: CheckStatus::Ok,
            message: format!("`{found}` is set"),
        }
    } else {
        CheckItem {
            name,
            status: CheckStatus::Warn,
            message: format!(
                "{} not set (needed for `rigor run`/`rigor proxy`; offline `validate`/`hook` work without keys)",
                expected_vars.join(" or ")
            ),
        }
    }
}

fn env_var_is_set(name: &str) -> bool {
    std::env::var(name)
        .map(|v| !v.trim().is_empty())
        .unwrap_or(false)
}

/// Extracts the executable name from a command string, skipping leading `KEY=VAL` env assignments.
fn extract_command_binary(cmd_line: &str) -> Option<&str> {
    cmd_line
        .split_whitespace()
        .find(|tok| !tok.contains('=') || tok.starts_with('/') || tok.starts_with("./"))
}

fn binary_exists_on_path(bin: &str) -> bool {
    let candidate = Path::new(bin);
    if candidate.components().count() > 1 {
        return candidate.is_file();
    }
    let Some(path_var) = std::env::var_os("PATH") else {
        return false;
    };
    for dir in std::env::split_paths(&path_var) {
        let full = dir.join(bin);
        if full.is_file() {
            return true;
        }
        #[cfg(windows)]
        {
            let exe = dir.join(format!("{bin}.exe"));
            if exe.is_file() {
                return true;
            }
        }
    }
    false
}

fn resolve_home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}

fn resolve_clean_path(base_dir: &Path, path: &Path) -> PathBuf {
    let raw = if path.is_relative() {
        let stripped = path.strip_prefix(".").unwrap_or(path);
        base_dir.join(stripped)
    } else {
        path.to_path_buf()
    };
    fs::canonicalize(&raw).unwrap_or(raw)
}

fn display_clean_path(path: &Path) -> String {
    fs::canonicalize(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .display()
        .to_string()
}

/// Detects agent hook/MCP files that actually reference `rigor`.
fn detect_rigor_integrations(base_dir: &Path) -> Vec<&'static str> {
    let candidates: &[(&str, &str, &str)] = &[
        (".claude/settings.json", "claude", "rigor hook"),
        (".cursor/hooks.json", "cursor", "rigor hook"),
        (".codex/hooks.json", "codex", "rigor hook"),
        (".gemini/settings.json", "gemini", "rigor hook"),
        (".mcp.json", "mcp", "\"rigor\""),
    ];
    let mut found = Vec::new();
    for (rel, label, needle) in candidates {
        let path: PathBuf = base_dir.join(rel);
        if let Ok(content) = fs::read_to_string(&path) {
            if content.contains(needle) {
                found.push(*label);
            }
        }
    }
    found
}
