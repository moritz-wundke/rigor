use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::types::{ValidationContext, ValidationIssue};

/// Domain-agnostic artifact classification evaluated by a [`Gate`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArtifactKind {
    StructuredJson,
    SourceCode { language: String },
    Sql,
    Markdown,
    ProjectManifest,
    Custom(String),
}

/// An artifact flowing through a multi-stage verification process.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Artifact {
    pub id: String,
    pub kind: ArtifactKind,
    pub content: String,
    #[serde(default)]
    pub file_path: Option<PathBuf>,
    #[serde(default)]
    pub metadata: BTreeMap<String, String>,
}

impl Artifact {
    /// Creates a new [`Artifact`].
    pub fn new(id: impl Into<String>, kind: ArtifactKind, content: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            kind,
            content: content.into(),
            file_path: None,
            metadata: BTreeMap::new(),
        }
    }

    /// Converts a legacy [`ValidationContext`] into an [`Artifact`].
    pub fn from_validation_context(id: impl Into<String>, ctx: &ValidationContext) -> Self {
        let kind = match ctx
            .language
            .as_deref()
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("sql") => ArtifactKind::Sql,
            Some("json") => ArtifactKind::StructuredJson,
            Some(lang) => ArtifactKind::SourceCode {
                language: lang.to_string(),
            },
            None => ArtifactKind::Custom("generic".to_string()),
        };
        Self {
            id: id.into(),
            kind,
            content: ctx.candidate.clone(),
            file_path: ctx.file_path.clone(),
            metadata: BTreeMap::new(),
        }
    }
}

/// Severity level for a kernel [`Diagnostic`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DiagnosticSeverity {
    Info,
    Warning,
    Error,
    Fatal,
}

/// Structured finding emitted by a [`Gate`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diagnostic {
    pub validator: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remediation_hint: Option<String>,
    pub severity: DiagnosticSeverity,
}

impl Diagnostic {
    /// Converts a [`ValidationIssue`] into a kernel [`Diagnostic`].
    pub fn from_issue(issue: &ValidationIssue) -> Self {
        Self {
            validator: issue.validator.clone(),
            rule_id: issue.rule_id.clone(),
            path: issue.path.clone(),
            message: issue.message.clone(),
            remediation_hint: issue.remediation_hint.clone(),
            severity: if issue.fatal {
                DiagnosticSeverity::Fatal
            } else {
                DiagnosticSeverity::Error
            },
        }
    }

    /// Converts this [`Diagnostic`] into a [`ValidationIssue`].
    pub fn into_issue(self) -> ValidationIssue {
        ValidationIssue {
            validator: self.validator,
            rule_id: self.rule_id,
            path: self.path,
            message: self.message,
            remediation_hint: self.remediation_hint,
            fatal: self.severity == DiagnosticSeverity::Fatal,
        }
    }
}

/// Result returned by a deterministic [`Gate`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Verdict {
    Pass {
        #[serde(default)]
        artifacts: Vec<Artifact>,
    },
    Fail {
        diagnostics: Vec<Diagnostic>,
    },
}

impl Verdict {
    /// Returns `true` when the gate passed.
    pub fn is_pass(&self) -> bool {
        matches!(self, Self::Pass { .. })
    }
}

/// Domain-agnostic deterministic verification gate for multi-stage choreography.
#[async_trait]
pub trait Gate: Send + Sync {
    /// Unique identifier matching `ProcessStage::gate_ids`.
    fn id(&self) -> &str;

    /// Evaluates `artifact` and returns a structured [`Verdict`].
    async fn evaluate(&self, artifact: &Artifact) -> Verdict;
}

/// Single declared choreography stage (`[[stages]]` in `rigor.toml`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessStage {
    pub name: String,
    #[serde(default)]
    pub gate_ids: Vec<String>,
    #[serde(default)]
    pub required_prior_stages: Vec<String>,
    #[serde(default)]
    pub description: Option<String>,
}

