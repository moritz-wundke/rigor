//! Multi-provider LLM adapters, BYOK credential resolution, and failover routing.

pub mod anthropic;
pub mod byok;
pub mod failover;
pub mod gemini;
pub mod model_spec;
pub mod openai;

use std::time::Duration;

use async_trait::async_trait;
use reqwest::Client;
use rigor_core::{
    ChatMessage, DecideRequest, GenerateRequest, GenerateResponse, LlmProvider, ProviderConfig,
    ProviderError, ProviderFlavor, RigorConfig, Role, RouterAction, ValidationIssue,
};
use serde_json::json;

pub use byok::{extract_credentials_from_headers, resolve_api_key, resolve_api_key_with_env};
pub use model_spec::{canonical_provider, ModelSpec};

const DEFAULT_TIMEOUT_SECS: u64 = 60;
const MAX_DECIDE_SNIPPET_CHARS: usize = 2_000;

/// Multi-provider `LlmProvider` implementation supporting Anthropic, OpenAI/compatible,
/// Google Gemini, Ollama, BYOK header passthrough, and automatic transient failover.
pub struct MultiProviderRouter {
    client: Client,
    config: RigorConfig,
}

impl MultiProviderRouter {
    /// Creates a `MultiProviderRouter` with a default 60-second HTTP timeout.
    pub fn new(config: RigorConfig) -> Result<Self, ProviderError> {
        Self::with_timeout(config, Duration::from_secs(DEFAULT_TIMEOUT_SECS))
    }

    /// Creates a `MultiProviderRouter` with an explicit HTTP request timeout.
    pub fn with_timeout(config: RigorConfig, timeout: Duration) -> Result<Self, ProviderError> {
        let client = Client::builder()
            .timeout(timeout)
            .build()
            .map_err(|e| ProviderError::Other(format!("failed to initialize HTTP client: {e}")))?;
        Ok(Self { client, config })
    }

    async fn dispatch_single(
        &self,
        model_spec_str: &str,
        req: &GenerateRequest,
    ) -> Result<GenerateResponse, ProviderError> {
        let spec = ModelSpec::parse(model_spec_str)?;
        let provider_cfg = self.config.providers.get(&spec.provider);
        let api_key = resolve_api_key(&spec.provider, &req.credentials, &self.config)?;
        let flavor = resolve_flavor(&spec.provider, provider_cfg);

        match flavor {
            ProviderFlavor::Anthropic => {
                let key = api_key.ok_or_else(|| ProviderError::MissingCredentials {
                    provider: spec.provider.clone(),
                })?;
                anthropic::generate(&self.client, &spec.model, req, &key, provider_cfg).await
            }
            ProviderFlavor::Gemini => {
                let key = api_key.ok_or_else(|| ProviderError::MissingCredentials {
                    provider: spec.provider.clone(),
                })?;
                gemini::generate(&self.client, &spec.model, req, &key, provider_cfg).await
            }
            ProviderFlavor::OpenaiCompatible | ProviderFlavor::Ollama => {
                openai::generate(
                    &self.client,
                    &spec.provider,
                    &spec.model,
                    req,
                    api_key.as_ref(),
                    provider_cfg,
                )
                .await
            }
        }
    }
}

fn resolve_flavor(provider: &str, cfg: Option<&ProviderConfig>) -> ProviderFlavor {
    if let Some(flavor) = cfg.and_then(|c| c.flavor) {
        return flavor;
    }
    match provider {
        "anthropic" => ProviderFlavor::Anthropic,
        "gemini" => ProviderFlavor::Gemini,
        "ollama" => ProviderFlavor::Ollama,
        _ => ProviderFlavor::OpenaiCompatible,
    }
}

#[async_trait]
impl LlmProvider for MultiProviderRouter {
    async fn generate(&self, req: GenerateRequest) -> Result<GenerateResponse, ProviderError> {
        let mut candidates = Vec::with_capacity(1 + self.config.models.fallback.len());
        candidates.push(req.model.clone());
        for fb in &self.config.models.fallback {
            if !candidates.contains(fb) {
                candidates.push(fb.clone());
            }
        }

        let mut last_err: Option<ProviderError> = None;
        for (idx, candidate_model) in candidates.iter().enumerate() {
            match self.dispatch_single(candidate_model, &req).await {
                Ok(resp) => return Ok(resp),
                Err(err) => {
                    let has_more = idx + 1 < candidates.len();
                    if has_more && failover::is_transient_error(&err) {
                        tracing::warn!(
                            failed_model = %candidate_model,
                            error = %err,
                            "transient provider failure; failing over to next fallback model"
                        );
                        last_err = Some(err);
                        continue;
                    }
                    return Err(err);
                }
            }
        }

        Err(last_err.unwrap_or_else(|| ProviderError::Other("no models available".to_string())))
    }

