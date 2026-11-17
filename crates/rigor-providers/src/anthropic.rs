use reqwest::Client;
use rigor_core::{
    GenerateRequest, GenerateResponse, ProviderConfig, ProviderError, Role, SecretString,
    TokenUsage,
};
use serde_json::{json, Value};

use crate::failover::{map_http_error, map_reqwest_error};

const DEFAULT_ANTHROPIC_BASE_URL: &str = "https://api.anthropic.com";
const ANTHROPIC_VERSION: &str = "2023-06-01";
const STRUCTURED_TOOL_NAME: &str = "rigor_structured_output";

/// Calls the Anthropic Messages API (`/v1/messages`).
pub async fn generate(
    client: &Client,
    model: &str,
    req: &GenerateRequest,
    api_key: &SecretString,
    provider_cfg: Option<&ProviderConfig>,
) -> Result<GenerateResponse, ProviderError> {
    let base_url = provider_cfg
        .and_then(|c| c.base_url.as_deref())
        .unwrap_or(DEFAULT_ANTHROPIC_BASE_URL)
        .trim_end_matches('/');
    let endpoint = format!("{base_url}/v1/messages");

    let mut system_parts = Vec::new();
    let mut messages = Vec::new();

    for msg in &req.messages {
        match msg.role {
            Role::System => system_parts.push(msg.content.as_str()),
            Role::User | Role::Tool => {
                messages.push(json!({ "role": "user", "content": msg.content }));
            }
            Role::Assistant => {
                messages.push(json!({ "role": "assistant", "content": msg.content }));
            }
        }
    }

    let mut body = json!({
        "model": model,
        "max_tokens": req.max_tokens.unwrap_or(4096),
        "messages": messages,
    });
    let obj = body.as_object_mut().expect("json object");

    if !system_parts.is_empty() {
        obj.insert("system".to_string(), json!(system_parts.join("\n\n")));
    }
    if let Some(temp) = req.temperature {
        obj.insert("temperature".to_string(), json!(temp));
    }
    if let Some(schema) = &req.schema {
        obj.insert(
            "tools".to_string(),
            json!([{
                "name": STRUCTURED_TOOL_NAME,
                "description": "Emit the final structured JSON response conforming strictly to input_schema.",
                "input_schema": schema,
            }]),
        );
        obj.insert(
            "tool_choice".to_string(),
            json!({ "type": "tool", "name": STRUCTURED_TOOL_NAME }),
        );
    }

    let resp = client
        .post(&endpoint)
        .header("x-api-key", api_key.expose())
        .header("anthropic-version", ANTHROPIC_VERSION)
        .json(&body)
        .send()
        .await
        .map_err(map_reqwest_error)?;

    if !resp.status().is_success() {
        return Err(map_http_error(resp).await);
    }

    let payload: Value = resp
        .json()
        .await
        .map_err(|e| ProviderError::Serialization(e.to_string()))?;

    let content = extract_anthropic_content(&payload)?;
    let usage = payload.get("usage").map(|u| {
        let input_tokens = u.get("input_tokens").and_then(|v| v.as_u64()).unwrap_or(0);
        let output_tokens = u.get("output_tokens").and_then(|v| v.as_u64()).unwrap_or(0);
        TokenUsage {
            input_tokens,
            output_tokens,
            total_tokens: input_tokens + output_tokens,
        }
    });

    Ok(GenerateResponse {
        content,
        model_used: format!("anthropic/{model}"),
        usage,
    })
}

fn extract_anthropic_content(payload: &Value) -> Result<String, ProviderError> {
    let blocks = payload
        .get("content")
        .and_then(|c| c.as_array())
        .ok_or_else(|| {
            ProviderError::Serialization("missing content array in Anthropic response".to_string())
        })?;

    for block in blocks {
        if block.get("type").and_then(|t| t.as_str()) == Some("tool_use")
            && block.get("name").and_then(|n| n.as_str()) == Some(STRUCTURED_TOOL_NAME)
        {
            if let Some(input) = block.get("input") {
                return serde_json::to_string(input)
                    .map_err(|e| ProviderError::Serialization(e.to_string()));
            }
        }
    }

    let text: String = blocks
        .iter()
        .filter(|b| b.get("type").and_then(|t| t.as_str()) == Some("text"))
        .filter_map(|b| b.get("text").and_then(|t| t.as_str()))
        .collect::<Vec<_>>()
        .join("");

    if text.is_empty() {
        return Err(ProviderError::Serialization(
            "Anthropic response contained neither tool_use nor text content".to_string(),
        ));
    }
    Ok(text)
}