/// Errors returned by [`ProcessStateMachine::execute_stage`].
#[derive(Debug, Error, PartialEq, Eq)]
pub enum StageError {
    #[error("unknown process stage `{0}`")]
    UnknownStage(String),

    #[error("stage `{stage}` blocked: prerequisite stage(s) not yet verified: {missing_prior:?}")]
    PrerequisiteStageIncomplete {
        stage: String,
        missing_prior: Vec<String>,
    },

    #[error("stage `{stage}` referenced unregistered gate `{gate_id}`")]
    MissingGate { stage: String, gate_id: String },

    #[error("stage `{stage}` failed verification with {} diagnostic(s)", diagnostics.len())]
    StageVerificationFailed {
        stage: String,
        diagnostics: Vec<Diagnostic>,
    },
}

/// Outcome returned when a [`ProcessStage`] completes and locks its verified artifact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageExecutionOutcome {
    pub stage: String,
    pub verified_artifact: Artifact,
    pub verified_upstream: BTreeMap<String, Artifact>,
}

/// Multi-stage deterministic choreography state machine enforcing stage prerequisites
/// and passing verified upstream artifacts forward.
pub struct ProcessStateMachine {
    stages: BTreeMap<String, ProcessStage>,
    gates: BTreeMap<String, Arc<dyn Gate>>,
    verified_artifacts: BTreeMap<String, Artifact>,
}

impl ProcessStateMachine {
    /// Constructs a new [`ProcessStateMachine`] from declared stages and gate implementations.
    pub fn new(stages: Vec<ProcessStage>, gates: Vec<Arc<dyn Gate>>) -> Self {
        let stage_map = stages.into_iter().map(|s| (s.name.clone(), s)).collect();
        let gate_map = gates.into_iter().map(|g| (g.id().to_string(), g)).collect();
        Self {
            stages: stage_map,
            gates: gate_map,
            verified_artifacts: BTreeMap::new(),
        }
    }

    /// Seeds the state machine with previously persisted verified stage artifacts.
    pub fn with_verified_artifacts(mut self, verified: BTreeMap<String, Artifact>) -> Self {
        self.verified_artifacts = verified;
        self
    }

    /// Returns all currently verified upstream stage artifacts.
    pub fn verified_artifacts(&self) -> &BTreeMap<String, Artifact> {
        &self.verified_artifacts
    }

