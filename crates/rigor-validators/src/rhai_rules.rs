use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use rhai::{Dynamic, Engine, EvalAltResult, Scope, AST};
use rigor_core::{RhaiConfig, ValidationContext, ValidationIssue, Validator};

use crate::extract::{extract_json_candidate, language_from_context};
use crate::ValidatorInitError;

const MAX_STRING_SIZE: usize = 64 * 1024;
const MAX_ARRAY_SIZE: usize = 4_096;
const MAX_MAP_SIZE: usize = 4_096;

/// Sandboxed embedded business-rule validator powered by `rhai`.
pub struct RhaiValidator {
    engine: Arc<Engine>,
    ast: Option<Arc<AST>>,
}

impl RhaiValidator {
    /// Builds a `RhaiValidator` from `RhaiConfig`, pre-compiling the rule script if configured.
    pub fn from_config(
        cfg: &RhaiConfig,
        base_dir: Option<&Path>,
    ) -> Result<Self, ValidatorInitError> {
        let engine = build_sandboxed_engine(cfg);

        let script = if let Some(inline) = &cfg.script {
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
                    path: resolved,
                    source,
                })?;
            Some(raw)
        } else {
            None
        };

        let ast = match script {
            Some(src) => {
                let compiled =
                    engine
                        .compile(&src)
                        .map_err(|err| ValidatorInitError::RhaiCompile {
                            message: err.to_string(),
                        })?;
                Some(Arc::new(compiled))
            }
            None => None,
        };

        Ok(Self {
            engine: Arc::new(engine),
            ast,
        })
    }
}

fn build_sandboxed_engine(cfg: &RhaiConfig) -> Engine {
    let mut engine = Engine::new();
    engine.set_max_operations(cfg.max_operations);
    engine.set_max_call_levels(cfg.max_depth);
    engine.set_max_expr_depths(cfg.max_depth, cfg.max_depth);
    engine.set_max_string_size(MAX_STRING_SIZE);
    engine.set_max_array_size(MAX_ARRAY_SIZE);
    engine.set_max_map_size(MAX_MAP_SIZE);
    engine.disable_symbol("eval");
    engine
}

#[async_trait]
impl Validator for RhaiValidator {
    fn name(&self) -> &'static str {
        "rhai"
    }

    async fn validate(&self, ctx: &ValidationContext) -> Result<(), Vec<ValidationIssue>> {
        let Some(ast) = &self.ast else {
            return Ok(());
        };

        // Rhai business rules operate on parsed JSON `output`; skip known non-JSON
        // source files/languages (e.g. rust, python, typescript, sql, c_sharp).
        if let Some(lang) = language_from_context(ctx) {
            if lang != "json" {
                return Ok(());
            }
        }

        let json_str = extract_json_candidate(&ctx.candidate);
        let parsed: serde_json::Value = match serde_json::from_str(&json_str) {
            Ok(v) => v,
            Err(err) => {
                return Err(vec![ValidationIssue::new(
                    self.name(),
                    None,
                    format!("Rhai rule requires valid JSON candidate: {err}"),
                    true,
                )]);
            }
        };

        let dynamic_output = match rhai::serde::to_dynamic(&parsed) {
            Ok(d) => d,
            Err(err) => {
                return Err(vec![ValidationIssue::new(
                    self.name(),
                    None,
                    format!("failed to convert candidate JSON for Rhai: {err}"),
                    true,
                )]);
            }
        };

        let engine = Arc::clone(&self.engine);
        let ast = Arc::clone(ast);

        let eval_result = tokio::task::spawn_blocking(move || {
            let mut scope = Scope::new();
            scope.push("output", dynamic_output);
            engine.eval_ast_with_scope::<Dynamic>(&mut scope, &ast)
        })
        .await;

        match eval_result {
            Err(join_err) => Err(vec![ValidationIssue::new(
                self.name(),
                None,
                format!("Rhai evaluation task failed: {join_err}"),
                true,
            )]),
            Ok(Ok(val)) => map_rhai_return(val),
            Ok(Err(err)) => Err(vec![map_rhai_error(*err)]),
        }
    }
}

