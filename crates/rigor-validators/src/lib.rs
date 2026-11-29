//! Deterministic validation plugins and registry for Rigor.

pub mod arch_ast;
pub mod ast;
pub mod command;
pub mod extract;
pub mod packs;
pub mod rhai_rules;
pub mod schema;
pub mod secrets_pii;
pub mod sql;
pub mod unity_asmdef;
pub mod unity_csharp;
pub mod unity_separation;
#[cfg(feature = "wasm-plugins")]
pub mod wasm;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use rigor_core::{
    Artifact, ArtifactKind, Diagnostic, EffectivePolicy, Gate, ProcessStage, RigorConfig,
    ValidationContext, ValidationIssue, Validator, ValidatorRunner, Verdict,
};
use thiserror::Error;

pub use arch_ast::TreeSitterGate;
pub use ast::AstValidator;
pub use command::CommandValidator;
pub use extract::{extract_code_blocks, extract_json_candidate, CodeBlock};
pub use packs::{BuiltinPack, UnityArchitecturePack};
pub use rhai_rules::RhaiValidator;
pub use schema::SchemaValidator;
pub use secrets_pii::{PiiValidator, SecretsValidator, SecurityCombinedValidator};
pub use sql::SqlValidator;
pub use unity_asmdef::UnityAsmdefGate;
pub use unity_csharp::UnityCSharpGate;
pub use unity_separation::UnitySeparationGate;
#[cfg(feature = "wasm-plugins")]
pub use wasm::{extract_custom_section_host, WasmValidator};

/// Canonical metadata `(id, description)` for every core validator registered by
/// [`ValidatorRegistry::from_config_with_base`], in deterministic display order.
pub const CORE_VALIDATORS: &[(&str, &str)] = &[
    (
        "schema",
        "JSON Schema Draft 2020-12 & strict JSON validation ([validators.schema])",
    ),
    (
        "ast",
        "Tree-sitter syntax validation for configured languages ([validators.ast])",
    ),
    (
        "sql",
        "sqlparser AST validation & destructive statement guard ([validators.ast])",
    ),
    (
        "rhai",
        "Sandboxed Rhai business-rule invariant evaluator ([validators.rhai])",
    ),
    (
        "command",
        "Sandboxed external build/test runner with timeout ([validators.command])",
    ),
    (
        "arch_ast",
        "Custom Tree-sitter S-expression deny_patterns ([validators.arch_ast])",
    ),
];

/// Errors raised while constructing validators from `RigorConfig`.
#[derive(Debug, Error)]
pub enum ValidatorInitError {
    #[error("failed to read validator asset `{path}`: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("invalid JSON in {context}: {source}")]
    InvalidJson {
        context: String,
        #[source]
        source: serde_json::Error,
    },

    #[error("invalid JSON Schema: {message}")]
    InvalidSchema { message: String },

    #[error("failed to compile Rhai validator script: {message}")]
    RhaiCompile { message: String },

    #[error("{message}")]
    Wasm { message: String },
}

/// Registry holding configured deterministic validators keyed by name.
pub struct ValidatorRegistry {
    validators: BTreeMap<String, Arc<dyn Validator>>,
    sql_via_ast: bool,
}

impl ValidatorRegistry {
    /// Builds all built-in validators from `RigorConfig`, resolving relative paths from CWD.
    pub fn from_config(cfg: &RigorConfig) -> Result<Self, ValidatorInitError> {
        Self::from_config_with_base(cfg, None)
    }

