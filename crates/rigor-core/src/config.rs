use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::ConfigError;
use crate::kernel::ProcessStage;
use crate::types::{FailMode, RigorLevel};

/// Top-level resolved configuration for Rigor.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RigorConfig {
    #[serde(default)]
    pub default: DefaultConfig,
    #[serde(default)]
    pub models: ModelsConfig,
    #[serde(default)]
    pub providers: BTreeMap<String, ProviderConfig>,
    #[serde(default)]
    pub levels: LevelsConfig,
    #[serde(default)]
    pub validators: ValidatorsConfig,
    #[serde(default)]
    pub telemetry: TelemetryConfig,
    #[serde(default)]
    pub stages: Vec<ProcessStage>,
}

/// Global/default runtime behavior under `[default]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DefaultConfig {
    pub level: RigorLevel,
    pub fail_mode: FailMode,
    pub audit_log_path: Option<PathBuf>,
}

impl Default for DefaultConfig {
    fn default() -> Self {
        Self {
            level: RigorLevel::L2,
            fail_mode: FailMode::Closed,
            audit_log_path: None,
        }
    }
}

/// Model routing configuration under `[models]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelsConfig {
    pub generator: String,
    pub decision: String,
    pub escalate: String,
    #[serde(default)]
    pub fallback: Vec<String>,
    pub judge: Option<String>,
}

impl Default for ModelsConfig {
    fn default() -> Self {
        Self {
            generator: "anthropic/claude-sonnet-4-6".to_string(),
            decision: "anthropic/claude-haiku-4-5".to_string(),
            escalate: "anthropic/claude-opus-4-6".to_string(),
            fallback: Vec::new(),
            judge: None,
        }
    }
}

/// API wire flavor for a custom provider definition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderFlavor {
    OpenaiCompatible,
    Anthropic,
    Gemini,
    Ollama,
}

/// Custom provider endpoint and credential mapping under `[providers.<name>]`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderConfig {
    pub base_url: Option<String>,
    #[serde(alias = "api_flavor")]
    pub flavor: Option<ProviderFlavor>,
    pub api_key_env: Option<String>,
    pub strict_json_schema: Option<bool>,
}

/// Per-level validation policies under `[levels]`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LevelsConfig {
    #[serde(rename = "L1", alias = "l1")]
    pub l1: LevelPolicy,
    #[serde(rename = "L2", alias = "l2")]
    pub l2: LevelPolicy,
    #[serde(rename = "L3", alias = "l3")]
    pub l3: LevelPolicy,
    #[serde(rename = "L4", alias = "l4")]
    pub l4: LevelPolicy,
}

impl Default for LevelsConfig {
    fn default() -> Self {
        Self {
            l1: LevelPolicy {
                max_retries: 1,
                use_decision_model: false,
                escalation_threshold: None,
                consensus_samples: None,
                temperature: None,
                validators: vec!["schema".to_string()],
            },
            l2: LevelPolicy {
                max_retries: 3,
                use_decision_model: false,
                escalation_threshold: None,
                consensus_samples: None,
                temperature: None,
                validators: vec!["schema".to_string(), "ast".to_string(), "rhai".to_string()],
            },
            l3: LevelPolicy {
                max_retries: 4,
                use_decision_model: true,
                escalation_threshold: Some(2),
                consensus_samples: None,
                temperature: Some(0.0),
                validators: vec![
                    "schema".to_string(),
                    "ast".to_string(),
                    "rhai".to_string(),
                    "command".to_string(),
                ],
            },
            l4: LevelPolicy {
                max_retries: 3,
                use_decision_model: true,
                escalation_threshold: Some(2),
                consensus_samples: Some(3),
                temperature: None,
                validators: vec![
                    "schema".to_string(),
                    "ast".to_string(),
                    "rhai".to_string(),
                    "command".to_string(),
                ],
            },
        }
    }
}

impl LevelsConfig {
    /// Returns the resolved `LevelPolicy` for the given `RigorLevel`.
    ///
    /// For `RigorLevel::Off`, returns a no-op policy with zero retries and no validators.
    pub fn policy_for(&self, level: RigorLevel) -> LevelPolicy {
        match level {
            RigorLevel::Off => LevelPolicy {
                max_retries: 0,
                use_decision_model: false,
                escalation_threshold: None,
                consensus_samples: None,
                temperature: None,
                validators: Vec::new(),
            },
            RigorLevel::L1 => self.l1.clone(),
            RigorLevel::L2 => self.l2.clone(),
            RigorLevel::L3 => self.l3.clone(),
            RigorLevel::L4 => self.l4.clone(),
        }
    }
}

