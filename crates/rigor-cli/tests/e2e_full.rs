use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::State;
use axum::routing::post;
use axum::Json;
use rigor_core::GateEventInput;
use rigor_telemetry::TelemetryStore;
use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::net::TcpListener;

fn rigor_bin() -> &'static str {
    env!("CARGO_BIN_EXE_rigor")
}

struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[derive(Default)]
struct MockUpstreamState {
    anthropic_calls: Mutex<Vec<Value>>,
    openai_calls: Mutex<Vec<Value>>,
    anthropic_seq: Mutex<usize>,
    openai_seq: Mutex<usize>,
}

async fn mock_anthropic_messages(
    State(state): State<Arc<MockUpstreamState>>,
    Json(body): Json<Value>,
) -> Json<Value> {
    state.anthropic_calls.lock().unwrap().push(body.clone());
    let serialized = serde_json::to_string(&body).unwrap_or_default();
    if serialized.contains("retry_same_model") || serialized.contains("escalate_model") {
        return Json(json!({
            "id": "msg_decide",
            "type": "message",
            "role": "assistant",
            "content": [{
                "type": "text",
                "text": r#"{"action":"retry_same_model","repair_hint":"Set total_amount >= 0 and vat_rate for EUR"}"#
            }]
        }));
    }

    let mut seq = state.anthropic_seq.lock().unwrap();
    let idx = *seq;
    *seq += 1;

    // Attempt 0 fails schema/rhai; subsequent attempts succeed
    let text = if idx == 0 {
        r#"{"total_amount": -10, "currency": "EUR"}"#
    } else {
        r#"{"total_amount": 119.0, "currency": "EUR", "vat_rate": 0.19}"#
    };

    Json(json!({
        "id": format!("msg_mock_{idx}"),
        "type": "message",
        "role": "assistant",
        "content": [{ "type": "text", "text": text }]
    }))
}

async fn mock_openai_chat(
    State(state): State<Arc<MockUpstreamState>>,
    Json(body): Json<Value>,
) -> Json<Value> {
    state.openai_calls.lock().unwrap().push(body.clone());
    let serialized = serde_json::to_string(&body).unwrap_or_default();
    if serialized.contains("retry_same_model") || serialized.contains("escalate_model") {
        return Json(json!({
            "id": "chatcmpl_decide",
            "object": "chat.completion",
            "choices": [{
                "index": 0,
                "message": {
                    "role": "assistant",
                    "content": r#"{"action":"retry_same_model","repair_hint":"Include positive total_amount and vat_rate"}"#
                },
                "finish_reason": "stop"
            }],
            "usage": { "prompt_tokens": 10, "completion_tokens": 10, "total_tokens": 20 }
        }));
    }

    let mut seq = state.openai_seq.lock().unwrap();
    let idx = *seq;
    *seq += 1;

    // First generation fails; second (repair) succeeds; later hinted call succeeds immediately.
    let text = if idx == 0 {
        r#"{"total_amount": -5, "currency": "EUR"}"#
    } else {
        r#"{"total_amount": 238.0, "currency": "EUR", "vat_rate": 0.19}"#
    };

    Json(json!({
        "id": format!("chatcmpl_mock_{idx}"),
        "object": "chat.completion",
        "choices": [{
            "index": 0,
            "message": { "role": "assistant", "content": text },
            "finish_reason": "stop"
        }],
        "usage": { "prompt_tokens": 25, "completion_tokens": 12, "total_tokens": 37 }
    }))
}

