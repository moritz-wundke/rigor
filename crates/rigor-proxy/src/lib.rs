//! Transparent Axum HTTP/SSE reverse proxy with Hold-and-Verify validation.

pub mod audit_log;
pub mod headers;
pub mod sse;
pub mod state;
pub mod wire_anthropic;
pub mod wire_openai;
pub mod wire_responses;

use std::collections::BTreeSet;
use std::future::Future;
use std::net::SocketAddr;

use axum::extract::State;
use axum::http::Request;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};
use thiserror::Error;
use tokio::net::TcpListener;
use tower_http::trace::{MakeSpan, TraceLayer};
use tracing::Span;

pub use audit_log::AuditLogger;
pub use state::ProxyState;

/// Errors returned when binding or serving the HTTP proxy.
#[derive(Debug, Error)]
pub enum ProxyError {
    #[error("failed to bind proxy listener on {addr}: {source}")]
    Bind {
        addr: SocketAddr,
        #[source]
        source: std::io::Error,
    },

    #[error("proxy server error: {0}")]
    Serve(#[from] std::io::Error),
}

/// Custom span builder that deliberately records only HTTP method and URI path,
/// ensuring `Authorization`, `x-api-key`, `x-goog-api-key`, and `X-Provider-Key-*`
/// headers are never emitted to traces.
#[derive(Clone, Copy, Debug)]
struct RedactedMakeSpan;

impl<B> MakeSpan<B> for RedactedMakeSpan {
    fn make_span(&mut self, request: &Request<B>) -> Span {
        tracing::info_span!(
            "rigor_http_request",
            method = %request.method(),
            path = %request.uri().path()
        )
    }
}

/// Builds the Axum `Router` exposing `/health`, `/v1/models`, `/v1/messages`,
/// `/v1/chat/completions`, and `/v1/responses`.
pub fn build_router(state: ProxyState) -> Router {
    Router::new()
        .route("/health", get(health_handler))
        .route("/v1/models", get(models_handler))
        .route("/v1/messages", post(wire_anthropic::handle_messages))
        .route(
            "/v1/chat/completions",
            post(wire_openai::handle_chat_completions),
        )
        .route("/v1/responses", post(wire_responses::handle_responses))
        .layer(TraceLayer::new_for_http().make_span_with(RedactedMakeSpan))
        .with_state(state)
}

async fn health_handler() -> Json<Value> {
    Json(json!({
        "status": "ok",
        "version": env!("CARGO_PKG_VERSION"),
    }))
}

async fn models_handler(State(state): State<ProxyState>) -> Json<Value> {
    let mut ids: BTreeSet<&str> = BTreeSet::new();
    ids.insert(&state.config.models.generator);
    ids.insert(&state.config.models.decision);
    ids.insert(&state.config.models.escalate);
    for fb in &state.config.models.fallback {
        ids.insert(fb);
    }
    if let Some(ref judge) = state.config.models.judge {
        ids.insert(judge);
    }

    let data: Vec<Value> = ids
        .into_iter()
        .filter(|id| !id.trim().is_empty())
        .map(|id| {
            let owned_by = id
                .split_once('/')
                .map(|(provider, _)| provider)
                .unwrap_or("rigor");
            json!({
                "id": id,
                "object": "model",
                "created": 0,
                "owned_by": owned_by,
            })
        })
        .collect();

    Json(json!({
        "object": "list",
        "data": data,
    }))
}

/// Binds and serves the Rigor HTTP proxy until terminated.
pub async fn serve(addr: SocketAddr, state: ProxyState) -> Result<(), ProxyError> {
    let listener = TcpListener::bind(addr)
        .await
        .map_err(|source| ProxyError::Bind { addr, source })?;
    let app = build_router(state);
    axum::serve(listener, app).await?;
    Ok(())
}

/// Binds and serves the Rigor HTTP proxy with graceful shutdown triggered by `shutdown`.
pub async fn serve_with_shutdown<F>(
    addr: SocketAddr,
    state: ProxyState,
    shutdown: F,
) -> Result<(), ProxyError>
where
    F: Future<Output = ()> + Send + 'static,
{
    let listener = TcpListener::bind(addr)
        .await
        .map_err(|source| ProxyError::Bind { addr, source })?;
    serve_listener_with_shutdown(listener, state, shutdown).await
}

/// Serves the Rigor HTTP proxy on a pre-bound `TcpListener` with graceful shutdown.
pub async fn serve_listener_with_shutdown<F>(
    listener: TcpListener,
    state: ProxyState,
    shutdown: F,
) -> Result<(), ProxyError>
where
    F: Future<Output = ()> + Send + 'static,
{
    let app = build_router(state);
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown)
        .await?;
    Ok(())
}
