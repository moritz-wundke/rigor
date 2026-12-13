use std::fs;
use std::path::Path;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use rigor_core::{
    normalize_path_pattern, GateEventInput, RepairTraceInput, TelemetryConfig, TelemetrySink,
    ValidationIssue,
};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::export::{self, ExportFormat};

/// Errors raised by [`TelemetryStore`] or dataset export operations.
#[derive(Debug, Error)]
pub enum TelemetryError {
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("telemetry store lock poisoned")]
    LockPoisoned,

    #[error("invalid export format `{0}`; expected `dpo` or `sft`")]
    InvalidFormat(String),

    #[error("unsupported telemetry DB schema version {found} (max supported: {supported})")]
    UnsupportedSchemaVersion { found: i32, supported: i32 },
}

/// Current SQLite `PRAGMA user_version` for `.rigor/telemetry.db` (Rigor 1.0 schema).
pub const TELEMETRY_SCHEMA_VERSION: i32 = 1;

/// An active adaptive micro-hint selected for prompt injection.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AdaptiveHint {
    pub rule_id: String,
    pub path_pattern: String,
    pub total_checks: usize,
    pub failures: usize,
    pub fail_rate: f64,
    pub hint_text: String,
}

/// Summary statistics for a single rule displayed by `rigor stats`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RuleStatRow {
    pub rule_id: String,
    pub total_checks: usize,
    pub failures: usize,
    pub fail_rate: f64,
    pub auto_hint_active: bool,
}

/// Aggregated telemetry snapshot for `rigor stats`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TelemetrySummary {
    pub rules: Vec<RuleStatRow>,
    pub repair_traces_count: usize,
}

/// Stored row from `repair_traces` ready for DPO/SFT dataset export.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredRepairTrace {
    pub id: i64,
    pub created_at: i64,
    pub model_id: String,
    pub path_pattern: String,
    pub prompt: String,
    pub rejected_output: String,
    pub chosen_output: String,
    pub diagnostics: Vec<ValidationIssue>,
    pub attempts_to_fix: u8,
}

/// SQLite WAL-backed telemetry store for rule outcomes, adaptive hints, and repair traces.
pub struct TelemetryStore {
    conn: Mutex<Connection>,
    config: TelemetryConfig,
}

