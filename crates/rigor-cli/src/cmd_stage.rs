use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{bail, Context, Result};
use rigor_core::{
    Artifact, ArtifactKind, ProcessStage, ProcessStateMachine, RigorConfig, StageError,
    StageExecutionOutcome,
};
use rigor_validators::ValidatorRegistry;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::cli::{config_base_dir, StageArgs, StageCommands};

const STAGE_STATE_REL_PATH: &str = ".rigor/stages.json";

#[derive(Debug, Default, Serialize, Deserialize)]
struct PersistedStageState {
    verified_artifacts: BTreeMap<String, Artifact>,
}

#[derive(Debug, Serialize)]
struct StageStatusRow<'a> {
    name: &'a str,
    status: &'static str,
    gate_ids: &'a [String],
    required_prior_stages: &'a [String],
    missing_prior_stages: Vec<&'a str>,
    verified_artifact_id: Option<&'a str>,
    description: Option<&'a str>,
}

/// Input payload for executing a single choreography stage against a workspace.
#[derive(Debug, Clone)]
pub struct StageRunRequest {
    pub stage: String,
    pub artifact_id: String,
    pub content: String,
    pub file_path: Option<PathBuf>,
    pub lang_hint: Option<String>,
}

/// Executes `rigor stage <status|run|reset>`.
pub async fn execute(args: &StageArgs, config_path: Option<&Path>) -> Result<ExitCode> {
    let cwd = std::env::current_dir().context("failed to determine current directory")?;
    let cfg = RigorConfig::load(config_path)?;
    let workspace_root = config_base_dir(config_path).unwrap_or(&cwd);

    match &args.action {
        StageCommands::Status(status_args) => {
            let state = load_stage_state(workspace_root);
            let rows: Vec<StageStatusRow<'_>> = cfg
                .stages
                .iter()
                .map(|stage| {
                    let verified = state.verified_artifacts.get(&stage.name);
                    let missing: Vec<&str> = stage
                        .required_prior_stages
                        .iter()
                        .filter(|p| !state.verified_artifacts.contains_key(*p))
                        .map(String::as_str)
                        .collect();
                    let status = if !missing.is_empty() {
                        "blocked"
                    } else if verified.is_some() {
                        "verified"
                    } else {
                        "ready"
                    };
                    StageStatusRow {
                        name: &stage.name,
                        status,
                        gate_ids: &stage.gate_ids,
                        required_prior_stages: &stage.required_prior_stages,
                        missing_prior_stages: missing,
                        verified_artifact_id: if status == "verified" {
                            verified.map(|a| a.id.as_str())
                        } else {
                            None
                        },
                        description: stage.description.as_deref(),
                    }
                })
                .collect();

            if status_args.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({ "stages": rows }))?
                );
            } else if rows.is_empty() {
                println!("No [[stages]] configured in rigor.toml.");
            } else {
                println!("{:<22} {:<10} GATES / PREREQUISITES", "Stage", "Status");
                println!("{}", "-".repeat(66));
                for row in &rows {
                    let gates = row.gate_ids.join(", ");
                    let extra = if let Some(art_id) = row.verified_artifact_id {
                        format!("gates=[{gates}] artifact={art_id}")
                    } else if !row.missing_prior_stages.is_empty() {
                        let list = row.missing_prior_stages.join(", ");
                        format!("gates=[{gates}] waiting_on=[{list}]")
                    } else {
                        format!("gates=[{gates}]")
                    };
                    println!("{:<22} {:<10} {extra}", row.name, row.status);
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        StageCommands::Reset => {
            let path = workspace_root.join(STAGE_STATE_REL_PATH);
            if path.exists() {
                fs::remove_file(&path)
                    .with_context(|| format!("failed to remove `{}`", path.display()))?;
                eprintln!(
                    "[RIGOR] Cleared stage choreography state (`{}`)",
                    path.display()
                );
            } else {
                eprintln!("[RIGOR] No stage choreography state to reset.");
            }
            Ok(ExitCode::SUCCESS)
        }
        StageCommands::Run(run_args) => {
            let (content, file_path) = if let Some(ref f) = run_args.file {
                let text = fs::read_to_string(f)
                    .with_context(|| format!("failed to read `{}`", f.display()))?;
                (text, Some(f.clone()))
            } else if run_args.stdin {
                let mut buf = String::new();
                std::io::stdin()
                    .read_to_string(&mut buf)
                    .context("failed to read stage artifact from stdin")?;
                (buf, None)
            } else {
                bail!("specify either `--file <PATH>` or `--stdin` for `rigor stage run`")
            };

            let artifact_id = run_args.id.clone().unwrap_or_else(|| {
                file_path
                    .as_ref()
                    .and_then(|p| p.file_name())
                    .and_then(|n| n.to_str())
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("{}-artifact", run_args.stage))
            });

            let registry = ValidatorRegistry::from_config_with_base(&cfg, Some(workspace_root))?;
            let req = StageRunRequest {
                stage: run_args.stage.clone(),
                artifact_id,
                content,
                file_path,
                lang_hint: run_args.lang.clone(),
            };

            match run_stage_in_workspace(&cfg, &registry, workspace_root, req).await? {
                Ok(outcome) => {
                    if run_args.json {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&stage_outcome_json(&outcome))?
                        );
                    } else {
                        eprintln!(
                            "[RIGOR STAGE] ✓ Stage `{}` verified (artifact: `{}`)",
                            outcome.stage, outcome.verified_artifact.id
                        );
                    }
                    Ok(ExitCode::SUCCESS)
                }
                Err(err) => {
                    if run_args.json {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&stage_error_json(&run_args.stage, &err))?
                        );
                    } else {
                        eprintln!("[RIGOR STAGE] ✗ {err}");
                        if let StageError::StageVerificationFailed { diagnostics, .. } = &err {
                            for diag in diagnostics {
                                match &diag.path {
                                    Some(p) => {
                                        eprintln!("  - [{}] {p}: {}", diag.validator, diag.message)
                                    }
                                    None => eprintln!("  - [{}]: {}", diag.validator, diag.message),
                                }
                            }
                        }
                    }
                    Ok(ExitCode::from(1))
                }
            }
        }
    }
}

