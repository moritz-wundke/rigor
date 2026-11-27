use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::Result;
use rigor_core::{ProviderFlavor, RigorConfig};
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

/// Executes `rigor doctor`, verifying config, schema assets, validator binaries,
/// provider credentials, and installed agent hooks.
pub fn execute(args: &DoctorArgs, config_path: Option<&Path>) -> Result<ExitCode> {
    let cwd = std::env::current_dir()?;
    let mut checks: Vec<CheckItem> = Vec::new();

    // 1. Check rigor.toml loading & validity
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
                        p.display(),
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

        // 2. Schema asset check (when configured)
        if let Some(ref schema_path) = cfg.validators.schema.path {
            let resolved = if schema_path.is_relative() {
                base_dir.join(schema_path)
            } else {
                schema_path.clone()
            };
            match fs::read_to_string(&resolved) {
                Ok(raw) => match serde_json::from_str::<serde_json::Value>(&raw) {
                    Ok(_) => checks.push(CheckItem {
                        name: "schema".to_string(),
                        status: CheckStatus::Ok,
                        message: format!("Valid JSON Schema at `{}`", resolved.display()),
                    }),
                    Err(err) => checks.push(CheckItem {
                        name: "schema".to_string(),
                        status: CheckStatus::Error,
                        message: format!("Invalid JSON in `{}`: {err}", resolved.display()),
                    }),
                },
                Err(err) => checks.push(CheckItem {
                    name: "schema".to_string(),
                    status: CheckStatus::Error,
                    message: format!("Missing schema file `{}`: {err}", resolved.display()),
                }),
            }
        }

        // 3. Command validator binary check (when configured)
        if let Some(ref cmd_line) = cfg.validators.command.cmd {
            if let Some(bin) = cmd_line.split_whitespace().next() {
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

        // 4. Provider credentials check (never logs secret values)
        let mut providers = BTreeSet::new();
        for model_spec in [
            &cfg.models.generator,
            &cfg.models.decision,
            &cfg.models.escalate,
        ] {
            if let Some((provider, _)) = model_spec.split_once('/') {
                providers.insert(provider.to_ascii_lowercase());
            }
        }
        for provider in providers {
            checks.push(check_provider_credential(&provider, cfg));
        }
    }

    // 5. Agent hooks & MCP installation status
    let installed_agents = detect_installed_integrations(&cwd);
    if installed_agents.is_empty() {
        checks.push(CheckItem {
            name: "integrations".to_string(),
            status: CheckStatus::Warn,
            message: "No local agent hooks or MCP config found (run `rigor install` to wire up Claude, Cursor, Codex, Gemini & MCP)".to_string(),
        });
    } else {
        checks.push(CheckItem {
            name: "integrations".to_string(),
            status: CheckStatus::Ok,
            message: format!(
                "Detected local integrations: {}",
                installed_agents.join(", ")
            ),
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
        println!("Rigor Doctor Report");
        println!("{}", "-".repeat(60));
        for item in &checks {
            println!(
                "  {} [{:<17}] {}",
                item.status.icon(),
                item.name,
                item.message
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

fn detect_installed_integrations(cwd: &Path) -> Vec<&'static str> {
    let candidates: &[(&str, &str)] = &[
        (".claude/settings.json", "claude"),
        (".cursor/hooks.json", "cursor"),
        (".codex/hooks.json", "codex"),
        (".gemini/settings.json", "gemini"),
        (".mcp.json", "mcp"),
    ];
    let mut found = Vec::new();
    for (rel, label) in candidates {
        let path: PathBuf = cwd.join(rel);
        if path.is_file() {
            found.push(*label);
        }
    }
    found
}
