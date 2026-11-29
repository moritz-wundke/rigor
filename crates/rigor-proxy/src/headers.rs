use std::path::{Component, Path, PathBuf};

use axum::body::Body;
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use rigor_core::{
    parse_fail_mode_header, parse_level_header, parse_prompt_directive, parse_schema_override,
    resolve_effective_policy_with_overrides, ChatMessage, CredentialMap, EffectivePolicy,
    EngineError, ExecutionResult, FailMode, ProviderError, RigorConfig, RigorLevel, Role,
    ValidationIssue,
};
use rigor_providers::extract_credentials_from_headers;
use serde_json::json;

/// Parsed per-request Rigor HTTP overrides and BYOK credentials.
pub struct RequestMeta {
    pub credentials: CredentialMap,
    pub header_level: Option<RigorLevel>,
    pub fail_mode: Option<FailMode>,
    pub schema: Option<serde_json::Value>,
    pub target_path: Option<PathBuf>,
}

/// Extracts BYOK credentials and `X-Rigor-*` override headers from incoming HTTP headers.
pub fn parse_request_meta(
    headers: &HeaderMap,
    default_bearer_provider: Option<&str>,
    workspace_root: Option<&Path>,
) -> Result<RequestMeta, ProxyHttpError> {
    let header_pairs = headers
        .iter()
        .filter_map(|(k, v)| v.to_str().ok().map(|vs| (k.as_str(), vs)));
    let credentials = extract_credentials_from_headers(header_pairs, default_bearer_provider);

    let header_level = match header_str(headers, "x-rigor-level") {
        Some(raw) => Some(
            parse_level_header(raw)
                .map_err(|e| ProxyHttpError::bad_request(format!("invalid X-Rigor-Level: {e}")))?,
        ),
        None => None,
    };

    let fail_mode =
        match header_str(headers, "x-rigor-fail-mode") {
            Some(raw) => Some(parse_fail_mode_header(raw).map_err(|e| {
                ProxyHttpError::bad_request(format!("invalid X-Rigor-Fail-Mode: {e}"))
            })?),
            None => None,
        };

    let schema = match header_str(headers, "x-rigor-schema") {
        Some(raw) => Some(
            parse_schema_override(raw, workspace_root)
                .map_err(|e| ProxyHttpError::bad_request(format!("invalid X-Rigor-Schema: {e}")))?,
        ),
        None => None,
    };

    let target_path = match header_str(headers, "x-rigor-target-path")
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => {
            let p = Path::new(raw);
            if p.is_absolute()
                || p.components().any(|c| {
                    matches!(
                        c,
                        Component::ParentDir | Component::RootDir | Component::Prefix(_)
                    )
                })
            {
                return Err(ProxyHttpError::bad_request(
                    "invalid X-Rigor-Target-Path: must be a safe workspace-relative path",
                ));
            }
            Some(p.to_path_buf())
        }
        None => None,
    };

    Ok(RequestMeta {
        credentials,
        header_level,
        fail_mode,
        schema,
        target_path,
    })
}

/// Scans the latest `Role::User` message for `/rigor` or `/strict` directives, strips it
/// in place, and returns the resolved [`EffectivePolicy`].
pub fn strip_directive_and_resolve_policy(
    messages: &mut [ChatMessage],
    config: &RigorConfig,
    meta: &RequestMeta,
    fallback_schema: Option<serde_json::Value>,
    target_model: String,
) -> EffectivePolicy {
    let mut prompt_directive = None;
    if let Some(last_user) = messages.iter_mut().rev().find(|m| m.role == Role::User) {
        let (lvl, cleaned) = parse_prompt_directive(&last_user.content);
        prompt_directive = lvl;
        last_user.content = cleaned;
    }

    let effective_schema = meta.schema.clone().or(fallback_schema);
    let mut policy = resolve_effective_policy_with_overrides(
        config,
        meta.header_level,
        prompt_directive,
        meta.fail_mode,
        effective_schema,
    );
    policy.models.generator = target_model;
    policy
}

/// Attaches standard `X-Rigor-*` observability headers to a non-streaming response.
pub fn attach_rigor_headers(headers: &mut HeaderMap, level: RigorLevel, res: &ExecutionResult) {
    insert_header(headers, "x-rigor-level", level.as_str());
    insert_header(
        headers,
        "x-rigor-verified",
        if res.verified { "true" } else { "false" },
    );
    insert_header(headers, "x-rigor-attempts", &res.attempts.to_string());
    insert_header(
        headers,
        "x-rigor-escalated",
        if res.escalated { "true" } else { "false" },
    );
    insert_header(
        headers,
        "x-rigor-adaptive-hints",
        if res.audit.adaptive_hints_injected {
            "injected"
        } else {
            "none"
        },
    );
}

/// Attaches `X-Rigor-Level` and `X-Rigor-Mode: hold-and-verify` to an SSE streaming response.
pub fn attach_streaming_headers(headers: &mut HeaderMap, level: RigorLevel) {
    insert_header(headers, "x-rigor-level", level.as_str());
    insert_header(headers, "x-rigor-mode", "hold-and-verify");
    insert_header(headers, "cache-control", "no-cache");
}