    /// Builds all built-in validators from `RigorConfig`, resolving relative asset paths against `base_dir`.
    pub fn from_config_with_base(
        cfg: &RigorConfig,
        base_dir: Option<&Path>,
    ) -> Result<Self, ValidatorInitError> {
        let mut validators: BTreeMap<String, Arc<dyn Validator>> = BTreeMap::new();

        let schema = SchemaValidator::from_config(&cfg.validators.schema, base_dir)?;
        validators.insert("schema".to_string(), Arc::new(schema));

        let ast = AstValidator::from_config(&cfg.validators.ast);
        validators.insert("ast".to_string(), Arc::new(ast));

        let sql = SqlValidator::from_config(&cfg.validators.ast);
        validators.insert("sql".to_string(), Arc::new(sql));

        let rhai = RhaiValidator::from_config(&cfg.validators.rhai, base_dir)?;
        validators.insert("rhai".to_string(), Arc::new(rhai));

        let cmd = CommandValidator::from_config(&cfg.validators.command);
        validators.insert("command".to_string(), Arc::new(cmd));

        let arch_ast = TreeSitterGate::from_config(&cfg.validators.arch_ast);
        validators.insert("arch_ast".to_string(), Arc::new(arch_ast));

        #[cfg(feature = "wasm-plugins")]
        for (name, custom_cfg) in &cfg.validators.custom {
            if let Some(wasm_path) = &custom_cfg.wasm {
                let wasm_validator =
                    WasmValidator::from_config(name, wasm_path, base_dir, custom_cfg)?;
                validators.insert(name.clone(), Arc::new(wasm_validator));
            }
        }

        let sql_via_ast = cfg
            .validators
            .ast
            .languages
            .iter()
            .any(|l| l.eq_ignore_ascii_case("sql"));

        Ok(Self {
            validators,
            sql_via_ast,
        })
    }

    /// Registers or replaces a named validator plugin.
    pub fn register(&mut self, name: impl Into<String>, validator: Arc<dyn Validator>) {
        self.validators.insert(name.into(), validator);
    }

    /// Resolves every gate referenced by `stages` (registered validators or built-in packs)
    /// into [`Gate`] adapters suitable for [`rigor_core::ProcessStateMachine`].
    pub fn build_gates_for_stages(
        &self,
        stages: &[ProcessStage],
        workspace_root: Option<PathBuf>,
    ) -> Result<Vec<Arc<dyn Gate>>, ValidatorInitError> {
        let mut seen = std::collections::BTreeSet::new();
        let mut gates: Vec<Arc<dyn Gate>> = Vec::new();

        for stage in stages {
            for gate_id in &stage.gate_ids {
                if !seen.insert(gate_id.clone()) {
                    continue;
                }
                let validator = if let Some(registered) = self.validators.get(gate_id) {
                    Some(Arc::clone(registered))
                } else if let Some(pack) = BuiltinPack::from_name(gate_id) {
                    Some(Arc::from(pack.build_validator()?))
                } else {
                    None
                };

                if let Some(validator) = validator {
                    gates.push(Arc::new(ValidatorGateAdapter {
                        id: gate_id.clone(),
                        validator,
                        workspace_root: workspace_root.clone(),
                    }));
                }
            }
        }
        Ok(gates)
    }

    /// Resolves the ordered list of validators active for `policy` and runs every one of them,
    /// aggregating all `ValidationIssue`s into a single pass.
    pub async fn validate_for_level(
        &self,
        policy: &EffectivePolicy,
        ctx: &ValidationContext,
    ) -> Result<(), Vec<ValidationIssue>> {
        let mut active_names: Vec<String> = Vec::new();
        for name in &policy.policy.validators {
            if !active_names.contains(name) {
                active_names.push(name.clone());
            }
            if name == "ast" && self.sql_via_ast && !active_names.iter().any(|n| n == "sql") {
                active_names.push("sql".to_string());
            }
        }

        let mut all_issues = Vec::new();
        for name in active_names {
            if let Some(validator) = self.validators.get(&name) {
                if let Err(mut issues) = validator.validate(ctx).await {
                    all_issues.append(&mut issues);
                }
            } else if let Some(pack) = BuiltinPack::from_name(&name) {
                match pack.build_validator() {
                    Ok(v) => {
                        if let Err(mut issues) = v.validate(ctx).await {
                            all_issues.append(&mut issues);
                        }
                    }
                    Err(err) => {
                        all_issues.push(ValidationIssue::new(name, None, err.to_string(), true));
                    }
                }
            } else {
                all_issues.push(ValidationIssue::new(
                    name.clone(),
                    None,
                    format!("unknown validator `{name}` configured in level policy"),
                    true,
                ));
            }
        }

        if all_issues.is_empty() {
            Ok(())
        } else {
            Err(all_issues)
        }
    }
}

#[async_trait]
impl ValidatorRunner for ValidatorRegistry {
    async fn validate_for_level(
        &self,
        policy: &EffectivePolicy,
        ctx: &ValidationContext,
    ) -> Result<(), Vec<ValidationIssue>> {
        ValidatorRegistry::validate_for_level(self, policy, ctx).await
    }
}

