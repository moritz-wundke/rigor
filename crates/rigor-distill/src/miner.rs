use std::collections::{BTreeMap, BTreeSet};

pub use rigor_rule_vm_guest::{PackRule, RuleEvaluator, RulePackManifest};
use rigor_telemetry::{StoredRepairTrace, TelemetryError, TelemetryStore};
use serde::{Deserialize, Serialize};

/// Cluster of structurally similar repair traces mined from telemetry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TraceCluster {
    pub cluster_key: String,
    pub path_pattern: String,
    pub primary_rule: String,
    pub sample_diagnostic: String,
    pub removed_patterns: Vec<String>,
    pub added_patterns: Vec<String>,
    pub rejected_samples: Vec<String>,
    pub chosen_samples: Vec<String>,
}

/// Mines recurring mistake clusters from `repair_traces` in SQLite telemetry.
pub struct TraceMiner;

impl TraceMiner {
    /// Reads all repair traces from `store` and clusters those occurring at least `min_occurrences` times.
    pub fn mine_from_store(
        store: &TelemetryStore,
        min_occurrences: usize,
    ) -> Result<(Vec<TraceCluster>, Vec<StoredRepairTrace>), TelemetryError> {
        let traces = store.list_repair_traces()?;
        let clusters = Self::cluster_traces(&traces, min_occurrences);
        Ok((clusters, traces))
    }

    /// Groups historical repair traces by `(path_pattern, primary_rule, common_removed_signature)`.
    pub fn cluster_traces(
        traces: &[StoredRepairTrace],
        min_occurrences: usize,
    ) -> Vec<TraceCluster> {
        let min_occ = min_occurrences.max(1);
        let mut buckets: BTreeMap<(String, String, String), Vec<&StoredRepairTrace>> =
            BTreeMap::new();

        for trace in traces {
            let primary_rule = trace
                .diagnostics
                .first()
                .map(|d| d.validator.clone())
                .unwrap_or_else(|| "unknown".to_string());
            let delta = extract_line_delta(&trace.rejected_output, &trace.chosen_output);
            let signature = extract_signature_token(&delta.removed, &trace.rejected_output);
            buckets
                .entry((trace.path_pattern.clone(), primary_rule, signature))
                .or_default()
                .push(trace);
        }

        let mut clusters = Vec::new();
        for ((path_pattern, primary_rule, signature), group) in buckets {
            if group.len() < min_occ {
                continue;
            }

            let mut removed_counts: BTreeMap<String, usize> = BTreeMap::new();
            let mut added_counts: BTreeMap<String, usize> = BTreeMap::new();
            let mut rejected_samples = Vec::with_capacity(group.len());
            let mut chosen_samples = Vec::with_capacity(group.len());

            for tr in &group {
                let delta = extract_line_delta(&tr.rejected_output, &tr.chosen_output);
                for r in delta.removed.into_iter().collect::<BTreeSet<_>>() {
                    *removed_counts.entry(r).or_insert(0) += 1;
                }
                for a in delta.added.into_iter().collect::<BTreeSet<_>>() {
                    *added_counts.entry(a).or_insert(0) += 1;
                }
                rejected_samples.push(tr.rejected_output.clone());
                chosen_samples.push(tr.chosen_output.clone());
            }

            let mut removed_patterns: Vec<String> = removed_counts
                .into_iter()
                .filter(|(_, count)| *count * 100 >= group.len() * 60)
                .map(|(pat, _)| pat)
                .collect();
            if removed_patterns.is_empty() && !signature.is_empty() && signature != "<delta>" {
                removed_patterns.push(signature.clone());
            }

            let added_patterns: Vec<String> = added_counts
                .into_iter()
                .filter(|(_, count)| *count * 100 >= group.len() * 60)
                .map(|(pat, _)| pat)
                .collect();

            let sample_diagnostic = group
                .first()
                .and_then(|t| t.diagnostics.first())
                .map(|d| d.message.clone())
                .unwrap_or_else(|| format!("Recurring violation in {path_pattern}"));

            clusters.push(TraceCluster {
                cluster_key: format!("{path_pattern}::{primary_rule}::{signature}"),
                path_pattern,
                primary_rule,
                sample_diagnostic,
                removed_patterns,
                added_patterns,
                rejected_samples,
                chosen_samples,
            });
        }

        clusters
    }
}

struct LineDelta {
    removed: Vec<String>,
    added: Vec<String>,
}

fn extract_line_delta(rejected: &str, chosen: &str) -> LineDelta {
    let rej_lines: BTreeSet<String> = rejected
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect();
    let cho_lines: BTreeSet<String> = chosen
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect();

    let removed = rej_lines.difference(&cho_lines).cloned().collect();
    let added = cho_lines.difference(&rej_lines).cloned().collect();
    LineDelta { removed, added }
}

fn extract_signature_token(removed_lines: &[String], rejected_full: &str) -> String {
    let known_anti_patterns = [
        ".unwrap()",
        "todo!()",
        "panic!()",
        "DROP TABLE",
        "TRUNCATE ",
        "console.log(",
        "std::thread::sleep",
        "eval(",
    ];

    for pat in known_anti_patterns {
        if rejected_full.contains(pat) {
            return pat.to_string();
        }
    }

    if let Some(first) = removed_lines.first() {
        let normalized: String = first.split_whitespace().collect::<Vec<_>>().join(" ");
        return normalized.chars().take(64).collect();
    }

    "<delta>".to_string()
}
