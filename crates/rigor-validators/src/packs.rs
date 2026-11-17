use rigor_core::{AstConfig, SchemaConfig, Validator};

use crate::ast::AstValidator;
use crate::schema::SchemaValidator;
use crate::sql::SqlValidator;
use crate::ValidatorInitError;

/// Built-in starter rule packs that can be referenced in `LevelPolicy::validators`
/// or composed programmatically.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuiltinPack {
    /// Strict SQL syntax validation with destructive queries (`DROP`, `TRUNCATE`, un-filtered `DELETE`/`UPDATE`) blocked.
    SqlSafe,
    /// Strict JSON validation (validates JSON syntax even without an explicit JSON Schema).
    JsonStrict,
    /// Multi-language AST syntax checking for Rust, Python, TypeScript, and JSON.
    CodeAst,
}

impl BuiltinPack {
    /// Parses a pack identifier (`"sql-safe"`, `"json-strict"`, `"code-ast"`).
    pub fn from_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "sql-safe" => Some(Self::SqlSafe),
            "json-strict" => Some(Self::JsonStrict),
            "code-ast" => Some(Self::CodeAst),
            _ => None,
        }
    }

    /// Instantiates the validator corresponding to this starter pack.
    pub fn build_validator(self) -> Result<Box<dyn Validator>, ValidatorInitError> {
        match self {
            Self::SqlSafe => Ok(Box::new(SqlValidator::new(false))),
            Self::JsonStrict => Ok(Box::new(SchemaValidator::from_config(
                &SchemaConfig {
                    strict_json: true,
                    ..Default::default()
                },
                None,
            )?)),
            Self::CodeAst => Ok(Box::new(AstValidator::from_config(&AstConfig {
                languages: vec![
                    "rust".to_string(),
                    "python".to_string(),
                    "typescript".to_string(),
                    "json".to_string(),
                ],
                sql_allow_destructive: false,
            }))),
        }
    }
}
