use std::path::Path;

use anyhow::Result;
use rigor_core::RigorConfig;
use rigor_validators::BuiltinPack;
use serde::Serialize;

use crate::cli::PacksArgs;

#[derive(Debug, Serialize)]
struct PackRow {
    id: String,
    kind: &'static str,
    active_levels: Vec<&'static str>,
    description: String,
}

const CORE_VALIDATORS: &[(&str, &str)] = &[
    (
        "schema",
        "JSON Schema Draft 2020-12 & strict JSON validation ([validators.schema])",
    ),
    (
        "ast",
        "Tree-sitter syntax validation for configured languages ([validators.ast])",
    ),
    (
        "sql",
        "sqlparser AST validation & destructive statement guard ([validators.ast])",
    ),
    (
        "rhai",
        "Sandboxed Rhai business-rule invariant evaluator ([validators.rhai])",
    ),
    (
        "command",
        "Sandboxed external build/test runner with timeout ([validators.command])",
    ),
    (
        "arch_ast",
        "Custom Tree-sitter S-expression deny_patterns ([validators.arch_ast])",
    ),
];

/// Executes `rigor packs`, displaying core validators, built-in packs, and custom Wasm plugins
/// along with which strictness levels (`L1`–`L4`) enable them in the active `rigor.toml`.
pub fn execute(args: &PacksArgs, config_path: Option<&Path>) -> Result<()> {
    let cfg = RigorConfig::load(config_path)?;
    let mut rows: Vec<PackRow> = Vec::new();

    for (id, desc) in CORE_VALIDATORS {
        rows.push(PackRow {
            id: (*id).to_string(),
            kind: "core",
            active_levels: active_levels_for(&cfg, id),
            description: (*desc).to_string(),
        });
    }

    for pack in BuiltinPack::all() {
        let id = pack.id();
        rows.push(PackRow {
            id: id.to_string(),
            kind: "builtin-pack",
            active_levels: active_levels_for(&cfg, id),
            description: pack.description().to_string(),
        });
    }

    for (name, custom) in &cfg.validators.custom {
        let desc = match &custom.wasm {
            Some(p) => format!("Custom Wasm validator (`{}`)", p.display()),
            None => "Custom validator entry in rigor.toml".to_string(),
        };
        rows.push(PackRow {
            id: name.clone(),
            kind: "custom-wasm",
            active_levels: active_levels_for(&cfg, name),
            description: desc,
        });
    }

    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "default_level": cfg.default.level.as_str(),
                "validators": rows,
            }))?
        );
        return Ok(());
    }

    println!(
        "{:<20} {:<13} {:<15} DESCRIPTION",
        "ID", "Kind", "Active Levels"
    );
    println!("{}", "-".repeat(88));
    for row in &rows {
        let levels = if row.active_levels.is_empty() {
            "-".to_string()
        } else {
            row.active_levels.join(",")
        };
        println!(
            "{:<20} {:<13} {:<15} {}",
            row.id, row.kind, levels, row.description
        );
    }

    Ok(())
}

fn active_levels_for(cfg: &RigorConfig, id: &str) -> Vec<&'static str> {
    let mut levels = Vec::new();
    for (label, policy) in [
        ("L1", &cfg.levels.l1),
        ("L2", &cfg.levels.l2),
        ("L3", &cfg.levels.l3),
        ("L4", &cfg.levels.l4),
    ] {
        if policy.validators.iter().any(|v| v.eq_ignore_ascii_case(id)) {
            levels.push(label);
        }
    }
    levels
}
