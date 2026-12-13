//! SQLite WAL telemetry store, adaptive micro-hint selector, and DPO/SFT exporter.

pub mod export;
pub mod store;

pub use export::{export_to_writer, export_training_dataset, ExportFormat};
pub use rigor_core::normalize_path_pattern;
pub use store::{
    format_adaptive_hints, AdaptiveHint, RuleStatRow, StoredRepairTrace, TelemetryError,
    TelemetryStore, TelemetrySummary, TELEMETRY_SCHEMA_VERSION,
};
