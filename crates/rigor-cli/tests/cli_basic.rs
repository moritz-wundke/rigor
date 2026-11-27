use std::io::Write;
use std::process::{Command, Stdio};

use serde_json::{json, Value};
use tempfile::TempDir;

fn rigor_bin() -> &'static str {
    env!("CARGO_BIN_EXE_rigor")
}

#[test]
fn cli_init_creates_config_and_refuses_overwrite_without_force() {
    let dir = TempDir::new().unwrap();

    let out = Command::new(rigor_bin())
        .current_dir(dir.path())
        .args(["init", "--preset", "fintech"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(dir.path().join("rigor.toml").exists());
    assert!(dir.path().join("schemas/output.schema.json").exists());

    // Re-running without --force must fail cleanly
    let second = Command::new(rigor_bin())
        .current_dir(dir.path())
        .arg("init")
        .output()
        .unwrap();
    assert!(!second.status.success());

    // Re-running with --force succeeds
    let forced = Command::new(rigor_bin())
        .current_dir(dir.path())
        .args(["init", "--force", "--preset", "rust"])
        .output()
        .unwrap();
    assert!(forced.status.success());
    let toml_text = std::fs::read_to_string(dir.path().join("rigor.toml")).unwrap();
    assert!(toml_text.contains("cargo check --message-format=json"));

    // Auto-detection picks rust when Cargo.toml is present
    let auto_dir = TempDir::new().unwrap();
    std::fs::write(
        auto_dir.path().join("Cargo.toml"),
        "[package]\nname=\"x\"\n",
    )
    .unwrap();
    let auto_out = Command::new(rigor_bin())
        .current_dir(auto_dir.path())
        .args(["init", "--preset", "auto"])
        .output()
        .unwrap();
    assert!(auto_out.status.success());
    let auto_toml = std::fs::read_to_string(auto_dir.path().join("rigor.toml")).unwrap();
    assert!(auto_toml.contains("preset: rust"));

    // Auto-detection picks unity when ProjectSettings/ProjectVersion.txt is present
    let unity_dir = TempDir::new().unwrap();
    std::fs::create_dir_all(unity_dir.path().join("ProjectSettings")).unwrap();
    std::fs::write(
        unity_dir.path().join("ProjectSettings/ProjectVersion.txt"),
        "m_EditorVersion: 6000.0.1f1\n",
    )
    .unwrap();
    let unity_out = Command::new(rigor_bin())
        .current_dir(unity_dir.path())
        .args(["init", "--preset", "auto"])
        .output()
        .unwrap();
    assert!(unity_out.status.success());
    let unity_toml = std::fs::read_to_string(unity_dir.path().join("rigor.toml")).unwrap();
    assert!(unity_toml.contains("preset: unity"));
    assert!(unity_toml.contains("unity-architecture"));
}

#[test]
fn cli_validate_passes_and_fails_with_json_issues() {
    let dir = TempDir::new().unwrap();
    std::fs::write(
        dir.path().join("schema.json"),
        r#"{"type":"object","required":["price"],"properties":{"price":{"type":"number","minimum":0}}}"#,
    )
    .unwrap();
    std::fs::write(dir.path().join("valid.json"), r#"{"price": 12.5}"#).unwrap();
    std::fs::write(dir.path().join("invalid.json"), r#"{"price": -3}"#).unwrap();

    let ok_out = Command::new(rigor_bin())
        .current_dir(dir.path())
        .args([
            "validate",
            "--file",
            "valid.json",
            "--schema",
            "schema.json",
            "--level",
            "L1",
        ])
        .output()
        .unwrap();
    assert_eq!(ok_out.status.code(), Some(0));

    let bad_out = Command::new(rigor_bin())
        .current_dir(dir.path())
        .args([
            "check",
            "--file",
            "invalid.json",
            "--schema",
            "schema.json",
            "--level",
            "L1",
            "--json",
        ])
        .output()
        .unwrap();
    assert_eq!(bad_out.status.code(), Some(1));

    let parsed: Value = serde_json::from_slice(&bad_out.stdout).unwrap();
    assert_eq!(parsed["passed"], false);
    assert_eq!(parsed["issues"][0]["validator"], "schema");
    assert_eq!(parsed["issues"][0]["path"], "/price");

    // Stdin + --hook-style must exit with code 2 on failure
    let mut hook_child = Command::new(rigor_bin())
        .current_dir(dir.path())
        .args([
            "validate",
            "--stdin",
            "--schema",
            "schema.json",
            "--level",
            "L1",
            "--hook-style",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    hook_child
        .stdin
        .take()
        .unwrap()
        .write_all(br#"{"price": -10}"#)
        .unwrap();
    let hook_out = hook_child.wait_with_output().unwrap();
    assert_eq!(hook_out.status.code(), Some(2));

    // --level off passes even broken content
    let off_out = Command::new(rigor_bin())
        .current_dir(dir.path())
        .args(["validate", "--file", "invalid.json", "--level", "off"])
        .output()
        .unwrap();
    assert_eq!(off_out.status.code(), Some(0));

    // Explicit --config in another directory resolves relative schema paths from config dir
    let cfg_dir = TempDir::new().unwrap();
    std::fs::create_dir_all(cfg_dir.path().join("schemas")).unwrap();
    std::fs::write(
        cfg_dir.path().join("schemas/output.schema.json"),
        r#"{"type":"object","required":["price"],"properties":{"price":{"type":"number","minimum":0}}}"#,
    )
    .unwrap();
    std::fs::write(
        cfg_dir.path().join("rigor.toml"),
        "[default]\nlevel = \"L1\"\n[validators.schema]\npath = \"./schemas/output.schema.json\"\n",
    )
    .unwrap();
    let other_cwd = TempDir::new().unwrap();
    let target_file = other_cwd.path().join("bad.json");
    std::fs::write(&target_file, r#"{"price": -1}"#).unwrap();
    let cfg_out = Command::new(rigor_bin())
        .current_dir(other_cwd.path())
        .args([
            "--config",
            cfg_dir.path().join("rigor.toml").to_str().unwrap(),
            "validate",
            "--file",
            target_file.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(cfg_out.status.code(), Some(1));
}

#[test]
fn cli_mcp_stdio_handles_initialize_list_verify_and_traversal_guard() {
    let dir = TempDir::new().unwrap();
    std::fs::create_dir_all(dir.path().join("schemas")).unwrap();
    std::fs::write(
        dir.path().join("schemas/output.schema.json"),
        r#"{"type":"object","required":["ok"],"properties":{"ok":{"type":"boolean"}}}"#,
    )
    .unwrap();
    std::fs::write(
        dir.path().join("rigor.toml"),
        "[default]\nlevel = \"L1\"\n[validators.schema]\npath = \"./schemas/output.schema.json\"\n",
    )
    .unwrap();
    std::fs::write(dir.path().join("ok.json"), r#"{"ok": true}"#).unwrap();
    std::fs::write(dir.path().join("bad.json"), r#"{"ok": "nope"}"#).unwrap();

    let caller_cwd = TempDir::new().unwrap();
    let mut child = Command::new(rigor_bin())
        .current_dir(caller_cwd.path())
        .args(["mcp", "--workspace", dir.path().to_str().unwrap()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    {
        let mut stdin = child.stdin.take().unwrap();
        let reqs = [
            json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }),
            json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
            json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
            json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "verify_output",
                    "arguments": {
                        "candidate": "{\"price\": -1}",
                        "level": "L1",
                        "schema": {
                            "type": "object",
                            "properties": { "price": { "type": "number", "minimum": 0 } }
                        }
                    }
                }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": {
                    "name": "verify_output",
                    "arguments": {
                        "candidate": "{\"price\": 10}",
                        "level": "L1",
                        "schema": {
                            "type": "object",
                            "properties": { "price": { "type": "number", "minimum": 0 } }
                        }
                    }
                }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 5,
                "method": "tools/call",
                "params": {
                    "name": "validate_file",
                    "arguments": { "path": "../etc/passwd" }
                }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 6,
                "method": "tools/call",
                "params": {
                    "name": "validate_file",
                    "arguments": { "path": "ok.json" }
                }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 7,
                "method": "tools/call",
                "params": {
                    "name": "validate_file",
                    "arguments": { "path": "bad.json" }
                }
            }),
            json!({ "jsonrpc": "2.0", "id": 8, "method": "unknown/method" }),
            json!({
                "jsonrpc": "2.0",
                "id": 9,
                "method": "tools/call",
                "params": { "name": "verify_output", "arguments": {} }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 10,
                "method": "tools/call",
                "params": {
                    "name": "get_adaptive_hints",
                    "arguments": { "path": "src/api/orders.rs" }
                }
            }),
        ];

        for r in reqs {
            writeln!(stdin, "{}", serde_json::to_string(&r).unwrap()).unwrap();
        }
        stdin.flush().unwrap();
    }

    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout_str = String::from_utf8(output.stdout).unwrap();
    let lines: Vec<Value> = stdout_str
        .lines()
        .map(|l| serde_json::from_str(l).expect("every stdout line must be strict JSON-RPC"))
        .collect();

    // 10 responses (notification id=None produced no line)
    assert_eq!(lines.len(), 10);
    assert_eq!(lines[0]["id"], 1);
    assert_eq!(lines[0]["result"]["serverInfo"]["name"], "rigor");

    assert_eq!(lines[1]["id"], 2);
    let tools = lines[1]["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 3);

    // verify_output invalid -> isError: true
    assert_eq!(lines[2]["id"], 3);
    assert_eq!(lines[2]["result"]["isError"], true);

    // verify_output valid -> isError: false
    assert_eq!(lines[3]["id"], 4);
    assert_eq!(lines[3]["result"]["isError"], false);

    // validate_file path traversal -> JSON-RPC -32602 error
    assert_eq!(lines[4]["id"], 5);
    assert_eq!(lines[4]["error"]["code"], -32602);

    // validate_file ok.json -> isError: false
    assert_eq!(lines[5]["id"], 6);
    assert_eq!(lines[5]["result"]["isError"], false);

    // validate_file bad.json against workspace rigor.toml -> isError: true
    assert_eq!(lines[6]["id"], 7);
    assert_eq!(lines[6]["result"]["isError"], true);

    // unknown method -> -32601
    assert_eq!(lines[7]["id"], 8);
    assert_eq!(lines[7]["error"]["code"], -32601);

    // missing candidate -> -32602
    assert_eq!(lines[8]["id"], 9);
    assert_eq!(lines[8]["error"]["code"], -32602);

    // get_adaptive_hints -> nominal on cold start
    assert_eq!(lines[9]["id"], 10);
    assert_eq!(lines[9]["result"]["isError"], false);
    let hints_body: Value =
        serde_json::from_str(lines[9]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(hints_body["status"], "nominal");
}

#[test]
fn seamless_onboarding_init_install_positional_validate_stats_and_doctor() {
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("Cargo.toml"), "[package]\nname=\"demo\"\n").unwrap();
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    std::fs::write(dir.path().join("src/ok.rs"), "pub fn ok() -> i32 { 42 }\n").unwrap();
    std::fs::write(dir.path().join("src/bad.rs"), "pub fn bad( -> i32 { }\n").unwrap();

    // 1. `rigor init --install` scaffolds rust preset, wires agent hooks, and updates .gitignore
    let init_out = Command::new(rigor_bin())
        .current_dir(dir.path())
        .args(["init", "--install"])
        .output()
        .unwrap();
    assert!(
        init_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&init_out.stderr)
    );
    assert!(dir.path().join("rigor.toml").is_file());
    assert!(dir.path().join(".claude/settings.json").is_file());
    assert!(dir.path().join(".mcp.json").is_file());
    let gitignore = std::fs::read_to_string(dir.path().join(".gitignore")).unwrap();
    assert!(gitignore.lines().any(|l| l.trim() == ".rigor/"));
    assert!(String::from_utf8_lossy(&init_out.stderr).contains("Next steps:"));

    // 2. Positional `rigor validate src/ok.rs` passes without false JSON Schema failure
    let ok_out = Command::new(rigor_bin())
        .current_dir(dir.path())
        .args(["validate", "src/ok.rs"])
        .output()
        .unwrap();
    assert_eq!(
        ok_out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&ok_out.stderr)
    );

    // 3. Positional `rigor validate src/bad.rs` catches AST syntax error and records telemetry
    let bad_out = Command::new(rigor_bin())
        .current_dir(dir.path())
        .args(["validate", "src/bad.rs"])
        .output()
        .unwrap();
    assert_eq!(bad_out.status.code(), Some(1));
    let bad_stderr = String::from_utf8_lossy(&bad_out.stderr);
    assert!(bad_stderr.contains("[ast]"), "stderr: {bad_stderr}");
    assert!(!bad_stderr.contains("[schema]"), "stderr: {bad_stderr}");

    // 4. Piped stdin works without explicit `--stdin` flag
    let mut piped = Command::new(rigor_bin())
        .current_dir(dir.path())
        .args(["validate", "--lang", "sql"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    piped
        .stdin
        .take()
        .unwrap()
        .write_all(b"DROP TABLE users;\n")
        .unwrap();
    let piped_out = piped.wait_with_output().unwrap();
    assert_eq!(piped_out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&piped_out.stderr).contains("[sql]"));

    // 5. `rigor stats` reflects telemetry recorded by `rigor validate`
    let stats_out = Command::new(rigor_bin())
        .current_dir(dir.path())
        .args(["stats", "--json"])
        .output()
        .unwrap();
    assert!(stats_out.status.success());
    let stats_json: Value = serde_json::from_slice(&stats_out.stdout).unwrap();
    let rules = stats_json["rules"].as_array().unwrap();
    assert!(
        rules.iter().any(|r| r["rule_id"] == "ast"),
        "expected ast telemetry from validate, got: {stats_json}"
    );

    // 6. `rigor install --dry-run` works with no target flags (defaults to auto-detect)
    let install_dry = Command::new(rigor_bin())
        .current_dir(dir.path())
        .args(["install", "--dry-run"])
        .output()
        .unwrap();
    assert!(
        install_dry.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&install_dry.stderr)
    );

    // 7. Multi-file positional `rigor validate src/ok.rs src/bad.rs` validates all files
    let multi_out = Command::new(rigor_bin())
        .current_dir(dir.path())
        .args(["validate", "src/ok.rs", "src/bad.rs", "--json"])
        .output()
        .unwrap();
    assert_eq!(multi_out.status.code(), Some(1));
    let multi_json: Value = serde_json::from_slice(&multi_out.stdout).unwrap();
    assert_eq!(multi_json["passed"], false);
    assert_eq!(multi_json["files"].as_array().unwrap().len(), 2);
    assert_eq!(multi_json["files"][0]["passed"], true);
    assert_eq!(multi_json["files"][1]["passed"], false);

    // 8. `rigor doctor --json` succeeds on a healthy workspace and fails on broken configs
    let doctor_ok = Command::new(rigor_bin())
        .current_dir(dir.path())
        .args(["doctor", "--json"])
        .output()
        .unwrap();
    assert_eq!(
        doctor_ok.status.code(),
        Some(0),
        "stdout: {}",
        String::from_utf8_lossy(&doctor_ok.stdout)
    );
    let doc_json: Value = serde_json::from_slice(&doctor_ok.stdout).unwrap();
    assert_eq!(doc_json["healthy"], true);

    // Missing schema file -> unhealthy
    std::fs::write(
        dir.path().join("rigor.toml"),
        "[validators.schema]\npath = \"./schemas/does-not-exist.json\"\n",
    )
    .unwrap();
    let doctor_err = Command::new(rigor_bin())
        .current_dir(dir.path())
        .args(["doctor", "--json"])
        .output()
        .unwrap();
    assert_eq!(doctor_err.status.code(), Some(1));
    let doc_err_json: Value = serde_json::from_slice(&doctor_err.stdout).unwrap();
    assert_eq!(doc_err_json["healthy"], false);

    // Unknown validator name in level policy -> unhealthy
    std::fs::write(
        dir.path().join("rigor.toml"),
        "[levels.L2]\nvalidators = [\"nonexistent-pack\"]\n",
    )
    .unwrap();
    let doctor_unknown = Command::new(rigor_bin())
        .current_dir(dir.path())
        .args(["doctor", "--json"])
        .output()
        .unwrap();
    assert_eq!(doctor_unknown.status.code(), Some(1));
    let doc_unknown_json: Value = serde_json::from_slice(&doctor_unknown.stdout).unwrap();
    assert_eq!(doc_unknown_json["healthy"], false);

    // Broken Rhai script syntax -> unhealthy
    std::fs::write(
        dir.path().join("rigor.toml"),
        "[validators.rhai]\nscript = \"if output.x == { broken syntax\"\n",
    )
    .unwrap();
    let doctor_rhai = Command::new(rigor_bin())
        .current_dir(dir.path())
        .args(["doctor", "--json"])
        .output()
        .unwrap();
    assert_eq!(doctor_rhai.status.code(), Some(1));
}

#[test]
fn fintech_preset_skips_json_and_rhai_on_sql_and_rust_and_prints_remediation_hints() {
    let dir = TempDir::new().unwrap();
    let init_out = Command::new(rigor_bin())
        .current_dir(dir.path())
        .args(["init", "--preset", "fintech"])
        .output()
        .unwrap();
    assert!(init_out.status.success());

    // SQL piped into fintech workspace triggers ONLY [sql], never [schema] or [rhai]
    let mut sql_child = Command::new(rigor_bin())
        .current_dir(dir.path())
        .args(["validate", "--lang", "sql"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    sql_child
        .stdin
        .take()
        .unwrap()
        .write_all(b"SELECT 1;\nDROP TABLE users;\n")
        .unwrap();
    let sql_out = sql_child.wait_with_output().unwrap();
    assert_eq!(sql_out.status.code(), Some(1));
    let sql_stderr = String::from_utf8_lossy(&sql_out.stderr);
    assert!(sql_stderr.contains("[sql]"), "stderr: {sql_stderr}");
    assert!(!sql_stderr.contains("[schema]"), "stderr: {sql_stderr}");
    assert!(!sql_stderr.contains("[rhai]"), "stderr: {sql_stderr}");

    // Valid Rust file passes in fintech workspace (both validate and hook)
    std::fs::write(dir.path().join("ok.rs"), "pub fn ok() -> i32 { 1 }\n").unwrap();
    let rs_ok = Command::new(rigor_bin())
        .current_dir(dir.path())
        .args(["validate", "ok.rs"])
        .output()
        .unwrap();
    assert_eq!(
        rs_ok.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&rs_ok.stderr)
    );

    // Remediation hint & rule_id surface in human-readable CLI output (Unity C# hot-loop gate)
    let unity_dir = TempDir::new().unwrap();
    let unity_init = Command::new(rigor_bin())
        .current_dir(unity_dir.path())
        .args(["init", "--preset", "unity"])
        .output()
        .unwrap();
    assert!(unity_init.status.success());
    std::fs::write(
        unity_dir.path().join("Player.cs"),
        "using UnityEngine;\npublic class Player : MonoBehaviour {\n  void Update() { var rb = GetComponent<Rigidbody>(); }\n}\n",
    )
    .unwrap();
    let unity_val = Command::new(rigor_bin())
        .current_dir(unity_dir.path())
        .args(["validate", "Player.cs"])
        .output()
        .unwrap();
    assert_eq!(unity_val.status.code(), Some(1));
    let unity_stderr = String::from_utf8_lossy(&unity_val.stderr);
    assert!(
        unity_stderr.contains("hint:"),
        "expected remediation hint in stderr, got: {unity_stderr}"
    );
}
