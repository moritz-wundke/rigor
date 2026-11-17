use reqwest::Client;
use rigor_core::{
    GenerateRequest, GenerateResponse, ProviderConfig, ProviderError, Role, SecretString,
    TokenUsage,
};
use serde_json::{json, Map, Value};

use crate::failover::{map_http_error, map_reqwest_error};

const DEFAULT_GEMINI_BASE_URL: &str = "https://generativelanguage.googleapis.com";

/// Calls the Google Gemini `generateContent` endpoint.
pub async fn generate(
    client: &Client,
    model: &str,
    req: &GenerateRequest,
    api_key: &SecretString,
    provider_cfg: Option<&ProviderConfig>,
) -> Result<GenerateResponse, ProviderError> {
    let base_url = provider_cfg
        .and_then(|c| c.base_url.as_deref())
        .unwrap_or(DEFAULT_GEMINI_BASE_URL)
        .trim_end_matches('/');
    let clean_model = model.strip_prefix("models/").unwrap_or(model);
    let endpoint = format!("{base_url}/v1beta/models/{clean_model}:generateContent");

    let mut system_parts = Vec::new();
    let mut contents = Vec::new();

    for msg in &req.messages {
        match msg.role {
            Role::System => system_parts.push(msg.content.as_str()),
            Role::User | Role::Tool => contents.push(json!({
                "role": "user",
                "parts": [{ "text": msg.content }],
            })),
            Role::Assistant => contents.push(json!({
                "role": "model",
                "parts": [{ "text": msg.content }],
            })),
        }
    }

    let mut body = Map::new();
    body.insert("contents".to_string(), Value::Array(contents));

    if !system_parts.is_empty() {
        body.insert(
            "systemInstruction".to_string(),
            json!({ "parts": [{ "text": system_parts.join("\n\n") }] }),
        );
    }

    let mut gen_cfg = Map::new();
    if let Some(temp) = req.temperature {
        gen_cfg.insert("temperature".to_string(), json!(temp));
    }
    if let Some(max_tokens) = req.max_tokens {
        gen_cfg.insert("maxOutputTokens".to_string(), json!(max_tokens));
    }
    if let Some(schema) = &req.schema {
        gen_cfg.insert("responseMimeType".to_string(), json!("application/json"));
        gen_cfg.insert("responseSchema".to_string(), schema.clone());
    }
    if !gen_cfg.is_empty() {
        body.insert("generationConfig".to_string(), Value::Object(gen_cfg));
    }

    let resp = client
        .post(&endpoint)
        .header("x-goog-api-key", api_key.expose())
        .json(&Value::Object(body))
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

    let content = payload
        .pointer("/candidates/0/content/parts")
        .and_then(|p| p.as_array())
        .map(|parts| {
            parts
                .iter()
                .filter_map(|part| part.get("text").and_then(|t| t.as_str()))
                .collect::<Vec<_>>()
                .join("")
        })
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            ProviderError::Serialization(
                "missing candidates[0].content.parts text in Gemini response".to_string(),
            )
        })?;

    let usage = payload.get("usageMetadata").map(|u| {
        let input_tokens = u
            .get("promptTokenCount")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let output_tokens = u
            .get("candidatesTokenCount")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let total_tokens = u
            .get("totalTokenCount")
            .and_then(|v| v.as_u64())
            .unwrap_or(input_tokens + output_tokens);
        TokenUsage {
            input_tokens,
            output_tokens,
            total_tokens,
        }
    });

    Ok(GenerateResponse {
        content,
        model_used: format!("gemini/{model}"),
        usage,
    })
}
