use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::sse::Event;
use axum::response::{IntoResponse, Response};
use axum::Json;
use rigor_core::{ChatMessage, ExecutionRequest, RigorLevel, Role, TokenUsage, ValidationContext};
use serde_json::{json, Value};

use crate::headers::{
    attach_rigor_headers, has_tool_payload, header_str, parse_request_meta, proxy_passthrough,
    strip_directive_and_resolve_policy, strip_directive_in_raw_body, ProxyHttpError,
    MODE_TOOL_PASSTHROUGH,
};
use crate::sse::{hold_and_verify_sse, SseProtocol};
use crate::state::ProxyState;

/// Handles `POST /v1/messages` (Anthropic Messages API compatible).
pub async fn handle_messages(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    Json(mut raw_body): Json<Value>,
) -> Result<Response, ProxyHttpError> {
    let meta = parse_request_meta(&headers, Some("anthropic"), state.workspace_root.as_deref())?;

    let mut messages = parse_anthropic_messages(&raw_body)?;
    let requested_model = raw_body
        .get("model")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let has_anthropic_key = header_str(&headers, "x-api-key").is_some()
        || header_str(&headers, "x-provider-key-anthropic").is_some();

    let target_model = match requested_model.as_deref() {
        Some(m) if m.contains('/') => m.to_string(),
        Some(m) if has_anthropic_key || m.starts_with("claude-") => format!("anthropic/{m}"),
        Some(m) => m.to_string(),
        None => state.config.models.generator.clone(),
    };

    let policy = strip_directive_and_resolve_policy(
        &mut messages,
        &state.config,
        &meta,
        None,
        target_model.clone(),
    );

    let is_tool_turn = has_tool_payload(&raw_body);
    if policy.level == RigorLevel::Off || is_tool_turn {
        strip_directive_in_raw_body(&mut raw_body, &messages);
        let base_url = state
            .config
            .providers
            .get("anthropic")
            .and_then(|p| p.base_url.as_deref())
            .unwrap_or("https://api.anthropic.com")
            .trim_end_matches('/');
        let upstream_url = format!("{base_url}/v1/messages");
        let mode = is_tool_turn.then_some(MODE_TOOL_PASSTHROUGH);
        return proxy_passthrough(
            &state.http_client,
            &upstream_url,
            &headers,
            &["x-api-key", "anthropic-version", "authorization"],
            Some(("x-provider-key-anthropic", "x-api-key", false)),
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
    let max_tokens = raw_body
        .get("max_tokens")
        .and_then(|v| v.as_u64())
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
            SseProtocol::Anthropic,
            response_model,
        ));
    }

    let result = state.execute_non_streaming(exec_req).await?;
    let body = json!({
        "id": format!("msg_{}", result.audit.request_id),
        "type": "message",
        "role": "assistant",
        "model": response_model,
        "content": [{ "type": "text", "text": result.output }],
        "stop_reason": "end_turn",
        "stop_sequence": null,
        "usage": {
            "input_tokens": result.audit.total_input_tokens,
            "output_tokens": result.audit.total_output_tokens
        }
    });

    let mut resp = Json(body).into_response();
    attach_rigor_headers(resp.headers_mut(), policy.level, &result);
    Ok(resp)
}

/// Builds protocol-compliant Anthropic SSE events for verified text chunks.
pub fn build_sse_events(
    model: &str,
    request_id: &str,
    chunks: &[String],
    usage: TokenUsage,
) -> Vec<Event> {
    let mut events = Vec::with_capacity(chunks.len() + 5);

    events.push(
        Event::default().event("message_start").data(
            json!({
                "type": "message_start",
                "message": {
                    "id": format!("msg_{request_id}"),
                    "type": "message",
                    "role": "assistant",
                    "model": model,
                    "content": [],
                    "stop_reason": null,
                    "stop_sequence": null,
                    "usage": { "input_tokens": usage.input_tokens, "output_tokens": 0 }
                }
            })
            .to_string(),
        ),
    );

    events.push(
        Event::default().event("content_block_start").data(
            json!({
                "type": "content_block_start",
                "index": 0,
                "content_block": { "type": "text", "text": "" }
            })
            .to_string(),
        ),
    );

    for chunk in chunks {
        events.push(
            Event::default().event("content_block_delta").data(
                json!({
                    "type": "content_block_delta",
                    "index": 0,
                    "delta": { "type": "text_delta", "text": chunk }
                })
                .to_string(),
            ),
        );
    }

    events.push(
        Event::default()
            .event("content_block_stop")
            .data(json!({ "type": "content_block_stop", "index": 0 }).to_string()),
    );

    events.push(
        Event::default().event("message_delta").data(
            json!({
                "type": "message_delta",
                "delta": { "stop_reason": "end_turn", "stop_sequence": null },
                "usage": { "output_tokens": usage.output_tokens }
            })
            .to_string(),
        ),
    );

    events.push(
        Event::default()
            .event("message_stop")
            .data(json!({ "type": "message_stop" }).to_string()),
    );

    events
}

fn parse_anthropic_messages(body: &Value) -> Result<Vec<ChatMessage>, ProxyHttpError> {
    let mut out = Vec::new();
    if let Some(sys) = body.get("system") {
        let sys_text = extract_text_content(sys);
        if !sys_text.is_empty() {
            out.push(ChatMessage::new(Role::System, sys_text));
        }
    }

    let msgs = body
        .get("messages")
        .and_then(|v| v.as_array())
        .ok_or_else(|| ProxyHttpError::bad_request("missing `messages` array"))?;

    for msg in msgs {
        let role = match msg.get("role").and_then(|r| r.as_str()) {
            Some("user") => Role::User,
            Some("assistant") => Role::Assistant,
            Some("system") => Role::System,
            _ => {
                return Err(ProxyHttpError::bad_request(
                    "invalid or missing message `role`",
                ))
            }
        };
        let text = msg
            .get("content")
            .map(extract_text_content)
            .unwrap_or_default();
        out.push(ChatMessage::new(role, text));
    }

    Ok(out)
}

fn extract_text_content(val: &Value) -> String {
    if let Some(s) = val.as_str() {
        return s.to_string();
    }
    if let Some(arr) = val.as_array() {
        return arr
            .iter()
            .filter_map(|block| {
                if block.get("type").and_then(|t| t.as_str()) == Some("text") {
                    block.get("text").and_then(|t| t.as_str())
                } else {
                    None
                }
            })
            .collect::<Vec<_>>()
            .join("");
    }
    String::new()
}