    /// Attempts to execute `stage_name` against `artifact`, enforcing `required_prior_stages`
    /// before running gates.
    pub async fn execute_stage(
        &mut self,
        stage_name: &str,
        mut artifact: Artifact,
    ) -> Result<StageExecutionOutcome, StageError> {
        let stage = self
            .stages
            .get(stage_name)
            .ok_or_else(|| StageError::UnknownStage(stage_name.to_string()))?
            .clone();

        let missing_prior: Vec<String> = stage
            .required_prior_stages
            .iter()
            .filter(|req| !self.verified_artifacts.contains_key(*req))
            .cloned()
            .collect();
        if !missing_prior.is_empty() {
            return Err(StageError::PrerequisiteStageIncomplete {
                stage: stage.name,
                missing_prior,
            });
        }

        let mut verified_upstream = BTreeMap::new();
        for prior in &stage.required_prior_stages {
            if let Some(up) = self.verified_artifacts.get(prior) {
                artifact
                    .metadata
                    .insert(format!("verified_upstream:{prior}"), up.id.clone());
                verified_upstream.insert(prior.clone(), up.clone());
            }
        }

        let mut all_diagnostics = Vec::new();
        let mut current_artifact = artifact;
        for gate_id in &stage.gate_ids {
            let gate = self
                .gates
                .get(gate_id)
                .ok_or_else(|| StageError::MissingGate {
                    stage: stage.name.clone(),
                    gate_id: gate_id.clone(),
                })?;

            match gate.evaluate(&current_artifact).await {
                Verdict::Pass { mut artifacts } => {
                    if let Some(updated) = artifacts.pop() {
                        current_artifact = updated;
                    }
                }
                Verdict::Fail { mut diagnostics } => {
                    all_diagnostics.append(&mut diagnostics);
                }
            }
        }

        let has_blocking = all_diagnostics
            .iter()
            .any(|d| d.severity >= DiagnosticSeverity::Error);
        if has_blocking {
            return Err(StageError::StageVerificationFailed {
                stage: stage.name,
                diagnostics: all_diagnostics,
            });
        }

        self.verified_artifacts
            .insert(stage.name.clone(), current_artifact.clone());

        Ok(StageExecutionOutcome {
            stage: stage.name,
            verified_artifact: current_artifact,
            verified_upstream,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct NonEmptyGate;

    #[async_trait]
    impl Gate for NonEmptyGate {
        fn id(&self) -> &str {
            "non_empty"
        }

        async fn evaluate(&self, artifact: &Artifact) -> Verdict {
            if artifact.content.trim().is_empty() {
                Verdict::Fail {
                    diagnostics: vec![Diagnostic {
                        validator: "non_empty".to_string(),
                        rule_id: Some("CORE001".to_string()),
                        path: None,
                        message: "artifact content cannot be empty".to_string(),
                        remediation_hint: Some("Provide non-empty content".to_string()),
                        severity: DiagnosticSeverity::Error,
                    }],
                }
            } else {
                Verdict::Pass {
                    artifacts: vec![artifact.clone()],
                }
            }
        }
    }

    #[tokio::test]
    async fn process_state_machine_enforces_prerequisites_and_forwards_verified_upstream() {
        let stages = vec![
            ProcessStage {
                name: "stage_1_spec".to_string(),
                gate_ids: vec!["non_empty".to_string()],
                required_prior_stages: Vec::new(),
                description: Some("Draft specification".to_string()),
            },
            ProcessStage {
                name: "stage_2_impl".to_string(),
                gate_ids: vec!["non_empty".to_string()],
                required_prior_stages: vec!["stage_1_spec".to_string()],
                description: Some("Implement specification".to_string()),
            },
        ];

        let mut machine = ProcessStateMachine::new(stages, vec![Arc::new(NonEmptyGate)]);

        // Attempting stage 2 before stage 1 fails with PrerequisiteStageIncomplete
        let impl_art = Artifact::new(
            "impl-1",
            ArtifactKind::SourceCode {
                language: "rust".into(),
            },
            "fn main() {}",
        );
        let err = machine
            .execute_stage("stage_2_impl", impl_art.clone())
            .await
            .unwrap_err();
        assert_eq!(
            err,
            StageError::PrerequisiteStageIncomplete {
                stage: "stage_2_impl".to_string(),
                missing_prior: vec!["stage_1_spec".to_string()],
            }
        );

        // Failing stage 1 does NOT unlock stage 2
        let empty_spec = Artifact::new("spec-0", ArtifactKind::Markdown, "   ");
        let fail_err = machine
            .execute_stage("stage_1_spec", empty_spec)
            .await
            .unwrap_err();
        assert!(matches!(
            fail_err,
            StageError::StageVerificationFailed { .. }
        ));

        // Passing stage 1 unlocks stage 2 and forwards `verified_upstream`
        let valid_spec = Artifact::new("spec-1", ArtifactKind::Markdown, "# API Spec");
        machine
            .execute_stage("stage_1_spec", valid_spec)
            .await
            .unwrap();

        let stage2_out = machine
            .execute_stage("stage_2_impl", impl_art)
            .await
            .unwrap();
        assert!(stage2_out.verified_upstream.contains_key("stage_1_spec"));
        assert_eq!(
            stage2_out
                .verified_artifact
                .metadata
                .get("verified_upstream:stage_1_spec")
                .map(String::as_str),
            Some("spec-1")
        );
    }
}
