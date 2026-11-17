use reqwest::Client;
use rigor_core::{
    GenerateRequest, GenerateResponse, ProviderConfig, ProviderError, Role, SecretString,
    TokenUsage,
};
use serde_json::{json, Value};

use crate::failover::{map_http_error, map_reqwest_error};

/// Default base URLs for known OpenAI-compatible providers.
pub fn default_base_url(provider: &str) -> &'static str {
    match provider {
        "ollama" => "http://127.0.0.1:11434/v1",
        "deepseek" => "https://api.deepseek.com/v1",
        "groq" => "https://api.groq.com/openai/v1",
        "openrouter" => "https://openrouter.ai/api/v1",
        _ => "https://api.openai.com/v1",
    }
}

/// Calls an OpenAI or OpenAI-compatible `/chat/completions` endpoint.
pub async fn generate(
    client: &Client,
    provider: &str,
    model: &str,
    req: &GenerateRequest,
    api_key: Option<&SecretString>,
    provider_cfg: Option<&ProviderConfig>,
) -> Result<GenerateResponse, ProviderError> {
    let base_url = provider_cfg
        .and_then(|c| c.base_url.as_deref())
        .unwrap_or_else(|| default_base_url(provider))
        .trim_end_matches('/');
    let endpoint = format!("{base_url}/chat/completions");

    let messages: Vec<Value> = req
        .messages
        .iter()
        .map(|m| {
            let role = match m.role {
                Role::System => "system",
                Role::User => "user",
                Role::Assistant => "assistant",
                Role::Tool => "tool",
            };
            json!({ "role": role, "content": m.content })
        })
        .collect();

    let mut body = json!({
        "model": model,
        "messages": messages,
    });
    let obj = body.as_object_mut().expect("json object");

    if let Some(temp) = req.temperature {
        obj.insert("temperature".to_string(), json!(temp));
    }
    if let Some(max_tokens) = req.max_tokens {
        obj.insert("max_tokens".to_string(), json!(max_tokens));
    }
    if let Some(schema) = &req.schema {
        let strict = provider_cfg
            .and_then(|c| c.strict_json_schema)
            .unwrap_or(true);
        obj.insert(
            "response_format".to_string(),
            json!({
                "type": "json_schema",
                "json_schema": {
                    "name": "rigor_output",
                    "strict": strict,
                    "schema": schema,
                }
            }),
        );
    }

    let mut http_req = client.post(&endpoint).json(&body);
    if let Some(key) = api_key {
        http_req = http_req.bearer_auth(key.expose());
    }

    let resp = http_req.send().await.map_err(map_reqwest_error)?;
    if !resp.status().is_success() {
        return Err(map_http_error(resp).await);
    }

    let payload: Value = resp
        .json()
        .await
        .map_err(|e| ProviderError::Serialization(e.to_string()))?;

    let content = payload
        .pointer("/choices/0/message/content")
        .and_then(|v| v.as_str())
        .ok_or_else(|| {
            ProviderError::Serialization(
                "missing choices[0].message.content in OpenAI response".to_string(),
            )
        })?
        .to_string();

    let usage = payload.get("usage").map(|u| {
        let input_tokens = u.get("prompt_tokens").and_then(|v| v.as_u64()).unwrap_or(0);
        let output_tokens = u
            .get("completion_tokens")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let total_tokens = u
            .get("total_tokens")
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
        model_used: format!("{provider}/{model}"),
        usage,
    })
}