#[tokio::test]
async fn e2e_rigor_proxy_binary_openai_and_anthropic_non_streaming_sse_byok_and_telemetry() {
    let upstream_state = Arc::new(MockUpstreamState::default());
    let upstream_app = axum::Router::new()
        .route("/v1/messages", post(mock_anthropic_messages))
        .route("/v1/chat/completions", post(mock_openai_chat))
        .with_state(upstream_state.clone());

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, upstream_app).await.unwrap();
    });

    let dir = TempDir::new().unwrap();
    let schema_path = dir.path().join("invoice.schema.json");
    std::fs::write(
        &schema_path,
        r#"{
          "type": "object",
          "required": ["total_amount", "currency"],
          "properties": {
            "total_amount": { "type": "number", "minimum": 0 },
            "currency": { "type": "string", "enum": ["USD", "EUR", "GBP"] },
            "vat_rate": { "type": ["number", "null"], "minimum": 0, "maximum": 1 }
          }
        }"#,
    )
    .unwrap();

    let audit_path = dir.path().join("audit.jsonl");
    let db_path = dir.path().join(".rigor/telemetry.db");
    let config_path = dir.path().join("rigor.toml");
    std::fs::write(
        &config_path,
        format!(
            r#"
[default]
level = "L2"
fail_mode = "closed"
audit_log_path = "{}"

[models]
generator = "anthropic/claude-sonnet-4-6"
decision = "openai/gpt-4o-mini"
escalate = "anthropic/claude-opus-4-6"

[providers.anthropic]
base_url = "http://{upstream_addr}"
flavor = "anthropic"

[providers.openai]
base_url = "http://{upstream_addr}/v1"
flavor = "openai_compatible"

[levels.L2]
max_retries = 3
use_decision_model = false
validators = ["schema", "rhai"]

[levels.L3]
max_retries = 3
use_decision_model = true
validators = ["schema", "rhai"]

[validators.schema]
path = "{}"
strict_json = true

[validators.rhai]
script = """
if output.currency == "EUR" && output.vat_rate == () {{
    throw "EUR invoice requires vat_rate";
}}
true
"""

[telemetry]
enabled = true
db_path = "{}"
"#,
            audit_path.to_string_lossy().replace('\\', "/"),
            schema_path.to_string_lossy().replace('\\', "/"),
            db_path.to_string_lossy().replace('\\', "/"),
        ),
    )
    .unwrap();

    let mut cmd = Command::new(rigor_bin())
        .current_dir(dir.path())
        .args([
            "--config",
            config_path.to_str().unwrap(),
            "--db",
            db_path.to_str().unwrap(),
            "proxy",
            "--host",
            "127.0.0.1",
            "--port",
            "0",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    let stderr = cmd.stderr.take().unwrap();
    let _guard = ChildGuard(cmd);

    let (tx, rx) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        let reader = BufReader::new(stderr);
        for line in reader.lines().map_while(Result::ok) {
            if let Some(idx) = line.find("http://127.0.0.1:") {
                let url = line[idx..].trim().to_string();
                let _ = tx.send(url);
            }
        }
    });

    let proxy_url = rx
        .recv_timeout(Duration::from_secs(10))
        .expect("rigor proxy must log bound URL on stderr");
    let client = reqwest::Client::new();

    // 1. Anthropic non-streaming request with `/rigor L2` directive & BYOK header
    let ant_resp = client
        .post(format!("{proxy_url}/v1/messages"))
        .header("x-api-key", "sk-secret-ant-123")
        .json(&json!({
            "model": "claude-sonnet-4-6",
            "messages": [{ "role": "user", "content": "/rigor L2\nEmit EUR invoice JSON" }]
        }))
        .send()
        .await
        .unwrap();

    assert_eq!(ant_resp.status(), 200);
    assert_eq!(ant_resp.headers().get("x-rigor-level").unwrap(), "L2");
    assert_eq!(ant_resp.headers().get("x-rigor-verified").unwrap(), "true");
    assert_eq!(ant_resp.headers().get("x-rigor-attempts").unwrap(), "2");
    let ant_json: Value = ant_resp.json().await.unwrap();
    assert!(ant_json["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("119"));

    // Assert directive stripped from upstream request body
    {
        let upstream_ant = upstream_state.anthropic_calls.lock().unwrap();
        let first_ant_serialized = serde_json::to_string(&upstream_ant[0]).unwrap();
        assert!(!first_ant_serialized.contains("/rigor L2"));
    }

    // 2. OpenAI SSE streaming request with `X-Rigor-Level: L3` & BYOK bearer token
    let oai_resp = client
        .post(format!("{proxy_url}/v1/chat/completions"))
        .header("authorization", "Bearer sk-secret-oai-456")
        .header("x-rigor-level", "L3")
        .header("x-rigor-target-path", "src/api/invoice.json")
        .json(&json!({
            "model": "openai/gpt-4o-mini",
            "stream": true,
            "messages": [{ "role": "user", "content": "Emit EUR invoice JSON" }]
        }))
        .send()
        .await
        .unwrap();

    assert_eq!(oai_resp.status(), 200);
    assert_eq!(
        oai_resp.headers().get("x-rigor-mode").unwrap(),
        "hold-and-verify"
    );
    let sse_text = oai_resp.text().await.unwrap();
    assert!(sse_text.contains(": rigor-validating"));
    assert!(sse_text.contains("data: [DONE]"));
    assert!(sse_text.contains("238"));

    // Give background AuditLogger a brief moment to flush
    tokio::time::sleep(Duration::from_millis(150)).await;

    // 3. Assert zero BYOK leakage in audit JSONL and telemetry DB
    let audit_raw = std::fs::read_to_string(&audit_path).unwrap();
    assert!(!audit_raw.is_empty());
    assert!(!audit_raw.contains("sk-secret-ant-123"));
    assert!(!audit_raw.contains("sk-secret-oai-456"));

    let store = TelemetryStore::open(&db_path).unwrap();
    let traces = store.list_repair_traces().unwrap();
    assert!(
        !traces.is_empty(),
        "expected self-healed repair trace(s) in telemetry.db"
    );
    for t in &traces {
        assert!(!t.prompt.contains("sk-secret-"));
        assert!(!t.chosen_output.contains("sk-secret-"));
    }

    // 4. Seed chronic attempt-0 failures for `src/api/orders.json` and confirm adaptive hints activate
    for _ in 0..5 {
        store
            .record_gate_events(&[GateEventInput {
                session_id: None,
                model_id: "openai/gpt-4o-mini".to_string(),
                path_pattern: "src/api/*.json".to_string(),
                rule_id: "schema".to_string(),
                passed: false,
                attempt: 0,
                hint_text: Some("/total_amount must be >= 0".to_string()),
            }])
            .unwrap();
    }

    let hinted_resp = client
        .post(format!("{proxy_url}/v1/chat/completions"))
        .header("authorization", "Bearer sk-secret-oai-456")
        .header("x-rigor-level", "L2")
        .header("x-rigor-target-path", "src/api/orders.json")
        .json(&json!({
            "model": "openai/gpt-4o-mini",
            "messages": [{ "role": "user", "content": "Emit valid EUR invoice" }]
        }))
        .send()
        .await
        .unwrap();

    assert_eq!(hinted_resp.status(), 200);
    assert_eq!(
        hinted_resp.headers().get("x-rigor-adaptive-hints").unwrap(),
        "injected"
    );
}

#[test]
fn e2e_init_install_hook_stats_and_export_lifecycle() {
    let dir = TempDir::new().unwrap();

    // 1. rigor init + rigor install --all
    let init = Command::new(rigor_bin())
        .current_dir(dir.path())
        .args(["init", "--preset", "rust"])
        .output()
        .unwrap();
    assert!(init.status.success());

    let install = Command::new(rigor_bin())
        .current_dir(dir.path())
        .args(["install", "--all"])
        .output()
        .unwrap();
    assert!(install.status.success());
    assert!(dir.path().join(".claude/settings.json").is_file());
    assert!(dir.path().join(".codex/hooks.json").is_file());
    assert!(dir.path().join(".cursor/hooks.json").is_file());
    assert!(dir.path().join(".gemini/settings.json").is_file());
    assert!(dir.path().join(".mcp.json").is_file());
    assert!(dir.path().join("AGENTS.md").is_file());

    // 2. Pipe hook payloads across agents (fail -> exit 2 -> fix -> exit 0)
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    let target = dir.path().join("src/main.rs");
    let session = format!("e2e-hook-{}", std::process::id());
    let state_file = std::env::temp_dir().join(format!("rigor-hook-{session}.json"));
    let _ = std::fs::remove_file(&state_file);

    std::fs::write(&target, "fn main( { let x = ; }\n").unwrap();

    for (agent, payload) in [
        (
            "claude",
            json!({
                "session_id": session,
                "hook_event_name": "PostToolUse",
                "tool_name": "Write",
                "tool_input": { "file_path": "src/main.rs" }
            }),
        ),
        (
            "codex",
            json!({
                "session_id": session,
                "tool_name": "apply_patch",
                "tool_input": { "patch": "*** Begin Patch\n*** Update File: src/main.rs\n" }
            }),
        ),
        (
            "cursor",
            json!({
                "conversation_id": session,
                "hook_event_name": "postToolUse",
                "tool_name": "StrReplace",
                "tool_input": { "path": "src/main.rs" }
            }),
        ),
        (
            "gemini",
            json!({
                "session_id": session,
                "hook_event_name": "AfterTool",
                "tool_name": "write_file",
                "tool_input": { "file_path": "src/main.rs" }
            }),
        ),
    ] {
        let mut child = Command::new(rigor_bin())
            .current_dir(dir.path())
            .args(["hook", "--agent", agent, "post-tool"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(serde_json::to_string(&payload).unwrap().as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        assert_eq!(out.status.code(), Some(2), "agent={agent}");
    }

    // Fix file -> passes with exit 0 and captures verified repair pair
    std::fs::write(&target, "fn main() { println!(\"ok\"); }\n").unwrap();
    let mut pass_child = Command::new(rigor_bin())
        .current_dir(dir.path())
        .args(["hook", "--agent", "claude", "post-tool"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    pass_child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(
            serde_json::to_string(&json!({
                "session_id": session,
                "hook_event_name": "PostToolUse",
                "tool_name": "Write",
                "tool_input": { "file_path": "src/main.rs" }
            }))
            .unwrap()
            .as_bytes(),
        )
        .unwrap();
    let pass_out = pass_child.wait_with_output().unwrap();
    assert_eq!(pass_out.status.code(), Some(0));

    // 3. `rigor stats` and `rigor export-dataset --format dpo` reflect the captured pair
    let stats = Command::new(rigor_bin())
        .current_dir(dir.path())
        .arg("stats")
        .output()
        .unwrap();
    assert!(stats.status.success());
    let stats_stdout = String::from_utf8_lossy(&stats.stdout);
    assert!(stats_stdout.contains("Verified DPO/SFT repair pairs: 1"));

    let dpo_path = dir.path().join("repairs.dpo.jsonl");
    let export = Command::new(rigor_bin())
        .current_dir(dir.path())
        .args([
            "export-dataset",
            "--format",
            "dpo",
            "--output",
            dpo_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(export.status.success());
    let row: Value =
        serde_json::from_str(std::fs::read_to_string(&dpo_path).unwrap().trim()).unwrap();
    assert_eq!(row["rejected"], "fn main( { let x = ; }\n");
    assert_eq!(row["chosen"], "fn main() { println!(\"ok\"); }\n");

    let _ = std::fs::remove_file(&state_file);
}

#[test]
fn e2e_mcp_binary_handshake_verify_validate_file_and_hints() {
    let dir = TempDir::new().unwrap();
    std::fs::write(
        dir.path().join("rigor.toml"),
        "[default]\nlevel = \"L1\"\n[validators.schema]\nstrict_json = true\n",
    )
    .unwrap();
    std::fs::write(dir.path().join("valid.json"), r#"{"ok": true}"#).unwrap();

    let mut child = Command::new(rigor_bin())
        .current_dir(dir.path())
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
            json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "verify_output",
                    "arguments": { "candidate": "{bad json", "level": "L1" }
                }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "verify_output",
                    "arguments": { "candidate": "{\"ok\": true}", "level": "L1" }
                }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": {
                    "name": "validate_file",
                    "arguments": { "path": "valid.json" }
                }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 5,
                "method": "tools/call",
                "params": {
                    "name": "get_adaptive_hints",
                    "arguments": { "path": "valid.json" }
                }
            }),
        ];
        for r in reqs {
            writeln!(stdin, "{}", serde_json::to_string(&r).unwrap()).unwrap();
        }
    }

    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());

    let lines: Vec<Value> = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 5);
    assert_eq!(lines[0]["id"], 1);
    assert_eq!(lines[1]["result"]["isError"], true);
    assert_eq!(lines[2]["result"]["isError"], false);
    assert_eq!(lines[3]["result"]["isError"], false);
    assert_eq!(lines[4]["result"]["isError"], false);
}