impl TelemetryStore {
    /// Opens or creates the telemetry SQLite database at `path` using WAL mode.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, TelemetryError> {
        let config = TelemetryConfig {
            db_path: path.as_ref().to_path_buf(),
            ..Default::default()
        };
        Self::open_with_config(config)
    }

    /// Opens or creates the telemetry database using an explicit [`TelemetryConfig`].
    pub fn open_with_config(config: TelemetryConfig) -> Result<Self, TelemetryError> {
        if let Some(parent) = config
            .db_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
        {
            fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(&config.db_path)?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA busy_timeout = 5000;",
        )?;
        init_schema(&conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
            config,
        })
    }

    /// Opens an ephemeral in-memory telemetry database (primarily for tests).
    pub fn open_in_memory() -> Result<Self, TelemetryError> {
        let conn = Connection::open_in_memory()?;
        init_schema(&conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
            config: TelemetryConfig::default(),
        })
    }

    /// Returns the active [`TelemetryConfig`].
    pub fn config(&self) -> &TelemetryConfig {
        &self.config
    }

    /// Reads the SQLite `PRAGMA user_version` recorded in the telemetry database.
    pub fn schema_version(&self) -> Result<i32, TelemetryError> {
        let guard = self.conn.lock().map_err(|_| TelemetryError::LockPoisoned)?;
        let ver: i32 = guard.query_row("PRAGMA user_version;", [], |row| row.get(0))?;
        Ok(ver)
    }

    /// Records a batch of [`GateEventInput`] rows in a single transaction.
    pub fn record_gate_events(&self, events: &[GateEventInput]) -> Result<(), TelemetryError> {
        if events.is_empty() {
            return Ok(());
        }
        let now = unix_secs_i64();
        let mut guard = self.conn.lock().map_err(|_| TelemetryError::LockPoisoned)?;
        let tx = guard.transaction()?;
        {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO gate_events
                 (created_at, session_id, model_id, path_pattern, rule_id, passed, attempt, hint_text)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            )?;
            for ev in events {
                stmt.execute(params![
                    now,
                    ev.session_id,
                    ev.model_id,
                    ev.path_pattern,
                    ev.rule_id,
                    i32::from(ev.passed),
                    i64::from(ev.attempt),
                    ev.hint_text,
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Records a verified `(rejected, chosen)` repair pair into `repair_traces`.
    pub fn record_repair_trace(&self, trace: &RepairTraceInput) -> Result<(), TelemetryError> {
        let now = unix_secs_i64();
        let diagnostics_json = serde_json::to_string(&trace.diagnostics)?;
        let guard = self.conn.lock().map_err(|_| TelemetryError::LockPoisoned)?;
        guard.execute(
            "INSERT INTO repair_traces
             (created_at, model_id, path_pattern, prompt, rejected_output, chosen_output, diagnostics_json, attempts_to_fix)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                now,
                trace.model_id,
                trace.path_pattern,
                trace.prompt,
                trace.rejected_output,
                trace.chosen_output,
                diagnostics_json,
                i64::from(trace.attempts_to_fix),
            ],
        )?;
        Ok(())
    }

    /// Computes active adaptive micro-hints for `(model_id, file_path)` over the rolling window.
    pub fn select_adaptive_hints(
        &self,
        model_id: &str,
        file_path: Option<&str>,
        window_size: usize,
        min_samples: usize,
        threshold: f64,
        max_hints: usize,
    ) -> Result<Vec<AdaptiveHint>, TelemetryError> {
        if window_size == 0 || max_hints == 0 {
            return Ok(Vec::new());
        }

        let model_filter = if model_id.trim().is_empty() {
            "*"
        } else {
            model_id.trim()
        };
        let path_pattern = normalize_path_pattern(file_path);

        let guard = self.conn.lock().map_err(|_| TelemetryError::LockPoisoned)?;
        let mut stmt = guard.prepare(
            "WITH ranked AS (
                SELECT
                    rule_id,
                    path_pattern,
                    passed,
                    hint_text,
                    id,
                    ROW_NUMBER() OVER (PARTITION BY rule_id ORDER BY id DESC) AS rn
                FROM gate_events
                WHERE attempt = 0
                  AND (?1 = '*' OR model_id = ?1)
                  AND (?2 = '*' OR path_pattern = ?2 OR path_pattern = '*')
            )
            SELECT
                rule_id,
                COUNT(*) AS total_checks,
                SUM(CASE WHEN passed = 0 THEN 1 ELSE 0 END) AS failures,
                COALESCE((
                    SELECT r2.hint_text
                    FROM ranked r2
                    WHERE r2.rule_id = ranked.rule_id
                      AND r2.passed = 0
                      AND r2.hint_text IS NOT NULL
                    ORDER BY r2.id DESC
                    LIMIT 1
                ), 'Verify rule compliance carefully before responding.') AS latest_hint
            FROM ranked
            WHERE rn <= ?3
            GROUP BY rule_id",
        )?;

        let rows = stmt.query_map(
            params![model_filter, path_pattern, window_size as i64],
            |row| {
                let rule_id: String = row.get(0)?;
                let total_checks: usize = row.get::<_, i64>(1)? as usize;
                let failures: usize = row.get::<_, i64>(2)? as usize;
                let hint_text: String = row.get(3)?;
                Ok((rule_id, total_checks, failures, hint_text))
            },
        )?;

        let mut hints = Vec::new();
        for row in rows {
            let (rule_id, total_checks, failures, hint_text) = row?;
            if total_checks < min_samples || total_checks == 0 {
                continue;
            }
            let fail_rate = failures as f64 / total_checks as f64;
            if fail_rate >= threshold {
                hints.push(AdaptiveHint {
                    rule_id,
                    path_pattern: path_pattern.clone(),
                    total_checks,
                    failures,
                    fail_rate,
                    hint_text,
                });
            }
        }

        hints.sort_by(|a, b| {
            b.fail_rate
                .total_cmp(&a.fail_rate)
                .then_with(|| b.failures.cmp(&a.failures))
                .then_with(|| a.rule_id.cmp(&b.rule_id))
        });
        hints.truncate(max_hints);
        Ok(hints)
    }

    /// Renders compact prompt injection instructions if any rule breaches the configured threshold.
    pub fn render_prompt_injection(
        &self,
        model_id: &str,
        file_path: Option<&str>,
    ) -> Option<String> {
        if !self.config.adaptive_hints_enabled {
            return None;
        }
        let hints = self
            .select_adaptive_hints(
                model_id,
                file_path,
                self.config.adaptive_window_size,
                self.config.adaptive_min_samples,
                self.config.adaptive_fail_threshold,
                self.config.adaptive_max_hints,
            )
            .ok()?;
        format_adaptive_hints(&hints)
    }

    /// Summarizes per-rule attempt-0 statistics and captured repair pairs for `rigor stats`.
    pub fn summarize_rules(&self, threshold: f64) -> Result<TelemetrySummary, TelemetryError> {
        let guard = self.conn.lock().map_err(|_| TelemetryError::LockPoisoned)?;
        let window_size = self.config.adaptive_window_size as i64;
        let min_samples = self.config.adaptive_min_samples;

        let mut stmt = guard.prepare(
            "WITH ranked AS (
                SELECT
                    rule_id,
                    passed,
                    ROW_NUMBER() OVER (PARTITION BY rule_id ORDER BY id DESC) AS rn
                FROM gate_events
                WHERE attempt = 0
            )
            SELECT
                rule_id,
                COUNT(*) AS total_checks,
                SUM(CASE WHEN passed = 0 THEN 1 ELSE 0 END) AS failures
            FROM ranked
            WHERE rn <= ?1
            GROUP BY rule_id
            ORDER BY failures DESC, rule_id ASC",
        )?;

        let mut rules = Vec::new();
        let rows = stmt.query_map(params![window_size], |row| {
            let rule_id: String = row.get(0)?;
            let total_checks: usize = row.get::<_, i64>(1)? as usize;
            let failures: usize = row.get::<_, i64>(2)? as usize;
            Ok((rule_id, total_checks, failures))
        })?;

        for row in rows {
            let (rule_id, total_checks, failures) = row?;
            let fail_rate = if total_checks == 0 {
                0.0
            } else {
                failures as f64 / total_checks as f64
            };
            let auto_hint_active = total_checks >= min_samples && fail_rate >= threshold;
            rules.push(RuleStatRow {
                rule_id,
                total_checks,
                failures,
                fail_rate,
                auto_hint_active,
            });
        }

        let repair_traces_count: usize =
            guard.query_row("SELECT COUNT(*) FROM repair_traces", [], |r| {
                r.get::<_, i64>(0).map(|n| n as usize)
            })?;

        Ok(TelemetrySummary {
            rules,
            repair_traces_count,
        })
    }

    /// Loads all captured repair traces ordered chronologically.
    pub fn list_repair_traces(&self) -> Result<Vec<StoredRepairTrace>, TelemetryError> {
        let guard = self.conn.lock().map_err(|_| TelemetryError::LockPoisoned)?;
        let mut stmt = guard.prepare(
            "SELECT id, created_at, model_id, path_pattern, prompt, rejected_output, chosen_output, diagnostics_json, attempts_to_fix
             FROM repair_traces
             ORDER BY id ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            let diag_raw: String = row.get(7)?;
            let diagnostics: Vec<ValidationIssue> =
                serde_json::from_str(&diag_raw).unwrap_or_default();
            Ok(StoredRepairTrace {
                id: row.get(0)?,
                created_at: row.get(1)?,
                model_id: row.get(2)?,
                path_pattern: row.get(3)?,
                prompt: row.get(4)?,
                rejected_output: row.get(5)?,
                chosen_output: row.get(6)?,
                diagnostics,
                attempts_to_fix: row.get::<_, i64>(8)? as u8,
            })
        })?;

        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Exports captured repair traces as DPO or SFT JSONL to `out_path`.
    pub fn export_training_dataset(
        &self,
        out_path: &Path,
        format: ExportFormat,
        rule_filter: Option<&str>,
    ) -> Result<usize, TelemetryError> {
        export::export_training_dataset(self, out_path, format, rule_filter)
    }
}

