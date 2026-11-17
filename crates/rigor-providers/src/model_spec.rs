use std::fmt;
use std::str::FromStr;

use rigor_core::ProviderError;

/// Parsed `"provider/model"` specification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelSpec {
    pub provider: String,
    pub model: String,
}

impl ModelSpec {
    /// Parses a model specification string.
    ///
    /// Supports:
    /// - `"provider/model"` (e.g., `"anthropic/claude-sonnet-4-6"`, `"google/gemini-2.5-flash"`)
    /// - Nested slashes after the provider prefix (e.g., `"openrouter/anthropic/claude-sonnet-4-6"`)
    /// - Unprefixed known model families (`claude-*`, `gpt-*`, `o1-*`, `o3-*`, `o4-*`, `gemini-*`, `deepseek-*`)
    pub fn parse(raw: &str) -> Result<Self, ProviderError> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(ProviderError::InvalidModelSpec {
                spec: raw.to_string(),
                reason: "model spec cannot be empty".to_string(),
            });
        }

        if let Some((provider, model)) = trimmed.split_once('/') {
            let provider = canonical_provider(provider);
            let model = model.trim();
            if provider.is_empty() || model.is_empty() {
                return Err(ProviderError::InvalidModelSpec {
                    spec: raw.to_string(),
                    reason: "both provider and model must be non-empty".to_string(),
                });
            }
            return Ok(Self {
                provider,
                model: model.to_string(),
            });
        }

        let inferred =
            infer_provider_from_model(trimmed).ok_or_else(|| ProviderError::InvalidModelSpec {
                spec: raw.to_string(),
                reason: "cannot infer provider; prefix as `provider/model`".to_string(),
            })?;

        Ok(Self {
            provider: inferred.to_string(),
            model: trimmed.to_string(),
        })
    }
}

impl FromStr for ModelSpec {
    type Err = ProviderError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl fmt::Display for ModelSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.provider, self.model)
    }
}

/// Normalizes provider aliases into canonical lowercase identifiers.
pub fn canonical_provider(provider: &str) -> String {
    match provider.trim().to_ascii_lowercase().as_str() {
        "google" => "gemini".to_string(),
        other => other.to_string(),
    }
}

fn infer_provider_from_model(model: &str) -> Option<&'static str> {
    let lower = model.to_ascii_lowercase();
    if lower.starts_with("claude-") {
        Some("anthropic")
    } else if lower.starts_with("gpt-")
        || lower.starts_with("o1-")
        || lower.starts_with("o3-")
        || lower.starts_with("o4-")
        || lower.starts_with("chatgpt-")
    {
        Some("openai")
    } else if lower.starts_with("gemini-") {
        Some("gemini")
    } else if lower.starts_with("deepseek-") {
        Some("deepseek")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_prefixed_nested_and_unprefixed_specs() {
        let a = ModelSpec::parse("anthropic/claude-sonnet-4-6").unwrap();
        assert_eq!(a.provider, "anthropic");
        assert_eq!(a.model, "claude-sonnet-4-6");

        let g = ModelSpec::parse("google/gemini-2.5-flash").unwrap();
        assert_eq!(g.provider, "gemini");
        assert_eq!(g.model, "gemini-2.5-flash");

        let or = ModelSpec::parse("openrouter/anthropic/claude-sonnet-4-6").unwrap();
        assert_eq!(or.provider, "openrouter");
        assert_eq!(or.model, "anthropic/claude-sonnet-4-6");

        let unprefixed = ModelSpec::parse("gpt-5").unwrap();
        assert_eq!(unprefixed.provider, "openai");
        assert_eq!(unprefixed.model, "gpt-5");

        let claude = ModelSpec::parse("claude-haiku-4-5").unwrap();
        assert_eq!(claude.provider, "anthropic");

        assert!(ModelSpec::parse("unknown-local-model").is_err());
        assert!(ModelSpec::parse("openai/").is_err());
        assert!(ModelSpec::parse("/gpt-5").is_err());
    }
}
