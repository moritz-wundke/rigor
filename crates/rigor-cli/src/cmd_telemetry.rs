use std::path::Path;
use std::str::FromStr;

use anyhow::Result;
use rigor_core::RigorConfig;
use rigor_telemetry::{ExportFormat, TelemetryStore};

use crate::cli::{open_telemetry_store, ExportDatasetArgs, StatsArgs};

/// Executes `rigor stats`, printing per-rule telemetry and captured repair pair counts.
pub fn execute_stats(
    args: &StatsArgs,
    config_path: Option<&Path>,
    db_path: Option<&Path>,
) -> Result<()> {
    let cfg = RigorConfig::load(config_path)?;
    let cwd = std::env::current_dir().ok();
    let store = match open_telemetry_store(&cfg, db_path, cwd.as_deref())? {
        Some(s) => s,
        None => {
            let resolved = db_path
                .map(Path::to_path_buf)
                .unwrap_or_else(|| cfg.telemetry.db_path.clone());
            std::sync::Arc::new(TelemetryStore::open(resolved)?)
        }
    };

    let summary = store.summarize_rules(cfg.telemetry.adaptive_fail_threshold)?;

    if args.json {
        println!("{}", serde_json::to_string_pretty(&summary)?);
        return Ok(());
    }

    println!(
        "{:<18} {:>8} {:>8} {:>10}  STATUS",
        "Rule ID", "Checks", "Failures", "Fail Rate"
    );
    println!("{}", "-".repeat(66));
    if summary.rules.is_empty() {
        println!("(no attempt-0 gate telemetry recorded yet)");
    } else {
        for row in &summary.rules {
            let status = if row.auto_hint_active {
                "[AUTO-HINT ACTIVE]"
            } else {
                "[LAZY GATE]"
            };
            println!(
                "{:<18} {:>8} {:>8} {:>9.1}%  {status}",
                row.rule_id,
                row.total_checks,
                row.failures,
                row.fail_rate * 100.0
            );
        }
    }
    println!(
        "\nVerified DPO/SFT repair pairs: {}",
        summary.repair_traces_count
    );
    Ok(())
}

/// Executes `rigor export-dataset`, writing verified repair traces as DPO or SFT JSONL.
pub fn execute_export(
    args: &ExportDatasetArgs,
    config_path: Option<&Path>,
    db_path: Option<&Path>,
) -> Result<()> {
    let format = ExportFormat::from_str(&args.format)?;
    let cfg = RigorConfig::load(config_path)?;
    let cwd = std::env::current_dir().ok();
    let store = match open_telemetry_store(&cfg, db_path, cwd.as_deref())? {
        Some(s) => s,
        None => {
            let resolved = db_path
                .map(Path::to_path_buf)
                .unwrap_or_else(|| cfg.telemetry.db_path.clone());
            std::sync::Arc::new(TelemetryStore::open(resolved)?)
        }
    };

    let count = store.export_training_dataset(&args.output, format, args.rule.as_deref())?;
    eprintln!(
        "[RIGOR] Exported {count} repair pair(s) ({}) to `{}`",
        args.format,
        args.output.display()
    );
    Ok(())
}
