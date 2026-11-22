use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::error::CoreError;

/// Progressive strictness levels for deterministic AI validation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum RigorLevel {
    /// Bypass validation and pass through directly.
    Off,
    /// Level 1: Fast syntactic validation (schema & format).
    L1,
    /// Level 2: Standard semantic validation (schema, AST/SQL, Rhai rules).
    #[default]
    L2,
    /// Level 3: Verified strict validation (sandboxed execution + decision model routing).
    L3,
    /// Level 4: Consensus validation (multi-sample generation + deterministic filter + judge).
    L4,
}

impl RigorLevel {
    /// Returns the canonical wire/header string representation (`"off"`, `"L1"`..`"L4"`).
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::L1 => "L1",
            Self::L2 => "L2",
            Self::L3 => "L3",
            Self::L4 => "L4",
        }
    }
}

impl fmt::Display for RigorLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for RigorLevel {
    type Err = CoreError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "off" | "0" => Ok(Self::Off),
            "l1" | "1" | "syntactic" => Ok(Self::L1),
            "l2" | "2" | "semantic" => Ok(Self::L2),
            "l3" | "3" | "verified" => Ok(Self::L3),
            "l4" | "4" | "consensus" => Ok(Self::L4),
            _ => Err(CoreError::InvalidRigorLevel(s.to_string())),
        }
    }
}

impl Serialize for RigorLevel {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for RigorLevel {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        Self::from_str(&s).map_err(serde::de::Error::custom)
    }
}

/// Behavior when validation fails after exhausting retries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FailMode {
    /// Return an error / HTTP 422 / non-zero exit code when validation fails.
    #[default]
    Closed,
    /// Return the best-effort candidate with validation warnings attached.
    Open,
}

impl FailMode {
    /// Returns the canonical lowercase string representation.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Closed => "closed",
            Self::Open => "open",
        }
    }
}

impl fmt::Display for FailMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for FailMode {
    type Err = CoreError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "closed" => Ok(Self::Closed),
            "open" => Ok(Self::Open),
            _ => Err(CoreError::InvalidFailMode(s.to_string())),
        }
    }
}

impl Serialize for FailMode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for FailMode {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        Self::from_str(&s).map_err(serde::de::Error::custom)
    }
}

/// A deterministic validation failure reported by a `Validator`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidationIssue {
    /// Name of the validator that emitted this issue (e.g., `"schema"`, `"ast"`, `"sql"`, `"rhai"`, `"command"`).
    pub validator: String,
    /// Optional fine-grained rule identifier (e.g., `"SEC001"`, `"UNITY_GC_ALLOC"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule_id: Option<String>,
    /// Optional location pointer such as JSON pointer `/items/0/price` or `file:line:col`.
    pub path: Option<String>,
    /// Human- and model-readable description of the validation failure.
    pub message: String,
    /// Optional actionable fix guidance for repair loops.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remediation_hint: Option<String>,
    /// Whether this issue is fatal (cannot be auto-repaired by simple formatting tweaks).
    pub fatal: bool,
}

impl ValidationIssue {
    /// Convenience constructor for creating a `ValidationIssue`.
    pub fn new(
        validator: impl Into<String>,
        path: Option<String>,
        message: impl Into<String>,
        fatal: bool,
    ) -> Self {
        Self {
            validator: validator.into(),
            rule_id: None,
            path,
            message: message.into(),
            remediation_hint: None,
            fatal,
        }
    }

    /// Attaches a fine-grained rule identifier to this issue.
    pub fn with_rule_id(mut self, rule_id: impl Into<String>) -> Self {
        self.rule_id = Some(rule_id.into());
        self
    }

    /// Attaches an actionable remediation hint to this issue.
    pub fn with_remediation_hint(mut self, hint: impl Into<String>) -> Self {
        self.remediation_hint = Some(hint.into());
        self
    }
}

/// Input context passed to validators for a single candidate output.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidationContext {
    pub candidate: String,
    pub content_type: Option<String>,
    pub language: Option<String>,
    pub workspace_root: Option<PathBuf>,
    pub file_path: Option<PathBuf>,
    pub schema_override: Option<serde_json::Value>,
}

/// Action returned by the L3/L4 decision model when validation fails.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum RouterAction {
    /// Retry with the same generator model using the supplied repair hint.
    RetrySameModel { repair_hint: String },
    /// Escalate to the configured stronger model with a reason and repair hint.
    EscalateModel { reason: String, repair_hint: String },
    /// Abort the validation loop immediately.
    Abort { reason: String },
}

/// Role of a message in a chat conversation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    System,
    User,
    Assistant,
    Tool,
}

/// A single chat message exchanged with an LLM provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: Role,
    pub content: String,
}

impl ChatMessage {
    /// Creates a new chat message.
    pub fn new(role: Role, content: impl Into<String>) -> Self {
        Self {
            role,
            content: content.into(),
        }
    }
}

/// Token accounting returned by an LLM provider.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub total_tokens: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rigor_level_from_str_parses_all_variants() {
        for (input, expected) in [
            ("off", RigorLevel::Off),
            ("OFF", RigorLevel::Off),
            ("0", RigorLevel::Off),
            ("l1", RigorLevel::L1),
            ("L1", RigorLevel::L1),
            ("1", RigorLevel::L1),
            ("syntactic", RigorLevel::L1),
            ("l2", RigorLevel::L2),
            ("L2", RigorLevel::L2),
            ("2", RigorLevel::L2),
            ("semantic", RigorLevel::L2),
            ("l3", RigorLevel::L3),
            ("L3", RigorLevel::L3),
            ("3", RigorLevel::L3),
            ("verified", RigorLevel::L3),
            ("l4", RigorLevel::L4),
            ("L4", RigorLevel::L4),
            ("4", RigorLevel::L4),
            ("consensus", RigorLevel::L4),
            ("  L3 ", RigorLevel::L3),
        ] {
            assert_eq!(RigorLevel::from_str(input).unwrap(), expected, "{input}");
        }
    }

    #[test]
    fn rigor_level_from_str_rejects_invalid() {
        for invalid in ["", "l5", "5", "high", "l0", "rigor"] {
            assert!(RigorLevel::from_str(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn router_action_tagged_serde_roundtrip() {
        let actions = [
            RouterAction::RetrySameModel {
                repair_hint: "Add missing vat_rate".to_string(),
            },
            RouterAction::EscalateModel {
                reason: "Repeated error".to_string(),
                repair_hint: "Use stricter types".to_string(),
            },
            RouterAction::Abort {
                reason: "Impossible constraint".to_string(),
            },
        ];

        for action in actions {
            let json = serde_json::to_string(&action).unwrap();
            let roundtrip: RouterAction = serde_json::from_str(&json).unwrap();
            assert_eq!(roundtrip, action);
        }

        let parsed: RouterAction =
            serde_json::from_str(r#"{"action":"retry_same_model","repair_hint":"fix"}"#).unwrap();
        assert_eq!(
            parsed,
            RouterAction::RetrySameModel {
                repair_hint: "fix".to_string()
            }
        );
    }

    #[test]
    fn fail_mode_and_rigor_level_serde_are_case_insensitive() {
        assert_eq!(FailMode::from_str("OPEN").unwrap(), FailMode::Open);
        assert_eq!(FailMode::from_str("closed").unwrap(), FailMode::Closed);
        assert!(FailMode::from_str("strict").is_err());

        let lvl: RigorLevel = serde_json::from_str("\"semantic\"").unwrap();
        assert_eq!(lvl, RigorLevel::L2);
        assert_eq!(serde_json::to_string(&lvl).unwrap(), "\"L2\"");
    }
}
