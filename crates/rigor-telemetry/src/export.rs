use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::Path;
use std::str::FromStr;

use serde_json::json;

use crate::store::{StoredRepairTrace, TelemetryError, TelemetryStore};

/// Output JSONL schema format for fine-tuning / preference optimization datasets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    /// Direct Preference Optimization (`{ prompt, chosen, rejected, metadata }`).
    Dpo,
    /// Supervised Fine-Tuning (`{ messages: [user, assistant], metadata }`).
    Sft,
}

impl FromStr for ExportFormat {
    type Err = TelemetryError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "dpo" => Ok(Self::Dpo),
            "sft" => Ok(Self::Sft),
            _ => Err(TelemetryError::InvalidFormat(s.to_string())),
        }
    }
}

/// Exports verified repair pairs from `store` to `out_path` in JSONL format.
pub fn export_training_dataset(
    store: &TelemetryStore,
    out_path: &Path,
    format: ExportFormat,
    rule_filter: Option<&str>,
) -> Result<usize, TelemetryError> {
    if let Some(parent) = out_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    let file = File::create(out_path)?;
    let writer = BufWriter::new(file);
    export_to_writer(store, writer, format, rule_filter)
}

/// Writes filtered repair traces in `format` as newline-delimited JSON to `writer`.
pub fn export_to_writer<W: Write>(
    store: &TelemetryStore,
    mut writer: W,
    format: ExportFormat,
    rule_filter: Option<&str>,
) -> Result<usize, TelemetryError> {
    let traces = store.list_repair_traces()?;
    let filter_lower = rule_filter
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);

    let mut written = 0usize;
    for trace in traces {
        let violated_rules = extract_violated_rules(&trace);
        if let Some(ref needle) = filter_lower {
            let matches_rule = violated_rules
                .iter()
                .any(|r| r.to_ascii_lowercase().contains(needle));
            if !matches_rule {
                continue;
            }
        }

        let record = match format {
            ExportFormat::Dpo => json!({
                "prompt": trace.prompt,
                "chosen": trace.chosen_output,
                "rejected": trace.rejected_output,
                "metadata": {
                    "source_model": trace.model_id,
                    "path_pattern": trace.path_pattern,
                    "violated_rules": violated_rules,
                    "attempts_to_fix": trace.attempts_to_fix,
                }
            }),
            ExportFormat::Sft => json!({
                "messages": [
                    { "role": "user", "content": trace.prompt },
                    { "role": "assistant", "content": trace.chosen_output }
                ],
                "metadata": {
                    "source_model": trace.model_id,
                    "path_pattern": trace.path_pattern,
                    "violated_rules": violated_rules,
                    "attempts_to_fix": trace.attempts_to_fix,
                }
            }),
        };

        writeln!(writer, "{}", serde_json::to_string(&record)?)?;
        written += 1;
    }

    writer.flush()?;
    Ok(written)
}

fn extract_violated_rules(trace: &StoredRepairTrace) -> Vec<String> {
    let mut rules = Vec::new();
    for issue in &trace.diagnostics {
        if !rules.contains(&issue.validator) {
            rules.push(issue.validator.clone());
        }
    }
    rules
}
