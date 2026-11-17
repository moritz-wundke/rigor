use std::path::PathBuf;
use std::sync::Arc;

use rigor_core::{
    AuditReceipt, EngineError, ExecutionEngine, ExecutionRequest, ExecutionResult, RigorConfig,
};

use crate::audit_log::AuditLogger;
use crate::headers::ProxyHttpError;

/// Shared Axum application state for `rigor-proxy`.
#[derive(Clone)]
pub struct ProxyState {
    pub engine: Arc<ExecutionEngine>,
    pub config: Arc<RigorConfig>,
    pub audit_logger: Option<AuditLogger>,
    pub http_client: reqwest::Client,
    pub workspace_root: Option<PathBuf>,
}

impl ProxyState {
    /// Builds a `ProxyState`, automatically spawning an [`AuditLogger`] when
    /// `config.default.audit_log_path` is configured.
    pub fn new(
        engine: Arc<ExecutionEngine>,
        config: Arc<RigorConfig>,
        http_client: reqwest::Client,
        workspace_root: Option<PathBuf>,
    ) -> Self {
        let audit_logger = config
            .default
            .audit_log_path
            .clone()
            .map(AuditLogger::spawn);
        Self {
            engine,
            config,
            audit_logger,
            http_client,
            workspace_root,
        }
    }

    /// Records an audit receipt asynchronously if an `audit_log_path` is configured.
    pub fn record_audit(&self, receipt: AuditReceipt) {
        if let Some(logger) = &self.audit_logger {
            logger.record(receipt);
        }
    }

    /// Executes `ExecutionEngine::run`, records any produced `AuditReceipt` (on pass or fail),
    /// and maps `EngineError` into a structured `ProxyHttpError`.
    pub async fn execute_non_streaming(
        &self,
        req: ExecutionRequest,
    ) -> Result<ExecutionResult, ProxyHttpError> {
        match self.engine.run(req).await {
            Ok(res) => {
                self.record_audit(res.audit.clone());
                Ok(res)
            }
            Err(err) => {
                match &err {
                    EngineError::MaxRetriesExceeded { audit, .. }
                    | EngineError::AbortedByDecisionModel { audit, .. } => {
                        self.record_audit((**audit).clone());
                    }
                    _ => {}
                }
                Err(ProxyHttpError::from_engine_error(&err))
            }
        }
    }
}
