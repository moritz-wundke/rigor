# Phase 8: SQLite Telemetry, Adaptive Micro-Hints & DPO/SFT Dataset Factory

**Crate Focus:** New crate `crates/rigor-telemetry` + wiring into `rigor-core`, `rigor-proxy`, and `rigor-cli`
**Dependencies:** Phases 5, 6, and 7 (`ExecutionEngine`, `rigor-proxy`, `rigor-cli` hooks & MCP).

---

## Objective
Implement zero-bloat **Process-in-the-Loop (PITL) telemetry** backed by local SQLite (`.rigor/telemetry.db` in WAL mode via `rusqlite` `bundled`):
1. **Adaptive Context Injection ("Just-in-Time Micro-Hints"):** Track rolling per-rule failure rates per `(model_id, path_pattern, rule_id)` and inject compact micro-hints (`~35 tokens`) *only* when a model has a chronic blind spot (`fail_rate >= 40%` over `min_samples >= 5` in a rolling window of `30` runs), automatically decaying back to `0` tokens once the model stops failing.
2. **Automatic Training Data Factory:** Capture verified `(prompt, rejected_output, chosen_output, diagnostics)` repair pairs whenever Attempt 1 fails and a subsequent attempt passes (in `ExecutionEngine`, `rigor-proxy`, and `rigor hook`).
3. **CLI & MCP Integration:** Expose `rigor stats`, `rigor export-dataset --format dpo|sft`, and MCP `get_adaptive_hints`.

---

## Deliverables & Exact File Structure

```text
crates/rigor-telemetry/
├── Cargo.toml                  # Depends on rigor-core, rusqlite (bundled), serde, serde_json, thiserror
└── src/
    ├── lib.rs                  # Public exports
    ├── store.rs                # TelemetryStore, gate_events & repair_traces schema, adaptive hint selector & auto-decay
    └── export.rs               # DPO & SFT JSONL dataset exporter (filtered by rule/model)
```
Plus updates to:
- `Cargo.toml` (add `crates/rigor-telemetry` + `rusqlite = { version = "0.32", features = ["bundled"] }`)
- `crates/rigor-core` (abstract `TelemetrySink` trait so `ExecutionEngine` can:
  1. fetch adaptive micro-hints before Attempt 0 (`adaptive_hints_injected`),
  2. record per-rule outcomes on every attempt,
  3. capture `first_failed_candidate` + `first_failed_diagnostics` on Attempt 0 and persist a verified `(rejected, chosen)` repair trace when a subsequent attempt passes, and
  4. record `gate_overhead_us` and total input/output tokens on `AuditReceipt` — without `rigor-core` depending on SQLite!)
- `crates/rigor-proxy` (optional `telemetry` sink / `telemetry_db` in `ProxyState`, `X-Rigor-Target-Path` header support for adaptive hint injection)
- `crates/rigor-cli` (`--db` global flag defaulting to `.rigor/telemetry.db`, `rigor stats`, `rigor export-dataset`, MCP `get_adaptive_hints`, and `rigor hook` repair-pair capture)

---

## Detailed Requirements

### 8.1 SQLite Store & Schema (`store.rs`)
- Open `.rigor/telemetry.db` with `PRAGMA journal_mode = WAL` (lazily creating `.rigor/`).
- Tables:
  - `gate_events (id, created_at, session_id, model_id, path_pattern, rule_id, passed, attempt, hint_text)` + index `(model_id, path_pattern, rule_id, id DESC)`.
  - `repair_traces (id, created_at, model_id, path_pattern, prompt, rejected_output, chosen_output, diagnostics_json, attempts_to_fix)`.
- `normalize_path_pattern(path: Option<&str>) -> String`: converts concrete file paths into structural glob patterns (e.g., `"src/api/orders.rs"` -> `"src/api/*.rs"`).
- **Privacy & BYOK Hygiene:** Never store HTTP headers, API keys, or `CredentialMap` entries in `telemetry.db`. Provide a config/CLI opt-out for prompt/content capture (`telemetry.capture_repair_pairs = false` if desired).