#[test]
fn e2e_mcp_rigor_init_rust_preset_validates_non_json_source_files() {
    let dir = TempDir::new().unwrap();
    let init_out = Command::new(rigor_bin())
        .current_dir(dir.path())
        .args(["init", "--preset", "rust"])
        .output()
        .unwrap();
    assert!(init_out.status.success());

    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    std::fs::write(
        dir.path().join("src/lib.rs"),
        "pub fn double(x: i32) -> i32 {\n    x * 2\n}\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("src/broken.rs"),
        "pub fn broken( { let x = ; }\n",
    )
    .unwrap();

    let mut child = Command::new(rigor_bin())
        .current_dir(dir.path())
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
            json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "validate_file",
                    "arguments": { "path": "src/lib.rs" }
                }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "validate_file",
                    "arguments": { "path": "src/broken.rs" }
                }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": {
                    "name": "verify_output",
                    "arguments": {
                        "candidate": "SELECT id FROM users WHERE active = true;",
                        "language": "sql"
                    }
                }
            }),
        ];
        for r in reqs {
            writeln!(stdin, "{}", serde_json::to_string(&r).unwrap()).unwrap();
        }
    }

    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());

    let lines: Vec<Value> = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 4);
    assert_eq!(
        lines[1]["result"]["isError"], false,
        "valid Rust file should pass MCP validate_file under default `rigor init` config: {:?}",
        lines[1]
    );
    assert_eq!(lines[2]["result"]["isError"], true);
    let broken_body: Value =
        serde_json::from_str(lines[2]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(broken_body["issues"][0]["validator"], "ast");
    assert_eq!(
        lines[3]["result"]["isError"], false,
        "valid SQL snippet should pass MCP verify_output without tripping JSON schema: {:?}",
        lines[3]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_rigor_run_supports_piped_stdin_system_schema_target_path_and_audit_log() {
    let seen_bodies: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&seen_bodies);

    let mock_openai = axum::Router::new().route(
        "/v1/chat/completions",
        post(move |Json(body): Json<Value>| {
            let captured = Arc::clone(&captured);
            async move {
                let mut guard = captured.lock().unwrap();
                let attempt = guard.len();
                guard.push(body);
                let content = if attempt == 0 {
                    r#"{"price": -5}"#
                } else {
                    r#"{"price": 25}"#
                };
                Json(json!({
                    "id": "chatcmpl-run-e2e",
                    "object": "chat.completion",
                    "choices": [{ "index": 0, "message": { "role": "assistant", "content": content }, "finish_reason": "stop" }],
                    "usage": { "prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15 }
                }))
            }
        }),
    );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, mock_openai).await.unwrap();
    });

    let dir = TempDir::new().unwrap();
    let audit_log = dir.path().join(".rigor/run-audit.jsonl");
    std::fs::write(
        dir.path().join("price.schema.json"),
        r#"{"type":"object","required":["price"],"properties":{"price":{"type":"number","minimum":0}}}"#,
    )
    .unwrap();
    std::fs::write(
        dir.path().join("rigor.toml"),
        format!(
            r#"
[default]
level = "L1"
audit_log_path = ".rigor/run-audit.jsonl"

[models]
generator = "openai/gpt-4o-mini"

[providers.openai]
base_url = "http://{upstream_addr}/v1"
"#
        ),
    )
    .unwrap();

    let mut child = Command::new(rigor_bin())
        .current_dir(dir.path())
        .env("OPENAI_API_KEY", "sk-run-e2e-test")
        .args([
            "run",
            "--system",
            "Return strict JSON only.",
            "--schema",
            "price.schema.json",
            "--target-path",
            "data/price.json",
            "--audit",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"Produce a price object")
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8(out.stdout).unwrap().trim(),
        r#"{"price": 25}"#
    );

    {
        let bodies = seen_bodies.lock().unwrap();
        assert_eq!(bodies.len(), 2);
        assert_eq!(bodies[0]["messages"][0]["role"], "system");
        assert_eq!(
            bodies[0]["messages"][0]["content"],
            "Return strict JSON only."
        );
    }

    let audit_raw = std::fs::read_to_string(&audit_log).unwrap();
    let audit_row: Value = serde_json::from_str(audit_raw.trim()).unwrap();
    assert_eq!(audit_row["verified"], true);
    assert_eq!(audit_row["attempts"], 2);
    assert!(!audit_raw.contains("sk-run-e2e-test"));

    // Reject path traversal in `--target-path`
    let bad_path = Command::new(rigor_bin())
        .current_dir(dir.path())
        .args(["run", "--target-path", "../etc/passwd", "hello"])
        .output()
        .unwrap();
    assert!(!bad_path.status.success());
    assert!(
        String::from_utf8_lossy(&bad_path.stderr).contains("relative workspace path"),
        "expected traversal rejection, got: {}",
        String::from_utf8_lossy(&bad_path.stderr)
    );

    // Exhausted retries (fail-closed) still persist a `verified: false` audit receipt
    let fail_mock = axum::Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            Json(json!({
                "id": "chatcmpl-run-fail",
                "object": "chat.completion",
                "choices": [{ "index": 0, "message": { "role": "assistant", "content": r#"{"price": -99}"# }, "finish_reason": "stop" }],
                "usage": { "prompt_tokens": 5, "completion_tokens": 5, "total_tokens": 10 }
            }))
        }),
    );
    let fail_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let fail_addr = fail_listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(fail_listener, fail_mock).await.unwrap();
    });
    let fail_dir = TempDir::new().unwrap();
    let fail_audit_log = fail_dir.path().join(".rigor/fail-audit.jsonl");
    std::fs::write(
        fail_dir.path().join("price.schema.json"),
        r#"{"type":"object","required":["price"],"properties":{"price":{"type":"number","minimum":0}}}"#,
    )
    .unwrap();
    std::fs::write(
        fail_dir.path().join("rigor.toml"),
        format!(
            r#"
[default]
level = "L1"
audit_log_path = ".rigor/fail-audit.jsonl"

[models]
generator = "openai/gpt-4o-mini"

[providers.openai]
base_url = "http://{fail_addr}/v1"
"#
        ),
    )
    .unwrap();

    let mut fail_child = Command::new(rigor_bin())
        .current_dir(fail_dir.path())
        .env("OPENAI_API_KEY", "sk-run-fail-test")
        .args([
            "run",
            "--stdin",
            "--schema",
            "price.schema.json",
            "--fail-mode",
            "closed",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    fail_child
        .stdin
        .take()
        .unwrap()
        .write_all(b"Return a price")
        .unwrap();
    let fail_out = fail_child.wait_with_output().unwrap();
    assert!(!fail_out.status.success());

    let fail_audit_raw = std::fs::read_to_string(&fail_audit_log).unwrap();
    let fail_audit_row: Value = serde_json::from_str(fail_audit_raw.trim()).unwrap();
    assert_eq!(fail_audit_row["verified"], false);
    assert!(!fail_audit_raw.contains("sk-run-fail-test"));
}
