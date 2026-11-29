use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use anyhow::{bail, Context, Result};
use async_trait::async_trait;
use clap::{Parser, ValueEnum};
use rigor_core::{
    resolve_effective_policy_with_overrides, ChatMessage, CredentialMap, DecideRequest,
    ExecutionEngine, ExecutionRequest, GenerateRequest, GenerateResponse, LlmProvider,
    ProviderError, RigorConfig, RigorLevel, Role, RouterAction, TokenUsage, ValidationContext,
    ValidatorRunner,
};
use rigor_providers::MultiProviderRouter;
use rigor_validators::ValidatorRegistry;
use serde::{Deserialize, Serialize};
use tokio::sync::Semaphore;

#[derive(Debug, Parser)]
#[command(
    name = "rigor-bench",
    about = "Reproducible PITL accuracy, latency, and cost benchmark"
)]
struct Cli {
    /// Path to a JSONL dataset file or directory containing datasets
    #[arg(long, default_value = "rigor-bench/datasets")]
    dataset: PathBuf,

    /// Benchmark arm(s) to run (defaults to all arms when omitted)
    #[arg(long, value_enum)]
    arm: Vec<BenchArm>,

    /// Maximum concurrent tasks
    #[arg(long, default_value_t = 4)]
    concurrency: usize,

    /// Run deterministically offline without live API keys
    #[arg(long)]
    mock: bool,

    /// Optional JSON output file path (prints to stdout when omitted)
    #[arg(short, long)]
    out: Option<PathBuf>,

    /// Path to rigor-bench configs directory
    #[arg(long, default_value = "rigor-bench/configs")]
    configs_dir: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum BenchArm {
    FrontierRaw,
    CheapRaw,
    NaiveRetry,
    RigorL3,
}

impl BenchArm {
    fn as_str(self) -> &'static str {
        match self {
            Self::FrontierRaw => "frontier-raw",
            Self::CheapRaw => "cheap-raw",
            Self::NaiveRetry => "naive-retry",
            Self::RigorL3 => "rigor-l3",
        }
    }

    fn all() -> Vec<Self> {
        vec![
            Self::FrontierRaw,
            Self::CheapRaw,
            Self::NaiveRetry,
            Self::RigorL3,
        ]
    }
}

#[derive(Debug, Clone, Deserialize)]
struct BenchTask {
    id: String,
    track: String,
    prompt: String,
    #[serde(default)]
    lang: Option<String>,
    #[serde(default)]
    schema: Option<serde_json::Value>,
    #[serde(default)]
    rhai_script: Option<String>,
    mock_cheap_fail: String,
    mock_valid: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchResult {
    pub task_id: String,
    pub track: String,
    pub arm: String,
    pub passed_oracle: bool,
    pub attempts: u8,
    pub escalated_to_frontier: bool,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub estimated_cost_usd: f64,
    pub total_latency_ms: u64,
    pub rigor_overhead_us: u64,
    pub failure_reasons: Vec<String>,
}

struct MockBenchLlm {
    arm: BenchArm,
    task: BenchTask,
}

#[async_trait]
impl LlmProvider for MockBenchLlm {
    async fn generate(&self, req: GenerateRequest) -> Result<GenerateResponse, ProviderError> {
        let is_repair_turn = req.messages.len() > 1 || req.model.contains("opus");
        let content = match self.arm {
            BenchArm::FrontierRaw => {
                // Frontier raw passes most tasks on attempt 0, misses strict SQL edge on `sql_02`.
                if self.task.id == "sql_02" {
                    self.task.mock_cheap_fail.clone()
                } else {
                    self.task.mock_valid.clone()
                }
            }
            BenchArm::CheapRaw => self.task.mock_cheap_fail.clone(),
            BenchArm::NaiveRetry => {
                // Naive retry only gets schema syntax hint on L1, still misses AST/SQL/Rhai invariants.
                if is_repair_turn
                    && self.task.track == "nested_schema"
                    && self.task.id == "schema_01"
                {
                    self.task.mock_valid.clone()
                } else {
                    self.task.mock_cheap_fail.clone()
                }
            }
            BenchArm::RigorL3 => {
                if is_repair_turn {
                    self.task.mock_valid.clone()
                } else {
                    self.task.mock_cheap_fail.clone()
                }
            }
        };

        let (in_tok, out_tok) = if req.model.contains("opus") || self.arm == BenchArm::FrontierRaw {
            (450, 180)
        } else {
            (450, 120)
        };

        Ok(GenerateResponse {
            content,
            model_used: req.model,
            usage: Some(TokenUsage {
                input_tokens: in_tok,
                output_tokens: out_tok,
                total_tokens: in_tok + out_tok,
            }),
        })
    }

