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
    assert_eq!(tools.len(), 4);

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
fn cli_stage_and_mcp_verify_stage_enforce_multi_stage_choreography() {
    let dir = TempDir::new().unwrap();
    std::fs::write(
        dir.path().join("rigor.toml"),
        r#"
[[stages]]
name = "spec"
gate_ids = ["json-strict"]
description = "Validate JSON spec"

[[stages]]
name = "impl"
gate_ids = ["code-ast"]
required_prior_stages = ["spec"]
description = "Validate Rust implementation"
"#,
    )
    .unwrap();
    std::fs::write(dir.path().join("spec.json"), r#"{"endpoint": "/v1/pay"}"#).unwrap();
    std::fs::write(dir.path().join("impl.rs"), "pub fn pay() -> i32 { 1 }\n").unwrap();

    // Running stage 2 before stage 1 fails (PrerequisiteStageIncomplete)
    let blocked = Command::new(rigor_bin())
        .current_dir(dir.path())
        .args(["stage", "run", "impl", "--file", "impl.rs", "--json"])
        .output()
        .unwrap();
    assert_eq!(blocked.status.code(), Some(1));
    let blocked_json: Value = serde_json::from_slice(&blocked.stdout).unwrap();
    assert_eq!(blocked_json["passed"], false);
    assert!(blocked_json["error"]
        .as_str()
        .unwrap()
        .contains("prerequisite"));

    // Passing stage 1 locks spec artifact
    let spec_ok = Command::new(rigor_bin())
        .current_dir(dir.path())
        .args(["stage", "run", "spec", "--file", "spec.json", "--json"])
        .output()
        .unwrap();
    assert_eq!(spec_ok.status.code(), Some(0));

    // Now stage 2 succeeds and reports verified_upstream = ["spec"]
    let impl_ok = Command::new(rigor_bin())
        .current_dir(dir.path())
        .args(["stage", "run", "impl", "--file", "impl.rs", "--json"])
        .output()
        .unwrap();
    assert_eq!(impl_ok.status.code(), Some(0));
    let impl_json: Value = serde_json::from_slice(&impl_ok.stdout).unwrap();
    assert_eq!(impl_json["passed"], true);
    assert_eq!(impl_json["verified_upstream"][0], "spec");

    // Status reflects both verified
    let status = Command::new(rigor_bin())
        .current_dir(dir.path())
        .args(["stage", "status", "--json"])
        .output()
        .unwrap();
    assert!(status.status.success());
    let status_json: Value = serde_json::from_slice(&status.stdout).unwrap();
    assert_eq!(status_json["stages"][0]["status"], "verified");
    assert_eq!(status_json["stages"][1]["status"], "verified");

    // Re-running stage 1 with a new valid artifact invalidates downstream stage 2
    let spec_rerun = Command::new(rigor_bin())
        .current_dir(dir.path())
        .args(["stage", "run", "spec", "--file", "spec.json", "--json"])
        .output()
        .unwrap();
    assert_eq!(spec_rerun.status.code(), Some(0));
    let after_rerun = Command::new(rigor_bin())
        .current_dir(dir.path())
        .args(["stage", "status", "--json"])
        .output()
        .unwrap();
    let after_rerun_json: Value = serde_json::from_slice(&after_rerun.stdout).unwrap();
    assert_eq!(after_rerun_json["stages"][0]["status"], "verified");
    assert_eq!(after_rerun_json["stages"][1]["status"], "ready");

    // Failing stage 1 removes its verified state and re-blocks stage 2
    std::fs::write(dir.path().join("bad_spec.json"), "{invalid json").unwrap();
    let spec_fail = Command::new(rigor_bin())
        .current_dir(dir.path())
        .args(["stage", "run", "spec", "--file", "bad_spec.json", "--json"])
        .output()
        .unwrap();
    assert_eq!(spec_fail.status.code(), Some(1));
    let after_fail = Command::new(rigor_bin())
        .current_dir(dir.path())
        .args(["stage", "status", "--json"])
        .output()
        .unwrap();
    let after_fail_json: Value = serde_json::from_slice(&after_fail.stdout).unwrap();
    assert_eq!(after_fail_json["stages"][0]["status"], "ready");
    assert_eq!(after_fail_json["stages"][1]["status"], "blocked");

    let reset = Command::new(rigor_bin())
        .current_dir(dir.path())
        .args(["stage", "reset"])
        .output()
        .unwrap();
    assert!(reset.status.success());

    // MCP `verify_stage`:
    // 1) blocks stage 2 when stage 1 is unverified
    // 2) surfaces structured diagnostics on validation failure
    // 3) succeeds on stage 1 happy path
    let mut mcp = Command::new(rigor_bin())
        .current_dir(dir.path())
        .args(["mcp", "--workspace", dir.path().to_str().unwrap()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut stdin = mcp.stdin.take().unwrap();
        let reqs = [
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {
                    "name": "verify_stage",
                    "arguments": { "stage": "impl", "path": "impl.rs" }
                }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "verify_stage",
                    "arguments": { "stage": "spec", "path": "bad_spec.json" }
                }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "verify_stage",
                    "arguments": { "stage": "spec", "path": "spec.json" }
                }
            }),
        ];
        for req in reqs {
            writeln!(stdin, "{}", serde_json::to_string(&req).unwrap()).unwrap();
        }
    }
    let mcp_out = mcp.wait_with_output().unwrap();
    assert!(mcp_out.status.success());
    let stdout = String::from_utf8(mcp_out.stdout).unwrap();
    let resps: Vec<Value> = stdout
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(resps.len(), 3);

    // 1) Blocked stage 2
    assert_eq!(resps[0]["result"]["isError"], true);
    let blocked_mcp: Value =
        serde_json::from_str(resps[0]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(blocked_mcp["passed"], false);
    assert!(blocked_mcp["error"]
        .as_str()
        .unwrap()
        .contains("prerequisite"));

    // 2) Validation failure returns structured diagnostics
    assert_eq!(resps[1]["result"]["isError"], true);
    let failed_mcp: Value =
        serde_json::from_str(resps[1]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(failed_mcp["passed"], false);
    assert!(!failed_mcp["diagnostics"].as_array().unwrap().is_empty());

    // 3) Stage 1 passes
    assert_eq!(resps[2]["result"]["isError"], false);
}

#[test]
fn cli_validate_recursively_walks_directories_and_skips_ignored_dirs() {
    let dir = TempDir::new().unwrap();
    std::fs::create_dir_all(dir.path().join("src/nested")).unwrap();
    std::fs::create_dir_all(dir.path().join("target/debug")).unwrap();
    std::fs::write(
        dir.path().join("rigor.toml"),
        "[default]\nlevel = \"L2\"\n[validators.ast]\nlanguages = [\"rust\"]\n",
    )
    .unwrap();
    std::fs::write(dir.path().join("src/ok.rs"), "pub fn ok() -> i32 { 1 }\n").unwrap();
    std::fs::write(
        dir.path().join("src/nested/broken.rs"),
        "pub fn broken( -> i32 { }\n",
    )
    .unwrap();
    // Broken file inside `target/` must be ignored during recursive directory walk
    std::fs::write(
        dir.path().join("target/debug/ignored.rs"),
        "pub fn ignored( { }\n",
    )
    .unwrap();

    let bad = Command::new(rigor_bin())
        .current_dir(dir.path())
        .args(["validate", ".", "--json"])
        .output()
        .unwrap();
    assert_eq!(bad.status.code(), Some(1));
    let bad_json: Value = serde_json::from_slice(&bad.stdout).unwrap();
    assert_eq!(bad_json["passed"], false);
    assert_eq!(bad_json["files"].as_array().unwrap().len(), 2);

    // Fixing nested file makes recursive `rigor validate .` pass despite broken target/ file
    std::fs::write(
        dir.path().join("src/nested/broken.rs"),
        "pub fn fixed() -> i32 { 2 }\n",
    )
    .unwrap();
    let ok = Command::new(rigor_bin())
        .current_dir(dir.path())
        .args(["validate", ".", "--json"])
        .output()
        .unwrap();
    assert_eq!(
        ok.status.code(),
        Some(0),
        "stdout: {}",
        String::from_utf8_lossy(&ok.stdout)
    );
    let ok_json: Value = serde_json::from_slice(&ok.stdout).unwrap();
    assert_eq!(ok_json["passed"], true);
    assert_eq!(ok_json["files"].as_array().unwrap().len(), 2);

    // Lowercase `obj/` directory is also skipped
    std::fs::create_dir_all(dir.path().join("obj/Debug")).unwrap();
    std::fs::write(
        dir.path().join("obj/Debug/ignored.rs"),
        "pub fn broken_obj( { }\n",
    )
    .unwrap();
    let ok_obj = Command::new(rigor_bin())
        .current_dir(dir.path())
        .args(["validate", ".", "--json"])
        .output()
        .unwrap();
    assert_eq!(ok_obj.status.code(), Some(0));
    let ok_obj_json: Value = serde_json::from_slice(&ok_obj.stdout).unwrap();
    assert_eq!(ok_obj_json["files"].as_array().unwrap().len(), 2);

    // Human-readable multi-file stderr includes the failing filename
    std::fs::write(
        dir.path().join("src/nested/broken.rs"),
        "pub fn broken_again( -> i32 { }\n",
    )
    .unwrap();
    let human_bad = Command::new(rigor_bin())
        .current_dir(dir.path())
        .args(["validate", "."])
        .output()
        .unwrap();
    assert_eq!(human_bad.status.code(), Some(1));
    let stderr_text = String::from_utf8_lossy(&human_bad.stderr);
    assert!(
        stderr_text.contains("broken.rs"),
        "expected failing filename in stderr, got: {stderr_text}"
    );
}

#[test]
fn cli_validate_level_off_passes_on_empty_directory() {
    let dir = TempDir::new().unwrap();
    let out = Command::new(rigor_bin())
        .current_dir(dir.path())
        .args(["validate", ".", "--level", "off", "--json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let parsed: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(parsed["passed"], true);
    assert_eq!(parsed["level"], "off");
}

#[cfg(unix)]
#[test]
fn cli_validate_skips_symlinks_and_runs_command_validator_once_per_directory() {
    let dir = TempDir::new().unwrap();
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    std::fs::write(dir.path().join("src/a.rs"), "pub fn a() -> i32 { 1 }\n").unwrap();
    std::fs::write(dir.path().join("src/b.rs"), "pub fn b() -> i32 { 2 }\n").unwrap();
    // Create a cyclic symlink pointing back to the root directory
    std::os::unix::fs::symlink(dir.path(), dir.path().join("src/loop_link")).unwrap();

    let counter_file = dir.path().join("cmd_runs.log");
    std::fs::write(
        dir.path().join("rigor.toml"),
        format!(
            "[default]\nlevel = \"L2\"\n[levels.L2]\nvalidators = [\"ast\", \"command\"]\n[validators.ast]\nlanguages = [\"rust\"]\n[validators.command]\ncmd = \"sh -c 'echo run >> {}'\"\n",
            counter_file.display()
        ),
    )
    .unwrap();

    let out = Command::new(rigor_bin())
        .current_dir(dir.path())
        .args(["validate", ".", "--json"])
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let parsed: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(parsed["passed"], true);
    assert_eq!(parsed["files"].as_array().unwrap().len(), 2);

    let runs = std::fs::read_to_string(&counter_file).unwrap();
    assert_eq!(
        runs.lines().count(),
        1,
        "workspace command validator should run once per invocation, got: {runs}"
    );
}

#[test]
fn cli_packs_lists_builtin_packs_and_active_levels() {
    let dir = TempDir::new().unwrap();
    let init = Command::new(rigor_bin())
        .current_dir(dir.path())
        .args(["init", "--preset", "unity"])
        .output()
        .unwrap();
    assert!(init.status.success());

    let out = Command::new(rigor_bin())
        .current_dir(dir.path())
        .args(["packs", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let parsed: Value = serde_json::from_slice(&out.stdout).unwrap();
    let validators = parsed["validators"].as_array().unwrap();
    let unity = validators
        .iter()
        .find(|v| v["id"] == "unity-architecture")
        .expect("unity-architecture pack must be listed");
    assert_eq!(unity["kind"], "builtin-pack");
    assert!(unity["active_levels"]
        .as_array()
        .unwrap()
        .iter()
        .any(|l| l == "L2"));

    // Plain table output also succeeds
    let text_out = Command::new(rigor_bin())
        .current_dir(dir.path())
        .arg("packs")
        .output()
        .unwrap();
    assert!(text_out.status.success());
    let stdout = String::from_utf8_lossy(&text_out.stdout);
    assert!(stdout.contains("security-all"));
    assert!(stdout.contains("unity-architecture"));
}

#[test]
fn cli_packs_matches_runtime_activation_for_sql_aliases_case_and_custom_entries() {
    let dir = TempDir::new().unwrap();
    std::fs::write(
        dir.path().join("rigor.toml"),
        r#"
[levels.L1]
validators = ["Schema", "tree-sitter-gate"]

[levels.L2]
validators = ["ast", "my_wasm", "unconfigured_custom"]

[validators.ast]
languages = ["rust", "sql"]

[validators.my_wasm]
wasm = ".rigor/packs/custom.wasm"

[validators.unconfigured_custom]
"#,
    )
    .unwrap();

    let out = Command::new(rigor_bin())
        .current_dir(dir.path())
        .args(["packs", "--json"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let parsed: Value = serde_json::from_slice(&out.stdout).unwrap();
    let validators = parsed["validators"].as_array().unwrap();
    let find_row = |id: &str| {
        validators
            .iter()
            .find(|v| v["id"] == id)
            .unwrap_or_else(|| panic!("missing pack row `{id}`"))
    };

    // Case-sensitive core lookup: "Schema" in L1 must not mark `schema` active on L1
    let schema_levels = find_row("schema")["active_levels"].as_array().unwrap();
    assert!(!schema_levels.iter().any(|l| l == "L1"));

    // Pack alias: "tree-sitter-gate" in L1 activates `arch-ast`
    let arch_levels = find_row("arch-ast")["active_levels"].as_array().unwrap();
    assert!(arch_levels.iter().any(|l| l == "L1"));

    // Implicit `sql` via `ast` when "sql" is in validators.ast.languages
    let sql_levels = find_row("sql")["active_levels"].as_array().unwrap();
    assert!(sql_levels.iter().any(|l| l == "L2"));

    // Custom entry with `wasm` path is `custom-wasm` and active on L2
    let my_wasm = find_row("my_wasm");
    assert_eq!(my_wasm["kind"], "custom-wasm");
    assert!(my_wasm["active_levels"]
        .as_array()
        .unwrap()
        .iter()
        .any(|l| l == "L2"));

    // Custom entry without `wasm` path is not misclassified as `custom-wasm` or active
    let unconfigured = find_row("unconfigured_custom");
    assert_eq!(unconfigured["kind"], "custom");
    assert!(unconfigured["active_levels"].as_array().unwrap().is_empty());
}

#[test]
fn example_k8s_pack_plugin_works_out_of_the_box_and_matches_pack_toml() {
    let example_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/k8s-pack-plugin")
        .canonicalize()
        .expect("examples/k8s-pack-plugin directory must exist");

    // 1. `rigor packs --json` lists `k8s_guard` as an active `custom-wasm` pack on L2
    let packs_out = Command::new(rigor_bin())
        .current_dir(&example_dir)
        .args(["packs", "--json"])
        .output()
        .unwrap();
    assert!(
        packs_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&packs_out.stderr)
    );
    let packs_json: Value = serde_json::from_slice(&packs_out.stdout).unwrap();
    let k8s_row = packs_json["validators"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["id"] == "k8s_guard")
        .expect("k8s_guard custom-wasm pack must be registered");
    assert_eq!(k8s_row["kind"], "custom-wasm");
    assert!(k8s_row["active_levels"]
        .as_array()
        .unwrap()
        .iter()
        .any(|l| l == "L2"));

    // 2. `rigor packs inspect` reads the committed .wasm plugin out of the box
    let inspect_out = Command::new(rigor_bin())
        .current_dir(&example_dir)
        .args(["packs", "inspect", "packs/k8s-guard.wasm", "--json"])
        .output()
        .unwrap();
    assert!(
        inspect_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&inspect_out.stderr)
    );
    let inspect_json: Value = serde_json::from_slice(&inspect_out.stdout).unwrap();
    assert_eq!(inspect_json["mode"], "rule-manifest");
    assert_eq!(inspect_json["manifest"]["pack_name"], "k8s_guard");
    assert_eq!(
        inspect_json["manifest"]["rules"].as_array().unwrap().len(),
        4
    );
    let committed_sha = inspect_json["sha256"].as_str().unwrap().to_string();

    // 3. Rebuilding `pack.toml` with `rigor packs build` reproduces the exact committed SHA-256
    let tmp = TempDir::new().unwrap();
    let rebuilt_wasm = tmp.path().join("k8s-guard.wasm");
    let build_out = Command::new(rigor_bin())
        .current_dir(&example_dir)
        .args([
            "packs",
            "build",
            "pack.toml",
            "--out",
            rebuilt_wasm.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        build_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&build_out.stderr)
    );
    let build_json: Value = serde_json::from_slice(&build_out.stdout).unwrap();
    assert_eq!(
        build_json["sha256"].as_str().unwrap(),
        committed_sha,
        "packs/k8s-guard.wasm is out of sync with pack.toml; re-run `rigor packs build pack.toml --out packs/k8s-guard.wasm`"
    );

    // 4. `rigor validate k8s/rejected-deployment.yaml` catches all 4 policy violations
    let bad_out = Command::new(rigor_bin())
        .current_dir(&example_dir)
        .args(["validate", "k8s/rejected-deployment.yaml", "--json"])
        .output()
        .unwrap();
    assert_eq!(bad_out.status.code(), Some(1));
    let bad_json: Value = serde_json::from_slice(&bad_out.stdout).unwrap();
    assert_eq!(bad_json["passed"], false);
    let issues = bad_json["issues"].as_array().unwrap();
    assert_eq!(issues.len(), 4, "issues: {issues:?}");
    for expected_id in [
        "K8S_NO_LATEST_TAG",
        "K8S_NO_PRIVILEGED",
        "K8S_APPROVED_REGISTRY",
        "K8S_REQUIRE_RESOURCE_LIMITS",
    ] {
        assert!(
            issues.iter().any(|i| i["rule_id"] == expected_id),
            "expected rule_id `{expected_id}` in issues: {issues:?}"
        );
    }

    // 5. `rigor validate k8s/verified-deployment.yaml` passes cleanly
    let ok_out = Command::new(rigor_bin())
        .current_dir(&example_dir)
        .args(["validate", "k8s/verified-deployment.yaml", "--json"])
        .output()
        .unwrap();
    assert_eq!(
        ok_out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&ok_out.stderr)
    );
    let ok_json: Value = serde_json::from_slice(&ok_out.stdout).unwrap();
    assert_eq!(ok_json["passed"], true);
    assert!(ok_json["issues"].as_array().unwrap().is_empty());
}

#[test]
fn cli_init_install_zero_flag_install_and_doctor_json() {
    let dir = TempDir::new().unwrap();
    std::fs::create_dir_all(dir.path().join(".claude")).unwrap();

    // `rigor init --install` scaffolds rigor.toml, adds `.rigor/` to `.gitignore`,
    // and auto-detects `.claude` + `.mcp.json`.
    let init_out = Command::new(rigor_bin())
        .current_dir(dir.path())
        .args(["init", "--preset", "json", "--install"])
        .output()
        .unwrap();
    assert!(
        init_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&init_out.stderr)
    );
    let init_stderr = String::from_utf8_lossy(&init_out.stderr);
    assert!(init_stderr.contains("Next steps:"));
    assert!(dir.path().join("rigor.toml").is_file());
    assert!(dir.path().join(".claude/skills/rigor/SKILL.md").is_file());
    assert!(dir.path().join(".mcp.json").is_file());
    assert!(!dir.path().join(".cursor").exists());
    let gitignore = std::fs::read_to_string(dir.path().join(".gitignore")).unwrap();
    assert!(gitignore.contains(".rigor/"));

    // Zero-flag `rigor install` also succeeds using smart auto-detection
    let zero_flag = Command::new(rigor_bin())
        .current_dir(dir.path())
        .arg("install")
        .output()
        .unwrap();
    assert!(zero_flag.status.success());

    // `rigor doctor --json` passes and redacts environment credentials
    let secret = "sk-ant-doctor-secret-999";
    let doc_ok = Command::new(rigor_bin())
        .current_dir(dir.path())
        .env("ANTHROPIC_API_KEY", secret)
        .args(["doctor", "--json"])
        .output()
        .unwrap();
    assert!(
        doc_ok.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&doc_ok.stderr)
    );
    let raw_stdout = String::from_utf8(doc_ok.stdout).unwrap();
    assert!(!raw_stdout.contains(secret));
    let report: Value = serde_json::from_str(&raw_stdout).unwrap();
    assert_eq!(report["healthy"], true);

    // Broken schema path causes `rigor doctor` to exit 1 with `healthy: false`
    std::fs::remove_file(dir.path().join("schemas/output.schema.json")).unwrap();
    let doc_bad = Command::new(rigor_bin())
        .current_dir(dir.path())
        .args(["doctor", "--json"])
        .output()
        .unwrap();
    assert_eq!(doc_bad.status.code(), Some(1));
    let bad_report: Value = serde_json::from_slice(&doc_bad.stdout).unwrap();
    assert_eq!(bad_report["healthy"], false);
}
