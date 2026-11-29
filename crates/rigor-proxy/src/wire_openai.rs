use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::sse::Event;
use axum::response::{IntoResponse, Response};
use axum::Json;
use rigor_core::{ChatMessage, ExecutionRequest, RigorLevel, Role, TokenUsage, ValidationContext};
use serde_json::{json, Value};

use crate::headers::{
    attach_rigor_headers, has_tool_payload, header_str, parse_request_meta, proxy_passthrough,
    strip_directive_and_resolve_policy, strip_directive_in_raw_body, unix_timestamp_secs,
    ProxyHttpError, MODE_TOOL_PASSTHROUGH,
};
use crate::sse::{hold_and_verify_sse, SseProtocol};
use crate::state::ProxyState;

pub(crate) fn resolve_openai_target_model(
    requested_model: Option<&str>,
    has_bearer: bool,
    default_generator: &str,
) -> String {
    match requested_model {
        Some(m) if m.contains('/') => m.to_string(),
        Some(m)
            if m.starts_with("claude-")
                || m.starts_with("gpt-")
                || m.starts_with("o1-")
                || m.starts_with("o3-")
                || m.starts_with("o4-")
                || m.starts_with("gemini-") =>
        {
            m.to_string()
        }
        Some(m) if has_bearer => format!("openai/{m}"),
        Some(m) => m.to_string(),
        None => default_generator.to_string(),
    }
}

/// Handles `POST /v1/chat/completions` (OpenAI Chat Completions API compatible).
pub async fn handle_chat_completions(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    Json(mut raw_body): Json<Value>,
) -> Result<Response, ProxyHttpError> {
    let meta = parse_request_meta(&headers, Some("openai"), state.workspace_root.as_deref())?;

    let mut messages = parse_openai_messages(&raw_body)?;
    let requested_model = raw_body
        .get("model")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let has_bearer = header_str(&headers, "authorization").is_some()
        || header_str(&headers, "x-provider-key-openai").is_some();

    let target_model = resolve_openai_target_model(
        requested_model.as_deref(),
        has_bearer,
        &state.config.models.generator,
    );

    let client_response_schema = extract_response_format_schema(&raw_body);
    let policy = strip_directive_and_resolve_policy(
        &mut messages,
        &state.config,
        &meta,
        client_response_schema,
        target_model.clone(),
    );

    let is_tool_turn = has_tool_payload(&raw_body);
    if policy.level == RigorLevel::Off || is_tool_turn {
        strip_directive_in_raw_body(&mut raw_body, &messages);
        let base_url = state
            .config
            .providers
            .get("openai")
            .and_then(|p| p.base_url.as_deref())
            .unwrap_or("https://api.openai.com/v1")
            .trim_end_matches('/');
        let upstream_url = format!("{base_url}/chat/completions");
        let mode = is_tool_turn.then_some(MODE_TOOL_PASSTHROUGH);
        return proxy_passthrough(
            &state.http_client,
            &upstream_url,
            &headers,
            &["authorization"],
            Some(("x-provider-key-openai", "authorization", true)),
            raw_body,
            policy.level,
            mode,
        )
        .await;
    }

    let stream = raw_body
        .get("stream")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let include_usage = raw_body
        .pointer("/stream_options/include_usage")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let max_tokens = raw_body
        .get("max_completion_tokens")
        .and_then(|v| v.as_u64())
        .or_else(|| raw_body.get("max_tokens").and_then(|v| v.as_u64()))
        .and_then(|v| u32::try_from(v).ok());
    let temperature = raw_body
        .get("temperature")
        .and_then(|v| v.as_f64())
        .map(|v| v as f32);

    let mut val_ctx = ValidationContext {
        file_path: meta.target_path.clone(),
        workspace_root: state.workspace_root.clone(),
        ..Default::default()
    };
    val_ctx.schema_override = policy.schema.clone();

    let exec_req = ExecutionRequest {
        messages,
        policy: policy.clone(),
        credentials: meta.credentials,
        validation_ctx_template: val_ctx,
        max_tokens,
        temperature,
        store_error_traces: false,
    };

    let response_model = requested_model.unwrap_or_else(|| target_model.clone());
    if stream {
        return Ok(hold_and_verify_sse(
            state,
            exec_req,
            SseProtocol::OpenAi { include_usage },
            response_model,
        ));
    }

    let result = state.execute_non_streaming(exec_req).await?;
    let created = unix_timestamp_secs();
    let prompt_tokens = result.audit.total_input_tokens;
    let completion_tokens = result.audit.total_output_tokens;
    let total_tokens = prompt_tokens.saturating_add(completion_tokens);
    let body = json!({
        "id": format!("chatcmpl-{}", result.audit.request_id),
        "object": "chat.completion",
        "created": created,
        "model": response_model,
        "choices": [{
            "index": 0,
            "message": {
                "role": "assistant",
                "content": result.output
            },
            "finish_reason": "stop"
        }],
        "usage": {
            "prompt_tokens": prompt_tokens,
            "completion_tokens": completion_tokens,
            "total_tokens": total_tokens
        }
    });

    let mut resp = Json(body).into_response();
    attach_rigor_headers(resp.headers_mut(), policy.level, &result);
    Ok(resp)
}

