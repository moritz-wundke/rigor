use std::path::Path;

use anyhow::Result;
use rigor_core::RigorConfig;
use rigor_distill::{run_distill_pipeline, DistillOptions};

use crate::cli::DistillArgs;

/// Executes `rigor distill`, mining telemetry repair traces into a sandboxed Wasm rule pack.
pub fn execute(
    args: &DistillArgs,
    config_path: Option<&Path>,
    db_path: Option<&Path>,
) -> Result<()> {
    let cfg = RigorConfig::load(config_path)?;
    let cwd = std::env::current_dir()?;

    let raw_db = db_path.unwrap_or(&cfg.telemetry.db_path);
    let resolved_db = if raw_db.is_relative() {
        cwd.join(raw_db)
    } else {
        raw_db.to_path_buf()
    };
    let resolved_out = if args.out.is_relative() {
        cwd.join(&args.out)
    } else {
        args.out.clone()
    };

    let report = run_distill_pipeline(&DistillOptions {
        db_path: resolved_db,
        out_path: resolved_out.clone(),
        pack_name: args.pack_name.clone(),
        min_occurrences: args.min_occurrences,
        workspace_root: Some(cwd.clone()),
        base_wasm_path: args.base_wasm.clone(),
    })?;

    eprintln!(
        "[RIGOR DISTILL] Clusters mined: {} | Accepted: {} | Rejected (FP oracle): {}",
        report.clusters_found,
        report.accepted_rules.len(),
        report.rejected_rules.len()
    );

    for cand in &report.accepted_rules {
        eprintln!(
            "  + {} [{}] recall={:.0}% ({}/{}) | 0 false positives across {} repo file(s)",
            cand.rule.id,
            cand.rule.path_glob,
            cand.oracle.negative_recall * 100.0,
            cand.oracle.caught_failures,
            cand.oracle.total_failures,
            cand.oracle.repo_files_scanned,
        );
    }
    for rej in &report.rejected_rules {
        eprintln!(
            "  - {} rejected by oracle: {}",
            rej.rule.id,
            rej.oracle
                .rejection_reason
                .as_deref()
                .unwrap_or("failed checks")
        );
    }

    if let Some(sha) = &report.wasm_sha256 {
        let rel_out = resolved_out
            .strip_prefix(&cwd)
            .unwrap_or(&resolved_out)
            .display()
            .to_string();
        eprintln!(
            "[RIGOR DISTILL] Wrote `{rel_out}` (sha256: {sha})\n\nEnable in rigor.toml:\n[validators.{}]\nwasm = \"./{rel_out}\"\nmax_fuel = 1000000\ntimeout_ms = 500",
            args.pack_name
        );
    } else {
        eprintln!("[RIGOR DISTILL] No qualifying rules reached minimum threshold/oracle checks.");
    }

    Ok(())
}
