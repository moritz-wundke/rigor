use rigor_core::{RepairTraceInput, ValidationIssue};
use rigor_distill::{
    run_distill_pipeline, synthesize_rule_from_cluster, DistillOptions, FalsePositiveOracle,
    PackRule, RuleEvaluator, RulePackManifest, TraceMiner, WasmPackEmitter, MINIMAL_WASM_HEADER,
};
use rigor_rule_vm_guest::RIGOR_RULES_SECTION;
use rigor_telemetry::TelemetryStore;
use rigor_validators::extract_custom_section_host;
use tempfile::TempDir;

#[test]
fn trace_miner_clusters_recurring_mistakes_and_ignores_singletons() {
    let store = TelemetryStore::open_in_memory().unwrap();
    for (idx, name) in ["alpha", "beta", "gamma"].iter().enumerate() {
        store
            .record_repair_trace(&RepairTraceInput {
                model_id: "claude-sonnet".to_string(),
                path_pattern: "src/*.rs".to_string(),
                prompt: format!("Write fn {name}"),
                rejected_output: format!("pub fn {name}() {{ get_{idx}().unwrap(); }}"),
                chosen_output: format!("pub fn {name}() -> Option<i32> {{ get_{idx}() }}"),
                diagnostics: vec![ValidationIssue::new("rhai", None, "No .unwrap()", false)],
                attempts_to_fix: 1,
            })
            .unwrap();
    }
    // Singleton different mistake (< min_occurrences = 3)
    store
        .record_repair_trace(&RepairTraceInput {
            model_id: "claude-sonnet".to_string(),
            path_pattern: "src/*.rs".to_string(),
            prompt: "Write fn once".to_string(),
            rejected_output: "pub fn once() { todo!(); }".to_string(),
            chosen_output: "pub fn once() -> i32 { 1 }".to_string(),
            diagnostics: vec![ValidationIssue::new("rhai", None, "No todo!()", false)],
            attempts_to_fix: 1,
        })
        .unwrap();

    let (clusters, _) = TraceMiner::mine_from_store(&store, 3).unwrap();
    assert_eq!(clusters.len(), 1);
    assert_eq!(clusters[0].rejected_samples.len(), 3);
    assert!(clusters[0]
        .removed_patterns
        .contains(&".unwrap()".to_string()));

    let rule = synthesize_rule_from_cluster(1, &clusters[0]).unwrap();
    assert_eq!(
        rule.evaluator,
        RuleEvaluator::ContainsDeny {
            needle: ".unwrap()".to_string()
        }
    );
}

#[test]
fn false_positive_oracle_rejects_repo_false_positives_and_accepts_clean_rules() {
    let dir = TempDir::new().unwrap();
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    std::fs::create_dir_all(dir.path().join("target/debug")).unwrap();

    // Clean live repository file contains `return Ok(())` AND does NOT contain `todo!()`.
    std::fs::write(
        dir.path().join("src/clean.rs"),
        "pub fn healthy() -> Result<(), ()> { Ok(()) }\n",
    )
    .unwrap();
    // Ignored `target/` artifact contains `todo!()` and MUST be skipped by oracle.
    std::fs::write(
        dir.path().join("target/debug/generated.rs"),
        "pub fn ignored() { todo!(); }\n",
    )
    .unwrap();

    let rejected = vec![
        "fn a() { todo!(); }".to_string(),
        "fn b() { todo!(); }".to_string(),
        "fn c() { todo!(); }".to_string(),
    ];
    let chosen_str = "fn a() -> i32 { 1 }";
    let chosen = vec![("src/*.rs", chosen_str)];

    // Rule matching `Ok(())` fails on live repo file `src/clean.rs` -> REJECTED!
    let bad_rule = PackRule {
        id: "overbroad".to_string(),
        path_glob: "src/*.rs".to_string(),
        evaluator: RuleEvaluator::ContainsDeny {
            needle: "Ok(())".to_string(),
        },
        message: "Overbroad".to_string(),
        remediation_hint: None,
        fatal: false,
    };
    let bad_res =
        FalsePositiveOracle::verify_candidate_rule(&bad_rule, &rejected, &chosen, Some(dir.path()));
    assert!(!bad_res.accepted);

    // Zero-FP rule with 100% negative recall -> ACCEPTED!
    let good_rule = PackRule {
        id: "no_todo".to_string(),
        path_glob: "src/*.rs".to_string(),
        evaluator: RuleEvaluator::ContainsDeny {
            needle: "todo!()".to_string(),
        },
        message: "Avoid todo!()".to_string(),
        remediation_hint: None,
        fatal: false,
    };
    let good_res = FalsePositiveOracle::verify_candidate_rule(
        &good_rule,
        &rejected,
        &chosen,
        Some(dir.path()),
    );
    assert!(good_res.accepted);
    assert_eq!(good_res.negative_recall, 1.0);
    assert_eq!(good_res.chosen_false_positives, 0);
    assert_eq!(good_res.repo_false_positives, 0);
    assert_eq!(good_res.repo_files_scanned, 1);
}