    async fn decide(&self, req: DecideRequest) -> Result<RouterAction, ProviderError> {
        if req.attempt >= 1 && req.can_escalate {
            Ok(RouterAction::EscalateModel {
                reason: "Repeated validation failure".to_string(),
                repair_hint: "Fix remaining invariant diagnostics strictly".to_string(),
            })
        } else {
            Ok(RouterAction::RetrySameModel {
                repair_hint: "Repair listed validation diagnostics".to_string(),
            })
        }
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let arms = if cli.arm.is_empty() {
        BenchArm::all()
    } else {
        cli.arm
    };

    let results = run_benchmark(
        &cli.dataset,
        &cli.configs_dir,
        &arms,
        cli.concurrency,
        cli.mock,
    )
    .await?;
    let json = serde_json::to_string_pretty(&results)?;

    if let Some(out_path) = cli.out {
        if let Some(parent) = out_path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent)?;
        }
        fs::write(&out_path, format!("{json}\n"))?;
        eprintln!(
            "[RIGOR-BENCH] Wrote {} benchmark result(s) to `{}`",
            results.len(),
            out_path.display()
        );
    } else {
        println!("{json}");
    }

    Ok(())
}

async fn run_benchmark(
    dataset_path: &Path,
    configs_dir: &Path,
    arms: &[BenchArm],
    concurrency: usize,
    mock: bool,
) -> Result<Vec<BenchResult>> {
    let tasks = load_tasks(dataset_path)?;
    if tasks.is_empty() {
        bail!(
            "no benchmark tasks loaded from `{}`",
            dataset_path.display()
        );
    }

    let sem = Arc::new(Semaphore::new(concurrency.max(1)));
    let mut handles = Vec::new();

    for &arm in arms {
        let base_cfg = load_arm_config(configs_dir, arm)?;
        for task in &tasks {
            let sem = Arc::clone(&sem);
            let cfg = base_cfg.clone();
            let task = task.clone();
            handles.push(tokio::spawn(async move {
                let _permit = sem.acquire_owned().await?;
                execute_single_task(cfg, arm, task, mock).await
            }));
        }
    }

    let mut results = Vec::with_capacity(handles.len());
    for h in handles {
        results.push(h.await??);
    }
    Ok(results)
}

async fn execute_single_task(
    mut cfg: RigorConfig,
    arm: BenchArm,
    task: BenchTask,
    mock: bool,
) -> Result<BenchResult> {
    cfg.validators.schema.inline = task.schema.clone();
    if let Some(script) = &task.rhai_script {
        cfg.validators.rhai.script = Some(script.clone());
    }
    if task.schema.is_none() {
        cfg.validators.schema.strict_json = false;
    }

    let oracle_validators = build_oracle_validators(&task, &cfg)?;
    let (active_level, active_validators_list) = match arm {
        BenchArm::FrontierRaw | BenchArm::CheapRaw => (RigorLevel::Off, Vec::new()),
        BenchArm::NaiveRetry => (RigorLevel::L1, vec!["schema".to_string()]),
        BenchArm::RigorL3 => {
            let mut list = vec!["ast".to_string()];
            if task.schema.is_some() {
                list.push("schema".to_string());
            }
            if task.rhai_script.is_some() {
                list.push("rhai".to_string());
            }
            if task.lang.as_deref() == Some("sql") {
                list.push("sql".to_string());
            }
            (RigorLevel::L3, list)
        }
    };

    cfg.levels.l1.validators = active_validators_list.clone();
    cfg.levels.l3.validators = active_validators_list;

    let policy = resolve_effective_policy_with_overrides(
        &cfg,
        Some(active_level),
        None,
        None,
        task.schema.clone(),
    );

    let llm: Arc<dyn LlmProvider> = if mock {
        Arc::new(MockBenchLlm {
            arm,
            task: task.clone(),
        })
    } else {
        Arc::new(MultiProviderRouter::new(cfg.clone())?)
    };

    let runner = Arc::new(ValidatorRegistry::from_config(&cfg)?) as Arc<dyn ValidatorRunner>;
    let engine = ExecutionEngine::new(llm, runner);

    let val_ctx = ValidationContext {
        language: task.lang.clone(),
        schema_override: task.schema.clone(),
        ..Default::default()
    };

    let started = Instant::now();
    let req = ExecutionRequest {
        messages: vec![ChatMessage::new(Role::User, task.prompt.clone())],
        policy: policy.clone(),
        credentials: CredentialMap::new(),
        validation_ctx_template: val_ctx.clone(),
        max_tokens: None,
        temperature: None,
        store_error_traces: false,
    };

    let (output, attempts, escalated, in_tok, out_tok, overhead_us, model_list) =
        match engine.run(req).await {
            Ok(res) => (
                res.output,
                res.attempts,
                res.escalated,
                res.audit.total_input_tokens,
                res.audit.total_output_tokens,
                res.audit.total_gate_overhead_us,
                res.models_used,
            ),
            Err(err) => {
                let total_latency_ms = started.elapsed().as_millis() as u64;
                return Ok(BenchResult {
                    task_id: task.id,
                    track: task.track,
                    arm: arm.as_str().to_string(),
                    passed_oracle: false,
                    attempts: 1,
                    escalated_to_frontier: false,
                    input_tokens: 0,
                    output_tokens: 0,
                    estimated_cost_usd: 0.0,
                    total_latency_ms,
                    rigor_overhead_us: 0,
                    failure_reasons: vec![err.to_string()],
                });
            }
        };

    // Always verify final output against the full deterministic ground-truth oracle!
    let mut oracle_ctx = val_ctx;
    oracle_ctx.candidate = output;
    let mut oracle_policy = resolve_effective_policy_with_overrides(
        &cfg,
        Some(RigorLevel::L2),
        None,
        None,
        task.schema.clone(),
    );
    let mut oracle_names = vec!["ast".to_string()];
    if task.schema.is_some() {
        oracle_names.push("schema".to_string());
    }
    if task.rhai_script.is_some() {
        oracle_names.push("rhai".to_string());
    }
    if task.lang.as_deref() == Some("sql") {
        oracle_names.push("sql".to_string());
    }
    oracle_policy.policy.validators = oracle_names;

    let (passed_oracle, failure_reasons) = match oracle_validators
        .validate_for_level(&oracle_policy, &oracle_ctx)
        .await
    {
        Ok(()) => (true, Vec::new()),
        Err(issues) => (
            false,
            issues
                .into_iter()
                .map(|i| format!("[{}]: {}", i.validator, i.message))
                .collect(),
        ),
    };

    let total_latency_ms = started.elapsed().as_millis() as u64;
    let estimated_cost_usd = estimate_cost_usd(&model_list, in_tok, out_tok);

    Ok(BenchResult {
        task_id: task.id,
        track: task.track,
        arm: arm.as_str().to_string(),
        passed_oracle,
        attempts,
        escalated_to_frontier: escalated,
        input_tokens: in_tok,
        output_tokens: out_tok,
        estimated_cost_usd,
        total_latency_ms,
        rigor_overhead_us: overhead_us,
        failure_reasons,
    })
}