### 8.2 Adaptive Context Injection & Auto-Decay (`store.rs`)
- `select_adaptive_hints(model_id, file_path, window_size=30, min_samples=5, threshold=0.40, max_hints=3)`:
  - Evaluates `ROW_NUMBER() OVER (PARTITION BY rule_id ORDER BY id DESC)` on `attempt = 0` events matching `model_id` and `(path_pattern OR '*')`.
  - Emits `AdaptiveHint` only when `total >= min_samples` and `failures / total >= threshold`, sorted by highest failure rate first and capped at `max_hints`.
- `render_prompt_injection(model_id, file_path) -> Option<String>`:
  - Returns `None` (`0` tokens injected) when no rule exceeds the threshold.
  - Otherwise returns `[Rigor Adaptive Process Guardrails]:` with 1-line micro-hints.
- `summarize_rules(threshold)`: aggregates `RuleStatRow { rule_id, total_checks, failures, fail_rate, auto_hint_active }` for `rigor stats`.

### 8.3 DPO & SFT Exporter (`export.rs`)
- `ExportFormat::Dpo`: `{ "prompt": ..., "chosen": ..., "rejected": ..., "metadata": { "source_model", "path_pattern", "violated_rules", "attempts_to_fix" } }`
- `ExportFormat::Sft`: `{ "messages": [{ "role": "user", "content": ... }, { "role": "assistant", "content": ... }], "metadata": ... }`
- Supports optional `rule_filter` substring matching against `violated_rules`.

### 8.4 CLI, Proxy & Hook Wiring
- `rigor stats`: prints rule telemetry table (`Rule ID`, `Checks`, `Fail Rate`, `[AUTO-HINT ACTIVE]` vs `[LAZY GATE]`) plus count of ready DPO/SFT repair pairs.
- `rigor export-dataset --format <dpo|sft> -o <PATH> [--rule <FILTER>]`: exports verified repair pairs to JSONL.
- `rigor mcp`: adds `get_adaptive_hints { model_id?, path? }` tool returning active hints or nominal pass status.
- `rigor-proxy`: checks `X-Rigor-Target-Path` header when active rigor level != `Off` and prepends adaptive hints if present; records attempt-0 outcomes and verified repairs.
- `rigor hook`: records gate outcomes on every `post-tool`/`stop`, and uses `last_failed_content` + `last_issues` from the Phase 7 session file to record a verified repair pair when a blocked file passes on the next pass.

---

## Verification & Acceptance Criteria
- Unit & integration tests (`crates/rigor-telemetry/tests/telemetry_tests.rs`):
  - **Cold start:** `< 5` samples returns `None` (`0` tokens injected).
  - **Spike activation:** `4/5` failures (`80% >= 40%`) activates compact micro-hint injection.
  - **Auto-decay:** Following up with `28` passing runs evicts old failures from the `window_size = 30` window (`< 40%`) and drops prompt injection back to `None`.
  - **DPO/SFT export:** Records a self-healed repair pair and verifies valid JSONL output for both `ExportFormat::Dpo` and `ExportFormat::Sft` with `rule_filter`.
- CLI, engine & hook tests:
  - `ExecutionEngine` + `TelemetryStore` integration test (`engine_loop_tests.rs`): Attempt 0 fails -> repeats error -> `decide()` escalates to stronger model -> Attempt 2 passes (`escalated == true`) -> `TelemetryStore::export_training_dataset(..., ExportFormat::Dpo, None)` exports 1 verified repair pair.
  - `rigor hook` fail (exit 2) -> fix -> pass (exit 0) populates `.rigor/telemetry.db` and `rigor stats` / `rigor export-dataset` outputs the captured pair.
  - `rigor mcp` `get_adaptive_hints` returns valid JSON-RPC response.
- Gate commands:
  - `cargo fmt --all -- --check`
  - `cargo clippy --workspace --all-targets -- -D warnings`
  - `cargo test --workspace`
