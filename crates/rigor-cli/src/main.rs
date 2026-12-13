//! CLI entrypoint, tracing initialization, and subcommand dispatch for `rigor`.

mod cli;
mod cmd_distill;
mod cmd_doctor;
mod cmd_hook;
mod cmd_init;
mod cmd_install;
mod cmd_packs;
mod cmd_proxy;
mod cmd_run;
mod cmd_stage;
mod cmd_telemetry;
mod cmd_validate;
mod mcp;

use std::process::ExitCode;

use clap::Parser;
use tracing_subscriber::EnvFilter;

use crate::cli::{Cli, Commands};

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    init_tracing(cli.verbose);

    match dispatch(cli).await {
        Ok(code) => code,
        Err(err) => {
            eprintln!("error: {err:#}");
            ExitCode::from(1)
        }
    }
}

async fn dispatch(cli: Cli) -> anyhow::Result<ExitCode> {
    let cfg_path = cli.config.as_deref();
    let db_path = cli.db.as_deref();
    match &cli.command {
        Commands::Init(args) => {
            cmd_init::execute(args)?;
            Ok(ExitCode::SUCCESS)
        }
        Commands::Validate(args) => cmd_validate::execute(args, cfg_path, cli.level).await,
        Commands::Run(args) => cmd_run::execute(args, cfg_path, db_path, cli.level).await,
        Commands::Proxy(args) => {
            cmd_proxy::execute(args, cfg_path, db_path, cli.level).await?;
            Ok(ExitCode::SUCCESS)
        }
        Commands::Mcp(args) => {
            mcp::execute(args, cfg_path, db_path, cli.level).await?;
            Ok(ExitCode::SUCCESS)
        }
        Commands::Hook(args) => cmd_hook::execute(args, cfg_path, db_path, cli.level).await,
        Commands::Install(args) => {
            cmd_install::execute(args)?;
            Ok(ExitCode::SUCCESS)
        }
        Commands::Uninstall(args) => {
            cmd_install::execute_uninstall(args)?;
            Ok(ExitCode::SUCCESS)
        }
        Commands::Stats(args) => {
            cmd_telemetry::execute_stats(args, cfg_path, db_path)?;
            Ok(ExitCode::SUCCESS)
        }
        Commands::ExportDataset(args) => {
            cmd_telemetry::execute_export(args, cfg_path, db_path)?;
            Ok(ExitCode::SUCCESS)
        }
        Commands::Distill(args) => {
            cmd_distill::execute(args, cfg_path, db_path)?;
            Ok(ExitCode::SUCCESS)
        }
        Commands::Stage(args) => cmd_stage::execute(args, cfg_path).await,
        Commands::Packs(args) => {
            cmd_packs::execute(args, cfg_path)?;
            Ok(ExitCode::SUCCESS)
        }
        Commands::Doctor(args) => cmd_doctor::execute(args, cfg_path, db_path, cli.level),
    }
}

fn init_tracing(verbose: bool) {
    let default_level = if verbose {
        "debug"
    } else {
        "warn,wasmtime_internal_cache=error"
    };
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(default_level));

    // CRITICAL: Always log strictly to stderr so `rigor mcp` stdout remains pure JSON-RPC 2.0.
    let _ = tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(filter)
        .try_init();
}
