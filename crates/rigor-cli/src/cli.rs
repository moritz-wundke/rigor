use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;

use anyhow::Context;
use clap::{Args, Parser, Subcommand};
use rigor_core::{FailMode, RigorConfig, RigorLevel};
use rigor_telemetry::TelemetryStore;

/// Reads and parses a JSON Schema file passed via `--schema`.
pub fn load_schema_file(schema_path: &Path) -> anyhow::Result<serde_json::Value> {
    let raw = fs::read_to_string(schema_path)
        .with_context(|| format!("failed to read schema `{}`", schema_path.display()))?;
    serde_json::from_str(&raw)
        .with_context(|| format!("invalid JSON in schema `{}`", schema_path.display()))
}

/// Returns the parent directory of an explicit `--config` path when non-empty.
pub fn config_base_dir(config_path: Option<&Path>) -> Option<&Path> {
    config_path
        .and_then(Path::parent)
        .filter(|p| !p.as_os_str().is_empty())
}

/// Opens the configured SQLite telemetry store when telemetry is enabled (or `--db` is given).
pub fn open_telemetry_store(
    cfg: &RigorConfig,
    db_override: Option<&Path>,
    workspace_root: Option<&Path>,
) -> anyhow::Result<Option<Arc<TelemetryStore>>> {
    if !cfg.telemetry.enabled && db_override.is_none() {
        return Ok(None);
    }
    let mut t_cfg = cfg.telemetry.clone();
    let raw_db = db_override.unwrap_or(&cfg.telemetry.db_path);
    t_cfg.db_path = if raw_db.is_relative() {
        workspace_root
            .map(|root| root.join(raw_db))
            .unwrap_or_else(|| raw_db.to_path_buf())
    } else {
        raw_db.to_path_buf()
    };
    Ok(Some(Arc::new(TelemetryStore::open_with_config(t_cfg)?)))
}

/// Rigor: Process-in-the-Loop (PITL) deterministic AI verification engine, proxy, and agent hook.
#[derive(Debug, Parser)]
#[command(
    name = "rigor",
    version,
    about = "Process-in-the-Loop (PITL) deterministic AI verifier, HTTP/SSE proxy, and MCP server"
)]
pub struct Cli {
    /// Path to rigor.toml config file (overrides ./rigor.toml)
    #[arg(long, global = true)]
    pub config: Option<PathBuf>,

    /// Path to SQLite telemetry DB (defaults to .rigor/telemetry.db)
    #[arg(long, global = true)]
    pub db: Option<PathBuf>,

    /// Rigor strictness level override (off | L1 | L2 | L3 | L4)
    #[arg(long, global = true, value_parser = parse_rigor_level)]
    pub level: Option<RigorLevel>,

    /// Enable verbose diagnostic logging on stderr
    #[arg(short, long, global = true)]
    pub verbose: bool,

    #[command(subcommand)]
    pub command: Commands,
}

fn parse_rigor_level(raw: &str) -> Result<RigorLevel, String> {
    RigorLevel::from_str(raw).map_err(|e| e.to_string())
}

fn parse_fail_mode(raw: &str) -> Result<FailMode, String> {
    FailMode::from_str(raw).map_err(|e| e.to_string())
}

#[derive(Debug, Subcommand)]
pub enum Commands {
    /// Initialize starter rigor.toml and schemas/output.schema.json in the workspace
    Init(InitArgs),

    /// Run offline deterministic validation against a file or stdin
    #[command(visible_alias = "check")]
    Validate(ValidateArgs),

    /// Execute a single-shot prompt through the closed-loop ExecutionEngine
    Run(RunArgs),

    /// Start the transparent Hold-and-Verify OpenAI/Anthropic HTTP/SSE proxy
    Proxy(ProxyArgs),

    /// Start the Model Context Protocol (MCP) JSON-RPC 2.0 stdio server
    Mcp(McpArgs),

    /// Cross-agent lifecycle hook handler (Claude, Codex, Cursor, Gemini)
    Hook(HookArgs),

    /// Non-destructively install Rigor skills, rules, hooks, and MCP configs
    Install(InstallArgs),

    /// Non-destructively remove Rigor skills, rules, hooks, and MCP configs
    Uninstall(InstallArgs),

    /// Display rule failure telemetry, adaptive hint status, and captured repair pairs
    Stats(StatsArgs),

    /// Export captured verified repair pairs as DPO or SFT JSONL dataset
    ExportDataset(ExportDatasetArgs),

