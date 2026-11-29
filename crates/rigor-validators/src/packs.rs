use async_trait::async_trait;
use rigor_core::{AstConfig, SchemaConfig, ValidationContext, ValidationIssue, Validator};

use crate::arch_ast::TreeSitterGate;
use crate::ast::AstValidator;
use crate::schema::SchemaValidator;
use crate::secrets_pii::{PiiValidator, SecretsValidator, SecurityCombinedValidator};
use crate::sql::SqlValidator;
use crate::unity_asmdef::UnityAsmdefGate;
use crate::unity_csharp::UnityCSharpGate;
use crate::unity_separation::UnitySeparationGate;
use crate::ValidatorInitError;

/// Built-in starter rule packs that can be referenced in `LevelPolicy::validators`
/// or composed programmatically.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuiltinPack {
    /// Strict SQL syntax validation with destructive queries (`DROP`, `TRUNCATE`, un-filtered `DELETE`/`UPDATE`) blocked.
    SqlSafe,
    /// Strict JSON validation (validates JSON syntax even without an explicit JSON Schema).
    JsonStrict,
    /// Multi-language AST syntax checking for Rust, Python, TypeScript, JSON, and C#.
    CodeAst,
    /// Regex + Shannon entropy credential/secret scanner.
    SecretsScan,
    /// Luhn/IBAN/SSN checksum-verified PII/PHI detector.
    PiiGuard,
    /// Composite security scanner running both `SecretsValidator` and `PiiValidator`.
    SecurityAll,
    /// Built-in Tree-sitter S-expression architectural guard (default Rust safety rules).
    ArchAst,
    /// Unity `.asmdef` cycle, layer inversion, and Editor/Test isolation gate.
    UnityAsmdef,
    /// Unity C# hot-loop allocation/lookup & behaviour encapsulation gate.
    UnityCSharp,
    /// Unity `#if UNITY_EDITOR` guard & `/Domain/` purity gate.
    UnitySeparation,
    /// Composite Unity pack running `.asmdef`, C# hot-loop, and separation gates.
    UnityArchitecture,
}

impl BuiltinPack {
    /// Returns every built-in starter pack in deterministic display order.
    pub const fn all() -> &'static [Self] {
        &[
            Self::SqlSafe,
            Self::JsonStrict,
            Self::CodeAst,
            Self::SecretsScan,
            Self::PiiGuard,
            Self::SecurityAll,
            Self::ArchAst,
            Self::UnityAsmdef,
            Self::UnityCSharp,
            Self::UnitySeparation,
            Self::UnityArchitecture,
        ]
    }

    /// Canonical identifier used in `rigor.toml` `[levels.*].validators`.
    pub const fn id(self) -> &'static str {
        match self {
            Self::SqlSafe => "sql-safe",
            Self::JsonStrict => "json-strict",
            Self::CodeAst => "code-ast",
            Self::SecretsScan => "secrets-scan",
            Self::PiiGuard => "pii-guard",
            Self::SecurityAll => "security-all",
            Self::ArchAst => "arch-ast",
            Self::UnityAsmdef => "unity-asmdef",
            Self::UnityCSharp => "unity-csharp",
            Self::UnitySeparation => "unity-separation",
            Self::UnityArchitecture => "unity-architecture",
        }
    }

    /// Concise human-readable description of what this pack enforces.
    pub const fn description(self) -> &'static str {
        match self {
            Self::SqlSafe => {
                "Strict SQL AST parser blocking DROP, TRUNCATE, and unfiltered DELETE/UPDATE"
            }
            Self::JsonStrict => "Strict JSON syntax check even without an explicit JSON Schema",
            Self::CodeAst => {
                "Multi-language Tree-sitter syntax check (Rust, Python, TypeScript, JSON, C#)"
            }
            Self::SecretsScan => {
                "Regex + Shannon entropy scanner for API keys, JWTs, and private keys"
            }
            Self::PiiGuard => "Checksum-verified PII/PHI detector (Luhn cards, IBAN, SSN)",
            Self::SecurityAll => "Composite security pack combining secrets-scan and pii-guard",
            Self::ArchAst => {
                "Tree-sitter S-expression architectural guard (default Rust safety rules)"
            }
            Self::UnityAsmdef => {
                "Unity .asmdef DAG cycle detection, layer direction, and Editor/Test isolation"
            }
            Self::UnityCSharp => {
                "Unity C# hot-loop allocation/lookup and MonoBehaviour encapsulation gate"
            }
            Self::UnitySeparation => {
                "Unity #if UNITY_EDITOR preprocessor guard and /Domain/ purity gate"
            }
            Self::UnityArchitecture => {
                "Composite Unity pack (unity-asmdef + unity-csharp + unity-separation)"
            }
        }
    }

    /// Parses a built-in pack identifier.
    pub fn from_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "sql-safe" => Some(Self::SqlSafe),
            "json-strict" => Some(Self::JsonStrict),
            "code-ast" => Some(Self::CodeAst),
            "secrets-scan" => Some(Self::SecretsScan),
            "pii-guard" => Some(Self::PiiGuard),
            "security-all" => Some(Self::SecurityAll),
            "arch-ast" | "tree-sitter-gate" => Some(Self::ArchAst),
            "unity-asmdef" => Some(Self::UnityAsmdef),
            "unity-csharp" => Some(Self::UnityCSharp),
            "unity-separation" => Some(Self::UnitySeparation),
            "unity-architecture" => Some(Self::UnityArchitecture),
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
                    "c_sharp".to_string(),
                ],
                sql_allow_destructive: false,
            }))),
            Self::SecretsScan => Ok(Box::new(SecretsValidator::new())),
            Self::PiiGuard => Ok(Box::new(PiiValidator::new())),
            Self::SecurityAll => Ok(Box::new(SecurityCombinedValidator::default())),
            Self::ArchAst => Ok(Box::new(TreeSitterGate::default_rust_safety())),
            Self::UnityAsmdef => Ok(Box::new(UnityAsmdefGate)),
            Self::UnityCSharp => Ok(Box::new(UnityCSharpGate)),
            Self::UnitySeparation => Ok(Box::new(UnitySeparationGate)),
            Self::UnityArchitecture => Ok(Box::new(UnityArchitecturePack)),
        }
    }
}

/// Composite Unity pack running `.asmdef` graph checks, C# hot-loop/encapsulation checks,
/// and `#if UNITY_EDITOR` / Domain purity separation checks.
pub struct UnityArchitecturePack;

#[async_trait]
impl Validator for UnityArchitecturePack {
    fn name(&self) -> &'static str {
        "unity-architecture"
    }

    async fn validate(&self, ctx: &ValidationContext) -> Result<(), Vec<ValidationIssue>> {
        let mut all = Vec::new();
        if let Err(mut e) = UnityAsmdefGate.validate(ctx).await {
            all.append(&mut e);
        }
        if let Err(mut e) = UnityCSharpGate.validate(ctx).await {
            all.append(&mut e);
        }
        if let Err(mut e) = UnitySeparationGate.validate(ctx).await {
            all.append(&mut e);
        }
        if all.is_empty() {
            Ok(())
        } else {
            Err(all)
        }
    }
}