pub fn insert_header(headers: &mut HeaderMap, name: &'static str, value: &str) {
    if let (Ok(k), Ok(v)) = (
        HeaderName::from_bytes(name.as_bytes()),
        HeaderValue::from_str(value),
    ) {
        headers.insert(k, v);
    }
}

pub fn header_str<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|v| v.to_str().ok())
}

/// `X-Rigor-Mode` header value used when forwarding tool-calling turns directly upstream.
pub const MODE_TOOL_PASSTHROUGH: &str = "tool-passthrough";

/// Returns the current UNIX timestamp in whole seconds.
pub fn unix_timestamp_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Updates the latest `user` message in a raw Anthropic/OpenAI/Responses JSON payload
/// with the directive-stripped prompt text before passthrough, without clobbering tool blocks.
pub fn strip_directive_in_raw_body(raw_body: &mut serde_json::Value, cleaned: &[ChatMessage]) {
    let Some(cleaned_user) = cleaned.iter().rev().find(|m| m.role == Role::User) else {
        return;
    };

    if let Some(msgs) = raw_body.get_mut("messages").and_then(|m| m.as_array_mut()) {
        if let Some(last_user) = msgs
            .iter_mut()
            .rev()
            .find(|m| m.get("role").and_then(|r| r.as_str()) == Some("user"))
        {
            replace_text_content(last_user, &cleaned_user.content);
        }
        return;
    }

    if let Some(input) = raw_body.get_mut("input") {
        if input.is_string() {
            *input = serde_json::Value::String(cleaned_user.content.clone());
        } else if let Some(items) = input.as_array_mut() {
            if let Some(last_user) = items.iter_mut().rev().find(|item| {
                let is_tool_item = matches!(
                    item.get("type").and_then(|t| t.as_str()),
                    Some("function_call") | Some("function_call_output")
                );
                !is_tool_item
                    && matches!(
                        item.get("role").and_then(|r| r.as_str()),
                        Some("user") | None
                    )
            }) {
                replace_text_content(last_user, &cleaned_user.content);
            }
        }
    }
}

fn replace_text_content(msg: &mut serde_json::Value, cleaned_text: &str) {
    let Some(content) = msg.get_mut("content") else {
        return;
    };
    if content.is_string() {
        *content = serde_json::Value::String(cleaned_text.to_string());
    } else if let Some(blocks) = content.as_array_mut() {
        let has_tool_block = blocks.iter().any(|b| {
            matches!(
                b.get("type").and_then(|t| t.as_str()),
                Some("tool_use") | Some("tool_result")
            )
        });
        if !has_tool_block {
            if let Some(text_block) = blocks.iter_mut().rev().find(|b| {
                matches!(
                    b.get("type").and_then(|t| t.as_str()),
                    Some("text") | Some("input_text")
                )
            }) {
                text_block["text"] = serde_json::Value::String(cleaned_text.to_string());
            }
        }
    }
}

/// Returns `true` when an incoming Anthropic/OpenAI/Responses payload carries tool definitions
/// or tool-call/tool-result blocks that must be preserved via upstream passthrough.
pub fn has_tool_payload(body: &serde_json::Value) -> bool {
    if body
        .get("tools")
        .and_then(|v| v.as_array())
        .is_some_and(|arr| !arr.is_empty())
    {
        return true;
    }
    if body
        .get("functions")
        .and_then(|v| v.as_array())
        .is_some_and(|arr| !arr.is_empty())
    {
        return true;
    }
    if body.get("function_call").is_some_and(|v| !v.is_null()) {
        return true;
    }
    if let Some(msgs) = body.get("messages").and_then(|v| v.as_array()) {
        for msg in msgs {
            if matches!(
                msg.get("role").and_then(|r| r.as_str()),
                Some("tool") | Some("function")
            ) {
                return true;
            }
            if msg
                .get("tool_calls")
                .and_then(|v| v.as_array())
                .is_some_and(|arr| !arr.is_empty())
                || msg.get("function_call").is_some_and(|v| !v.is_null())
            {
                return true;
            }
            if has_tool_content_blocks(msg) {
                return true;
            }
        }
    }
    if let Some(items) = body.get("input").and_then(|v| v.as_array()) {
        for item in items {
            if matches!(
                item.get("type").and_then(|t| t.as_str()),
                Some("function_call") | Some("function_call_output")
            ) {
                return true;
            }
            if matches!(
                item.get("role").and_then(|r| r.as_str()),
                Some("tool") | Some("function")
            ) {
                return true;
            }
            if has_tool_content_blocks(item) {
                return true;
            }
        }
    }
    false
}