    /// Mine recurring repair traces from telemetry and emit a distilled Wasm rule pack
    Distill(DistillArgs),

    /// Execute and inspect multi-stage deterministic choreography (`[[stages]]`)
    Stage(StageArgs),

    /// List, build, or inspect validator packs and custom Wasm plugins
    Packs(PacksArgs),

    /// Check workspace config, schemas, command binaries, credentials, and agent hooks
    Doctor(DoctorArgs),
}

#[derive(Debug, Args)]
pub struct InitArgs {
    /// Overwrite existing rigor.toml / schemas/output.schema.json
    #[arg(long)]
    pub force: bool,

    /// Workspace preset (auto | generic | json | rust | python | typescript | sql | fintech | unity)
    #[arg(long, visible_alias = "template", default_value = "auto")]
    pub preset: String,

    /// Also install detected AI agent hooks/MCP configs and add `.rigor/` to `.gitignore`
    #[arg(long)]
    pub install: bool,
}

#[derive(Debug, Args)]
pub struct ValidateArgs {
    /// Positional file or directory path(s) to validate recursively
    #[arg(value_name = "PATH", conflicts_with_all = ["file", "stdin"])]
    pub targets: Vec<PathBuf>,

    /// File or directory path to validate
    #[arg(long, conflicts_with = "stdin")]
    pub file: Option<PathBuf>,

    /// Read candidate payload from stdin
    #[arg(long)]
    pub stdin: bool,

    /// Explicit JSON Schema path override
    #[arg(long)]
    pub schema: Option<PathBuf>,

    /// Explicit language hint (rust | python | typescript | sql | json)
    #[arg(long)]
    pub lang: Option<String>,

    /// Emit machine-readable JSON validation output on stdout
    #[arg(long)]
    pub json: bool,

    /// Exit with code 2 (Claude/Cursor hook blocking convention) on validation failure
    #[arg(long)]
    pub hook_style: bool,
}

#[derive(Debug, Args)]
pub struct RunArgs {
    /// Prompt string to send through ExecutionEngine (or pipe prompt on stdin)
    #[arg(conflicts_with_all = ["prompt_file", "stdin"])]
    pub prompt: Option<String>,

    /// Read prompt from a file path
    #[arg(long, conflicts_with = "stdin")]
    pub prompt_file: Option<PathBuf>,

    /// Explicitly read prompt from stdin
    #[arg(long)]
    pub stdin: bool,

    /// Optional system prompt prepended to the conversation
    #[arg(long)]
    pub system: Option<String>,

    /// Explicit JSON Schema path override
    #[arg(long)]
    pub schema: Option<PathBuf>,

    /// Optional workspace-relative target file path (for AST language detection & adaptive hints)
    #[arg(long)]
    pub target_path: Option<PathBuf>,

    /// Fail mode override when retries are exhausted (`closed` | `open`)
    #[arg(long, value_parser = parse_fail_mode)]
    pub fail_mode: Option<FailMode>,

    /// Print structured AuditReceipt summary to stderr
    #[arg(long)]
    pub audit: bool,
}

#[derive(Debug, Args)]
pub struct ProxyArgs {
    /// Host address to bind
    #[arg(long, default_value = "127.0.0.1")]
    pub host: String,

    /// TCP port to bind
    #[arg(long, default_value_t = 8787)]
    pub port: u16,

    /// Combined host:port bind address (overrides --host and --port)
    #[arg(long)]
    pub bind: Option<String>,
}

#[derive(Debug, Args)]
pub struct McpArgs {
    /// Workspace root directory for safe file validation
    #[arg(long)]
    pub workspace: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct HookArgs {
    /// Target agent format (auto | claude | codex | cursor | gemini)
    #[arg(long, default_value = "auto")]
    pub agent: String,

    /// Lifecycle event (pre-tool | post-tool | stop | user-prompt)
    pub event: String,
}

#[derive(Debug, Default, Args)]
pub struct InstallArgs {
    /// Auto-detect existing agent directories or install all supported integrations
    #[arg(long)]
    pub all: bool,

    /// Install Claude Code skill (.claude/skills/rigor/SKILL.md) and hooks (.claude/settings.json)
    #[arg(long)]
    pub claude: bool,

    /// Install Codex CLI hooks (.codex/hooks.json) and AGENTS.md guidance block
    #[arg(long)]
    pub codex: bool,