/// Loop and validator policy for a single rigor level.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LevelPolicy {
    pub max_retries: u8,
    pub use_decision_model: bool,
    pub escalation_threshold: Option<u8>,
    pub consensus_samples: Option<usize>,
    pub temperature: Option<f32>,
    #[serde(default)]
    pub validators: Vec<String>,
}

/// Configuration for all built-in deterministic validators under `[validators]`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ValidatorsConfig {
    #[serde(default)]
    pub schema: SchemaConfig,
    #[serde(default)]
    pub ast: AstConfig,
    #[serde(default)]
    pub rhai: RhaiConfig,
    #[serde(default)]
    pub command: CommandConfig,
    #[serde(default)]
    pub arch_ast: ArchAstConfig,
    #[serde(flatten, default)]
    pub custom: BTreeMap<String, CustomValidatorConfig>,
}

/// Tree-sitter architectural S-expression pattern gate under `[validators.arch_ast]`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchAstConfig {
    #[serde(default)]
    pub deny_patterns: Vec<ArchAstRuleConfig>,
}

/// A single S-expression rule evaluated by `TreeSitterGate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchAstRuleConfig {
    pub id: String,
    pub language: String,
    pub query: String,
    pub message: String,
    #[serde(default)]
    pub remediation_hint: Option<String>,
    #[serde(default)]
    pub fatal: bool,
}

/// Custom plugin validator settings under `[validators.<name>]` (e.g. Wasm plugins).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CustomValidatorConfig {
    pub wasm: Option<PathBuf>,
    #[serde(default = "default_wasm_max_fuel")]
    pub max_fuel: u64,
    #[serde(default = "default_wasm_timeout_ms")]
    pub timeout_ms: u64,
    #[serde(default)]
    pub config: serde_json::Value,
}

impl Default for CustomValidatorConfig {
    fn default() -> Self {
        Self {
            wasm: None,
            max_fuel: default_wasm_max_fuel(),
            timeout_ms: default_wasm_timeout_ms(),
            config: serde_json::Value::Null,
        }
    }
}

const fn default_wasm_max_fuel() -> u64 {
    1_000_000
}

const fn default_wasm_timeout_ms() -> u64 {
    500
}

/// JSON Schema validator settings under `[validators.schema]`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SchemaConfig {
    pub path: Option<PathBuf>,
    pub inline: Option<serde_json::Value>,
    pub strict_json: bool,
}

/// Tree-sitter AST and SQL validator settings under `[validators.ast]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AstConfig {
    pub languages: Vec<String>,
    pub sql_allow_destructive: bool,
}

impl Default for AstConfig {
    fn default() -> Self {
        Self {
            languages: vec![
                "rust".to_string(),
                "python".to_string(),
                "typescript".to_string(),
                "json".to_string(),
                "sql".to_string(),
            ],
            sql_allow_destructive: false,
        }
    }
}

/// Sandboxed Rhai business-rule validator settings under `[validators.rhai]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RhaiConfig {
    pub script: Option<String>,
    pub path: Option<PathBuf>,
    pub max_operations: u64,
    pub max_depth: usize,
}

impl Default for RhaiConfig {
    fn default() -> Self {
        Self {
            script: None,
            path: None,
            max_operations: 50_000,
            max_depth: 32,
        }
    }
}

/// Sandboxed command runner validator settings under `[validators.command]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandConfig {
    pub cmd: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    pub timeout_ms: u64,
    pub working_dir: Option<PathBuf>,
}

impl Default for CommandConfig {
    fn default() -> Self {
        Self {
            cmd: None,
            args: Vec::new(),
            timeout_ms: 5_000,
            working_dir: None,
        }
    }
}

/// Telemetry, adaptive micro-hints, and repair-trace capture settings under `[telemetry]`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TelemetryConfig {
    pub enabled: bool,
    pub db_path: PathBuf,
    pub capture_repair_pairs: bool,
    pub adaptive_hints_enabled: bool,
    pub adaptive_window_size: usize,
    pub adaptive_min_samples: usize,
    pub adaptive_fail_threshold: f64,
    pub adaptive_max_hints: usize,
}

impl Default for TelemetryConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            db_path: PathBuf::from(".rigor/telemetry.db"),
            capture_repair_pairs: true,
            adaptive_hints_enabled: true,
            adaptive_window_size: 30,
            adaptive_min_samples: 5,
            adaptive_fail_threshold: 0.40,
            adaptive_max_hints: 3,
        }
    }
}

