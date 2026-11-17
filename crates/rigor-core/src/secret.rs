use std::collections::HashMap;
use std::fmt;

/// A secret string wrapper that never leaks its inner value in `Debug` or `Display` output
/// and intentionally omits `serde::Serialize` to prevent accidental persistence to disk or logs.
#[derive(Clone, PartialEq, Eq)]
pub struct SecretString(String);

impl SecretString {
    /// Creates a new `SecretString` wrapping the provided secret value.
    pub fn new(secret: impl Into<String>) -> Self {
        Self(secret.into())
    }

    /// Exposes the underlying secret string slice.
    ///
    /// Callers must ensure the returned slice is never written to logs, errors, or disk.
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// Returns `true` if the secret is empty.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Returns the byte length of the secret.
    pub fn len(&self) -> usize {
        self.0.len()
    }
}

impl fmt::Debug for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

impl fmt::Display for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

impl From<String> for SecretString {
    fn from(value: String) -> Self {
        Self::new(value)
    }
}

impl From<&str> for SecretString {
    fn from(value: &str) -> Self {
        Self::new(value)
    }
}

/// In-memory map of provider names (e.g., `"anthropic"`, `"openai"`, `"gemini"`) to BYOK secrets.
pub type CredentialMap = HashMap<String, SecretString>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_string_redacts_debug_and_display() {
        let secret = SecretString::new("sk-ant-super-secret-12345");
        assert_eq!(format!("{secret:?}"), "[REDACTED]");
        assert_eq!(format!("{secret}"), "[REDACTED]");
        assert!(!format!("{secret:?}").contains("super-secret"));
        assert!(!format!("{secret}").contains("sk-ant"));
        assert_eq!(secret.expose(), "sk-ant-super-secret-12345");
    }

    #[test]
    fn credential_map_redacts_values_in_debug() {
        let mut creds = CredentialMap::new();
        creds.insert("anthropic".to_string(), SecretString::from("secret-token"));
        let debug_output = format!("{creds:?}");
        assert!(debug_output.contains("anthropic"));
        assert!(debug_output.contains("[REDACTED]"));
        assert!(!debug_output.contains("secret-token"));
    }
}
