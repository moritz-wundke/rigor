use std::fs;
use std::path::Path;

use rigor_rule_vm_guest::{
    evaluate_manifest, path_matches_glob, GuestValidationInput, PackRule, RulePackManifest,
};
use serde::{Deserialize, Serialize};

const SKIP_DIRS: &[&str] = &[
    "target",
    ".git",
    "node_modules",
    "Library",
    "Temp",
    ".rigor",
];

const MAX_REPO_FILE_BYTES: u64 = 512 * 1024;

/// Verification metrics produced by [`FalsePositiveOracle`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OracleVerification {
    pub accepted: bool,
    pub negative_recall: f64,
    pub caught_failures: usize,
    pub total_failures: usize,
    pub chosen_false_positives: usize,
    pub repo_false_positives: usize,
    pub repo_files_scanned: usize,
    pub rejection_reason: Option<String>,
}

/// Validates synthesized rules against historical traces and live repository files
/// to guarantee `>= 80%` negative recall and `0` false positives.
pub struct FalsePositiveOracle;

impl FalsePositiveOracle {
    /// Verifies `rule` against cluster failures, all historical chosen outputs, and `workspace_root`.
    pub fn verify_candidate_rule(
        rule: &PackRule,
        rejected_samples: &[String],
        chosen_samples: &[(&str, &str)],
        workspace_root: Option<&Path>,
    ) -> OracleVerification {
        let single_manifest = RulePackManifest {
            pack_name: "oracle_check".to_string(),
            pack_version: env!("CARGO_PKG_VERSION").to_string(),
            rules: vec![rule.clone()],
        };

        // 1. Recall on historical rejected samples (must be >= 0.80)
        let total_failures = rejected_samples.len();
        let caught_failures = rejected_samples
            .iter()
            .filter(|sample| !rule_passes(&single_manifest, sample, None))
            .count();

        let negative_recall = if total_failures == 0 {
            0.0
        } else {
            caught_failures as f64 / total_failures as f64
        };

        if total_failures == 0 || negative_recall < 0.80 {
            return OracleVerification {
                accepted: false,
                negative_recall,
                caught_failures,
                total_failures,
                chosen_false_positives: 0,
                repo_false_positives: 0,
                repo_files_scanned: 0,
                rejection_reason: Some(format!(
                    "negative recall {:.1}% below required 80.0%",
                    negative_recall * 100.0
                )),
            };
        }

        // 2. Zero false positives on historical chosen outputs
        let chosen_false_positives = chosen_samples
            .iter()
            .filter(|(path_pat, chosen)| {
                path_matches_glob(Some(path_pat), &rule.path_glob)
                    && !rule_passes(&single_manifest, chosen, Some(path_pat))
            })
            .count();

        if chosen_false_positives > 0 {
            return OracleVerification {
                accepted: false,
                negative_recall,
                caught_failures,
                total_failures,
                chosen_false_positives,
                repo_false_positives: 0,
                repo_files_scanned: 0,
                rejection_reason: Some(format!(
                    "triggered {chosen_false_positives} false positive(s) on historical chosen outputs"
                )),
            };
        }

        // 3. Zero false positives across live repository files
        let mut repo_files_scanned = 0usize;
        let mut repo_false_positives = 0usize;
        if let Some(root) = workspace_root {
            scan_workspace_dir(
                root,
                root,
                rule,
                &single_manifest,
                &mut repo_files_scanned,
                &mut repo_false_positives,
            );
        }

        if repo_false_positives > 0 {
            return OracleVerification {
                accepted: false,
                negative_recall,
                caught_failures,
                total_failures,
                chosen_false_positives,
                repo_false_positives,
                repo_files_scanned,
                rejection_reason: Some(format!(
                    "triggered {repo_false_positives} false positive(s) across {repo_files_scanned} repository file(s)"
                )),
            };
        }

        OracleVerification {
            accepted: true,
            negative_recall,
            caught_failures,
            total_failures,
            chosen_false_positives: 0,
            repo_false_positives: 0,
            repo_files_scanned,
            rejection_reason: None,
        }
    }
}

fn rule_passes(manifest: &RulePackManifest, candidate: &str, file_path: Option<&str>) -> bool {
    let out = evaluate_manifest(
        manifest,
        &GuestValidationInput {
            candidate: candidate.to_string(),
            file_path: file_path.map(str::to_string),
            language: None,
            config: serde_json::Value::Null,
        },
    );
    out.passed
}

fn scan_workspace_dir(
    root: &Path,
    dir: &Path,
    rule: &PackRule,
    manifest: &RulePackManifest,
    scanned: &mut usize,
    false_positives: &mut usize,
) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if SKIP_DIRS.contains(&name) {
                continue;
            }
            scan_workspace_dir(root, &path, rule, manifest, scanned, false_positives);
            continue;
        }

        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() || meta.len() > MAX_REPO_FILE_BYTES {
            continue;
        }

        let rel = path.strip_prefix(root).unwrap_or(&path);
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        if !path_matches_glob(Some(&rel_str), &rule.path_glob) {
            continue;
        }

        let Ok(content) = fs::read_to_string(&path) else {
            continue;
        };
        *scanned += 1;
        if !rule_passes(manifest, &content, Some(&rel_str)) {
            *false_positives += 1;
        }
    }
}
