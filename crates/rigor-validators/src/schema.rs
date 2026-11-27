use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use rigor_core::{SchemaConfig, ValidationContext, ValidationIssue, Validator};

use crate::extract::{extract_json_candidate, language_from_context};
use crate::ValidatorInitError;

/// Deterministic JSON and JSON Schema validator backed by `jsonschema`.
pub struct SchemaValidator {
    compiled: Option<Arc<jsonschema::Validator>>,
    strict_json: bool,
}

impl SchemaValidator {
    /// Builds a `SchemaValidator` from `SchemaConfig`, pre-compiling static schemas.
    pub fn from_config(
        cfg: &SchemaConfig,
        base_dir: Option<&Path>,
    ) -> Result<Self, ValidatorInitError> {
        let schema_value = if let Some(inline) = &cfg.inline {
            Some(inline.clone())
        } else if let Some(path) = &cfg.path {
            let resolved = if path.is_relative() {
                base_dir
                    .map(|d| d.join(path))
                    .unwrap_or_else(|| path.clone())
            } else {
                path.clone()
            };
            let raw =
                std::fs::read_to_string(&resolved).map_err(|source| ValidatorInitError::Io {
                    path: resolved.clone(),
                    source,
                })?;
            let val: serde_json::Value =
                serde_json::from_str(&raw).map_err(|source| ValidatorInitError::InvalidJson {
                    context: format!("schema file `{}`", resolved.display()),
                    source,
                })?;
            Some(val)
        } else {
            None
        };

        let compiled = match schema_value {
            Some(ref val) => {
                let validator = jsonschema::validator_for(val).map_err(|err| {
                    ValidatorInitError::InvalidSchema {
                        message: err.to_string(),
                    }
                })?;
                Some(Arc::new(validator))
            }
            None => None,
        };

        Ok(Self {
            compiled,
            strict_json: cfg.strict_json,
        })
    }

    /// Creates a `SchemaValidator` directly from an inline JSON Schema value.
    pub fn from_inline(schema: serde_json::Value) -> Result<Self, ValidatorInitError> {
        let validator = jsonschema::validator_for(&schema).map_err(|err| {
            ValidatorInitError::InvalidSchema {
                message: err.to_string(),
            }
        })?;
        Ok(Self {
            compiled: Some(Arc::new(validator)),
            strict_json: true,
        })
    }
}

#[async_trait]
impl Validator for SchemaValidator {
    fn name(&self) -> &'static str {
        "schema"
    }

    async fn validate(&self, ctx: &ValidationContext) -> Result<(), Vec<ValidationIssue>> {
        let override_validator = if let Some(override_schema) = &ctx.schema_override {
            match jsonschema::validator_for(override_schema) {
                Ok(v) => Some(v),
                Err(err) => {
                    return Err(vec![ValidationIssue::new(
                        self.name(),
                        None,
                        format!("Invalid schema override: {err}"),
                        true,
                    )]);
                }
            }
        } else {
            None
        };

        let active_validator = override_validator.as_ref().or(self.compiled.as_deref());

        // When no explicit per-request schema override was supplied, skip JSON Schema
        // validation for known non-JSON languages (e.g. rust, python, typescript, sql, c_sharp)
        // so source files don't fail with `Invalid JSON`.
        if ctx.schema_override.is_none() {
            if let Some(lang) = language_from_context(ctx) {
                if lang != "json" {
                    return Ok(());
                }
            }
        }

        if active_validator.is_none() && !self.strict_json {
            return Ok(());
        }

        let json_str = extract_json_candidate(&ctx.candidate);
        let parsed: serde_json::Value = match serde_json::from_str(&json_str) {
            Ok(v) => v,
            Err(err) => {
                return Err(vec![ValidationIssue::new(
                    self.name(),
                    None,
                    format!("Invalid JSON: {err}"),
                    true,
                )]);
            }
        };

        let Some(validator) = active_validator else {
            return Ok(());
        };

        let issues: Vec<ValidationIssue> = validator
            .iter_errors(&parsed)
            .map(|err| {
                let ptr = err.instance_path.to_string();
                let path = if ptr.is_empty() { None } else { Some(ptr) };
                ValidationIssue::new(self.name(), path, err.to_string(), false)
            })
            .collect();

        if issues.is_empty() {
            Ok(())
        } else {
            Err(issues)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn validates_valid_fenced_invalid_and_pointer_violations() {
        let schema = serde_json::json!({
            "type": "object",
            "required": ["items"],
            "properties": {
                "items": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "required": ["price"],
                        "properties": {
                            "price": { "type": "number", "minimum": 0 }
                        }
                    }
                }
            }
        });
        let validator = SchemaValidator::from_inline(schema).unwrap();

        // Valid raw JSON
        let ok_ctx = ValidationContext {
            candidate: r#"{"items": [{"price": 12.5}]}"#.to_string(),
            ..Default::default()
        };
        assert!(validator.validate(&ok_ctx).await.is_ok());

        // Valid JSON inside markdown fences
        let fenced_ctx = ValidationContext {
            candidate: "```json\n{\"items\": [{\"price\": 1}]}\n```".to_string(),
            ..Default::default()
        };
        assert!(validator.validate(&fenced_ctx).await.is_ok());

        // Invalid JSON -> fatal error
        let bad_json_ctx = ValidationContext {
            candidate: "{not valid json".to_string(),
            ..Default::default()
        };
        let issues = validator.validate(&bad_json_ctx).await.unwrap_err();
        assert_eq!(issues.len(), 1);
        assert!(issues[0].fatal);
        assert!(issues[0].message.starts_with("Invalid JSON:"));

        // Schema violation -> exact JSON pointer /items/0/price
        let bad_price_ctx = ValidationContext {
            candidate: r#"{"items": [{"price": -5}]}"#.to_string(),
            ..Default::default()
        };
        let issues = validator.validate(&bad_price_ctx).await.unwrap_err();
        assert!(!issues.is_empty());
        assert_eq!(issues[0].validator, "schema");
        assert_eq!(issues[0].path.as_deref(), Some("/items/0/price"));
        assert!(!issues[0].fatal);

        // Non-JSON source file skips compiled schema unless schema_override is explicitly set
        let rust_ctx = ValidationContext {
            candidate: "pub fn ok() -> i32 { 42 }".to_string(),
            file_path: Some(std::path::PathBuf::from("src/lib.rs")),
            ..Default::default()
        };
        assert!(validator.validate(&rust_ctx).await.is_ok());

        let sql_ctx = ValidationContext {
            candidate: "SELECT 1;".to_string(),
            language: Some("sql".to_string()),
            ..Default::default()
        };
        assert!(validator.validate(&sql_ctx).await.is_ok());
    }
}