fn build_oracle_validators(task: &BenchTask, cfg: &RigorConfig) -> Result<ValidatorRegistry> {
    let mut oracle_cfg = cfg.clone();
    oracle_cfg.validators.schema.inline = task.schema.clone();
    if let Some(script) = &task.rhai_script {
        oracle_cfg.validators.rhai.script = Some(script.clone());
    }
    Ok(ValidatorRegistry::from_config(&oracle_cfg)?)
}

fn load_arm_config(configs_dir: &Path, arm: BenchArm) -> Result<RigorConfig> {
    let file_name = match arm {
        BenchArm::FrontierRaw => "baseline_frontier.toml",
        BenchArm::CheapRaw | BenchArm::NaiveRetry => "baseline_cheap.toml",
        BenchArm::RigorL3 => "rigor_l3_cheap.toml",
    };
    let path = configs_dir.join(file_name);
    if path.exists() {
        Ok(RigorConfig::load(Some(&path))?)
    } else {
        Ok(RigorConfig::default())
    }
}

fn load_tasks(path: &Path) -> Result<Vec<BenchTask>> {
    let mut files = Vec::new();
    if path.is_file() {
        files.push(path.to_path_buf());
    } else if path.is_dir() {
        for entry in fs::read_dir(path).with_context(|| format!("reading `{}`", path.display()))? {
            let p = entry?.path();
            if p.extension().and_then(|e| e.to_str()) == Some("jsonl") {
                files.push(p);
            }
        }
        files.sort();
    } else {
        bail!("dataset path `{}` does not exist", path.display());
    }

    let mut tasks = Vec::new();
    for file in files {
        let raw = fs::read_to_string(&file)?;
        for (line_no, line) in raw.lines().enumerate() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let task: BenchTask = serde_json::from_str(trimmed).with_context(|| {
                format!("invalid JSONL in `{}` line {}", file.display(), line_no + 1)
            })?;
            tasks.push(task);
        }
    }
    Ok(tasks)
}

fn estimate_cost_usd(models: &[String], input_tokens: u64, output_tokens: u64) -> f64 {
    let uses_frontier = models
        .iter()
        .any(|m| m.contains("opus") || m.contains("gpt-5"));
    let (in_per_m, out_per_m) = if uses_frontier {
        (15.0, 75.0)
    } else {
        (0.80, 4.0)
    };
    (input_tokens as f64 / 1_000_000.0) * in_per_m
        + (output_tokens as f64 / 1_000_000.0) * out_per_m
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn mock_benchmark_runs_all_datasets_and_arms() {
        let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let results = run_benchmark(
            &manifest_dir.join("datasets"),
            &manifest_dir.join("configs"),
            &BenchArm::all(),
            4,
            true,
        )
        .await
        .unwrap();

        assert_eq!(results.len(), 24); // 6 tasks x 4 arms

        let l3_results: Vec<&BenchResult> =
            results.iter().filter(|r| r.arm == "rigor-l3").collect();
        assert_eq!(l3_results.len(), 6);
        assert!(l3_results.iter().all(|r| r.passed_oracle));

        let cheap_results: Vec<&BenchResult> =
            results.iter().filter(|r| r.arm == "cheap-raw").collect();
        assert!(cheap_results.iter().all(|r| !r.passed_oracle));
    }
}
