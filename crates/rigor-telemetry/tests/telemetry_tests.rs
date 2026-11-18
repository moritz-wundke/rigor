use rigor_core::{GateEventInput, RepairTraceInput, ValidationIssue};
use rigor_telemetry::{normalize_path_pattern, ExportFormat, TelemetryStore};
use serde_json::Value;
use tempfile::TempDir;

fn event(model: &str, path: &str, rule: &str, passed: bool, hint: Option<&str>) -> GateEventInput {
    GateEventInput {
        session_id: Some("s1".to_string()),
        model_id: model.to_string(),
        path_pattern: path.to_string(),
        rule_id: rule.to_string(),
        passed,
        attempt: 0,
        hint_text: hint.map(str::to_string),
    }
}

#[test]
fn path_normalization_extracts_directory_glob_or_wildcard() {
    assert_eq!(
        normalize_path_pattern(Some("src/api/orders.rs")),
        "src/api/*.rs"
    );
    assert_eq!(normalize_path_pattern(Some("./main.py")), "*.py");
    assert_eq!(normalize_path_pattern(None), "*");
    assert_eq!(normalize_path_pattern(Some("")), "*");
}

#[test]
fn cold_start_spike_activation_and_auto_decay_over_window() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join(".rigor/telemetry.db");
    let store = TelemetryStore::open(&db_path).unwrap();

    // 1. Cold start: 4 failures (< min_samples = 5) -> 0 tokens injected (`None`)
    for _ in 0..4 {
        store
            .record_gate_events(&[event(
                "claude-sonnet",
                "src/api/*.rs",
                "schema",
                false,
                Some("/total_amount: must be >= 0"),
            )])
            .unwrap();
    }
    assert_eq!(
        store.render_prompt_injection("claude-sonnet", Some("src/api/orders.rs")),
        None
    );

    // 2. Spike activation: 5th sample makes it 4/5 = 80% >= 40% -> hint activates!
    store
        .record_gate_events(&[event("claude-sonnet", "src/api/*.rs", "schema", true, None)])
        .unwrap();

    let injection = store
        .render_prompt_injection("claude-sonnet", Some("src/api/orders.rs"))
        .expect("adaptive hint must activate at 80% failure rate");
    assert!(injection.contains("[Rigor Adaptive Process Guardrails]:"));
    assert!(injection.contains("[schema] (80% recent fail rate)"));
    assert!(injection.contains("/total_amount: must be >= 0"));

    let summary_active = store.summarize_rules(0.40).unwrap();
    assert_eq!(summary_active.rules.len(), 1);
    assert!(summary_active.rules[0].auto_hint_active);

    // 3. Auto-decay: 28 passing runs push old failures out of window_size = 30 -> back to None
    for _ in 0..28 {
        store
            .record_gate_events(&[event("claude-sonnet", "src/api/*.rs", "schema", true, None)])
            .unwrap();
    }
    assert_eq!(
        store.render_prompt_injection("claude-sonnet", Some("src/api/orders.rs")),
        None
    );

    let summary_decayed = store.summarize_rules(0.40).unwrap();
    assert!(!summary_decayed.rules[0].auto_hint_active);
}

#[test]
fn dpo_and_sft_export_produce_valid_filtered_jsonl() {
    let dir = TempDir::new().unwrap();
    let store = TelemetryStore::open_in_memory().unwrap();

    store
        .record_repair_trace(&RepairTraceInput {
            model_id: "claude-sonnet".to_string(),
            path_pattern: "src/*.json".to_string(),
            prompt: "Return an invoice JSON".to_string(),
            rejected_output: r#"{"price":-5}"#.to_string(),
            chosen_output: r#"{"price":5}"#.to_string(),
            diagnostics: vec![ValidationIssue::new(
                "schema",
                Some("/price".to_string()),
                "-5 < 0",
                false,
            )],
            attempts_to_fix: 1,
        })
        .unwrap();

    store
        .record_repair_trace(&RepairTraceInput {
            model_id: "gpt-4o".to_string(),
            path_pattern: "db/*.sql".to_string(),
            prompt: "Write a SELECT query".to_string(),
            rejected_output: "DROP TABLE users;".to_string(),
            chosen_output: "SELECT id FROM users;".to_string(),
            diagnostics: vec![ValidationIssue::new(
                "sql",
                Some("sql:1".to_string()),
                "destructive DROP disallowed",
                true,
            )],
            attempts_to_fix: 2,
        })
        .unwrap();

    let dpo_path = dir.path().join("train.dpo.jsonl");
    let count_dpo = store
        .export_training_dataset(&dpo_path, ExportFormat::Dpo, None)
        .unwrap();
    assert_eq!(count_dpo, 2);

    let dpo_raw = std::fs::read_to_string(&dpo_path).unwrap();
    let dpo_rows: Vec<Value> = dpo_raw
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(dpo_rows.len(), 2);
    assert_eq!(dpo_rows[0]["prompt"], "Return an invoice JSON");
    assert_eq!(dpo_rows[0]["chosen"], r#"{"price":5}"#);
    assert_eq!(dpo_rows[0]["rejected"], r#"{"price":-5}"#);
    assert_eq!(dpo_rows[0]["metadata"]["violated_rules"][0], "schema");

    // SFT export with `rule_filter = Some("sql")`
    let sft_path = dir.path().join("train.sft.jsonl");
    let count_sft = store
        .export_training_dataset(&sft_path, ExportFormat::Sft, Some("sql"))
        .unwrap();
    assert_eq!(count_sft, 1);

    let sft_raw = std::fs::read_to_string(&sft_path).unwrap();
    let sft_row: Value = serde_json::from_str(sft_raw.lines().next().unwrap()).unwrap();
    assert_eq!(sft_row["messages"][0]["role"], "user");
    assert_eq!(sft_row["messages"][1]["content"], "SELECT id FROM users;");
    assert_eq!(sft_row["metadata"]["attempts_to_fix"], 2);
}