/// Shared choreography runner used by both `rigor stage run` and MCP `verify_stage`.
///
/// Outer `Result` carries infrastructure errors (validator initialization or state persistence).
/// Inner `Result` carries deterministic choreography outcomes or `StageError` failures.
pub async fn run_stage_in_workspace(
    cfg: &RigorConfig,
    registry: &ValidatorRegistry,
    workspace_root: &Path,
    req: StageRunRequest,
) -> Result<std::result::Result<StageExecutionOutcome, StageError>> {
    let target_stages: Vec<ProcessStage> = cfg
        .stages
        .iter()
        .filter(|s| s.name == req.stage)
        .cloned()
        .collect();
    let gates = registry
        .build_gates_for_stages(&target_stages, Some(workspace_root.to_path_buf()))
        .with_context(|| format!("failed to initialize gates for stage `{}`", req.stage))?;

    let persisted = load_stage_state(workspace_root);
    let mut machine = ProcessStateMachine::new(cfg.stages.clone(), gates)
        .with_verified_artifacts(persisted.verified_artifacts);

    let kind = infer_artifact_kind(req.lang_hint.as_deref(), req.file_path.as_deref());
    let mut artifact = Artifact::new(req.artifact_id, kind, req.content);
    artifact.file_path = req.file_path;

    let result = machine.execute_stage(&req.stage, artifact).await;
    let mut next_verified = machine.verified_artifacts().clone();

    match &result {
        Ok(_) => {
            invalidate_downstream_stages(&cfg.stages, &req.stage, &mut next_verified);
            save_stage_state(
                workspace_root,
                &PersistedStageState {
                    verified_artifacts: next_verified,
                },
            )?;
        }
        Err(StageError::StageVerificationFailed { .. }) => {
            let removed_self = next_verified.remove(&req.stage).is_some();
            let removed_downstream =
                invalidate_downstream_stages(&cfg.stages, &req.stage, &mut next_verified);
            if removed_self || removed_downstream {
                save_stage_state(
                    workspace_root,
                    &PersistedStageState {
                        verified_artifacts: next_verified,
                    },
                )?;
            }
        }
        Err(_) => {}
    }

    Ok(result)
}