#[test]
fn wasm_pack_emitter_and_distill_pipeline_roundtrip_with_host_extractor() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join(".rigor/telemetry.db");
    let out_path = dir.path().join(".rigor/packs/custom-invariants.wasm");
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    std::fs::write(
        dir.path().join("src/ok.rs"),
        "pub fn valid() -> i32 { 1 }\n",
    )
    .unwrap();

    let store = TelemetryStore::open(&db_path).unwrap();
    for i in 0..3 {
        store
            .record_repair_trace(&RepairTraceInput {
                model_id: "claude-sonnet".to_string(),
                path_pattern: "src/*.rs".to_string(),
                prompt: "Implement fn".to_string(),
                rejected_output: format!("pub fn f{i}() {{ panic!(); }}"),
                chosen_output: format!("pub fn f{i}() -> i32 {{ {i} }}"),
                diagnostics: vec![ValidationIssue::new("rhai", None, "No panic!()", false)],
                attempts_to_fix: 1,
            })
            .unwrap();
    }

    let report = run_distill_pipeline(&DistillOptions {
        db_path,
        out_path: out_path.clone(),
        pack_name: "distilled_invariants".to_string(),
        min_occurrences: 3,
        workspace_root: Some(dir.path().to_path_buf()),
        base_wasm_path: None,
    })
    .unwrap();

    assert_eq!(report.clusters_found, 1);
    assert_eq!(report.accepted_rules.len(), 1);
    assert!(report.rejected_rules.is_empty());
    let sha = report.wasm_sha256.unwrap();
    assert_eq!(sha.len(), 64);
    assert!(sha.chars().all(|c| c.is_ascii_hexdigit()));

    // Verify written .wasm file parses cleanly via rigor-validators' host custom section extractor!
    let wasm_bytes = std::fs::read(&out_path).unwrap();
    assert!(wasm_bytes.starts_with(MINIMAL_WASM_HEADER));
    let section = extract_custom_section_host(&wasm_bytes, RIGOR_RULES_SECTION).unwrap();
    let decoded: RulePackManifest = serde_json::from_slice(&section).unwrap();
    assert_eq!(decoded.pack_name, "distilled_invariants");
    assert_eq!(decoded.rules.len(), 1);

    // Direct emitter smoke check
    let (_, direct_sha) = WasmPackEmitter::build_pack_bytes(MINIMAL_WASM_HEADER, &decoded).unwrap();
    assert_eq!(direct_sha, sha);

    // End-to-end execution check: the distilled .wasm (built with base_wasm_path = None)
    // must load and enforce rules directly inside WasmValidator!
    let rt = tokio::runtime::Runtime::new().unwrap();
    let validator = rigor_validators::WasmValidator::from_config(
        "distilled_invariants",
        &out_path,
        None,
        &rigor_core::CustomValidatorConfig::default(),
    )
    .unwrap();
    let bad = rt.block_on(rigor_core::Validator::validate(
        &validator,
        &rigor_core::ValidationContext {
            candidate: "pub fn bad() { panic!(); }".to_string(),
            file_path: Some(std::path::PathBuf::from("src/bad.rs")),
            ..Default::default()
        },
    ));
    let issues = bad.unwrap_err();
    assert_eq!(issues.len(), 1);
    assert!(issues[0].rule_id.is_some());

    let ok = rt.block_on(rigor_core::Validator::validate(
        &validator,
        &rigor_core::ValidationContext {
            candidate: "pub fn good() -> i32 { 42 }".to_string(),
            file_path: Some(std::path::PathBuf::from("src/good.rs")),
            ..Default::default()
        },
    ));
    assert!(ok.is_ok());
}