fn has_tool_content_blocks(msg: &serde_json::Value) -> bool {
    msg.get("content")
        .and_then(|c| c.as_array())
        .is_some_and(|blocks| {
            blocks.iter().any(|block| {
                matches!(
                    block.get("type").and_then(|t| t.as_str()),
                    Some("tool_use") | Some("tool_result")
                )
            })
        })
}

/// Forwards a raw JSON payload directly to `upstream_url`, preserving `level`, an optional
/// `X-Rigor-Mode` header (e.g. `tool-passthrough`), and optional BYOK `X-Provider-Key-*` fallback auth.
#[allow(clippy::too_many_arguments)]
pub async fn proxy_passthrough(
    client: &reqwest::Client,
    upstream_url: &str,
    incoming_headers: &HeaderMap,
    forward_header_names: &[&str],
    byok_fallback: Option<(&str, &str, bool)>,
    body: serde_json::Value,
    level: RigorLevel,
    mode: Option<&str>,
) -> Result<Response, ProxyHttpError> {
    let mut req = client.post(upstream_url).json(&body);
    for &hdr in forward_header_names {
        if let Some(val) = header_str(incoming_headers, hdr) {
            req = req.header(hdr, val);
        }
    }
    if let Some((byok_hdr, target_hdr, bearer_prefix)) = byok_fallback {
        if header_str(incoming_headers, target_hdr).is_none() {
            if let Some(key) = header_str(incoming_headers, byok_hdr) {
                let val = if bearer_prefix {
                    format!("Bearer {key}")
                } else {
                    key.to_string()
                };
                req = req.header(target_hdr, val);
            }
        }
    }

    let upstream_resp = req.send().await.map_err(|e| {
        ProxyHttpError::bad_gateway(format!("upstream passthrough failed: {}", e.without_url()))
    })?;

    let status =
        StatusCode::from_u16(upstream_resp.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    let mut builder = Response::builder().status(status);
    if let Some(ct) = upstream_resp.headers().get(reqwest::header::CONTENT_TYPE) {
        if let Ok(v) = ct.to_str() {
            builder = builder.header("content-type", v);
        }
    }
    builder = builder.header("x-rigor-level", level.as_str());
    if let Some(m) = mode {
        builder = builder.header("x-rigor-mode", m);
    }

    let stream = upstream_resp.bytes_stream();
    Ok(builder
        .body(Body::from_stream(stream))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response()))
}

/// HTTP error wrapper producing OpenAI/Anthropic-friendly JSON error payloads.
#[derive(Debug)]
pub struct ProxyHttpError {
    pub status: StatusCode,
    pub error_type: &'static str,
    pub message: String,
    pub issues: Option<Vec<ValidationIssue>>,
}

impl ProxyHttpError {
    pub fn bad_request(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            error_type: "invalid_request_error",
            message: message.into(),
            issues: None,
        }
    }

    pub fn bad_gateway(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_GATEWAY,
            error_type: "upstream_error",
            message: message.into(),
            issues: None,
        }
    }

    pub fn from_engine_error(err: &EngineError) -> Self {
        match err {
            EngineError::MaxRetriesExceeded { issues, .. }
            | EngineError::AbortedByDecisionModel { issues, .. } => Self {
                status: StatusCode::UNPROCESSABLE_ENTITY,
                error_type: "rigor_validation_failed",
                message: err.to_string(),
                issues: Some(issues.clone()),
            },
            EngineError::Provider(perr) => Self::from_provider_error(perr),
            EngineError::Internal(msg) => Self {
                status: StatusCode::INTERNAL_SERVER_ERROR,
                error_type: "internal_error",
                message: msg.clone(),
                issues: None,
            },
        }
    }

    pub fn from_provider_error(err: &ProviderError) -> Self {
        let (status, error_type) = match err {
            ProviderError::MissingCredentials { .. } => {
                (StatusCode::UNAUTHORIZED, "authentication_error")
            }
            ProviderError::InvalidModelSpec { .. } => {
                (StatusCode::BAD_REQUEST, "invalid_request_error")
            }
            ProviderError::Transient {
                status: Some(429), ..
            } => (StatusCode::TOO_MANY_REQUESTS, "rate_limit_error"),
            ProviderError::Transient { .. } => (StatusCode::BAD_GATEWAY, "upstream_error"),
            ProviderError::Http { status, .. } => (
                StatusCode::from_u16(*status).unwrap_or(StatusCode::BAD_GATEWAY),
                "upstream_error",
            ),
            ProviderError::Serialization(_) | ProviderError::Other(_) => {
                (StatusCode::BAD_GATEWAY, "upstream_error")
            }
        };
        Self {
            status,
            error_type,
            message: err.to_string(),
            issues: None,
        }
    }
}

impl IntoResponse for ProxyHttpError {
    fn into_response(self) -> Response {
        let mut error_obj = json!({
            "type": self.error_type,
            "message": self.message,
        });
        if let Some(issues) = self.issues {
            error_obj
                .as_object_mut()
                .expect("json object")
                .insert("issues".to_string(), json!(issues));
        }
        (self.status, Json(json!({ "error": error_obj }))).into_response()
    }
}
