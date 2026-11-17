use rigor_core::{CredentialMap, ProviderError, ProviderFlavor, RigorConfig, SecretString};

use crate::model_spec::canonical_provider;

/// Extracts in-memory BYOK provider credentials from HTTP headers without persistence.
///
/// Priority within headers for a given provider:
/// 1. Explicit `X-Provider-Key-<Provider>`
/// 2. `x-api-key` (`anthropic`), `x-goog-api-key` (`gemini`)
/// 3. `Authorization: Bearer <token>` (mapped to `default_bearer_provider`, or `"openai"` if `None`)
pub fn extract_credentials_from_headers<'a, I>(
    headers: I,
    default_bearer_provider: Option<&str>,
) -> CredentialMap
where
    I: IntoIterator<Item = (&'a str, &'a str)>,
{
    let mut map = CredentialMap::new();
    let mut bearer_fallback: Option<String> = None;
    let mut anthropic_header_key: Option<String> = None;
    let mut gemini_header_key: Option<String> = None;

    for (raw_name, raw_value) in headers {
        let name = raw_name.trim().to_ascii_lowercase();
        let val = raw_value.trim();
        if val.is_empty() {
            continue;
        }

        if let Some(suffix) = name.strip_prefix("x-provider-key-") {
            let provider = canonical_provider(suffix);
            if !provider.is_empty() {
                map.insert(provider, SecretString::new(val));
            }
        } else if name == "x-api-key" {
            anthropic_header_key = Some(val.to_string());
        } else if name == "x-goog-api-key" {
            gemini_header_key = Some(val.to_string());
        } else if name == "authorization" {
            if let Some(token) = strip_bearer_prefix(val) {
                bearer_fallback = Some(token.to_string());
            }
        }
    }

    if let Some(key) = anthropic_header_key {
        map.entry("anthropic".to_string())
            .or_insert_with(|| SecretString::new(key));
    }
    if let Some(key) = gemini_header_key {
        map.entry("gemini".to_string())
            .or_insert_with(|| SecretString::new(key));
    }
    if let Some(token) = bearer_fallback {
        let provider = default_bearer_provider
            .map(canonical_provider)
            .unwrap_or_else(|| "openai".to_string());
        map.entry(provider)
            .or_insert_with(|| SecretString::new(token));
    }

    map
}

fn strip_bearer_prefix(value: &str) -> Option<&str> {
    let trimmed = value.trim();
    if trimmed.len() >= 7 && trimmed[..7].eq_ignore_ascii_case("bearer ") {
        let token = trimmed[7..].trim();
        if !token.is_empty() {
            return Some(token);
        }
    }
    None
}

/// Resolves the API key for `provider` using strict priority:
/// 1. In-memory `CredentialMap`
/// 2. Configured `[providers.<name>].api_key_env` or standard env vars
///
/// Local/keyless providers (`"ollama"` or `ProviderFlavor::Ollama`) return `Ok(None)` when absent.
pub fn resolve_api_key(
    provider: &str,
    credentials: &CredentialMap,
    config: &RigorConfig,
) -> Result<Option<SecretString>, ProviderError> {
    resolve_api_key_with_env(provider, credentials, config, |var| std::env::var(var).ok())
}

/// Testable variant of [`resolve_api_key`] accepting an environment lookup function.
pub fn resolve_api_key_with_env<F>(
    provider: &str,
    credentials: &CredentialMap,
    config: &RigorConfig,
    get_env: F,
) -> Result<Option<SecretString>, ProviderError>
where
    F: Fn(&str) -> Option<String>,
{
    let canon = canonical_provider(provider);

    if let Some(secret) = credentials.get(&canon).filter(|s| !s.is_empty()) {
        return Ok(Some(secret.clone()));
    }
    if canon == "gemini" {
        if let Some(secret) = credentials.get("google").filter(|s| !s.is_empty()) {
            return Ok(Some(secret.clone()));
        }
    }

    let provider_cfg = config
        .providers
        .get(&canon)
        .or_else(|| config.providers.get(provider));

    if let Some(env_name) = provider_cfg.and_then(|c| c.api_key_env.as_deref()) {
        if let Some(val) = get_env(env_name).filter(|v| !v.trim().is_empty()) {
            return Ok(Some(SecretString::new(val.trim())));
        }
    }

    for env_name in default_env_vars(&canon) {
        if let Some(val) = get_env(env_name).filter(|v| !v.trim().is_empty()) {
            return Ok(Some(SecretString::new(val.trim())));
        }
    }

    let is_local_base_url = provider_cfg
        .and_then(|c| c.base_url.as_deref())
        .is_some_and(|u| u.contains("://127.0.0.1") || u.contains("://localhost"));

    let is_keyless = canon == "ollama"
        || provider_cfg
            .and_then(|c| c.flavor)
            .is_some_and(|f| f == ProviderFlavor::Ollama)
        || (is_local_base_url
            && provider_cfg
                .and_then(|c| c.api_key_env.as_deref())
                .is_none()
            && default_env_vars(&canon).is_empty());

    if is_keyless {
        Ok(None)
    } else {
        Err(ProviderError::MissingCredentials { provider: canon })
    }
}

fn default_env_vars(provider: &str) -> &'static [&'static str] {
    match provider {
        "anthropic" => &["ANTHROPIC_API_KEY"],
        "openai" => &["OPENAI_API_KEY"],
        "gemini" => &["GEMINI_API_KEY", "GOOGLE_API_KEY"],
        "deepseek" => &["DEEPSEEK_API_KEY"],
        "groq" => &["GROQ_API_KEY"],
        "openrouter" => &["OPENROUTER_API_KEY"],
        _ => &[],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_credential_overrides_env_and_never_leaks() {
        let creds = extract_credentials_from_headers(
            [
                ("X-Provider-Key-OpenAI", "sk-header-openai"),
                ("Authorization", "Bearer sk-bearer-ignored"),
                ("x-api-key", "sk-ant-secret"),
            ],
            Some("openai"),
        );

        let cfg = RigorConfig::default();
        let resolved_openai = resolve_api_key_with_env("openai", &creds, &cfg, |k| {
            (k == "OPENAI_API_KEY").then(|| "sk-env-openai".to_string())
        })
        .unwrap()
        .unwrap();
        assert_eq!(resolved_openai.expose(), "sk-header-openai");

        let resolved_anthropic = resolve_api_key_with_env("anthropic", &creds, &cfg, |_| None)
            .unwrap()
            .unwrap();
        assert_eq!(resolved_anthropic.expose(), "sk-ant-secret");

        // Missing key error must not expose secrets
        let empty = CredentialMap::new();
        let err = resolve_api_key_with_env("anthropic", &empty, &cfg, |_| None).unwrap_err();
        assert!(matches!(err, ProviderError::MissingCredentials { .. }));
        assert!(!format!("{err}").contains("sk-"));

        // Ollama works without a key
        assert!(resolve_api_key_with_env("ollama", &empty, &cfg, |_| None)
            .unwrap()
            .is_none());
    }
}