    async fn decide(&self, req: DecideRequest) -> Result<RouterAction, ProviderError> {
        let prompt = build_decide_prompt(&req);
        let fallback_hint = format_issues_hint(&req.issues);
        let gen_req = GenerateRequest {
            model: req.decision_model,
            messages: vec![
                ChatMessage::new(
                    Role::System,
                    "You are a deterministic validation router. Output ONLY a JSON object matching the RouterAction schema.",
                ),
                ChatMessage::new(Role::User, prompt),
            ],
            temperature: Some(0.0),
            max_tokens: Some(512),
            schema: Some(router_action_schema()),
            credentials: req.credentials,
        };

        let resp = self.generate(gen_req).await?;
        let trimmed = strip_json_fence(&resp.content);
        match serde_json::from_str::<RouterAction>(trimmed) {
            Ok(action) => Ok(action),
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    "decision model emitted malformed RouterAction JSON; falling back to retry_same_model"
                );
                Ok(RouterAction::RetrySameModel {
                    repair_hint: fallback_hint,
                })
            }
        }
    }
}

fn build_decide_prompt(req: &DecideRequest) -> String {
    let prompt_excerpt = truncate_chars(&req.original_prompt, MAX_DECIDE_SNIPPET_CHARS);
    let candidate_excerpt = truncate_chars(&req.candidate_output, MAX_DECIDE_SNIPPET_CHARS);
    let issues_text = format_issues_hint(&req.issues);

    format!(
        "Attempt {attempt}/{max_retries} (can_escalate={can_escalate}).\n\
         Original prompt:\n{prompt_excerpt}\n\n\
         Candidate output:\n{candidate_excerpt}\n\n\
         Validation issues:\n{issues_text}\n\n\
         Choose action: `retry_same_model`, `escalate_model` (only if can_escalate is true and the current model is struggling), or `abort`.",
        attempt = req.attempt + 1,
        max_retries = req.max_retries + 1,
        can_escalate = req.can_escalate,
    )
}

fn format_issues_hint(issues: &[ValidationIssue]) -> String {
    issues
        .iter()
        .map(|i| match &i.path {
            Some(p) => format!("- [{}] ({p}): {}", i.validator, i.message),
            None => format!("- [{}]: {}", i.validator, i.message),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max).collect();
        out.push_str("...[truncated]");
        out
    }
}

fn strip_json_fence(raw: &str) -> &str {
    let t = raw.trim();
    if let Some(rest) = t.strip_prefix("```json") {
        if let Some(inner) = rest.strip_suffix("```") {
            return inner.trim();
        }
    } else if let Some(rest) = t.strip_prefix("```") {
        if let Some(inner) = rest.strip_suffix("```") {
            return inner.trim();
        }
    }
    t
}