impl TelemetrySink for TelemetryStore {
    fn render_prompt_injection(&self, model_id: &str, file_path: Option<&str>) -> Option<String> {
        TelemetryStore::render_prompt_injection(self, model_id, file_path)
    }

    fn record_gate_events(&self, events: &[GateEventInput]) {
        let _ = TelemetryStore::record_gate_events(self, events);
    }

    fn record_repair_trace(&self, trace: &RepairTraceInput) {
        let _ = TelemetryStore::record_repair_trace(self, trace);
    }
}

/// Formats active adaptive hints into a compact guardrail injection block.
pub fn format_adaptive_hints(hints: &[AdaptiveHint]) -> Option<String> {
    if hints.is_empty() {
        return None;
    }
    let mut lines = Vec::with_capacity(hints.len() + 1);
    lines.push("[Rigor Adaptive Process Guardrails]:".to_string());
    for hint in hints {
        let pct = (hint.fail_rate * 100.0).round() as u64;
        lines.push(format!(
            "- [{}] ({pct}% recent fail rate): {}",
            hint.rule_id, hint.hint_text
        ));
    }
    Some(lines.join("\n"))
}

fn init_schema(conn: &Connection) -> Result<(), TelemetryError> {
    let current_version: i32 = conn.query_row("PRAGMA user_version;", [], |row| row.get(0))?;
    if current_version > TELEMETRY_SCHEMA_VERSION {
        return Err(TelemetryError::UnsupportedSchemaVersion {
            found: current_version,
            supported: TELEMETRY_SCHEMA_VERSION,
        });
    }

    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS gate_events (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            created_at INTEGER NOT NULL,
            session_id TEXT,
            model_id TEXT NOT NULL,
            path_pattern TEXT NOT NULL,
            rule_id TEXT NOT NULL,
            passed INTEGER NOT NULL,
            attempt INTEGER NOT NULL,
            hint_text TEXT
        );
        CREATE INDEX IF NOT EXISTS idx_gate_events_lookup
            ON gate_events (model_id, path_pattern, rule_id, id DESC);

        CREATE TABLE IF NOT EXISTS repair_traces (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            created_at INTEGER NOT NULL,
            model_id TEXT NOT NULL,
            path_pattern TEXT NOT NULL,
            prompt TEXT NOT NULL,
            rejected_output TEXT NOT NULL,
            chosen_output TEXT NOT NULL,
            diagnostics_json TEXT NOT NULL,
            attempts_to_fix INTEGER NOT NULL
        );",
    )?;

    if current_version < TELEMETRY_SCHEMA_VERSION {
        conn.pragma_update(None, "user_version", TELEMETRY_SCHEMA_VERSION)?;
    }
    Ok(())
}

