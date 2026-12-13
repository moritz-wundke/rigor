use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::Result;
use rigor_core::{CredentialMap, RigorConfig, RigorLevel};
use rigor_providers::{resolve_api_key, ModelSpec};
use rigor_telemetry::TelemetryStore;
use rigor_validators::ValidatorRegistry;
use serde::Serialize;
use serde_json::json;

use crate::cli::{config_base_dir, DoctorArgs};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum CheckStatus {
    Ok,
    Warn,
    Error,
}

impl CheckStatus {
    fn badge(self) -> &'static str {
        match self {
            Self::Ok => "[OK]  ",
            Self::Warn => "[WARN]",
            Self::Error => "[ERR] ",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
struct DoctorCheck {
    name: &'static str,
    status: CheckStatus,
    detail: String,
}

/// Executes `rigor doctor` to inspect config, validators, command tools, credentials,
/// telemetry DB schema health, and installed agent integrations.
pub fn execute(
    args: &DoctorArgs,
    config_path: Option<&Path>,
    db_override: Option<&Path>,
    level_override: Option<RigorLevel>,
) -> Result<ExitCode> {
    let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let checks = collect_checks(&cwd, config_path, db_override, level_override);
    let healthy = !checks.iter().any(|c| c.status == CheckStatus::Error);

    if args.json {
        let report = json!({
            "healthy": healthy,
            "version": env!("CARGO_PKG_VERSION"),
            "checks": checks,
        });
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!("Rigor Doctor (v{})", env!("CARGO_PKG_VERSION"));
        for check in &checks {
            println!(
                "  {} {:<20} {}",
                check.status.badge(),
                check.name,
                check.detail
            );
        }
    }

    if healthy {
        Ok(ExitCode::SUCCESS)
    } else {
        Ok(ExitCode::from(1))
    }
}

fn collect_checks(
    cwd: &Path,
    config_path: Option<&Path>,
    db_override: Option<&Path>,
    level_override: Option<RigorLevel>,
) -> Vec<DoctorCheck> {
    let mut checks = Vec::new();
    let target_cfg_path = config_path
        .map(PathBuf::from)
        .unwrap_or_else(|| cwd.join("rigor.toml"));
    let has_local_cfg = target_cfg_path.is_file();

    let cfg = match RigorConfig::load(config_path) {
        Ok(loaded) => {
            let active_level = level_override.unwrap_or(loaded.default.level);
            if has_local_cfg {
                checks.push(DoctorCheck {
                    name: "config",
                    status: CheckStatus::Ok,
                    detail: format!(
                        "loaded `{}` (level={}, fail_mode={})",
                        target_cfg_path.display(),
                        active_level,
                        loaded.default.fail_mode
                    ),
                });
            } else {
                checks.push(DoctorCheck {
                    name: "config",
                    status: CheckStatus::Warn,
                    detail: format!(
                        "no `rigor.toml` in workspace (using defaults: level={}; run `rigor init`)",
                        active_level
                    ),
                });
            }
            loaded
        }
        Err(err) => {
            checks.push(DoctorCheck {
                name: "config",
                status: CheckStatus::Error,
                detail: err.to_string(),
            });
            return checks;
        }
    };

    let base_dir = config_base_dir(config_path).or(Some(cwd));
    match ValidatorRegistry::from_config_with_base(&cfg, base_dir) {
        Ok(_) => checks.push(DoctorCheck {
            name: "validators",
            status: CheckStatus::Ok,
            detail: "all configured schemas, Rhai scripts, AST queries, and Wasm packs compiled"
                .to_string(),
        }),
        Err(err) => checks.push(DoctorCheck {
            name: "validators",
            status: CheckStatus::Error,
            detail: err.to_string(),
        }),
    }

    let active_level = level_override.unwrap_or(cfg.default.level);
    let active_policy = cfg.levels.policy_for(active_level);
    let command_active = active_policy.validators.iter().any(|v| v == "command");
    checks.push(check_command_binary(
        cfg.validators.command.cmd.as_deref(),
        command_active,
        active_level,
    ));

    checks.push(check_provider_credentials(&cfg));
    checks.push(check_telemetry_db(&cfg, cwd, db_override));
    checks.push(check_agent_integrations(cwd));

    checks
}

fn check_command_binary(
    raw_cmd: Option<&str>,
    command_active: bool,
    active_level: RigorLevel,
) -> DoctorCheck {
    let Some(cmd_str) = raw_cmd.map(str::trim).filter(|s| !s.is_empty()) else {
        return DoctorCheck {
            name: "command_tool",
            status: CheckStatus::Ok,
            detail: "no `[validators.command].cmd` configured".to_string(),
        };
    };

    let Some(program) = cmd_str.split_whitespace().next() else {
        return DoctorCheck {
            name: "command_tool",
            status: CheckStatus::Ok,
            detail: "no `[validators.command].cmd` configured".to_string(),
        };
    };

    if binary_exists_on_path(program) {
        DoctorCheck {
            name: "command_tool",
            status: CheckStatus::Ok,
            detail: format!("executable `{program}` found on PATH"),
        }
    } else {
        let status = if command_active {
            CheckStatus::Error
        } else {
            CheckStatus::Warn
        };
        DoctorCheck {
            name: "command_tool",
            status,
            detail: format!(
                "executable `{program}` not found on PATH (command validator active at {active_level}: {command_active})"
            ),
        }
    }
}

fn binary_exists_on_path(program: &str) -> bool {
    let prog_path = Path::new(program);
    if prog_path.components().count() > 1 {
        return prog_path.is_file();
    }

    let Some(path_var) = env::var_os("PATH") else {
        return false;
    };

    let exts: Vec<String> = if cfg!(windows) {
        env::var("PATHEXT")
            .unwrap_or_else(|_| ".EXE;.CMD;.BAT;.COM".to_string())
            .split(';')
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect()
    } else {
        vec![String::new()]
    };

    for dir in env::split_paths(&path_var) {
        for ext in &exts {
            let candidate = if ext.is_empty() {
                dir.join(program)
            } else {
                dir.join(format!("{program}{ext}"))
            };
            if candidate.is_file() {
                return true;
            }
        }
    }
    false
}

fn check_provider_credentials(cfg: &RigorConfig) -> DoctorCheck {
    let spec = match ModelSpec::parse(&cfg.models.generator) {
        Ok(s) => s,
        Err(err) => {
            return DoctorCheck {
                name: "credentials",
                status: CheckStatus::Error,
                detail: format!("invalid `[models].generator`: {err}"),
            };
        }
    };

    match resolve_api_key(&spec.provider, &CredentialMap::new(), cfg) {
        Ok(Some(_)) => DoctorCheck {
            name: "credentials",
            status: CheckStatus::Ok,
            detail: format!(
                "provider `{}` API key present in environment (redacted)",
                spec.provider
            ),
        },
        Ok(None) => DoctorCheck {
            name: "credentials",
            status: CheckStatus::Ok,
            detail: format!("provider `{}` ready (keyless local endpoint)", spec.provider),
        },
        Err(_) => DoctorCheck {
            name: "credentials",
            status: CheckStatus::Warn,
            detail: format!(
                "no environment API key set for `{}` (offline checks work; set env key or pass BYOK headers for `run`/`proxy`)",
                spec.provider
            ),
        },
    }
}

fn check_telemetry_db(cfg: &RigorConfig, cwd: &Path, db_override: Option<&Path>) -> DoctorCheck {
    if !cfg.telemetry.enabled && db_override.is_none() {
        return DoctorCheck {
            name: "telemetry",
            status: CheckStatus::Ok,
            detail: "disabled in configuration".to_string(),
        };
    }

    let raw = db_override.unwrap_or(&cfg.telemetry.db_path);
    let resolved = if raw.is_relative() {
        cwd.join(raw)
    } else {
        raw.to_path_buf()
    };

    if !resolved.exists() {
        return DoctorCheck {
            name: "telemetry",
            status: CheckStatus::Ok,
            detail: format!(
                "enabled (`{}` will be initialized on first gate event)",
                resolved.display()
            ),
        };
    }

    let mut t_cfg = cfg.telemetry.clone();
    t_cfg.db_path = resolved.clone();
    match TelemetryStore::open_with_config(t_cfg).and_then(|s| s.schema_version()) {
        Ok(ver) => DoctorCheck {
            name: "telemetry",
            status: CheckStatus::Ok,
            detail: format!(
                "SQLite store `{}` healthy (schema v{ver})",
                resolved.display()
            ),
        },
        Err(err) => DoctorCheck {
            name: "telemetry",
            status: CheckStatus::Error,
            detail: format!("failed to open `{}`: {err}", resolved.display()),
        },
    }
}

fn check_agent_integrations(cwd: &Path) -> DoctorCheck {
    let mut installed = Vec::new();
    if file_contains(cwd.join(".claude/settings.json"), "rigor hook") {
        installed.push("claude");
    }
    if file_contains(cwd.join(".codex/hooks.json"), "rigor hook") {
        installed.push("codex");
    }
    if file_contains(cwd.join(".cursor/hooks.json"), "rigor hook") {
        installed.push("cursor");
    }
    if file_contains(cwd.join(".gemini/settings.json"), "rigor hook") {
        installed.push("gemini");
    }
    if file_contains(cwd.join(".mcp.json"), "\"rigor\"")
        || file_contains(cwd.join(".cursor/mcp.json"), "\"rigor\"")
        || file_contains(cwd.join(".vscode/mcp.json"), "\"rigor\"")
    {
        installed.push("mcp");
    }

    if installed.is_empty() {
        DoctorCheck {
            name: "agent_integrations",
            status: CheckStatus::Warn,
            detail: "none detected in workspace (run `rigor install` to wire up hooks & MCP)"
                .to_string(),
        }
    } else {
        DoctorCheck {
            name: "agent_integrations",
            status: CheckStatus::Ok,
            detail: format!("installed ({})", installed.join(", ")),
        }
    }
}

fn file_contains(path: PathBuf, needle: &str) -> bool {
    fs::read_to_string(path)
        .map(|s| s.contains(needle))
        .unwrap_or(false)
}
