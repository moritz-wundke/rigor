use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::routing::post;
use axum::Json;
use rigor_core::{
    CredentialMap, DecideRequest, ExecutionEngine, GateEventInput, GenerateRequest,
    GenerateResponse, LlmProvider, ProviderConfig, ProviderError, RepairTraceInput, RigorConfig,
    RouterAction, TelemetrySink,
};
use rigor_proxy::{build_router, ProxyState};
use rigor_validators::ValidatorRegistry;
use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::net::TcpListener;

struct MockLlm {
    responses: Mutex<VecDeque<String>>,
    seen_prompts: Mutex<Vec<String>>,
    seen_creds: Mutex<Vec<CredentialMap>>,
    seen_params: Mutex<Vec<(Option<u32>, Option<f32>)>>,
}

impl MockLlm {
    fn new(responses: Vec<&str>) -> Self {
        Self {
            responses: Mutex::new(responses.into_iter().map(str::to_string).collect()),
            seen_prompts: Mutex::new(Vec::new()),
            seen_creds: Mutex::new(Vec::new()),
            seen_params: Mutex::new(Vec::new()),
        }
    }
}

#[async_trait]
impl LlmProvider for MockLlm {
    async fn generate(&self, req: GenerateRequest) -> Result<GenerateResponse, ProviderError> {
        if let Some(last) = req.messages.last() {
            self.seen_prompts.lock().unwrap().push(last.content.clone());
        }
        self.seen_creds.lock().unwrap().push(req.credentials);
        self.seen_params
            .lock()
            .unwrap()
            .push((req.max_tokens, req.temperature));
        let content = self
            .responses
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| "{}".to_string());
        Ok(GenerateResponse {
            content,
            model_used: req.model,
            usage: Some(rigor_core::TokenUsage {
                input_tokens: 42,
                output_tokens: 18,
                total_tokens: 60,
            }),
        })
    }

    async fn decide(&self, _req: DecideRequest) -> Result<RouterAction, ProviderError> {
        Ok(RouterAction::RetrySameModel {
            repair_hint: "Return valid JSON matching schema".to_string(),
        })
    }
}

async fn spawn_proxy(
    llm: Arc<MockLlm>,
    mut cfg: RigorConfig,
    schema: Option<Value>,
) -> (SocketAddr, ProxyState) {
    if let Some(s) = schema {
        cfg.validators.schema.inline = Some(s);
    }
    let validators = Arc::new(ValidatorRegistry::from_config(&cfg).unwrap());
    let engine = Arc::new(ExecutionEngine::new(llm, validators));
    let state = ProxyState::new(engine, Arc::new(cfg), reqwest::Client::new(), None);
    let app = build_router(state.clone());

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (addr, state)
}