fn unix_secs_i64() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn initializes_and_verifies_sqlite_user_version() {
        let dir = TempDir::new().unwrap();
        let db_path = dir.path().join("telemetry.db");

        // Simulate a pre-1.0 DB with user_version = 0 and existing table
        {
            let raw = Connection::open(&db_path).unwrap();
            raw.execute_batch(
                "CREATE TABLE gate_events (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    created_at INTEGER NOT NULL,
                    session_id TEXT,
                    model_id TEXT NOT NULL,
                    path_pattern TEXT NOT NULL,
                    rule_id TEXT NOT NULL,
                    passed INTEGER NOT NULL,
                    attempt INTEGER NOT NULL,
                    hint_text TEXT
                );",
            )
            .unwrap();
        }

        let store = TelemetryStore::open(&db_path).unwrap();
        assert_eq!(store.schema_version().unwrap(), TELEMETRY_SCHEMA_VERSION);
        drop(store);

        // Simulate a newer incompatible major schema version
        {
            let raw = Connection::open(&db_path).unwrap();
            raw.pragma_update(None, "user_version", 99_i32).unwrap();
        }
        let err = match TelemetryStore::open(&db_path) {
            Ok(_) => panic!("expected UnsupportedSchemaVersion error"),
            Err(e) => e,
        };
        assert!(matches!(
            err,
            TelemetryError::UnsupportedSchemaVersion {
                found: 99,
                supported: TELEMETRY_SCHEMA_VERSION
            }
        ));
    }
}
