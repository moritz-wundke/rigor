//! Observation-to-Wasm distillation pipeline (`rigor distill`):
//! mines recurring `repair_traces` from SQLite telemetry, synthesizes deterministic rules,
//! verifies them with a False-Positive Oracle, and emits standalone `.wasm` rule packs.

pub mod emitter;
pub mod miner;
pub mod oracle;

use std::path::PathBuf;

pub use emitter::{append_custom_section, sha256_hex, WasmPackEmitter, MINIMAL_WASM_HEADER};
pub use miner::{PackRule, RuleEvaluator, RulePackManifest, TraceCluster, TraceMiner};
pub use oracle::{FalsePositiveOracle, OracleVerification};
pub use rigor_rule_vm_guest::{validate_manifest, RIGOR_RULES_SECTION};
use rigor_telemetry::{TelemetryError, TelemetryStore};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Errors raised during the observation-to-Wasm distillation pipeline.
#[derive(Debug, Error)]
pub enum DistillError {
    #[error("telemetry error: {0}")]
    Telemetry(#[from] TelemetryError),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("invalid base Wasm binary: expected `\\0asm\\x01\\0\\0\\0` header")]
    InvalidBaseWasm,
}

/// Configuration options for [`run_distill_pipeline`].
#[derive(Debug, Clone)]
pub struct DistillOptions {
    pub db_path: PathBuf,
    pub out_path: PathBuf,
    pub pack_name: String,
    pub min_occurrences: usize,
    pub workspace_root: Option<PathBuf>,
    pub base_wasm_path: Option<PathBuf>,
}

/// Result for a single candidate rule evaluated during distillation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DistilledCandidateReport {
    pub rule: PackRule,
    pub oracle: OracleVerification,
}

/// Full report produced by [`run_distill_pipeline`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DistillReport {
    pub clusters_found: usize,
    pub accepted_rules: Vec<DistilledCandidateReport>,
    pub rejected_rules: Vec<DistilledCandidateReport>,
    pub output_path: PathBuf,
    pub wasm_sha256: Option<String>,
}

/// Synthesizes a deterministic [`PackRule`] from a mined [`TraceCluster`].
pub fn synthesize_rule_from_cluster(idx: usize, cluster: &TraceCluster) -> Option<PackRule> {
    let anti_pattern = cluster
        .removed_patterns
        .iter()
        .find(|p| !p.trim().is_empty())?
        .clone();

    let hint = cluster
        .added_patterns
        .first()
        .map(|added| format!("Replace `{anti_pattern}` with pattern similar to `{added}`"));

    let safe_slug: String = anti_pattern
        .chars()
        .take(24)
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    let slug = safe_slug.trim_matches('_');
    let id = if slug.is_empty() {
        format!("distilled_{idx:02}")
    } else {
        format!("distilled_{idx:02}_{slug}")
    };

    Some(PackRule {
        id,
        path_glob: cluster.path_pattern.clone(),
        evaluator: RuleEvaluator::ContainsDeny {
            needle: anti_pattern.clone(),
        },
        message: format!(
            "Disallowed recurring pattern `{anti_pattern}` ({})",
            cluster.sample_diagnostic
        ),
        remediation_hint: hint,
        fatal: false,
    })
}

/// Runs the complete Mine -> Synthesize -> Verify -> Emit distillation pipeline.
pub fn run_distill_pipeline(opts: &DistillOptions) -> Result<DistillReport, DistillError> {
    let store = TelemetryStore::open(&opts.db_path)?;
    let (clusters, all_traces) = TraceMiner::mine_from_store(&store, opts.min_occurrences)?;

    let chosen_pairs: Vec<(&str, &str)> = all_traces
        .iter()
        .map(|t| (t.path_pattern.as_str(), t.chosen_output.as_str()))
        .collect();

    let mut accepted_rules = Vec::new();
    let mut rejected_rules = Vec::new();

    for (idx, cluster) in clusters.iter().enumerate() {
        let Some(rule) = synthesize_rule_from_cluster(idx + 1, cluster) else {
            continue;
        };
        let oracle = FalsePositiveOracle::verify_candidate_rule(
            &rule,
            &cluster.rejected_samples,
            &chosen_pairs,
            opts.workspace_root.as_deref(),
        );
        let report = DistilledCandidateReport { rule, oracle };
        if report.oracle.accepted {
            accepted_rules.push(report);
        } else {
            rejected_rules.push(report);
        }
    }

    let wasm_sha256 = if !accepted_rules.is_empty() {
        let base_bytes = match &opts.base_wasm_path {
            Some(p) => std::fs::read(p)?,
            None => MINIMAL_WASM_HEADER.to_vec(),
        };
        let manifest = RulePackManifest {
            pack_name: opts.pack_name.clone(),
            pack_version: env!("CARGO_PKG_VERSION").to_string(),
            rules: accepted_rules.iter().map(|r| r.rule.clone()).collect(),
        };
        Some(WasmPackEmitter::emit_pack(
            &base_bytes,
            &manifest,
            &opts.out_path,
        )?)
    } else {
        None
    };

    Ok(DistillReport {
        clusters_found: clusters.len(),
        accepted_rules,
        rejected_rules,
        output_path: opts.out_path.clone(),
        wasm_sha256,
    })
}
