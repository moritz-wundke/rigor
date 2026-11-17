# Phase 5: Transparent HTTP/SSE Proxy & Observability

**Crate Focus:** `crates/rigor-proxy`
**Dependencies:** Phase 4 (`ExecutionEngine` in `rigor-core`, `ValidatorRegistry` in `rigor-validators`, `MultiProviderRouter` in `rigor-providers`).
**Can Run in Parallel With:** Phase 6 CLI non-proxy commands (once interfaces are agreed).

---

## Objective
Build the Axum HTTP/SSE reverse proxy (`rigor-proxy`) exposing Anthropic (`/v1/messages`) and OpenAI (`/v1/chat/completions`) compatible endpoints, supporting transparent zero-overhead passthrough when rigor is disabled, Hold-and-Verify SSE streaming, BYOK header forwarding, `X-Rigor-*` observability headers, and JSONL audit logging.

---

## Deliverables & Exact File Structure

```text
crates/rigor-proxy/
├── Cargo.toml
└── src/
    ├── lib.rs                 # Public server builder `build_router(state)` & `serve(addr, state)`
    ├── state.rs               # ProxyState (engine, config, audit logger, reqwest passthrough client)
    ├── headers.rs             # X-Rigor-* request/response headers & BYOK header extraction
    ├── wire_anthropic.rs      # /v1/messages request parsing, response & SSE delta serialization
    ├── wire_openai.rs         # /v1/chat/completions request parsing, response & SSE delta serialization
    ├── sse.rs                 # Hold-and-Verify SSE stream (keep-alive comments + verified chunk replay)
    └── audit_log.rs           # Async non-blocking JSONL audit receipt writer
```

---

## Detailed Requirements

### 5.1 Routes & Health Endpoint (`lib.rs`)
- `GET /health` -> `200 OK` JSON `{ "status": "ok", "version": "..." }`.
- `POST /v1/messages` -> Anthropic Messages API handler.
- `POST /v1/chat/completions` -> OpenAI Chat Completions API handler.
- Add `tower_http::trace::TraceLayer` configured **NOT** to log `Authorization`, `x-api-key`, `x-goog-api-key`, or `X-Provider-Key-*` headers.

### 5.2 Request Resolution & Precedence (`headers.rs`)
For every incoming request:
1. Extract BYOK credentials from headers (`Authorization`, `x-api-key`, `X-Provider-Key-*`) into in-memory `CredentialMap`.
2. Extract HTTP rigor overrides:
   - `X-Rigor-Level`: `off` | `L1`..`L4`
   - `X-Rigor-Fail-Mode`: `closed` | `open`
   - `X-Rigor-Schema`: inline JSON string or base64-encoded JSON Schema (reject path-traversal if paths are disallowed in proxy mode or restrict to workspace root).
3. Parse latest user message in payload for `/rigor ...` or `/strict ...` directive and strip it before forwarding.
4. Resolve `EffectivePolicy` using `Prompt Directive > HTTP Header > Config`.
5. **Fast Passthrough Mode:** When resolved `RigorLevel::Off`, stream/proxy the raw request directly to the upstream provider using `reqwest` without buffering or running validators, attaching `X-Rigor-Level: off`.

### 5.3 Wire Translation (`wire_anthropic.rs`, `wire_openai.rs`)
- **Anthropic (`/v1/messages`):**
  - Parse `model`, `system`, `messages` (string or content block arrays), `max_tokens`, `temperature`, `stream`.
  - If `model` is omitted or client sends a generic alias, fall back to `policy.models.generator` (or route the requested model with `anthropic/<model>` when `x-api-key` is present).
  - Format verified output into standard Anthropic `message` JSON response (`id`, `type: "message"`, `role: "assistant"`, `content: [{ "type": "text", "text": "..." }]`, `stop_reason: "end_turn"`, `usage`).
- **OpenAI (`/v1/chat/completions`):**
  - Parse `model`, `messages`, `temperature`, `max_tokens`, `response_format`, `stream`.
  - If client already supplied `response_format.json_schema` and no `X-Rigor-Schema` override is set, honor the client's schema in `ValidationContext::schema_override`!
  - Format verified output into standard OpenAI `chat.completion` JSON response.

### 5.4 Hold-and-Verify SSE Streaming (`sse.rs`)
When `"stream": true` and `RigorLevel != Off`:
- Immediately return `200 OK` with `Content-Type: text/event-stream`, `Cache-Control: no-cache`, and `X-Rigor-Level` header (note: per-attempt metadata like `X-Rigor-Attempts` can also be sent as a final SSE comment or non-streaming header; for streaming headers known upfront include `X-Rigor-Mode: hold-and-verify`).
- Spawn the `ExecutionEngine::run` task while sending SSE keep-alive comments (`: rigor-validating\n\n`) every ~2 seconds so SDK/IDE clients never hit idle read timeouts.
- Once `ExecutionEngine::run` completes:
  - **On `Ok(result)`:** Replay the verified output as protocol-compliant SSE events:
    - Anthropic: `message_start`, `content_block_start`, `content_block_delta` (chunked text deltas), `content_block_stop`, `message_delta`, `message_stop`.
    - OpenAI: `chat.completion.chunk` deltas + final `[DONE]` sentinel.
  - **On `Err(err)` (Fail-Closed):** Emit a compliant SSE `error` event detailing the validation failure and terminate the stream cleanly.

### 5.5 Non-Streaming Response Headers & Audit Log (`headers.rs`, `audit_log.rs`)
On non-streaming responses:
- Attach:
  - `X-Rigor-Level`: e.g., `"L3"`
  - `X-Rigor-Verified`: `"true"` or `"false"`
  - `X-Rigor-Attempts`: `"2"`
  - `X-Rigor-Escalated`: `"true"` or `"false"`
- On `FailMode::Closed` validation failure: return HTTP `422 Unprocessable Entity` with structured JSON `{ "error": { "type": "rigor_validation_failed", "message": "...", "issues": [...] } }`.
- If `audit_log_path` is configured, append each `AuditReceipt` as one JSON line asynchronously (creating parent dirs if needed).

---

## Verification & Acceptance Criteria
Write integration tests in `crates/rigor-proxy/tests/` spinning up the Axum `Router` on an ephemeral `127.0.0.1:0` port backed by a mock `LlmProvider`:
- **Anthropic Non-Streaming:** `/v1/messages` with `/rigor L2` strips directive, self-heals on attempt 2, returns `200 OK` with `X-Rigor-Verified: true` and `X-Rigor-Attempts: 2`.
- **OpenAI Streaming (Hold-and-Verify SSE):** `/v1/chat/completions` with `"stream": true` emits `: rigor-validating` comment(s), then valid `data: {...}` chunks ending with `data: [DONE]`.
- **Anthropic Streaming (Hold-and-Verify SSE):** `/v1/messages` with `"stream": true` emits valid Anthropic event sequence (`message_start` ... `message_stop`).
- **Fail-Closed 422:** Exhausted retries return `422` with structured `issues` array.
- **BYOK Isolation:** Verify `Authorization` / `x-api-key` headers reach `CredentialMap` in memory and never appear in written JSONL audit log files.
- Gate commands:
  - `cargo fmt --all -- --check`
  - `cargo clippy --workspace --all-targets -- -D warnings`
  - `cargo test --workspace`
