use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use rigor_core::{CustomValidatorConfig, RigorConfig, RigorLevel};
use rigor_distill::{
    sha256_hex, validate_manifest, RuleEvaluator, RulePackManifest, WasmPackEmitter,
    MINIMAL_WASM_HEADER, RIGOR_RULES_SECTION,
};
use rigor_validators::{extract_custom_section_host, BuiltinPack, WasmValidator, CORE_VALIDATORS};
use serde::Serialize;

use crate::cli::{PacksArgs, PacksBuildArgs, PacksCommands, PacksInspectArgs};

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

/// Executes `rigor packs [list|build|inspect]`.
pub fn execute(args: &PacksArgs, config_path: Option<&Path>) -> Result<()> {
    match &args.action {
        None | Some(PacksCommands::List) => execute_list(args.json, config_path),
        Some(PacksCommands::Build(build_args)) => execute_build(build_args, args.json),
        Some(PacksCommands::Inspect(inspect_args)) => execute_inspect(inspect_args, args.json),
    }
}

fn execute_list(json_output: bool, config_path: Option<&Path>) -> Result<()> {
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

    if json_output {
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

fn execute_build(args: &PacksBuildArgs, json_output: bool) -> Result<()> {
    let raw = fs::read_to_string(&args.manifest)
        .with_context(|| format!("failed to read pack manifest `{}`", args.manifest.display()))?;

    let is_json = args
        .manifest
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("json"))
        || raw.trim_start().starts_with('{');

    let manifest: RulePackManifest = if is_json {
        serde_json::from_str(&raw).with_context(|| {
            format!(
                "invalid JSON pack manifest in `{}`",
                args.manifest.display()
            )
        })?
    } else {
        toml::from_str(&raw).with_context(|| {
            format!(
                "invalid TOML pack manifest in `{}`",
                args.manifest.display()
            )
        })?
    };

    validate_manifest(&manifest).map_err(|msg| anyhow::anyhow!("invalid pack manifest: {msg}"))?;

    let base_bytes = match &args.base_wasm {
        Some(path) => fs::read(path)
            .with_context(|| format!("failed to read base wasm `{}`", path.display()))?,
        None => MINIMAL_WASM_HEADER.to_vec(),
    };

    let out_path = args.out.clone().unwrap_or_else(|| {
        let file_stem = manifest.pack_name.replace('_', "-");
        PathBuf::from(format!(".rigor/packs/{file_stem}.wasm"))
    });

    let sha = WasmPackEmitter::emit_pack(&base_bytes, &manifest, &out_path)
        .with_context(|| format!("failed to emit wasm pack `{}`", out_path.display()))?;

    // Smoke-load the emitted `.wasm` inside `WasmValidator` right away to guarantee runtime validity.
    WasmValidator::from_config(
        &manifest.pack_name,
        &out_path,
        None,
        &CustomValidatorConfig::default(),
    )
    .with_context(|| {
        format!(
            "emitted wasm pack `{}` failed host runtime verification",
            out_path.display()
        )
    })?;

    let display_out = format_rel_path(&out_path);
    let toml_key = format_toml_key(&manifest.pack_name);

    if json_output {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "pack_name": manifest.pack_name,
                "pack_version": manifest.pack_version,
                "rule_count": manifest.rules.len(),
                "output_path": display_out,
                "sha256": sha,
            }))?
        );
        return Ok(());
    }

    eprintln!(
        "[RIGOR PACKS] Built `{}` v{} ({} rule(s)) -> `{display_out}`\n  sha256: {sha}\n\nEnable in rigor.toml:\n[levels.L2]\nvalidators = [\"{}\", \"ast\"]\n\n[validators.{toml_key}]\nwasm = \"./{}\"\nmax_fuel = 1000000\ntimeout_ms = 500",
        manifest.pack_name,
        manifest.pack_version,
        manifest.rules.len(),
        manifest.pack_name,
        display_out.trim_start_matches("./"),
    );

    Ok(())
}

fn execute_inspect(args: &PacksInspectArgs, json_output: bool) -> Result<()> {
    let bytes = fs::read(&args.wasm)
        .with_context(|| format!("failed to read wasm pack `{}`", args.wasm.display()))?;
    if bytes.len() < 8 || &bytes[..8] != MINIMAL_WASM_HEADER {
        bail!(
            "`{}` is not a valid WebAssembly binary (missing `\\0asm` v1 header)",
            args.wasm.display()
        );
    }

    // Verify host WasmValidator accepts the binary
    WasmValidator::from_bytes(
        "inspect_probe",
        bytes.clone(),
        1_000_000,
        500,
        serde_json::json!({}),
    )
    .with_context(|| {
        format!(
            "`{}` is not a valid Rigor Wasm validator plugin",
            args.wasm.display()
        )
    })?;

    let sha = sha256_hex(&bytes);
    let manifest = extract_custom_section_host(&bytes, RIGOR_RULES_SECTION)
        .map(|raw| serde_json::from_slice::<RulePackManifest>(&raw))
        .transpose()
        .context("corrupt `rigor_rules_v1` custom section JSON")?;

    let mode = if manifest.is_some() && bytes.len() > MINIMAL_WASM_HEADER.len() {
        if bytes.windows(b"validate".len()).any(|w| w == b"validate") && bytes.len() > 2048 {
            "extism-guest+manifest"
        } else {
            "rule-manifest"
        }
    } else {
        "extism-guest"
    };

    if json_output {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "path": args.wasm.display().to_string(),
                "size_bytes": bytes.len(),
                "sha256": sha,
                "mode": mode,
                "manifest": manifest,
            }))?
        );
        return Ok(());
    }

    println!("Path:      {}", args.wasm.display());
    println!("Size:      {} bytes", bytes.len());
    println!("SHA-256:   {sha}");
    println!("Runtime:   {mode}");
    if let Some(m) = manifest {
        println!("Pack:      {} (v{})", m.pack_name, m.pack_version);
        println!("Rules ({}):", m.rules.len());
        for rule in &m.rules {
            let kind = match &rule.evaluator {
                RuleEvaluator::ContainsDeny { .. } => "contains_deny",
                RuleEvaluator::RegexDeny { .. } => "regex_deny",
                RuleEvaluator::Rhai { .. } => "rhai",
            };
            let sev = if rule.fatal { "fatal" } else { "warn" };
            println!(
                "  - {:<24} [{}] glob=`{}` ({sev}): {}",
                rule.id, kind, rule.path_glob, rule.message
            );
        }
    } else {
        println!("Manifest:  none (compiled Extism `validate` entrypoint)");
    }

    Ok(())
}

fn format_rel_path(path: &Path) -> String {
    if let Ok(cwd) = std::env::current_dir() {
        if let Ok(rel) = path.strip_prefix(&cwd) {
            return rel.display().to_string();
        }
    }
    path.display().to_string()
}

fn format_toml_key(key: &str) -> String {
    if key
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        key.to_string()
    } else {
        format!("\"{key}\"")
    }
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