#[tokio::test]
async fn anthropic_non_streaming_strips_directive_and_self_heals() {
    let llm = Arc::new(MockLlm::new(vec!["not-json", r#"{"ok": true}"#]));
    let schema = json!({
        "type": "object",
        "required": ["ok"],
        "properties": { "ok": { "type": "boolean" } }
    });
    let (addr, _) = spawn_proxy(llm.clone(), RigorConfig::default(), Some(schema)).await;

    let client = reqwest::Client::new();
    let resp = client
        .post(format!("http://{addr}/v1/messages"))
        .header("x-api-key", "sk-ant-byok-test")
        .json(&json!({
            "model": "claude-sonnet-4-6",
            "max_tokens": 128,
            "messages": [
                { "role": "user", "content": "/rigor L2\nReturn ok JSON" }
            ]
        }))
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), 200);
    assert_eq!(resp.headers().get("x-rigor-level").unwrap(), "L2");
    assert_eq!(resp.headers().get("x-rigor-verified").unwrap(), "true");
    assert_eq!(resp.headers().get("x-rigor-attempts").unwrap(), "2");

    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["type"], "message");
    assert_eq!(body["content"][0]["text"], r#"{"ok": true}"#);
    // 2 attempts x (42 input, 18 output) = (84, 36)
    assert_eq!(body["usage"]["input_tokens"], 84);
    assert_eq!(body["usage"]["output_tokens"], 36);

    let prompts = llm.seen_prompts.lock().unwrap();
    assert_eq!(prompts[0], "Return ok JSON");
    let params = llm.seen_params.lock().unwrap();
    assert_eq!(params[0].0, Some(128));
}

#[tokio::test]
async fn proxy_forwards_usage_and_max_tokens_and_temperature_on_openai_json_and_sse() {
    let llm = Arc::new(MockLlm::new(vec![r#"{"ok": true}"#, r#"{"ok": true}"#]));
    let schema = json!({
        "type": "object",
        "required": ["ok"],
        "properties": { "ok": { "type": "boolean" } }
    });
    let (addr, _) = spawn_proxy(llm.clone(), RigorConfig::default(), Some(schema)).await;
    let client = reqwest::Client::new();

    // Non-streaming OpenAI response carries real usage + forwards max_tokens & temperature
    let resp = client
        .post(format!("http://{addr}/v1/chat/completions"))
        .header("x-rigor-level", "L1")
        .json(&json!({
            "model": "openai/gpt-4o",
            "max_completion_tokens": null,
            "max_tokens": 256,
            "temperature": 0.4,
            "messages": [{ "role": "user", "content": "Hello" }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["usage"]["prompt_tokens"], 42);
    assert_eq!(body["usage"]["completion_tokens"], 18);
    assert_eq!(body["usage"]["total_tokens"], 60);

    // Streaming OpenAI with stream_options.include_usage=true emits `"usage": null` on earlier chunks
    // and real token usage on the final chunk
    let sse_resp = client
        .post(format!("http://{addr}/v1/chat/completions"))
        .header("x-rigor-level", "L1")
        .json(&json!({
            "model": "openai/gpt-4o",
            "stream": true,
            "stream_options": { "include_usage": true },
            "max_completion_tokens": 512,
            "messages": [{ "role": "user", "content": "Hello" }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(sse_resp.status(), 200);
    let sse_text = sse_resp.text().await.unwrap();
    assert!(sse_text.contains("\"usage\":null"), "sse: {sse_text}");
    assert!(sse_text.contains("\"total_tokens\":60"), "sse: {sse_text}");

    let params = llm.seen_params.lock().unwrap();
    assert_eq!(params[0].0, Some(256));
    assert!((params[0].1.unwrap() - 0.4).abs() < 1e-4);
    assert_eq!(params[1].0, Some(512));
}

#[tokio::test]
async fn openai_streaming_hold_and_verify_sse_emits_keepalive_and_done() {
    let llm = Arc::new(MockLlm::new(vec![r#"{"ok": true}"#]));
    let schema = json!({
        "type": "object",
        "required": ["ok"],
        "properties": { "ok": { "type": "boolean" } }
    });
    let (addr, _) = spawn_proxy(llm, RigorConfig::default(), Some(schema)).await;

    let client = reqwest::Client::new();
    let resp = client
        .post(format!("http://{addr}/v1/chat/completions"))
        .header("authorization", "Bearer sk-oa-test")
        .header("x-rigor-level", "L1")
        .json(&json!({
            "model": "gpt-5",
            "stream": true,
            "messages": [{ "role": "user", "content": "Hello" }]
        }))
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), 200);
    assert_eq!(
        resp.headers().get("x-rigor-mode").unwrap(),
        "hold-and-verify"
    );
    let raw_sse = resp.text().await.unwrap();
    assert!(raw_sse.contains(": rigor-validating"));
    assert!(raw_sse.contains("chat.completion.chunk"));
    assert!(raw_sse.contains("data: [DONE]"));
}

#[tokio::test]
async fn anthropic_streaming_hold_and_verify_sse_emits_valid_event_sequence() {
    let llm = Arc::new(MockLlm::new(vec![r#"{"ok": true}"#]));
    let schema = json!({
        "type": "object",
        "required": ["ok"],
        "properties": { "ok": { "type": "boolean" } }
    });
    let (addr, _) = spawn_proxy(llm, RigorConfig::default(), Some(schema)).await;

    let client = reqwest::Client::new();
    let resp = client
        .post(format!("http://{addr}/v1/messages"))
        .json(&json!({
            "model": "anthropic/claude-sonnet-4-6",
            "stream": true,
            "messages": [{ "role": "user", "content": "Hello" }]
        }))
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), 200);
    let raw_sse = resp.text().await.unwrap();
    assert!(raw_sse.contains(": rigor-validating"));
    assert!(raw_sse.contains("event: message_start"));
    assert!(raw_sse.contains("event: content_block_start"));
    assert!(raw_sse.contains("event: content_block_delta"));
    assert!(raw_sse.contains("event: content_block_stop"));
    assert!(raw_sse.contains("event: message_delta"));
    assert!(raw_sse.contains("event: message_stop"));
}

#[tokio::test]
async fn fail_closed_returns_422_and_audit_log_excludes_byok_secrets() {
    let dir = TempDir::new().unwrap();
    let audit_path = dir.path().join("logs").join("audit.jsonl");

    let mut cfg = RigorConfig::default();
    cfg.default.audit_log_path = Some(audit_path.clone());

    let llm = Arc::new(MockLlm::new(vec!["bad", "still-bad"]));
    let schema = json!({
        "type": "object",
        "required": ["ok"],
        "properties": { "ok": { "type": "boolean" } }
    });
    let (addr, state) = spawn_proxy(llm.clone(), cfg, Some(schema)).await;

    let client = reqwest::Client::new();
    let resp = client
        .post(format!("http://{addr}/v1/chat/completions"))
        .header("authorization", "Bearer sk-top-secret-byok-token")
        .header("x-rigor-level", "L1")
        .json(&json!({
            "model": "openai/gpt-5",
            "messages": [{ "role": "user", "content": "Hello" }]
        }))
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), 422);
    let err_json: Value = resp.json().await.unwrap();
    assert_eq!(err_json["error"]["type"], "rigor_validation_failed");
    assert!(!err_json["error"]["issues"].as_array().unwrap().is_empty());

    // Confirm BYOK secret reached in-memory CredentialMap (drop guard before await)
    {
        let creds = llm.seen_creds.lock().unwrap();
        assert_eq!(
            creds[0].get("openai").unwrap().expose(),
            "sk-top-secret-byok-token"
        );
    }

    // Flush async audit writer and verify JSONL has zero secret leakage
    state.audit_logger.as_ref().unwrap().flush().await;
    let written = std::fs::read_to_string(&audit_path).unwrap();
    assert!(!written.trim().is_empty());
    assert!(!written.contains("sk-top-secret-byok-token"));
}

#[tokio::test]
async fn rigor_off_performs_direct_upstream_passthrough() {
    // Mock upstream Anthropic server
    let upstream_app = axum::Router::new().route(
        "/v1/messages",
        post(|| async {
            Json(json!({
                "id": "msg_upstream",
                "type": "message",
                "role": "assistant",
                "content": [{ "type": "text", "text": "passthrough-ok" }]
            }))
        }),
    );
    let upstream_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_addr = upstream_listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(upstream_listener, upstream_app).await.unwrap();
    });

    let mut cfg = RigorConfig::default();
    cfg.providers.insert(
        "anthropic".to_string(),
        ProviderConfig {
            base_url: Some(format!("http://{upstream_addr}")),
            ..Default::default()
        },
    );

    let llm = Arc::new(MockLlm::new(vec![]));
    let (addr, _) = spawn_proxy(llm.clone(), cfg, None).await;

    let resp = reqwest::Client::new()
        .post(format!("http://{addr}/v1/messages"))
        .json(&json!({
            "model": "claude-sonnet-4-6",
            "messages": [{ "role": "user", "content": "/rigor off\nJust pass through" }]
        }))
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), 200);
    assert_eq!(resp.headers().get("x-rigor-level").unwrap(), "off");
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["content"][0]["text"], "passthrough-ok");
    // MockLlm was never called!
    assert!(llm.seen_prompts.lock().unwrap().is_empty());
}

#[tokio::test]
async fn health_endpoint_and_openai_response_format_schema_and_traversal_guard() {
    let llm = Arc::new(MockLlm::new(vec![
        r#"{"wrong": 1}"#,
        r#"{"name": "rigor"}"#,
    ]));
    let (addr, _) = spawn_proxy(llm, RigorConfig::default(), None).await;
    let client = reqwest::Client::new();

    // /health
    let health = client
        .get(format!("http://{addr}/health"))
        .send()
        .await
        .unwrap();
    assert_eq!(health.status(), 200);
    let hjson: Value = health.json().await.unwrap();
    assert_eq!(hjson["status"], "ok");

    // Traversal in X-Rigor-Schema is rejected with 400
    let bad = client
        .post(format!("http://{addr}/v1/chat/completions"))
        .header("x-rigor-schema", "../etc/passwd")
        .json(&json!({
            "model": "gpt-5",
            "messages": [{ "role": "user", "content": "hi" }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), 400);

    // Client response_format.json_schema is honored automatically without X-Rigor-Schema
    let ok = client
        .post(format!("http://{addr}/v1/chat/completions"))
        .header("x-rigor-level", "L1")
        .json(&json!({
            "model": "gpt-5",
            "response_format": {
                "type": "json_schema",
                "json_schema": {
                    "name": "pkg",
                    "schema": {
                        "type": "object",
                        "required": ["name"],
                        "properties": { "name": { "type": "string" } }
                    }
                }
            },
            "messages": [{ "role": "user", "content": "hi" }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(ok.status(), 200);
    assert_eq!(ok.headers().get("x-rigor-attempts").unwrap(), "2");
}

struct MockAdaptiveTelemetry {
    seen_targets: Mutex<Vec<Option<String>>>,
}

impl TelemetrySink for MockAdaptiveTelemetry {
    fn render_prompt_injection(&self, _model_id: &str, file_path: Option<&str>) -> Option<String> {
        self.seen_targets
            .lock()
            .unwrap()
            .push(file_path.map(str::to_string));
        if file_path == Some("src/api/orders.rs") {
            Some(
                "[Rigor Adaptive Process Guardrails]:\n- [ast]: Ensure valid Rust syntax."
                    .to_string(),
            )
        } else {
            None
        }
    }

    fn record_gate_events(&self, _events: &[GateEventInput]) {}
    fn record_repair_trace(&self, _trace: &RepairTraceInput) {}
}

#[tokio::test]
async fn target_path_header_injects_adaptive_hints_and_blocks_traversal() {
    let cfg = RigorConfig::default();
    let llm = Arc::new(MockLlm::new(vec!["fn ok() -> i32 { 1 }"]));
    let telemetry = Arc::new(MockAdaptiveTelemetry {
        seen_targets: Mutex::new(Vec::new()),
    });
    let validators = Arc::new(ValidatorRegistry::from_config(&cfg).unwrap());
    let sink: Arc<dyn TelemetrySink> = telemetry.clone();
    let engine = Arc::new(ExecutionEngine::new(llm, validators).with_telemetry(sink, true));
    let state = ProxyState::new(engine, Arc::new(cfg), reqwest::Client::new(), None);
    let app = build_router(state);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let client = reqwest::Client::new();

    // Path traversal in X-Rigor-Target-Path -> 400
    let bad = client
        .post(format!("http://{addr}/v1/chat/completions"))
        .header("x-rigor-target-path", "../etc/passwd")
        .json(&json!({
            "model": "gpt-5",
            "messages": [{ "role": "user", "content": "hi" }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), 400);

    // Valid target path -> adaptive hint injected and surfaced via x-rigor-adaptive-hints
    let ok = client
        .post(format!("http://{addr}/v1/chat/completions"))
        .header("x-rigor-level", "L2")
        .header("x-rigor-target-path", "src/api/orders.rs")
        .json(&json!({
            "model": "gpt-5",
            "messages": [{ "role": "user", "content": "write fn ok" }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(ok.status(), 200);
    assert_eq!(
        ok.headers().get("x-rigor-adaptive-hints").unwrap(),
        "injected"
    );
    assert_eq!(
        telemetry.seen_targets.lock().unwrap().as_slice(),
        &[Some("src/api/orders.rs".to_string())]
    );
}

#[tokio::test]
async fn models_endpoint_responses_api_and_tool_calling_passthrough() {
    // Mock upstream server handling tool-calling passthrough
    let upstream_app = axum::Router::new().route(
        "/v1/messages",
        post(|| async {
            Json(json!({
                "id": "msg_tool_up",
                "type": "message",
                "role": "assistant",
                "content": [{
                    "type": "tool_use",
                    "id": "toolu_1",
                    "name": "read_file",
                    "input": { "path": "Cargo.toml" }
                }]
            }))
        }),
    );
    let upstream_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_addr = upstream_listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(upstream_listener, upstream_app).await.unwrap();
    });

    let mut cfg = RigorConfig::default();
    cfg.providers.insert(
        "anthropic".to_string(),
        ProviderConfig {
            base_url: Some(format!("http://{upstream_addr}")),
            ..Default::default()
        },
    );

    let llm = Arc::new(MockLlm::new(vec![
        r#"{"bad": true}"#,
        r#"{"answer": 42}"#,
        r#"{"answer": 99}"#,
    ]));
    let (addr, _) = spawn_proxy(llm, cfg, None).await;
    let client = reqwest::Client::new();

    // 1. GET /v1/models
    let models_resp = client
        .get(format!("http://{addr}/v1/models"))
        .send()
        .await
        .unwrap();
    assert_eq!(models_resp.status(), 200);
    let models_json: Value = models_resp.json().await.unwrap();
    assert_eq!(models_json["object"], "list");
    assert!(!models_json["data"].as_array().unwrap().is_empty());

    // 2. POST /v1/responses non-streaming with text.format json_schema self-healing
    let resp = client
        .post(format!("http://{addr}/v1/responses"))
        .header("x-rigor-level", "L1")
        .json(&json!({
            "model": "openai/gpt-5",
            "instructions": "Return JSON",
            "input": "Compute answer",
            "text": {
                "format": {
                    "type": "json_schema",
                    "name": "ans",
                    "schema": {
                        "type": "object",
                        "required": ["answer"],
                        "properties": { "answer": { "type": "integer" } }
                    }
                }
            }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.headers().get("x-rigor-attempts").unwrap(), "2");
    let resp_json: Value = resp.json().await.unwrap();
    assert_eq!(resp_json["object"], "response");
    assert_eq!(resp_json["output_text"], r#"{"answer": 42}"#);

    // 3. POST /v1/responses streaming SSE
    let sse = client
        .post(format!("http://{addr}/v1/responses"))
        .header("x-rigor-level", "L1")
        .json(&json!({
            "model": "openai/gpt-5",
            "stream": true,
            "input": [{ "role": "user", "content": [{ "type": "input_text", "text": "Hi" }] }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(sse.status(), 200);
    let sse_text = sse.text().await.unwrap();
    assert!(sse_text.contains(": rigor-validating"));
    assert!(sse_text.contains("event: response.output_text.delta"));
    assert!(sse_text.contains("event: response.completed"));

    // 4. Tool-calling request on /v1/messages preserves tool_use via tool-passthrough
    let tool_resp = client
        .post(format!("http://{addr}/v1/messages"))
        .header("x-rigor-level", "L2")
        .json(&json!({
            "model": "claude-sonnet-4-6",
            "tools": [{ "name": "read_file", "description": "Read a file", "input_schema": { "type": "object" } }],
            "messages": [{ "role": "user", "content": "Read Cargo.toml" }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(tool_resp.status(), 200);
    assert_eq!(
        tool_resp.headers().get("x-rigor-mode").unwrap(),
        "tool-passthrough"
    );
    let tool_json: Value = tool_resp.json().await.unwrap();
    assert_eq!(tool_json["content"][0]["type"], "tool_use");
}

#[tokio::test]
async fn models_owned_by_responses_sse_usage_and_passthrough_hardening() {
    let captured_auth: Arc<Mutex<Vec<Option<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let captured_bodies: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));

    let auth_clone = Arc::clone(&captured_auth);
    let bodies_clone = Arc::clone(&captured_bodies);
    let upstream_app = axum::Router::new()
        .route(
            "/v1/responses",
            post(
                move |headers: axum::http::HeaderMap, Json(body): Json<Value>| {
                    let auth_clone = Arc::clone(&auth_clone);
                    let bodies_clone = Arc::clone(&bodies_clone);
                    async move {
                        let auth = headers
                            .get("authorization")
                            .and_then(|v| v.to_str().ok())
                            .map(str::to_string);
                        auth_clone.lock().unwrap().push(auth);
                        bodies_clone.lock().unwrap().push(body);
                        Json(
                            json!({ "id": "resp_up", "object": "response", "status": "completed" }),
                        )
                    }
                },
            ),
        )
        .route(
            "/v1/chat/completions",
            post(|| async {
                Json(json!({
                    "id": "chatcmpl_fn_up",
                    "object": "chat.completion",
                    "choices": [{ "index": 0, "message": { "role": "assistant", "content": "ok" } }]
                }))
            }),
        );
    let upstream_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_addr = upstream_listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(upstream_listener, upstream_app).await.unwrap();
    });

    let mut cfg = RigorConfig::default();
    cfg.models.generator = "bare-local-model".to_string();
    cfg.providers.insert(
        "openai".to_string(),
        ProviderConfig {
            base_url: Some(format!("http://{upstream_addr}/v1")),
            ..Default::default()
        },
    );

    let llm = Arc::new(MockLlm::new(vec![r#"{"answer": 7}"#]));
    let (addr, _) = spawn_proxy(llm, cfg, None).await;
    let client = reqwest::Client::new();

    // 1. GET /v1/models sets owned_by = "rigor" for bare model IDs (without `/`)
    let models_json: Value = client
        .get(format!("http://{addr}/v1/models"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let bare = models_json["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == "bare-local-model")
        .expect("bare-local-model must be listed");
    assert_eq!(bare["owned_by"], "rigor");

    // 2. POST /v1/responses SSE response.completed includes `output` and `usage`
    let sse = client
        .post(format!("http://{addr}/v1/responses"))
        .header("x-rigor-level", "L1")
        .json(&json!({
            "model": "openai/gpt-5",
            "stream": true,
            "input": "Hi"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(sse.status(), 200);
    let sse_text = sse.text().await.unwrap();
    let completed_data = sse_text
        .split("\n\n")
        .find(|block| block.contains("event: response.completed"))
        .and_then(|block| block.lines().find_map(|l| l.strip_prefix("data: ")))
        .expect("response.completed event missing");
    let completed_json: Value = serde_json::from_str(completed_data).unwrap();
    assert_eq!(
        completed_json["response"]["output"][0]["content"][0]["text"],
        r#"{"answer": 7}"#
    );
    assert!(completed_json["response"]["usage"]["total_tokens"].is_u64());

    // 3. POST /v1/responses passthrough strips `/rigor off` and forwards X-Provider-Key-OpenAI as Bearer
    let off_resp = client
        .post(format!("http://{addr}/v1/responses"))
        .header("x-provider-key-openai", "sk-byok-test-123")
        .json(&json!({
            "model": "gpt-5",
            "input": "/rigor off Hello upstream"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(off_resp.status(), 200);
    assert_eq!(off_resp.headers().get("x-rigor-level").unwrap(), "off");

    // 4. POST /v1/responses follow-up with `function_call_output` triggers tool-passthrough
    let tool_followup = client
        .post(format!("http://{addr}/v1/responses"))
        .header("x-rigor-level", "L2")
        .json(&json!({
            "model": "gpt-5",
            "input": [
                { "type": "function_call_output", "call_id": "call_1", "output": "42" }
            ]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(tool_followup.status(), 200);
    assert_eq!(
        tool_followup.headers().get("x-rigor-mode").unwrap(),
        "tool-passthrough"
    );

    {
        let auths = captured_auth.lock().unwrap();
        assert_eq!(auths[0].as_deref(), Some("Bearer sk-byok-test-123"));
        let bodies = captured_bodies.lock().unwrap();
        assert_eq!(bodies[0]["input"], "Hello upstream");
    }

    // 5. Legacy OpenAI `role: "function"` / `functions` passes through instead of 400
    let legacy_fn = client
        .post(format!("http://{addr}/v1/chat/completions"))
        .header("x-rigor-level", "L2")
        .json(&json!({
            "model": "gpt-5",
            "messages": [
                { "role": "user", "content": "What is the weather?" },
                { "role": "function", "name": "get_weather", "content": "{\"temp\":22}" }
            ]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(legacy_fn.status(), 200);
    assert_eq!(
        legacy_fn.headers().get("x-rigor-mode").unwrap(),
        "tool-passthrough"
    );
}