    /// Install Cursor rule (.cursor/rules/rigor.mdc) and hooks (.cursor/hooks.json)
    #[arg(long)]
    pub cursor: bool,

    /// Install Gemini CLI skill (.gemini/skills/rigor/SKILL.md) and hooks (.gemini/settings.json)
    #[arg(long)]
    pub gemini: bool,

    /// Register `rigor mcp` non-destructively into MCP config files
    #[arg(long)]
    pub mcp: bool,

    /// Install into global user home directory (~/.claude, ~/.codex, ~/.cursor, ~/.gemini)
    #[arg(long)]
    pub global: bool,

    /// Preview planned changes without writing files
    #[arg(long)]
    pub dry_run: bool,
}

#[derive(Debug, Args)]
pub struct StatsArgs {
    /// Emit machine-readable JSON summary
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Args)]
pub struct ExportDatasetArgs {
    /// Dataset format (`dpo` or `sft`)
    #[arg(long, default_value = "dpo")]
    pub format: String,

    /// Output JSONL file path
    #[arg(short, long)]
    pub output: PathBuf,

    /// Filter traces by violated rule name (case-insensitive substring)
    #[arg(long)]
    pub rule: Option<String>,
}

#[derive(Debug, Args)]
pub struct DistillArgs {
    /// Minimum recurring cluster occurrences to synthesize a rule
    #[arg(long, default_value_t = 3)]
    pub min_occurrences: usize,

    /// Output path for the distilled .wasm pack
    #[arg(long, default_value = ".rigor/packs/custom-invariants.wasm")]
    pub out: PathBuf,

    /// Logical pack & validator name in rigor.toml
    #[arg(long, default_value = "distilled_invariants")]
    pub pack_name: String,

    /// Optional compiled rigor_rule_vm_guest.wasm template path
    #[arg(long)]
    pub base_wasm: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct StageArgs {
    #[command(subcommand)]
    pub action: StageCommands,
}

#[derive(Debug, Subcommand)]
pub enum StageCommands {
    /// Display status of all declared [[stages]] and verified prerequisites
    Status(StageStatusArgs),
    /// Run a declared choreography stage against a file or stdin artifact
    Run(StageRunArgs),
    /// Clear persisted stage verification state (.rigor/stages.json)
    Reset,
}

#[derive(Debug, Args)]
pub struct StageStatusArgs {
    /// Emit machine-readable JSON output
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Args)]
pub struct StageRunArgs {
    /// Stage name declared under [[stages]] in rigor.toml
    pub stage: String,

    /// Artifact file path to verify for this stage
    #[arg(long, conflicts_with = "stdin")]
    pub file: Option<PathBuf>,

    /// Read stage artifact content from stdin
    #[arg(long)]
    pub stdin: bool,

    /// Optional logical artifact identifier
    #[arg(long)]
    pub id: Option<String>,

    /// Optional language hint (rust | python | typescript | sql | json | c_sharp)
    #[arg(long)]
    pub lang: Option<String>,

    /// Emit machine-readable JSON output
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Args)]
pub struct PacksArgs {
    /// Emit machine-readable JSON output
    #[arg(long, global = true)]
    pub json: bool,

    #[command(subcommand)]
    pub action: Option<PacksCommands>,
}

#[derive(Debug, Subcommand)]
pub enum PacksCommands {
    /// List core validators, built-in packs, custom Wasm plugins, and active levels
    List,
    /// Compile a declarative rule-pack manifest (.toml or .json) into a portable .wasm plugin
    Build(PacksBuildArgs),
    /// Inspect an emitted or custom .wasm validator plugin pack
    Inspect(PacksInspectArgs),
}

#[derive(Debug, Args)]
pub struct PacksBuildArgs {
    /// Path to the declarative pack manifest (.toml or .json)
    pub manifest: PathBuf,

    /// Output path for the compiled .wasm plugin (defaults to .rigor/packs/<pack_name>.wasm)
    #[arg(short, long)]
    pub out: Option<PathBuf>,

    /// Optional compiled Extism guest .wasm template to bundle the manifest into
    #[arg(long)]
    pub base_wasm: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct PacksInspectArgs {
    /// Path to the .wasm validator pack to inspect
    pub wasm: PathBuf,
}

#[derive(Debug, Args)]
pub struct DoctorArgs {
    /// Emit machine-readable JSON readiness report on stdout
    #[arg(long)]
    pub json: bool,
}