/// JSON Schema constraining `RouterAction` responses from the decision model.
pub fn router_action_schema() -> serde_json::Value {
    json!({
        "type": "object",
        "required": ["action"],
        "properties": {
            "action": {
                "type": "string",
                "enum": ["retry_same_model", "escalate_model", "abort"]
            },
            "reason": { "type": "string" },
            "repair_hint": { "type": "string" }
        },
        "additionalProperties": false
    })
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;
    use std::net::SocketAddr;
    use std::sync::{Arc, Mutex};

    use http::{Request, Response, StatusCode};
    use http_body_util::{BodyExt, Full};
    use hyper::body::{Bytes, Incoming};
    use hyper::server::conn::http1;
    use hyper::service::service_fn;
    use hyper_util::rt::TokioIo;
    use rigor_core::{CredentialMap, SecretString};
    use tokio::net::TcpListener;

    use super::*;

    #[derive(Debug, Clone)]
    struct RecordedReq {
        path: String,
        auth: Option<String>,
        x_api_key: Option<String>,
        x_goog_key: Option<String>,
        body: serde_json::Value,
    }

    async fn spawn_mock_server<F>(handler: F) -> (SocketAddr, Arc<Mutex<Vec<RecordedReq>>>)
    where
        F: Fn(&RecordedReq) -> (StatusCode, serde_json::Value) + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let recorded_clone = Arc::clone(&recorded);
        let handler = Arc::new(handler);

        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let io = TokioIo::new(stream);
                let rec = Arc::clone(&recorded_clone);
                let h = Arc::clone(&handler);
                tokio::spawn(async move {
                    let svc = service_fn(move |req: Request<Incoming>| {
                        let rec = Arc::clone(&rec);
                        let h = Arc::clone(&h);
                        async move {
                            let path = req.uri().path().to_string();
                            let auth = req
                                .headers()
                                .get("authorization")
                                .and_then(|v| v.to_str().ok())
                                .map(str::to_string);
                            let x_api_key = req
                                .headers()
                                .get("x-api-key")
                                .and_then(|v| v.to_str().ok())
                                .map(str::to_string);
                            let x_goog_key = req
                                .headers()
                                .get("x-goog-api-key")
                                .and_then(|v| v.to_str().ok())
                                .map(str::to_string);
                            let bytes = req.into_body().collect().await.unwrap().to_bytes();
                            let body: serde_json::Value =
                                serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
                            let r = RecordedReq {
                                path,
                                auth,
                                x_api_key,
                                x_goog_key,
                                body,
                            };
                            rec.lock().unwrap().push(r.clone());
                            let (status, resp_json) = h(&r);
                            let body_bytes = serde_json::to_vec(&resp_json).unwrap();
                            Ok::<_, Infallible>(
                                Response::builder()
                                    .status(status)
                                    .header("content-type", "application/json")
                                    .body(Full::new(Bytes::from(body_bytes)))
                                    .unwrap(),
                            )
                        }
                    });
                    let _ = http1::Builder::new().serve_connection(io, svc).await;
                });
            }
        });

        (addr, recorded)
    }

    #[tokio::test]
    async fn adapters_send_expected_paths_headers_and_schemas() {
        let (addr, recorded) = spawn_mock_server(|req| {
            if req.path == "/v1/chat/completions" {
                (
                    StatusCode::OK,
                    json!({
                        "choices": [{ "message": { "content": "{\"ok\":true}" } }],
                        "usage": { "prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15 }
                    }),
                )
            } else if req.path == "/v1/messages" {
                (
                    StatusCode::OK,
                    json!({
                        "content": [{
                            "type": "tool_use",
                            "name": "rigor_structured_output",
                            "input": { "ok": true }
                        }],
                        "usage": { "input_tokens": 12, "output_tokens": 6 }
                    }),
                )
            } else if req.path.starts_with("/v1beta/models/") {
                (
                    StatusCode::OK,
                    json!({
                        "candidates": [{ "content": { "parts": [{ "text": "{\"ok\":true}" }] } }],
                        "usageMetadata": { "promptTokenCount": 8, "candidatesTokenCount": 4, "totalTokenCount": 12 }
                    }),
                )
            } else {
                (StatusCode::NOT_FOUND, json!({}))
            }
        })
        .await;

        let mut cfg = RigorConfig::default();
        cfg.providers.insert(
            "openai".to_string(),
            ProviderConfig {
                base_url: Some(format!("http://{addr}/v1")),
                ..Default::default()
            },
        );
        cfg.providers.insert(
            "anthropic".to_string(),
            ProviderConfig {
                base_url: Some(format!("http://{addr}")),
                ..Default::default()
            },
        );
        cfg.providers.insert(
            "gemini".to_string(),
            ProviderConfig {
                base_url: Some(format!("http://{addr}")),
                ..Default::default()
            },
        );

        let router = MultiProviderRouter::new(cfg).unwrap();
        let mut creds = CredentialMap::new();
        creds.insert("openai".to_string(), SecretString::from("oa-key"));
        creds.insert("anthropic".to_string(), SecretString::from("ant-key"));
        creds.insert("gemini".to_string(), SecretString::from("gem-key"));

        let schema = json!({ "type": "object", "properties": { "ok": { "type": "boolean" } } });
        let msgs = vec![
            ChatMessage::new(Role::System, "Be strict"),
            ChatMessage::new(Role::User, "Return ok"),
        ];

        // OpenAI
        let r1 = router
            .generate(GenerateRequest {
                model: "openai/gpt-5".to_string(),
                messages: msgs.clone(),
                temperature: Some(0.0),
                max_tokens: Some(128),
                schema: Some(schema.clone()),
                credentials: creds.clone(),
            })
            .await
            .unwrap();
        assert_eq!(r1.content, "{\"ok\":true}");

        // Anthropic
        let r2 = router
            .generate(GenerateRequest {
                model: "anthropic/claude-sonnet-4-6".to_string(),
                messages: msgs.clone(),
                temperature: Some(0.0),
                max_tokens: None,
                schema: Some(schema.clone()),
                credentials: creds.clone(),
            })
            .await
            .unwrap();
        assert_eq!(r2.content, "{\"ok\":true}");

        // Gemini
        let r3 = router
            .generate(GenerateRequest {
                model: "google/gemini-2.5-flash".to_string(),
                messages: msgs,
                temperature: Some(0.0),
                max_tokens: None,
                schema: Some(schema),
                credentials: creds,
            })
            .await
            .unwrap();
        assert_eq!(r3.content, "{\"ok\":true}");

        let reqs = recorded.lock().unwrap();
        assert_eq!(reqs[0].auth.as_deref(), Some("Bearer oa-key"));
        assert_eq!(
            reqs[0]
                .body
                .pointer("/response_format/type")
                .and_then(|v| v.as_str()),
            Some("json_schema")
        );

        assert_eq!(reqs[1].x_api_key.as_deref(), Some("ant-key"));
        assert_eq!(reqs[1].body["system"], "Be strict");
        assert_eq!(
            reqs[1]
                .body
                .pointer("/tool_choice/name")
                .and_then(|v| v.as_str()),
            Some("rigor_structured_output")
        );

        assert_eq!(reqs[2].x_goog_key.as_deref(), Some("gem-key"));
        assert_eq!(
            reqs[2]
                .body
                .pointer("/generationConfig/responseMimeType")
                .and_then(|v| v.as_str()),
            Some("application/json")
        );
    }

    #[tokio::test]
    async fn failover_switches_on_429_and_decide_parses_all_router_actions() {
        let step = Arc::new(Mutex::new(0usize));
        let step_clone = Arc::clone(&step);

        let (addr, _) = spawn_mock_server(move |req| {
            let mut s = step_clone.lock().unwrap();
            let idx = *s;
            *s += 1;

            if req.body["model"] == "gpt-primary" {
                return (
                    StatusCode::TOO_MANY_REQUESTS,
                    json!({ "error": { "message": "rate limited" } }),
                );
            }

            let reply = match idx {
                1 => "fallback-ok".to_string(),
                2 => json!({"action": "retry_same_model", "repair_hint": "fix field"}).to_string(),
                3 => json!({"action": "escalate_model", "reason": "stuck", "repair_hint": "use strong model"}).to_string(),
                4 => json!({"action": "abort", "reason": "impossible"}).to_string(),
                _ => "not-valid-json".to_string(),
            };

            (
                StatusCode::OK,
                json!({
                    "choices": [{ "message": { "content": reply } }]
                }),
            )
        })
        .await;

        let mut cfg = RigorConfig::default();
        cfg.models.fallback = vec!["openai/gpt-fallback".to_string()];
        cfg.providers.insert(
            "openai".to_string(),
            ProviderConfig {
                base_url: Some(format!("http://{addr}/v1")),
                ..Default::default()
            },
        );
        let router = MultiProviderRouter::new(cfg).unwrap();
        let mut creds = CredentialMap::new();
        creds.insert("openai".to_string(), SecretString::from("oa-key"));

        // idx 0 = primary (429), idx 1 = fallback ("fallback-ok")
        let gen_resp = router
            .generate(GenerateRequest {
                model: "openai/gpt-primary".to_string(),
                messages: vec![ChatMessage::new(Role::User, "hi")],
                temperature: None,
                max_tokens: None,
                schema: None,
                credentials: creds.clone(),
            })
            .await
            .unwrap();
        assert_eq!(gen_resp.content, "fallback-ok");
        assert_eq!(gen_resp.model_used, "openai/gpt-fallback");

        let mk_decide = || DecideRequest {
            decision_model: "openai/gpt-fallback".to_string(),
            original_prompt: "prompt".to_string(),
            candidate_output: "bad".to_string(),
            issues: vec![ValidationIssue::new("schema", None, "err", false)],
            attempt: 0,
            max_retries: 2,
            can_escalate: true,
            credentials: creds.clone(),
        };

        assert!(matches!(
            router.decide(mk_decide()).await.unwrap(),
            RouterAction::RetrySameModel { .. }
        ));
        assert!(matches!(
            router.decide(mk_decide()).await.unwrap(),
            RouterAction::EscalateModel { .. }
        ));
        assert!(matches!(
            router.decide(mk_decide()).await.unwrap(),
            RouterAction::Abort { .. }
        ));
        // idx 5 returns non-JSON -> graceful fallback to RetrySameModel
        assert!(matches!(
            router.decide(mk_decide()).await.unwrap(),
            RouterAction::RetrySameModel { .. }
        ));
    }
}