fn map_rhai_return(val: Dynamic) -> Result<(), Vec<ValidationIssue>> {
    if val.is_unit() || val.as_bool() == Ok(true) {
        return Ok(());
    }
    if val.as_bool() == Ok(false) {
        return Err(vec![ValidationIssue::new(
            "rhai",
            None,
            "Rhai rule returned false".to_string(),
            false,
        )]);
    }
    if val.is_string() {
        let msg = val.into_string().unwrap_or_default();
        if msg.trim().is_empty() {
            return Ok(());
        }
        return Err(vec![ValidationIssue::new("rhai", None, msg, false)]);
    }
    if val.is_array() {
        let items = val.into_array().unwrap_or_default();
        if items.is_empty() {
            return Ok(());
        }
        let issues = items
            .into_iter()
            .map(|item| ValidationIssue::new("rhai", None, item.to_string(), false))
            .collect();
        return Err(issues);
    }

    Err(vec![ValidationIssue::new(
        "rhai",
        None,
        format!("unexpected Rhai rule return value: {val}"),
        false,
    )])
}

fn map_rhai_error(err: EvalAltResult) -> ValidationIssue {
    match err {
        EvalAltResult::ErrorRuntime(val, _) => {
            ValidationIssue::new("rhai", None, val.to_string(), false)
        }
        EvalAltResult::ErrorTooManyOperations(_) => ValidationIssue::new(
            "rhai",
            None,
            "Rhai rule exceeded maximum allowed operations".to_string(),
            true,
        ),
        other => ValidationIssue::new(
            "rhai",
            None,
            format!("Rhai evaluation error: {other}"),
            true,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn evaluates_business_rules_and_enforces_max_operations() {
        let cfg = RhaiConfig {
            script: Some(
                r#"
                if output.total_amount < 0.0 {
                    throw "total_amount must be non-negative";
                }
                if output.currency == "EUR" && output.vat_rate == () {
                    throw "EUR invoices require an explicit vat_rate";
                }
                true
                "#
                .to_string(),
            ),
            ..Default::default()
        };
        let v = RhaiValidator::from_config(&cfg, None).unwrap();

        let ok_ctx = ValidationContext {
            candidate: r#"{"total_amount": 100.0, "currency": "EUR", "vat_rate": 0.19}"#
                .to_string(),
            ..Default::default()
        };
        assert!(v.validate(&ok_ctx).await.is_ok());

        let missing_vat = ValidationContext {
            candidate: r#"{"total_amount": 100.0, "currency": "EUR", "vat_rate": null}"#
                .to_string(),
            ..Default::default()
        };
        let issues = v.validate(&missing_vat).await.unwrap_err();
        assert_eq!(
            issues[0].message,
            "EUR invoices require an explicit vat_rate"
        );

        // Infinite loop must terminate cleanly due to max_operations
        let loop_cfg = RhaiConfig {
            script: Some("loop { }".to_string()),
            max_operations: 500,
            ..Default::default()
        };
        let loop_v = RhaiValidator::from_config(&loop_cfg, None).unwrap();
        let issues = loop_v.validate(&ok_ctx).await.unwrap_err();
        assert!(issues[0].fatal);
        assert!(issues[0].message.contains("maximum allowed operations"));

        // Non-JSON source files/languages skip Rhai JSON business rules cleanly
        let rust_ctx = ValidationContext {
            candidate: "pub fn ok() -> i32 { 42 }".to_string(),
            file_path: Some(std::path::PathBuf::from("src/lib.rs")),
            ..Default::default()
        };
        assert!(v.validate(&rust_ctx).await.is_ok());

        let sql_ctx = ValidationContext {
            candidate: "SELECT 1;".to_string(),
            language: Some("sql".to_string()),
            ..Default::default()
        };
        assert!(v.validate(&sql_ctx).await.is_ok());
    }

    #[tokio::test]
    async fn supports_multi_issue_array_returns() {
        let cfg = RhaiConfig {
            script: Some(r#"["missing field A", "missing field B"]"#.to_string()),
            ..Default::default()
        };
        let v = RhaiValidator::from_config(&cfg, None).unwrap();
        let ctx = ValidationContext {
            candidate: "{}".to_string(),
            ..Default::default()
        };
        let issues = v.validate(&ctx).await.unwrap_err();
        assert_eq!(issues.len(), 2);
        assert_eq!(issues[0].message, "missing field A");
        assert_eq!(issues[1].message, "missing field B");
    }
}
