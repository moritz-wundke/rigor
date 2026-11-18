use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::types::{FailMode, RigorLevel, TokenUsage};

static REQUEST_SEQ: AtomicU64 = AtomicU64::new(1);

/// Per-attempt telemetry captured inside an [`AuditReceipt`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttemptRecord {
    pub attempt: u8,
    pub model: String,
    pub escalated: bool,
    pub issue_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision_action: Option<String>,
    pub duration_ms: u64,
    #[serde(default)]
    pub gate_overhead_us: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage: Option<TokenUsage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_traces: Option<Vec<String>>,
}

/// Structured, zero-secret JSONL-serializable audit receipt for a single execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditReceipt {
    pub request_id: String,
    pub timestamp_unix_ms: u64,
    pub rigor_level: RigorLevel,
    pub fail_mode: FailMode,
    pub attempts: u8,
    pub escalated: bool,
    pub verified: bool,
    pub models_used: Vec<String>,
    pub validators_executed: Vec<String>,
    pub per_attempt_issue_counts: Vec<usize>,
    pub attempt_records: Vec<AttemptRecord>,
    pub duration_ms: u64,
    #[serde(default)]
    pub total_gate_overhead_us: u64,
    #[serde(default)]
    pub total_input_tokens: u64,
    #[serde(default)]
    pub total_output_tokens: u64,
    #[serde(default)]
    pub adaptive_hints_injected: bool,
}

impl AuditReceipt {
    /// Generates a unique monotonic request ID and current UTC millisecond timestamp.
    pub fn new_request_meta() -> (String, u64) {
        let unix_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let seq = REQUEST_SEQ.fetch_add(1, Ordering::Relaxed);
        (format!("rig-{unix_ms:x}-{seq:04x}"), unix_ms)
    }
}

/// Converts a concrete file path into a structural glob pattern (e.g., `"src/api/orders.rs"` -> `"src/api/*.rs"`).
pub fn normalize_path_pattern(path: Option<&str>) -> String {
    let Some(raw) = path.map(str::trim).filter(|s| !s.is_empty()) else {
        return "*".to_string();
    };
    let normalized = raw.replace('\\', "/");
    let stripped = normalized.strip_prefix("./").unwrap_or(&normalized);

    let (dir, file) = match stripped.rfind('/') {
        Some(idx) => (&stripped[..idx], &stripped[idx + 1..]),
        None => ("", stripped),
    };

    let ext = file
        .rfind('.')
        .filter(|&dot| dot > 0 && dot + 1 < file.len())
        .map(|dot| &file[dot + 1..]);

    match (dir.is_empty(), ext) {
        (true, Some(e)) => format!("*.{e}"),
        (true, None) => "*".to_string(),
        (false, Some(e)) => format!("{dir}/*.{e}"),
        (false, None) => format!("{dir}/*"),
    }
}
