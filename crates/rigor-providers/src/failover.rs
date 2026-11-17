use rigor_core::ProviderError;

const MAX_ERROR_BODY_CHARS: usize = 512;

/// Returns `true` when a `ProviderError` represents a transient upstream condition
/// eligible for automatic failover to fallback models.
pub fn is_transient_error(err: &ProviderError) -> bool {
    matches!(err, ProviderError::Transient { .. })
}

/// Maps a `reqwest::Error` into a `ProviderError` without leaking sensitive URLs/headers.
pub fn map_reqwest_error(err: reqwest::Error) -> ProviderError {
    use std::error::Error as _;
    let err = err.without_url();
    let mut detail = err.to_string();
    let mut cur = err.source();
    while let Some(src) = cur {
        detail.push_str(": ");
        detail.push_str(&src.to_string());
        cur = src.source();
    }
    if err.is_timeout() || err.is_connect() {
        ProviderError::Transient {
            status: err.status().map(|s| s.as_u16()),
            message: sanitize_error_text(&detail),
            retry_after_ms: None,
        }
    } else {
        ProviderError::Other(sanitize_error_text(&detail))
    }
}

/// Classifies a non-2xx HTTP response into `ProviderError::Transient` or `ProviderError::Http`.
pub async fn map_http_error(resp: reqwest::Response) -> ProviderError {
    let status = resp.status().as_u16();
    let retry_after_ms = resp
        .headers()
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(parse_retry_after_ms);

    let body = resp.text().await.unwrap_or_default();
    let message = extract_provider_error_message(&body, status);

    if matches!(status, 429 | 500 | 502 | 503 | 529) {
        ProviderError::Transient {
            status: Some(status),
            message,
            retry_after_ms,
        }
    } else {
        ProviderError::Http { status, message }
    }
}

fn parse_retry_after_ms(header_val: &str) -> Option<u64> {
    let secs: u64 = header_val.trim().parse().ok()?;
    Some(secs.saturating_mul(1000))
}

fn extract_provider_error_message(body: &str, status: u16) -> String {
    if let Ok(json) = serde_json::from_str::<serde_json::Value>(body) {
        if let Some(msg) = json
            .pointer("/error/message")
            .or_else(|| json.get("message"))
            .and_then(|v| v.as_str())
        {
            return sanitize_error_text(msg);
        }
    }
    let trimmed = body.trim();
    if trimmed.is_empty() {
        format!("upstream returned HTTP {status}")
    } else {
        sanitize_error_text(trimmed)
    }
}

fn sanitize_error_text(raw: &str) -> String {
    let single_line: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if single_line.chars().count() > MAX_ERROR_BODY_CHARS {
        let truncated: String = single_line.chars().take(MAX_ERROR_BODY_CHARS).collect();
        format!("{truncated}...")
    } else {
        single_line
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_retry_after_seconds() {
        assert_eq!(parse_retry_after_ms("3"), Some(3000));
        assert_eq!(parse_retry_after_ms("not-a-number"), None);
    }

    #[test]
    fn extracts_json_error_message_without_excess_noise() {
        let body = r#"{"error":{"message":"Rate limit reached","type":"rate_limit_error"}}"#;
        assert_eq!(
            extract_provider_error_message(body, 429),
            "Rate limit reached"
        );
    }
}
