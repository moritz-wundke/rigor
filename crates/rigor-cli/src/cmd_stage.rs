use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{bail, Context, Result};
use rigor_core::{
    Artifact, ArtifactKind, ProcessStateMachine, RigorConfig, StageError, StageExecutionOutcome,
};
use rigor_validators::ValidatorRegistry;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::cli::{config_base_dir, StageArgs, StageCommands};

const STAGE_STATE_REL_PATH: &str = ".rigor/stages.json";

#[derive(Debug, Default, Serialize, Deserialize)]
struct PersistedStageState {
    verified_artifacts: BTreeMap<String, Artifact>,
}

/// Executes `rigor stage <status|run|reset>`.
pub async fn execute(args: &StageArgs, config_path: Option<&Path>) -> Result<ExitCode> {
    let cwd = std::env::current_dir().context("failed to determine current directory")?;
    let cfg = RigorConfig::load(config_path)?;
    let validator_base = config_base_dir(config_path).unwrap_or(&cwd);

    match &args.action {
        StageCommands::Status(status_args) => {
            let state = load_stage_state(&cwd);
            let rows: Vec<serde_json::Value> = cfg
                .stages
                .iter()
                .map(|stage| {
                    let verified = state.verified_artifacts.get(&stage.name);
                    let missing: Vec<&String> = stage
                        .required_prior_stages
                        .iter()
                        .filter(|p| !state.verified_artifacts.contains_key(*p))
                        .collect();
                    let status = if verified.is_some() {
                        "verified"
                    } else if !missing.is_empty() {
                        "blocked"
                    } else {
                        "ready"
                    };
                    json!({
                        "name": stage.name,
                        "status": status,
                        "gate_ids": stage.gate_ids,
                        "required_prior_stages": stage.required_prior_stages,
                        "missing_prior_stages": missing,
                        "verified_artifact_id": verified.map(|a| &a.id),
                        "description": stage.description,
                    })
                })
                .collect();

            if status_args.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({ "stages": rows }))?
                );
            } else if cfg.stages.is_empty() {
                println!("No [[stages]] configured in rigor.toml.");
            } else {
                println!("{:<22} {:<10} GATES / PREREQUISITES", "Stage", "Status");
                println!("{}", "-".repeat(66));
                for row in &rows {
                    let name = row["name"].as_str().unwrap_or("");
                    let status = row["status"].as_str().unwrap_or("");
                    let gates = row["gate_ids"]
                        .as_array()
                        .map(|a| {
                            a.iter()
                                .filter_map(|v| v.as_str())
                                .collect::<Vec<_>>()
                                .join(", ")
                        })
                        .unwrap_or_default();
                    let extra = if let Some(art_id) = row["verified_artifact_id"].as_str() {
                        format!("gates=[{gates}] artifact={art_id}")
                    } else if let Some(missing) = row["missing_prior_stages"]
                        .as_array()
                        .filter(|m| !m.is_empty())
                    {
                        let list = missing
                            .iter()
                            .filter_map(|v| v.as_str())
                            .collect::<Vec<_>>()
                            .join(", ");
                        format!("gates=[{gates}] waiting_on=[{list}]")
                    } else {
                        format!("gates=[{gates}]")
                    };
                    println!("{name:<22} {status:<10} {extra}");
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        StageCommands::Reset => {
            let path = cwd.join(STAGE_STATE_REL_PATH);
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

            let registry = ValidatorRegistry::from_config_with_base(&cfg, Some(validator_base))?;
            match run_stage_in_workspace(
                &cfg,
                &registry,
                &cwd,
                &run_args.stage,
                artifact_id,
                content,
                file_path,
                run_args.lang.as_deref(),
            )
            .await
            {
                Ok(outcome) => {
                    if run_args.json {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&json!({
                                "passed": true,
                                "stage": outcome.stage,
                                "artifact_id": outcome.verified_artifact.id,
                                "verified_upstream": outcome.verified_upstream.keys().collect::<Vec<_>>(),
                            }))?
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
                        let out = match &err {
                            StageError::StageVerificationFailed { stage, diagnostics } => json!({
                                "passed": false,
                                "stage": stage,
                                "error": err.to_string(),
                                "diagnostics": diagnostics,
                            }),
                            _ => json!({
                                "passed": false,
                                "stage": run_args.stage,
                                "error": err.to_string(),
                                "diagnostics": [],
                            }),
                        };
                        println!("{}", serde_json::to_string_pretty(&out)?);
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
#[allow(clippy::too_many_arguments)]
pub async fn run_stage_in_workspace(
    cfg: &RigorConfig,
    registry: &ValidatorRegistry,
    workspace_root: &Path,
    stage_name: &str,
    artifact_id: String,
    content: String,
    file_path: Option<PathBuf>,
    lang_hint: Option<&str>,
) -> std::result::Result<StageExecutionOutcome, StageError> {
    let gates = registry
        .build_gates_for_stages(&cfg.stages, Some(workspace_root.to_path_buf()))
        .map_err(|err| StageError::MissingGate {
            stage: stage_name.to_string(),
            gate_id: err.to_string(),
        })?;

    let persisted = load_stage_state(workspace_root);
    let mut machine = ProcessStateMachine::new(cfg.stages.clone(), gates)
        .with_verified_artifacts(persisted.verified_artifacts);

    let kind = infer_artifact_kind(lang_hint, file_path.as_deref());
    let mut artifact = Artifact::new(artifact_id, kind, content);
    artifact.file_path = file_path;

    let outcome = machine.execute_stage(stage_name, artifact).await?;
    let next_state = PersistedStageState {
        verified_artifacts: machine.verified_artifacts().clone(),
    };
    let _ = save_stage_state(workspace_root, &next_state);
    Ok(outcome)
}

fn infer_artifact_kind(lang_hint: Option<&str>, file_path: Option<&Path>) -> ArtifactKind {
    let raw = lang_hint.map(str::to_ascii_lowercase).or_else(|| {
        file_path
            .and_then(Path::extension)
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
    });

    match raw.as_deref() {
        Some("json") => ArtifactKind::StructuredJson,
        Some("sql") => ArtifactKind::Sql,
        Some("md") | Some("markdown") => ArtifactKind::Markdown,
        Some("rs") | Some("rust") => ArtifactKind::SourceCode {
            language: "rust".to_string(),
        },
        Some("py") | Some("python") => ArtifactKind::SourceCode {
            language: "python".to_string(),
        },
        Some("ts") | Some("tsx") | Some("typescript") => ArtifactKind::SourceCode {
            language: "typescript".to_string(),
        },
        Some("cs") | Some("csharp") | Some("c_sharp") => ArtifactKind::SourceCode {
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
