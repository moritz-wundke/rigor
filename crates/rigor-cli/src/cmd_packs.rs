use std::path::Path;

use anyhow::Result;
use rigor_core::{RigorConfig, RigorLevel};
use rigor_validators::{BuiltinPack, CORE_VALIDATORS};
use serde::Serialize;

use crate::cli::PacksArgs;

const ACTIVE_LEVELS: [RigorLevel; 4] = [
    RigorLevel::L1,
    RigorLevel::L2,
    RigorLevel::L3,
    RigorLevel::L4,
];

#[derive(Debug, Serialize)]
struct PackRow {
    id: String,
    kind: &'static str,
    active_levels: Vec<&'static str>,
    description: String,
}

/// Executes `rigor packs`, displaying core validators, built-in packs, and custom Wasm plugins
/// along with which strictness levels (`L1`–`L4`) enable them in the active `rigor.toml`.
pub fn execute(args: &PacksArgs, config_path: Option<&Path>) -> Result<()> {
    let cfg = RigorConfig::load(config_path)?;
    let sql_via_ast = cfg
        .validators
        .ast
        .languages
        .iter()
        .any(|l| l.eq_ignore_ascii_case("sql"));
    let mut rows: Vec<PackRow> = Vec::new();

    for (id, desc) in CORE_VALIDATORS {
        rows.push(PackRow {
            id: (*id).to_string(),
            kind: "core",
            active_levels: active_levels_matching(&cfg, |validators| {
                validators.iter().any(|v| v == id)
                    || (*id == "sql" && sql_via_ast && validators.iter().any(|v| v == "ast"))
            }),
            description: (*desc).to_string(),
        });
    }

    for pack in BuiltinPack::all() {
        rows.push(PackRow {
            id: pack.id().to_string(),
            kind: "builtin-pack",
            active_levels: active_levels_matching(&cfg, |validators| {
                validators
                    .iter()
                    .any(|v| BuiltinPack::from_name(v) == Some(*pack))
            }),
            description: pack.description().to_string(),
        });
    }

    for (name, custom) in &cfg.validators.custom {
        let (kind, active_levels, description) = match &custom.wasm {
            Some(p) => (
                "custom-wasm",
                active_levels_matching(&cfg, |validators| validators.iter().any(|v| v == name)),
                format!("Custom Wasm validator (`{}`)", p.display()),
            ),
            None => (
                "custom",
                Vec::new(),
                "Custom validator entry in rigor.toml (no wasm path configured)".to_string(),
            ),
        };
        rows.push(PackRow {
            id: name.clone(),
            kind,
            active_levels,
            description,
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

fn active_levels_matching(
    cfg: &RigorConfig,
    predicate: impl Fn(&[String]) -> bool,
) -> Vec<&'static str> {
    let mut levels = Vec::new();
    for level in ACTIVE_LEVELS {
        let policy = cfg.levels.policy_for(level);
        if predicate(&policy.validators) {
            levels.push(level.as_str());
        }
    }
    levels
}
