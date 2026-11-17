use std::path::{Path, PathBuf};
use std::str::FromStr;

use clap::{Args, Parser, Subcommand};
use rigor_core::RigorLevel;

/// Returns the parent directory of an explicit `--config` path when non-empty.
pub fn config_base_dir(config_path: Option<&Path>) -> Option<&Path> {
    config_path
        .and_then(Path::parent)
        .filter(|p| !p.as_os_str().is_empty())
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
}

#[derive(Debug, Args)]
pub struct InitArgs {
    /// Overwrite existing rigor.toml / schemas/output.schema.json
    #[arg(long)]
    pub force: bool,

    /// Workspace preset (auto | generic | json | rust | python | typescript | sql | fintech)
    #[arg(long, visible_alias = "template", default_value = "auto")]
    pub preset: String,
}

#[derive(Debug, Args)]
pub struct ValidateArgs {
    /// File path to validate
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
    /// Prompt string to send through ExecutionEngine
    #[arg(conflicts_with = "prompt_file")]
    pub prompt: Option<String>,

    /// Read prompt from a file path
    #[arg(long)]
    pub prompt_file: Option<PathBuf>,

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
