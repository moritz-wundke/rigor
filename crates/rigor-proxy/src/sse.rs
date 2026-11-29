use std::convert::Infallible;
use std::time::Duration;

use axum::response::sse::{Event, Sse};
use axum::response::{IntoResponse, Response};
use futures_util::stream::Stream;
use rigor_core::{EngineError, ExecutionRequest, ExecutionResult, TokenUsage};
use tokio::sync::mpsc;

use crate::headers::{attach_streaming_headers, ProxyHttpError};
use crate::state::ProxyState;
use crate::wire_anthropic;
use crate::wire_openai;
use crate::wire_responses;

const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(2);
const CHUNK_CHAR_SIZE: usize = 64;

/// Target wire protocol for Hold-and-Verify SSE replay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SseProtocol {
    Anthropic,
    OpenAi { include_usage: bool },
    OpenAiResponses,
}

/// Spawns `ExecutionEngine::run` in the background while emitting `: rigor-validating`
/// keep-alive SSE comments every ~2s, then replays the verified output or emits a structured SSE error.
pub fn hold_and_verify_sse(
    state: ProxyState,
    req: ExecutionRequest,
    protocol: SseProtocol,
    response_model: String,
) -> Response {
    let level = req.policy.level;
    let (tx, rx) = mpsc::channel::<Result<Event, Infallible>>(32);

    tokio::spawn(async move {
        // Immediate keep-alive comment signals Hold-and-Verify validation is active.
        if tx
            .send(Ok(Event::default().comment("rigor-validating")))
            .await
            .is_err()
        {
            return;
        }

        let engine = state.engine.clone();
        let mut engine_task = tokio::spawn(async move { engine.run(req).await });
        let mut interval = tokio::time::interval(KEEPALIVE_INTERVAL);
        // Consume the immediate first tick so subsequent ticks wait 2s.
        interval.tick().await;

        let outcome = loop {
            tokio::select! {
                joined = &mut engine_task => {
                    break joined;
                }
                _ = interval.tick() => {
                    if tx.send(Ok(Event::default().comment("rigor-validating"))).await.is_err() {
                        engine_task.abort();
                        return;
                    }
                }
            }
        };

        let result = match outcome {
            Ok(Ok(res)) => {
                state.record_audit(res.audit.clone());
                Ok(res)
            }
            Ok(Err(err)) => {
                match &err {
                    EngineError::MaxRetriesExceeded { audit, .. }
                    | EngineError::AbortedByDecisionModel { audit, .. } => {
                        state.record_audit((**audit).clone());
                    }
                    _ => {}
                }
                Err(ProxyHttpError::from_engine_error(&err))
            }
            Err(join_err) => Err(ProxyHttpError {
                status: axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                error_type: "internal_error",
                message: format!("execution task failed: {join_err}"),
                issues: None,
            }),
        };

        match result {
            Ok(res) => replay_verified_events(&tx, protocol, &response_model, &res).await,
            Err(err) => emit_error_events(&tx, protocol, &err).await,
        }
    });

    let stream = mpsc_to_stream(rx);
    let mut response = Sse::new(stream).into_response();
    attach_streaming_headers(response.headers_mut(), level);
    response
}

async fn replay_verified_events(
    tx: &mpsc::Sender<Result<Event, Infallible>>,
    protocol: SseProtocol,
    model: &str,
    res: &ExecutionResult,
) {
    let chunks = chunk_utf8(&res.output, CHUNK_CHAR_SIZE);
    let usage = TokenUsage {
        input_tokens: res.audit.total_input_tokens,
        output_tokens: res.audit.total_output_tokens,
        total_tokens: res
            .audit
            .total_input_tokens
            .saturating_add(res.audit.total_output_tokens),
    };
    let events = match protocol {
        SseProtocol::Anthropic => {
            wire_anthropic::build_sse_events(model, &res.audit.request_id, &chunks, usage)
        }
        SseProtocol::OpenAi { include_usage } => wire_openai::build_sse_events(
            model,
            &res.audit.request_id,
            &chunks,
            usage,
            include_usage,
        ),
        SseProtocol::OpenAiResponses => {
            wire_responses::build_sse_events(model, &res.audit.request_id, &chunks, usage)
        }
    };
    for evt in events {
        if tx.send(Ok(evt)).await.is_err() {
            break;
        }
    }
}

async fn emit_error_events(
    tx: &mpsc::Sender<Result<Event, Infallible>>,
    protocol: SseProtocol,
    err: &ProxyHttpError,
) {
    let payload = serde_json::json!({
        "type": "error",
        "error": {
            "type": err.error_type,
            "message": err.message,
            "issues": err.issues,
        }
    });
    match protocol {
        SseProtocol::Anthropic | SseProtocol::OpenAiResponses => {
            let _ = tx
                .send(Ok(Event::default()
                    .event("error")
                    .data(payload.to_string())))
                .await;
        }
        SseProtocol::OpenAi { .. } => {
            let _ = tx
                .send(Ok(Event::default().data(payload.to_string())))
                .await;
            let _ = tx.send(Ok(Event::default().data("[DONE]"))).await;
        }
    }
}

fn chunk_utf8(text: &str, max_chars: usize) -> Vec<String> {
    if text.is_empty() {
        return vec![String::new()];
    }
    let mut out = Vec::new();
    let mut buf = String::new();
    for ch in text.chars() {
        buf.push(ch);
        if buf.chars().count() >= max_chars {
            out.push(std::mem::take(&mut buf));
        }
    }
    if !buf.is_empty() {
        out.push(buf);
    }
    out
}

fn mpsc_to_stream(
    rx: mpsc::Receiver<Result<Event, Infallible>>,
) -> impl Stream<Item = Result<Event, Infallible>> + Send {
    futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    })
}
