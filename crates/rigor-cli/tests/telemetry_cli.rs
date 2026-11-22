use std::io::Write;
use std::process::{Command, Stdio};

use serde_json::{json, Value};
use tempfile::TempDir;

fn rigor_bin() -> &'static str {
    env!("CARGO_BIN_EXE_rigor")
}

fn run_hook(
    dir: &std::path::Path,
    db_path: &std::path::Path,
    payload: &Value,
) -> std::process::Output {
    let mut child = Command::new(rigor_bin())
        .current_dir(dir)
        .args([
            "--db",
            db_path.to_str().unwrap(),
            "hook",
            "--agent",
            "claude",
            "post-tool",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(serde_json::to_string(payload).unwrap().as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

#[test]
fn hook_fail_then_fix_populates_telemetry_stats_dataset_and_mcp_hints() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join(".rigor/telemetry.db");

    std::fs::write(
        dir.path().join("rigor.toml"),
        "[default]\nlevel = \"L2\"\n[validators.ast]\nlanguages = [\"rust\"]\n",
    )
    .unwrap();
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    let target = dir.path().join("src/lib.rs");

    let session = format!("tel-cli-{}", std::process::id());
    let state_file = std::env::temp_dir().join(format!("rigor-hook-{session}.json"));
    let _ = std::fs::remove_file(&state_file);

    // 1. Fail Attempt 0 (`post-tool` exit 2)
    std::fs::write(&target, "pub fn broken( { }\n").unwrap();
    let fail_out = run_hook(
        dir.path(),
        &db_path,
        &json!({
            "session_id": session,
            "hook_event_name": "PostToolUse",
            "tool_name": "Write",
            "tool_input": { "file_path": "src/lib.rs" }
        }),
    );
    assert_eq!(fail_out.status.code(), Some(2));

    // 2. Fix and pass (`post-tool` exit 0) -> captures verified repair pair
    std::fs::write(&target, "pub fn fixed() -> i32 { 7 }\n").unwrap();
    let pass_out = run_hook(
        dir.path(),
        &db_path,
        &json!({
            "session_id": session,
            "hook_event_name": "PostToolUse",
            "tool_name": "Write",
            "tool_input": { "file_path": "src/lib.rs" }
        }),
    );
    assert_eq!(pass_out.status.code(), Some(0));

    // 3. `rigor stats` prints table + repair pair count = 1
    let stats_out = Command::new(rigor_bin())
        .current_dir(dir.path())
        .args(["--db", db_path.to_str().unwrap(), "stats"])
        .output()
        .unwrap();
    assert!(stats_out.status.success());
    let stats_stdout = String::from_utf8_lossy(&stats_out.stdout);
    assert!(stats_stdout.contains("ast"), "stats: {stats_stdout}");
    assert!(
        stats_stdout.contains("Verified DPO/SFT repair pairs: 1"),
        "stats: {stats_stdout}"
    );

    // 4. `rigor export-dataset --format dpo` & `sft` export the captured pair
    let dpo_path = dir.path().join("dpo.jsonl");
    let exp_out = Command::new(rigor_bin())
        .current_dir(dir.path())
        .args([
            "--db",
            db_path.to_str().unwrap(),
            "export-dataset",
            "--format",
            "dpo",
            "--output",
            dpo_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(exp_out.status.success());
    let dpo_row: Value =
        serde_json::from_str(std::fs::read_to_string(&dpo_path).unwrap().trim()).unwrap();
    assert_eq!(dpo_row["rejected"], "pub fn broken( { }\n");
    assert_eq!(dpo_row["chosen"], "pub fn fixed() -> i32 { 7 }\n");
    assert_eq!(dpo_row["metadata"]["violated_rules"][0], "ast");

    let sft_path = dir.path().join("sft.jsonl");
    let sft_out = Command::new(rigor_bin())
        .current_dir(dir.path())
        .args([
            "--db",
            db_path.to_str().unwrap(),
            "export-dataset",
            "--format",
            "sft",
            "--rule",
            "ast",
            "--output",
            sft_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(sft_out.status.success());
    let sft_row: Value =
        serde_json::from_str(std::fs::read_to_string(&sft_path).unwrap().trim()).unwrap();
    assert_eq!(
        sft_row["messages"][1]["content"],
        "pub fn fixed() -> i32 { 7 }\n"
    );

    // 5. Trigger 4 more attempt-0 AST failures -> fail rate reaches 5/5 (100% >= 40%)
    //    and verify `rigor mcp` `get_adaptive_hints` activates!
    for i in 0..4 {
        let _ = std::fs::remove_file(
            std::env::temp_dir().join(format!("rigor-hook-{session}-{i}.json")),
        );
        let extra = dir.path().join(format!("src/bad_{i}.rs"));
        std::fs::write(&extra, "fn oops( { }\n").unwrap();
        let res = run_hook(
            dir.path(),
            &db_path,
            &json!({
                "session_id": format!("{session}-{i}"),
                "hook_event_name": "PostToolUse",
                "tool_name": "Write",
                "tool_input": { "file_path": format!("src/bad_{i}.rs") }
            }),
        );
        assert_eq!(res.status.code(), Some(2));
    }

    let mut mcp = Command::new(rigor_bin())
        .current_dir(dir.path())
        .args([
            "--db",
            db_path.to_str().unwrap(),
            "mcp",
            "--workspace",
            dir.path().to_str().unwrap(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut stdin = mcp.stdin.take().unwrap();
        let req = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "get_adaptive_hints",
                "arguments": { "path": "src/other.rs" }
            }
        });
        writeln!(stdin, "{}", serde_json::to_string(&req).unwrap()).unwrap();
    }
    let mcp_out = mcp.wait_with_output().unwrap();
    assert!(mcp_out.status.success());
    let resp: Value =
        serde_json::from_str(String::from_utf8(mcp_out.stdout).unwrap().trim()).unwrap();
    let payload_text = resp["result"]["content"][0]["text"].as_str().unwrap();
    let parsed: Value = serde_json::from_str(payload_text).unwrap();
    assert_eq!(parsed["status"], "active");
    assert_eq!(parsed["hints"][0]["rule_id"], "ast");

    // 6. Repair remaining src/bad_*.rs files and run `rigor distill` CLI end-to-end
    for i in 0..4 {
        let extra = dir.path().join(format!("src/bad_{i}.rs"));
        std::fs::write(&extra, format!("pub fn ok_{i}() -> i32 {{ {i} }}\n")).unwrap();
        // Record matching repair pairs for `rigor distill`
        let res = run_hook(
            dir.path(),
            &db_path,
            &json!({
                "session_id": format!("{session}-{i}"),
                "hook_event_name": "PostToolUse",
                "tool_name": "Write",
                "tool_input": { "file_path": format!("src/bad_{i}.rs") }
            }),
        );
        assert_eq!(res.status.code(), Some(0));
        let _ = std::fs::remove_file(
            std::env::temp_dir().join(format!("rigor-hook-{session}-{i}.json")),
        );
    }

    let wasm_out = dir.path().join(".rigor/packs/custom-invariants.wasm");
    let distill_out = Command::new(rigor_bin())
        .current_dir(dir.path())
        .args([
            "--db",
            db_path.to_str().unwrap(),
            "distill",
            "--min-occurrences",
            "3",
            "--out",
            wasm_out.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        distill_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&distill_out.stderr)
    );
    let distill_stderr = String::from_utf8_lossy(&distill_out.stderr);
    assert!(
        distill_stderr.contains("sha256:"),
        "expected sha256 output, got: {distill_stderr}"
    );
    assert!(wasm_out.is_file());

    let _ = std::fs::remove_file(&state_file);
}