struct ValidatorGateAdapter {
    id: String,
    validator: Arc<dyn Validator>,
    workspace_root: Option<PathBuf>,
}

#[async_trait]
impl Gate for ValidatorGateAdapter {
    fn id(&self) -> &str {
        &self.id
    }

    async fn evaluate(&self, artifact: &Artifact) -> Verdict {
        let language = match &artifact.kind {
            ArtifactKind::StructuredJson => Some("json".to_string()),
            ArtifactKind::Sql => Some("sql".to_string()),
            ArtifactKind::SourceCode { language } => Some(language.clone()),
            _ => None,
        };
        let ctx = ValidationContext {
            candidate: artifact.content.clone(),
            language,
            file_path: artifact.file_path.clone(),
            workspace_root: self.workspace_root.clone(),
            schema_override: None,
            content_type: None,
        };

        match self.validator.validate(&ctx).await {
            Ok(()) => Verdict::Pass {
                artifacts: vec![artifact.clone()],
            },
            Err(issues) => Verdict::Fail {
                diagnostics: issues.iter().map(Diagnostic::from_issue).collect(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rigor_core::{resolve_effective_policy, RigorLevel};

    #[tokio::test]
    async fn registry_aggregates_issues_across_validators() {
        let mut cfg = RigorConfig::default();
        cfg.validators.schema.inline = Some(serde_json::json!({
            "type": "object",
            "required": ["amount"],
            "properties": { "amount": { "type": "number" } }
        }));
        cfg.validators.rhai.script = Some(
            r#"
            if output.amount == () {
                throw "amount is missing in business rule";
            }
            true
            "#
            .to_string(),
        );

        let registry = ValidatorRegistry::from_config(&cfg).unwrap();
        let policy = resolve_effective_policy(&cfg, Some(RigorLevel::L2), None);
        let ctx = ValidationContext {
            candidate: r#"{"other": 1}"#.to_string(),
            ..Default::default()
        };

        let issues = registry
            .validate_for_level(&policy, &ctx)
            .await
            .unwrap_err();
        assert!(issues.iter().any(|i| i.validator == "schema"));
        assert!(issues.iter().any(|i| i.validator == "rhai"));
    }

    #[tokio::test]
    async fn default_config_validates_rust_file_without_false_json_failure() {
        let cfg = RigorConfig::default();
        let registry = ValidatorRegistry::from_config(&cfg).unwrap();
        let policy = resolve_effective_policy(&cfg, Some(RigorLevel::L2), None);
        let ctx = ValidationContext {
            candidate:
                "/// Example:\n/// ```json\n/// {\"a\": 1}\n/// ```\npub fn ok() -> i32 { 42 }\n"
                    .to_string(),
            file_path: Some(PathBuf::from("src/lib.rs")),
            ..Default::default()
        };
        assert!(registry.validate_for_level(&policy, &ctx).await.is_ok());

        let broken_ctx = ValidationContext {
            candidate: "pub fn broken( -> i32 { }".to_string(),
            file_path: Some(PathBuf::from("src/lib.rs")),
            ..Default::default()
        };
        let issues = registry
            .validate_for_level(&policy, &broken_ctx)
            .await
            .unwrap_err();
        assert!(issues.iter().all(|i| i.validator == "ast"));
    }

    #[test]
    fn core_validators_and_builtin_packs_metadata_stay_in_sync() {
        let registry = ValidatorRegistry::from_config(&RigorConfig::default()).unwrap();
        assert_eq!(CORE_VALIDATORS.len(), registry.validators.len());
        for (id, desc) in CORE_VALIDATORS {
            assert!(
                registry.validators.contains_key(*id),
                "CORE_VALIDATORS entry `{id}` missing from ValidatorRegistry"
            );
            assert!(!desc.trim().is_empty());
        }

        for pack in BuiltinPack::all() {
            assert_eq!(
                BuiltinPack::from_name(pack.id()),
                Some(*pack),
                "BuiltinPack `{}` failed id() -> from_name() round-trip",
                pack.id()
            );
            assert!(!pack.description().trim().is_empty());
        }
    }
}
