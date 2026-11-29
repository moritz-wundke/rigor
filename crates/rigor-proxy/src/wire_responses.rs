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
use crate::wire_openai::resolve_openai_target_model;

/// Handles `POST /v1/responses` (OpenAI Responses API compatible).
pub async fn handle_responses(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    Json(mut raw_body): Json<Value>,
) -> Result<Response, ProxyHttpError> {
    let meta = parse_request_meta(&headers, Some("openai"), state.workspace_root.as_deref())?;
    let mut messages = parse_responses_input(&raw_body)?;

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

    let client_schema = extract_text_format_schema(&raw_body);
    let policy = strip_directive_and_resolve_policy(
        &mut messages,
        &state.config,
        &meta,
        client_schema,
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
        let upstream_url = format!("{base_url}/responses");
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
    let max_tokens = raw_body
        .get("max_output_tokens")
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
        store_error_traces: false,
        max_tokens,
        temperature,
    };

    let response_model = requested_model.unwrap_or_else(|| target_model.clone());
    if stream {
        return Ok(hold_and_verify_sse(
            state,
            exec_req,
            SseProtocol::OpenAiResponses,
            response_model,
        ));
    }

    let result = state.execute_non_streaming(exec_req).await?;
    let created = unix_timestamp_secs();
    let resp_id = format!("resp_{}", result.audit.request_id);
    let body = json!({
        "id": resp_id,
        "object": "response",
        "created_at": created,
        "status": "completed",
        "model": response_model,
        "output_text": result.output,
        "output": [{
            "id": format!("msg_{}", result.audit.request_id),
            "type": "message",
            "status": "completed",
            "role": "assistant",
            "content": [{
                "type": "output_text",
                "text": result.output,
                "annotations": []
            }]
        }],
        "usage": {
            "input_tokens": result.audit.total_input_tokens,
            "output_tokens": result.audit.total_output_tokens,
            "total_tokens": result.audit.total_input_tokens.saturating_add(result.audit.total_output_tokens)
        }
    });

    let mut resp = Json(body).into_response();
    attach_rigor_headers(resp.headers_mut(), policy.level, &result);
    Ok(resp)
}

/// Builds OpenAI Responses API SSE events (`response.created`, `response.output_text.delta`,
/// `response.output_text.done`, `response.completed`).
pub fn build_sse_events(
    model: &str,
    request_id: &str,
    chunks: &[String],
    usage: TokenUsage,
) -> Vec<Event> {
    let resp_id = format!("resp_{request_id}");
    let item_id = format!("msg_{request_id}");
    let full_text: String = chunks.iter().cloned().collect();
    let mut events = Vec::with_capacity(chunks.len() + 3);

    events.push(
        Event::default().event("response.created").data(
            json!({
                "type": "response.created",
                "response": {
                    "id": resp_id,
                    "object": "response",
                    "status": "in_progress",
                    "model": model
                }
            })
            .to_string(),
        ),
    );

    for chunk in chunks {
        events.push(
            Event::default().event("response.output_text.delta").data(
                json!({
                    "type": "response.output_text.delta",
                    "item_id": item_id,
                    "output_index": 0,
                    "content_index": 0,
                    "delta": chunk
                })
                .to_string(),
            ),
        );
    }

    events.push(
        Event::default().event("response.output_text.done").data(
            json!({
                "type": "response.output_text.done",
                "item_id": item_id,
                "output_index": 0,
                "content_index": 0,
                "text": full_text
            })
            .to_string(),
        ),
    );

    events.push(
        Event::default().event("response.completed").data(
            json!({
                "type": "response.completed",
                "response": {
                    "id": resp_id,
                    "object": "response",
                    "status": "completed",
                    "model": model,
                    "output_text": full_text,
                    "output": [{
                        "id": item_id,
                        "type": "message",
                        "status": "completed",
                        "role": "assistant",
                        "content": [{
                            "type": "output_text",
                            "text": full_text,
                            "annotations": []
                        }]
                    }],
                    "usage": {
                        "input_tokens": usage.input_tokens,
                        "output_tokens": usage.output_tokens,
                        "total_tokens": usage.total_tokens
                    }
                }
            })
            .to_string(),
        ),
    );

    events
}

fn parse_responses_input(body: &Value) -> Result<Vec<ChatMessage>, ProxyHttpError> {
    let mut out = Vec::new();
    if let Some(inst) = body
        .get("instructions")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
    {
        out.push(ChatMessage::new(Role::System, inst));
    }

    let Some(input) = body.get("input") else {
        return Err(ProxyHttpError::bad_request(
            "missing `input` field for /v1/responses",
        ));
    };

    if let Some(text) = input.as_str() {
        out.push(ChatMessage::new(Role::User, text));
        return Ok(out);
    }

    if let Some(items) = input.as_array() {
        for item in items {
            let role = match item.get("role").and_then(|r| r.as_str()) {
                Some("system") | Some("developer") => Role::System,
                Some("assistant") => Role::Assistant,
                Some("user") | None => Role::User,
                Some("tool") => Role::Tool,
                _ => {
                    return Err(ProxyHttpError::bad_request(
                        "invalid `role` in Responses API input item",
                    ))
                }
            };
            let content = item
                .get("content")
                .map(extract_item_text)
                .unwrap_or_default();
            out.push(ChatMessage::new(role, content));
        }
        return Ok(out);
    }

    Err(ProxyHttpError::bad_request(
        "`input` must be a string or an array of message items",
    ))
}

fn extract_item_text(val: &Value) -> String {
    if let Some(s) = val.as_str() {
        return s.to_string();
    }
    if let Some(parts) = val.as_array() {
        return parts
            .iter()
            .filter_map(|p| {
                let kind = p.get("type").and_then(|t| t.as_str()).unwrap_or("");
                if matches!(kind, "input_text" | "output_text" | "text") {
                    p.get("text").and_then(|t| t.as_str())
                } else {
                    None
                }
            })
            .collect::<Vec<_>>()
            .join("");
    }
    String::new()
}

fn extract_text_format_schema(body: &Value) -> Option<Value> {
    let format = body.pointer("/text/format")?;
    if format.get("type").and_then(|t| t.as_str()) != Some("json_schema") {
        return None;
    }
    format.get("schema").cloned()
}
