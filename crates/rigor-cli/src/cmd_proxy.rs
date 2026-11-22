use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result};
use rigor_core::{ExecutionEngine, RigorConfig, RigorLevel, TelemetrySink};
use rigor_providers::MultiProviderRouter;
use rigor_proxy::ProxyState;
use rigor_validators::ValidatorRegistry;

use crate::cli::{config_base_dir, open_telemetry_store, ProxyArgs};

/// Starts `rigor-proxy` with graceful `Ctrl+C` shutdown.
pub async fn execute(
    args: &ProxyArgs,
    config_path: Option<&Path>,
    db_path: Option<&Path>,
    level_override: Option<RigorLevel>,
) -> Result<()> {
    let bind_str = args
        .bind
        .clone()
        .unwrap_or_else(|| format!("{}:{}", args.host, args.port));
    let addr: SocketAddr = bind_str
        .parse()
        .with_context(|| format!("invalid bind address `{bind_str}`"))?;

    let mut cfg = RigorConfig::load(config_path)?;
    if let Some(lvl) = level_override {
        cfg.default.level = lvl;
    }

    let cwd = std::env::current_dir().ok();
    let validators = Arc::new(ValidatorRegistry::from_config_with_base(
        &cfg,
        config_base_dir(config_path),
    )?);
    let llm = Arc::new(MultiProviderRouter::new(cfg.clone())?);
    let mut engine = ExecutionEngine::new(llm, validators);
    if let Some(store) = open_telemetry_store(&cfg, db_path, cwd.as_deref())? {
        let sink: Arc<dyn TelemetrySink> = store;
        engine = engine.with_telemetry(sink, cfg.telemetry.capture_repair_pairs);
    }
    let state = ProxyState::new(Arc::new(engine), Arc::new(cfg), reqwest::Client::new(), cwd);

    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .with_context(|| format!("failed to bind proxy listener on {addr}"))?;
    let bound_addr = listener.local_addr()?;

    eprintln!("[RIGOR] Hold-and-Verify HTTP/SSE proxy listening on http://{bound_addr}");
    rigor_proxy::serve_listener_with_shutdown(listener, state, async {
        let _ = tokio::signal::ctrl_c().await;
        eprintln!("[RIGOR] Shutting down proxy...");
    })
    .await?;

    Ok(())
}