/// Shared JSON representation for a verified stage outcome (used by CLI `--json` and MCP).
pub fn stage_outcome_json(outcome: &StageExecutionOutcome) -> Value {
    json!({
        "passed": true,
        "stage": outcome.stage,
        "artifact_id": outcome.verified_artifact.id,
        "verified_upstream": outcome.verified_upstream.keys().collect::<Vec<_>>(),
    })
}

/// Shared JSON representation for a stage failure (used by CLI `--json` and MCP).
pub fn stage_error_json(requested_stage: &str, err: &StageError) -> Value {
    match err {
        StageError::StageVerificationFailed { stage, diagnostics } => json!({
            "passed": false,
            "stage": stage,
            "error": err.to_string(),
            "diagnostics": diagnostics,
        }),
        _ => json!({
            "passed": false,
            "stage": requested_stage,
            "error": err.to_string(),
            "diagnostics": [],
        }),
    }
}

/// Transitively removes all stages that depend on `changed_stage` via `required_prior_stages`.
fn invalidate_downstream_stages(
    stages: &[ProcessStage],
    changed_stage: &str,
    verified: &mut BTreeMap<String, Artifact>,
) -> bool {
    let mut invalidated = BTreeSet::new();
    let mut frontier = vec![changed_stage.to_string()];

    while let Some(current) = frontier.pop() {
        for stage in stages {
            if stage.required_prior_stages.iter().any(|p| p == &current)
                && invalidated.insert(stage.name.clone())
            {
                frontier.push(stage.name.clone());
            }
        }
    }

    let mut removed_any = false;
    for stage_name in invalidated {
        if verified.remove(&stage_name).is_some() {
            removed_any = true;
        }
    }
    removed_any
}

fn infer_artifact_kind(lang_hint: Option<&str>, file_path: Option<&Path>) -> ArtifactKind {
    if let Some(hint) = lang_hint.map(str::to_ascii_lowercase) {
        return match hint.as_str() {
            "json" => ArtifactKind::StructuredJson,
            "sql" => ArtifactKind::Sql,
            "md" | "markdown" => ArtifactKind::Markdown,
            "rs" | "rust" => ArtifactKind::SourceCode {
                language: "rust".to_string(),
            },
            "py" | "python" => ArtifactKind::SourceCode {
                language: "python".to_string(),
            },
            "ts" | "tsx" | "typescript" => ArtifactKind::SourceCode {
                language: "typescript".to_string(),
            },
            "cs" | "csharp" | "c_sharp" => ArtifactKind::SourceCode {
                language: "c_sharp".to_string(),
            },
            "asmdef" | "toml" => ArtifactKind::ProjectManifest,
            other => ArtifactKind::SourceCode {
                language: other.to_string(),
            },
        };
    }

    let ext = file_path
        .and_then(Path::extension)
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);

    match ext.as_deref() {
        Some("json") => ArtifactKind::StructuredJson,
        Some("sql") => ArtifactKind::Sql,
        Some("md") | Some("markdown") => ArtifactKind::Markdown,
        Some("rs") => ArtifactKind::SourceCode {
            language: "rust".to_string(),
        },
        Some("py") => ArtifactKind::SourceCode {
            language: "python".to_string(),
        },
        Some("ts") | Some("tsx") => ArtifactKind::SourceCode {
            language: "typescript".to_string(),
        },
        Some("cs") => ArtifactKind::SourceCode {
            language: "c_sharp".to_string(),
        },
        Some("asmdef") | Some("toml") => ArtifactKind::ProjectManifest,
        Some(other) => ArtifactKind::Custom(other.to_string()),
        None => ArtifactKind::Custom("generic".to_string()),
    }
}

fn load_stage_state(workspace_root: &Path) -> PersistedStageState {
    let path = workspace_root.join(STAGE_STATE_REL_PATH);
    fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn save_stage_state(workspace_root: &Path, state: &PersistedStageState) -> Result<()> {
    let path = workspace_root.join(STAGE_STATE_REL_PATH);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let rendered = serde_json::to_string_pretty(state)?;
    fs::write(path, rendered)?;
    Ok(())
}
