# Phase 3: Multi-Provider LLM Adapters & BYOK Key Resolution

**Crate Focus:** `crates/rigor-providers`
**Dependencies:** Phase 1 (`rigor-core` traits, `CredentialMap`, `SecretString`, `RigorConfig`).
**Can Run in Parallel With:** Phase 2 (`rigor-validators`).

---

## Objective
Implement provider-agnostic LLM adapters (`OpenAI`, `Anthropic`, `Gemini`, `Ollama`/OpenAI-compatible), BYOK credential resolution (in-memory header passthrough -> env vars -> config mapping), native structured-output schema mapping, and automatic 429/503 provider failover.

---

## Deliverables & Exact File Structure

```text
crates/rigor-providers/
├── Cargo.toml
└── src/
    ├── lib.rs                 # Public exports + MultiProviderRouter (implements rigor_core::LlmProvider)
    ├── byok.rs                # Credential resolution (headers, env vars, provider mapping)
    ├── model_spec.rs          # Parser for `"provider/model"` strings (e.g. `"anthropic/claude-sonnet-4-6"`)
    ├── openai.rs              # OpenAI & OpenAI-compatible adapter (OpenAI, DeepSeek, Groq, vLLM, Ollama)
    ├── anthropic.rs           # Anthropic Messages API adapter (including tool-use / structured JSON output)
    ├── gemini.rs              # Google Gemini generateContent adapter (responseSchema support)
    └── failover.rs            # Retry-after / 429 / 503 failover policy across fallback models
```

---

## Detailed Requirements

### 3.1 Model Spec Parsing (`model_spec.rs`)
- Parse strings formatted as `"provider/model"` (e.g., `"anthropic/claude-sonnet-4-6"`, `"openai/gpt-5"`, `"google/gemini-2.5-flash"`, `"ollama/qwen3-8b"`, `"deepseek/deepseek-v3"`).
- Handle models that themselves contain `/` after the provider prefix (e.g., `"openrouter/anthropic/claude-sonnet-4-6"` -> provider=`"openrouter"`, model=`"anthropic/claude-sonnet-4-6"`).
- Infer default provider if unprefixed (e.g., `"claude-*"` -> `anthropic`, `"gpt-*"`/`"o1-*"`/`"o3-*"` -> `openai`, `"gemini-*"` -> `gemini`), or return a clear error if unknown.

### 3.2 BYOK Credential Resolution (`byok.rs`)
Support strict zero-persistence BYOK across three sources (priority order):
1. **In-Memory Request Header Passthrough (`CredentialMap`):**
   - Extract provider keys from incoming HTTP headers (for proxy mode):
     - `X-Provider-Key-Anthropic`, `X-Provider-Key-OpenAI`, `X-Provider-Key-Gemini`, `X-Provider-Key-<Provider>`
     - Standard `Authorization: Bearer <token>` (mapped to the target provider or OpenAI) and `x-api-key` (mapped to Anthropic).
   - Store exclusively in `CredentialMap` (`SecretString`) for the duration of the request; never write to disk or logs.
2. **Environment Variables & Config Mapping:**
   - Default env mapping: `anthropic` -> `ANTHROPIC_API_KEY`, `openai` -> `OPENAI_API_KEY`, `gemini`/`google` -> `GEMINI_API_KEY` (or `GOOGLE_API_KEY`), `deepseek` -> `DEEPSEEK_API_KEY`, `groq` -> `GROQ_API_KEY`.
   - Respect custom `[providers.<name>].api_key_env` in `rigor.toml`.
   - `ollama` / local endpoints do not require an API key unless configured.
3. Return clear `ProviderError::MissingCredentials { provider }` when a required key is absent.

### 3.3 Provider HTTP Adapters (`openai.rs`, `anthropic.rs`, `gemini.rs`)
Use `reqwest::Client` with `rustls-tls` and configurable request timeouts:
- **OpenAI & OpenAI-Compatible (`openai.rs`):**
  - Endpoint: `<base_url>/chat/completions` (default `https://api.openai.com/v1`, or `http://127.0.0.1:11434/v1` for `ollama`, or `[providers.<name>].base_url`).
  - When `GenerateRequest::schema` is `Some(schema)`: attach OpenAI `response_format: { "type": "json_schema", "json_schema": { "name": "rigor_output", "strict": true, "schema": ... } }` (with opt-out flag for OpenAI-compatible servers that don't support `strict` json_schema).
- **Anthropic Messages API (`anthropic.rs`):**
  - Endpoint: `<base_url>/v1/messages` (default `https://api.anthropic.com`), headers `x-api-key` + `anthropic-version: 2023-06-01`.
  - Separate `Role::System` messages into top-level `system` string as required by Anthropic API.
  - When `GenerateRequest::schema` is `Some(schema)`: enforce structured output via Anthropic `tools` + `tool_choice: { "type": "tool", "name": "rigor_structured_output" }` and extract the tool input JSON cleanly as `GenerateResponse::content` (or native output format if configured).
- **Google Gemini API (`gemini.rs`):**
  - Endpoint: `<base_url>/v1beta/models/<model>:generateContent` using `x-goog-api-key`.
  - Map `system` instruction and `contents` (`user`/`model` roles).
  - When `GenerateRequest::schema` is `Some(schema)`: set `generationConfig.responseMimeType = "application/json"` and `generationConfig.responseSchema`.

### 3.4 Decision Model Invocation (`MultiProviderRouter::decide`)
- Implement `LlmProvider::decide` in `lib.rs`:
  - Construct a focused, concise prompt containing: original user prompt summary, candidate output (bounded), formatted `ValidationIssue` trace, and attempt number.
  - Attach the fixed `RouterAction` JSON Schema (`RetrySameModel`, `EscalateModel`, `Abort`) so the decision model is schema-constrained!
  - Parse the decision response into `RouterAction`; if the decision model itself emits malformed JSON (e.g., on an adapter without strict schema support), fall back gracefully to `RouterAction::RetrySameModel` (or `Abort` on fatal config error) with a warning trace rather than crashing the pipeline.

### 3.5 Automatic Failover (`failover.rs`)
- Detect transient upstream failures: HTTP `429` (rate limit), `500`, `502`, `503`, `529` (overloaded), or network timeouts.
- Respect `[models].fallback` list from `RigorConfig`: if primary model fails with transient error, attempt fallback models sequentially, recording which model ultimately succeeded in `GenerateResponse::model_used`.
- Never log raw API keys or auth headers on HTTP error responses!

---

## Verification & Acceptance Criteria
- Unit & mock-HTTP tests (using a local `tokio`/`axum` or `wiremock` / `httpmock` test server—no external network needed):
  - `model_spec`: parses `provider/model`, `openrouter/org/model`, and unprefixed defaults.
  - `byok`: verifies request header overrides env var, and error messages / debug formatting never expose secrets.
  - `openai`, `anthropic`, `gemini`: verify outgoing HTTP paths, auth headers, `system` prompt mapping, and JSON schema attachment against mock HTTP servers.
  - `decide`: verifies `RouterAction` deserialization for all 3 variants (`retry_same_model`, `escalate_model`, `abort`).
  - `failover`: simulates primary returning `429` and verifies automatic failover to fallback model returning `200`.
- Gate commands:
  - `cargo fmt --all -- --check`
  - `cargo clippy --workspace --all-targets -- -D warnings`
  - `cargo test --workspace`