/// Builds protocol-compliant OpenAI `chat.completion.chunk` SSE events ending with `[DONE]`.
pub fn build_sse_events(
    model: &str,
    request_id: &str,
    chunks: &[String],
    usage: TokenUsage,
    include_usage: bool,
) -> Vec<Event> {
    let created = unix_timestamp_secs();
    let id = format!("chatcmpl-{request_id}");
    let mut events = Vec::with_capacity(chunks.len() + 4);

    for (idx, chunk) in chunks.iter().enumerate() {
        let delta = if idx == 0 {
            json!({ "role": "assistant", "content": chunk })
        } else {
            json!({ "content": chunk })
        };
        let mut payload = json!({
            "id": id,
            "object": "chat.completion.chunk",
            "created": created,
            "model": model,
            "choices": [{
                "index": 0,
                "delta": delta,
                "finish_reason": null
            }]
        });
        if include_usage {
            payload["usage"] = Value::Null;
        }
        events.push(Event::default().data(payload.to_string()));
    }

    let mut finish_payload = json!({
        "id": id,
        "object": "chat.completion.chunk",
        "created": created,
        "model": model,
        "choices": [{
            "index": 0,
            "delta": {},
            "finish_reason": "stop"
        }]
    });
    if include_usage {
        finish_payload["usage"] = Value::Null;
    }
    events.push(Event::default().data(finish_payload.to_string()));
    if include_usage {
        events.push(
            Event::default().data(
                json!({
                    "id": id,
                    "object": "chat.completion.chunk",
                    "created": created,
                    "model": model,
                    "choices": [],
                    "usage": {
                        "prompt_tokens": usage.input_tokens,
                        "completion_tokens": usage.output_tokens,
                        "total_tokens": usage.total_tokens
                    }
                })
                .to_string(),
            ),
        );
    }
    events.push(Event::default().data("[DONE]"));
    events
}

fn parse_openai_messages(body: &Value) -> Result<Vec<ChatMessage>, ProxyHttpError> {
    let msgs = body
        .get("messages")
        .and_then(|v| v.as_array())
        .ok_or_else(|| ProxyHttpError::bad_request("missing `messages` array"))?;

    let mut out = Vec::with_capacity(msgs.len());
    for msg in msgs {
        let role = match msg.get("role").and_then(|r| r.as_str()) {
            Some("system") | Some("developer") => Role::System,
            Some("user") => Role::User,
            Some("assistant") => Role::Assistant,
            Some("tool") | Some("function") => Role::Tool,
            _ => {
                return Err(ProxyHttpError::bad_request(
                    "invalid or missing message `role`",
                ))
            }
        };
        let content = msg
            .get("content")
            .map(extract_openai_text)
            .unwrap_or_default();
        out.push(ChatMessage::new(role, content));
    }
    Ok(out)
}

fn extract_openai_text(val: &Value) -> String {
    if let Some(s) = val.as_str() {
        return s.to_string();
    }
    if let Some(arr) = val.as_array() {
        return arr
            .iter()
            .filter_map(|part| {
                if part.get("type").and_then(|t| t.as_str()) == Some("text") {
                    part.get("text").and_then(|t| t.as_str())
                } else {
                    None
                }
            })
            .collect::<Vec<_>>()
            .join("");
    }
    String::new()
}

fn extract_response_format_schema(body: &Value) -> Option<Value> {
    let rf = body.get("response_format")?;
    if rf.get("type").and_then(|t| t.as_str()) != Some("json_schema") {
        return None;
    }
    rf.pointer("/json_schema/schema").cloned()
}