// ---------------------------------------------------------------------------
// Partial Overlay Structs for Non-Destructive Config Merging
// ---------------------------------------------------------------------------

/// Partial TOML representation used to overlay global and project configs onto defaults.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct PartialRigorConfig {
    pub default: Option<PartialDefaultConfig>,
    pub models: Option<PartialModelsConfig>,
    pub providers: Option<BTreeMap<String, PartialProviderConfig>>,
    pub levels: Option<PartialLevelsConfig>,
    pub validators: Option<PartialValidatorsConfig>,
    pub telemetry: Option<PartialTelemetryConfig>,
    pub stages: Option<Vec<ProcessStage>>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct PartialDefaultConfig {
    pub level: Option<RigorLevel>,
    pub fail_mode: Option<FailMode>,
    pub audit_log_path: Option<PathBuf>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct PartialModelsConfig {
    pub generator: Option<String>,
    pub decision: Option<String>,
    pub escalate: Option<String>,
    pub fallback: Option<Vec<String>>,
    pub judge: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct PartialProviderConfig {
    pub base_url: Option<String>,
    #[serde(alias = "api_flavor")]
    pub flavor: Option<ProviderFlavor>,
    pub api_key_env: Option<String>,
    pub strict_json_schema: Option<bool>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct PartialLevelsConfig {
    #[serde(rename = "L1", alias = "l1")]
    pub l1: Option<PartialLevelPolicy>,
    #[serde(rename = "L2", alias = "l2")]
    pub l2: Option<PartialLevelPolicy>,
    #[serde(rename = "L3", alias = "l3")]
    pub l3: Option<PartialLevelPolicy>,
    #[serde(rename = "L4", alias = "l4")]
    pub l4: Option<PartialLevelPolicy>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct PartialLevelPolicy {
    pub max_retries: Option<u8>,
    pub use_decision_model: Option<bool>,
    pub escalation_threshold: Option<u8>,
    pub consensus_samples: Option<usize>,
    pub temperature: Option<f32>,
    pub validators: Option<Vec<String>>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct PartialValidatorsConfig {
    pub schema: Option<PartialSchemaConfig>,
    pub ast: Option<PartialAstConfig>,
    pub rhai: Option<PartialRhaiConfig>,
    pub command: Option<PartialCommandConfig>,
    pub arch_ast: Option<PartialArchAstConfig>,
    #[serde(flatten, default)]
    pub custom: BTreeMap<String, PartialCustomValidatorConfig>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct PartialArchAstConfig {
    pub deny_patterns: Option<Vec<ArchAstRuleConfig>>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct PartialCustomValidatorConfig {
    pub wasm: Option<PathBuf>,
    pub max_fuel: Option<u64>,
    pub timeout_ms: Option<u64>,
    pub config: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct PartialSchemaConfig {
    pub path: Option<PathBuf>,
    pub inline: Option<serde_json::Value>,
    pub strict_json: Option<bool>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct PartialAstConfig {
    pub languages: Option<Vec<String>>,
    pub sql_allow_destructive: Option<bool>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct PartialRhaiConfig {
    pub script: Option<String>,
    pub path: Option<PathBuf>,
    pub max_operations: Option<u64>,
    pub max_depth: Option<usize>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct PartialCommandConfig {
    pub cmd: Option<String>,
    pub args: Option<Vec<String>>,
    pub timeout_ms: Option<u64>,
    pub working_dir: Option<PathBuf>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct PartialTelemetryConfig {
    pub enabled: Option<bool>,
    pub db_path: Option<PathBuf>,
    pub capture_repair_pairs: Option<bool>,
    pub adaptive_hints_enabled: Option<bool>,
    pub adaptive_window_size: Option<usize>,
    pub adaptive_min_samples: Option<usize>,
    pub adaptive_fail_threshold: Option<f64>,
    pub adaptive_max_hints: Option<usize>,
}

macro_rules! override_opt {
    ($dst:expr, $src:expr) => {
        if let Some(val) = $src {
            $dst = val;
        }
    };
}

macro_rules! override_some {
    ($dst:expr, $src:expr) => {
        if let Some(val) = $src {
            $dst = Some(val);
        }
    };
}

impl RigorConfig {
    /// Loads and merges configuration in order:
    /// 1. Built-in defaults
    /// 2. Global config (`$XDG_CONFIG_HOME/rigor/config.toml` or `~/.config/rigor/config.toml`, if present)
    /// 3. Project config (`explicit_path` if `Some`, otherwise `./rigor.toml` if present)
    pub fn load(explicit_path: Option<&Path>) -> Result<Self, ConfigError> {
        let global = default_global_config_path();
        let (project, explicit) = match explicit_path {
            Some(path) => (Some(path.to_path_buf()), true),
            None => (Some(PathBuf::from("rigor.toml")), false),
        };
        Self::load_with_paths(global.as_deref(), project.as_deref(), explicit)
    }

    /// Loads and merges configuration from explicit global and project paths.
    ///
    /// If `explicit_project` is `true`, a missing `project_path` returns `ConfigError::Io`.
    pub fn load_with_paths(
        global_path: Option<&Path>,
        project_path: Option<&Path>,
        explicit_project: bool,
    ) -> Result<Self, ConfigError> {
        let mut config = Self::default();

        if let Some(path) = global_path.filter(|p| p.exists()) {
            let partial = read_partial_toml(path)?;
            config.apply_overlay(partial);
        }

        if let Some(path) = project_path {
            if explicit_project || path.exists() {
                let partial = read_partial_toml(path)?;
                config.apply_overlay(partial);
            }
        }

        config.validate()?;
        Ok(config)
    }

    /// Parses a TOML string as a partial config and overlays it onto `self`.
    pub fn merge_toml_str(
        &mut self,
        toml_str: &str,
        source_label: &Path,
    ) -> Result<(), ConfigError> {
        let partial: PartialRigorConfig =
            toml::from_str(toml_str).map_err(|source| ConfigError::Parse {
                path: source_label.to_path_buf(),
                source: Box::new(source),
            })?;
        self.apply_overlay(partial);
        self.validate()?;
        Ok(())
    }

    /// Applies a `PartialRigorConfig` overlay onto `self`, preserving unspecified fields.
    pub fn apply_overlay(&mut self, overlay: PartialRigorConfig) {
        if let Some(d) = overlay.default {
            override_opt!(self.default.level, d.level);
            override_opt!(self.default.fail_mode, d.fail_mode);
            override_some!(self.default.audit_log_path, d.audit_log_path);
        }

        if let Some(m) = overlay.models {
            override_opt!(self.models.generator, m.generator);
            override_opt!(self.models.decision, m.decision);
            override_opt!(self.models.escalate, m.escalate);
            override_opt!(self.models.fallback, m.fallback);
            override_some!(self.models.judge, m.judge);
        }

        if let Some(providers) = overlay.providers {
            for (name, partial) in providers {
                let entry = self.providers.entry(name).or_default();
                override_some!(entry.base_url, partial.base_url);
                override_some!(entry.flavor, partial.flavor);
                override_some!(entry.api_key_env, partial.api_key_env);
                override_some!(entry.strict_json_schema, partial.strict_json_schema);
            }
        }

        if let Some(levels) = overlay.levels {
            apply_level_overlay(&mut self.levels.l1, levels.l1);
            apply_level_overlay(&mut self.levels.l2, levels.l2);
            apply_level_overlay(&mut self.levels.l3, levels.l3);
            apply_level_overlay(&mut self.levels.l4, levels.l4);
        }

        if let Some(v) = overlay.validators {
            if let Some(s) = v.schema {
                override_some!(self.validators.schema.path, s.path);
                override_some!(self.validators.schema.inline, s.inline);
                override_opt!(self.validators.schema.strict_json, s.strict_json);
            }
            if let Some(a) = v.ast {
                override_opt!(self.validators.ast.languages, a.languages);
                override_opt!(
                    self.validators.ast.sql_allow_destructive,
                    a.sql_allow_destructive
                );
            }
            if let Some(r) = v.rhai {
                override_some!(self.validators.rhai.script, r.script);
                override_some!(self.validators.rhai.path, r.path);
                override_opt!(self.validators.rhai.max_operations, r.max_operations);
                override_opt!(self.validators.rhai.max_depth, r.max_depth);
            }
            if let Some(c) = v.command {
                override_some!(self.validators.command.cmd, c.cmd);
                override_opt!(self.validators.command.args, c.args);
                override_opt!(self.validators.command.timeout_ms, c.timeout_ms);
                override_some!(self.validators.command.working_dir, c.working_dir);
            }
            if let Some(aa) = v.arch_ast {
                override_opt!(self.validators.arch_ast.deny_patterns, aa.deny_patterns);
            }
            for (name, partial) in v.custom {
                let entry = self.validators.custom.entry(name).or_default();
                override_some!(entry.wasm, partial.wasm);
                override_opt!(entry.max_fuel, partial.max_fuel);
                override_opt!(entry.timeout_ms, partial.timeout_ms);
                override_opt!(entry.config, partial.config);
            }
        }

        if let Some(stages) = overlay.stages {
            self.stages = stages;
        }

        if let Some(t) = overlay.telemetry {
            override_opt!(self.telemetry.enabled, t.enabled);
            override_opt!(self.telemetry.db_path, t.db_path);
            override_opt!(self.telemetry.capture_repair_pairs, t.capture_repair_pairs);
            override_opt!(
                self.telemetry.adaptive_hints_enabled,
                t.adaptive_hints_enabled
            );
            override_opt!(self.telemetry.adaptive_window_size, t.adaptive_window_size);
            override_opt!(self.telemetry.adaptive_min_samples, t.adaptive_min_samples);
            override_opt!(
                self.telemetry.adaptive_fail_threshold,
                t.adaptive_fail_threshold
            );
            override_opt!(self.telemetry.adaptive_max_hints, t.adaptive_max_hints);
        }
    }

    /// Validates configuration invariants (e.g., positive timeouts and consensus sample counts).
    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.levels.l4.consensus_samples == Some(0) {
            return Err(ConfigError::Invalid {
                message: "levels.L4.consensus_samples must be at least 1".to_string(),
            });
        }
        if self.validators.command.timeout_ms == 0 {
            return Err(ConfigError::Invalid {
                message: "validators.command.timeout_ms must be greater than 0".to_string(),
            });
        }
        if self.validators.rhai.max_operations == 0 {
            return Err(ConfigError::Invalid {
                message: "validators.rhai.max_operations must be greater than 0".to_string(),
            });
        }
        if self.validators.rhai.max_depth == 0 {
            return Err(ConfigError::Invalid {
                message: "validators.rhai.max_depth must be greater than 0".to_string(),
            });
        }
        if self.telemetry.adaptive_window_size == 0 {
            return Err(ConfigError::Invalid {
                message: "telemetry.adaptive_window_size must be at least 1".to_string(),
            });
        }
        if self.telemetry.adaptive_min_samples == 0 {
            return Err(ConfigError::Invalid {
                message: "telemetry.adaptive_min_samples must be at least 1".to_string(),
            });
        }
        if !(0.0..=1.0).contains(&self.telemetry.adaptive_fail_threshold) {
            return Err(ConfigError::Invalid {
                message: "telemetry.adaptive_fail_threshold must be between 0.0 and 1.0"
                    .to_string(),
            });
        }
        Ok(())
    }
}

fn apply_level_overlay(target: &mut LevelPolicy, overlay: Option<PartialLevelPolicy>) {
    let Some(o) = overlay else {
        return;
    };
    override_opt!(target.max_retries, o.max_retries);
    override_opt!(target.use_decision_model, o.use_decision_model);
    override_some!(target.escalation_threshold, o.escalation_threshold);
    override_some!(target.consensus_samples, o.consensus_samples);
    override_some!(target.temperature, o.temperature);
    override_opt!(target.validators, o.validators);
}

fn read_partial_toml(path: &Path) -> Result<PartialRigorConfig, ConfigError> {
    let content = std::fs::read_to_string(path).map_err(|source| ConfigError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    toml::from_str(&content).map_err(|source| ConfigError::Parse {
        path: path.to_path_buf(),
        source: Box::new(source),
    })
}

fn default_global_config_path() -> Option<PathBuf> {
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(xdg).join("rigor").join("config.toml"));
    }
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(|home| {
            PathBuf::from(home)
                .join(".config")
                .join("rigor")
                .join("config.toml")
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn global_and_project_merging_preserves_unset_values() {
        let dir = TempDir::new().unwrap();
        let global_path = dir.path().join("global.toml");
        let project_path = dir.path().join("rigor.toml");

        std::fs::write(
            &global_path,
            r#"
[default]
level = "L3"
fail_mode = "open"

[models]
generator = "openai/gpt-5"
decision = "openai/gpt-5-mini"

[providers.custom]
base_url = "https://custom.example/v1"
flavor = "openai_compatible"
api_key_env = "CUSTOM_API_KEY"

[levels.L2]
max_retries = 5
"#,
        )
        .unwrap();

        std::fs::write(
            &project_path,
            r#"
[default]
level = "L1"

[models]
generator = "anthropic/claude-sonnet-4-6"

[providers.custom]
api_key_env = "PROJECT_CUSTOM_KEY"

[validators.command]
cmd = "cargo check --message-format=json"
"#,
        )
        .unwrap();

        let cfg =
            RigorConfig::load_with_paths(Some(&global_path), Some(&project_path), true).unwrap();

        // Project overrides global level & generator
        assert_eq!(cfg.default.level, RigorLevel::L1);
        assert_eq!(cfg.models.generator, "anthropic/claude-sonnet-4-6");
        // Unset in project, preserved from global
        assert_eq!(cfg.default.fail_mode, FailMode::Open);
        assert_eq!(cfg.models.decision, "openai/gpt-5-mini");
        assert_eq!(cfg.levels.l2.max_retries, 5);
        // Unset in both, preserved from defaults
        assert_eq!(cfg.levels.l2.validators, vec!["schema", "ast", "rhai"]);
        assert_eq!(cfg.levels.l4.consensus_samples, Some(3));
        assert_eq!(cfg.validators.rhai.max_operations, 50_000);
        // Provider partial merge
        let custom = cfg.providers.get("custom").unwrap();
        assert_eq!(
            custom.base_url.as_deref(),
            Some("https://custom.example/v1")
        );
        assert_eq!(custom.flavor, Some(ProviderFlavor::OpenaiCompatible));
        assert_eq!(custom.api_key_env.as_deref(), Some("PROJECT_CUSTOM_KEY"));
        // Command validator merged
        assert_eq!(
            cfg.validators.command.cmd.as_deref(),
            Some("cargo check --message-format=json")
        );
        assert_eq!(cfg.validators.command.timeout_ms, 5_000);
    }

    #[test]
    fn explicit_missing_project_config_returns_error() {
        let dir = TempDir::new().unwrap();
        let missing = dir.path().join("does-not-exist.toml");
        let err = RigorConfig::load_with_paths(None, Some(&missing), true).unwrap_err();
        assert!(matches!(err, ConfigError::Io { .. }));
    }

    #[test]
    fn non_explicit_missing_configs_return_defaults() {
        let dir = TempDir::new().unwrap();
        let missing = dir.path().join("rigor.toml");
        let cfg = RigorConfig::load_with_paths(None, Some(&missing), false).unwrap();
        assert_eq!(cfg, RigorConfig::default());
    }

    #[test]
    fn parses_design_doc_rigor_toml_and_validates_invariants() {
        let mut cfg = RigorConfig::default();
        cfg.merge_toml_str(
            r#"
[default]
level = "L2"
fail_mode = "closed"

[models]
generator = "anthropic/claude-sonnet-4-6"
decision  = "anthropic/claude-haiku-4-5"
escalate  = "anthropic/claude-opus-4-6"

[levels.L1]
max_retries = 1
use_decision_model = false
validators = ["schema"]

[levels.L2]
max_retries = 3
use_decision_model = false
validators = ["schema", "ast", "rhai"]

[levels.L3]
max_retries = 4
use_decision_model = true
escalation_threshold = 2
validators = ["schema", "ast", "rhai", "command"]

[levels.L4]
max_retries = 3
consensus_samples = 3
use_decision_model = true
validators = ["schema", "ast", "rhai", "command"]

[validators.schema]
path = "./schemas/output.schema.json"

[validators.ast]
languages = ["rust", "sql", "json"]

[validators.rhai]
script = "true"

[validators.command]
cmd = "cargo check --message-format=json"
timeout_ms = 5000
"#,
            Path::new("rigor.toml"),
        )
        .unwrap();

        assert_eq!(cfg.levels.l3.escalation_threshold, Some(2));
        assert_eq!(cfg.validators.ast.languages, vec!["rust", "sql", "json"]);

        let mut bad = RigorConfig::default();
        let err = bad
            .merge_toml_str(
                "[validators.command]\ntimeout_ms = 0",
                Path::new("bad.toml"),
            )
            .unwrap_err();
        assert!(matches!(err, ConfigError::Invalid { .. }));

        let mut bad_l4 = RigorConfig::default();
        let err = bad_l4
            .merge_toml_str("[levels.L4]\nconsensus_samples = 0", Path::new("bad.toml"))
            .unwrap_err();
        assert!(matches!(err, ConfigError::Invalid { .. }));
    }
}
