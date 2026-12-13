# Contributing to Rigor

Thank you for contributing to **Rigor**!

## Prerequisites

- **Rust `1.85+`** (`rustup toolchain install stable --component rustfmt,clippy`)
- **Python `3.10+`** (optional, for `rigor-bench/scripts/report.py`)
- **Node.js `20+`** (optional, for local Docusaurus docs development in `website/`)

## Workspace Architecture

All crates live under `crates/rigor-*` (plus the non-published `rigor-bench/` harness) with strict unidirectional layering:

- `rigor-core` — Domain types, `rigor.toml` loader, `/rigor` directive parser, `ExecutionEngine`, and multi-stage choreography (`ProcessStateMachine`). Zero network, SQLite, Tree-sitter, or Wasm dependencies.
- `rigor-rule-vm-guest` — Declarative rule-pack manifest types/evaluator and Extism Wasm guest runtime.
- `rigor-telemetry` — SQLite WAL telemetry store (`PRAGMA user_version`), adaptive micro-hints, and DPO/SFT JSONL exporter.
- `rigor-validators` — Deterministic validators (`schema`, `ast`, `sql`, `rhai`, `command`, `arch-ast`, `secrets-scan`, `pii-guard`, `unity-architecture`, and `extism` Wasm host).
- `rigor-providers` — Anthropic, OpenAI-compatible, Gemini, and Ollama adapters with BYOK `SecretString` resolution and transient failover.
- `rigor-distill` — Recurring repair-trace miner, false-positive oracle, and `.wasm` rule-pack emitter.
- `rigor-proxy` — Axum HTTP/SSE Hold-and-Verify reverse proxy.
- `rigor-cli` — `rigor` binary (`init`, `validate`, `run`, `proxy`, `mcp`, `hook`, `install`, `uninstall`, `packs`, `stage`, `stats`, `export-dataset`, `distill`, `doctor`).

## Local Verification Before Opening a PR

Run the standard checks from the repository root:

```bash
# 1. Format & Clippy (-D warnings)
make lint

# 2. Full unit, integration, and binary E2E test suite
make test

# 3. Offline benchmark smoke test
make bench-mock

# 4. Verify crates.io packaging
cargo package --workspace --no-verify --locked

# 5. Build documentation site & check for broken links (if touching docs/ or website/)
make docs-build
```

## Coding Guidelines

- Never log, persist, or include raw API keys or auth headers in error messages, tracing spans, audit JSONL logs, or SQLite tables.
- For CLI and MCP subcommands (`rigor mcp`), keep `stdout` strictly reserved for machine-readable output / JSON-RPC frames and write human diagnostics to `stderr`.
- Accompany every bug fix or new validator rule with deterministic unit or E2E tests covering both passing and failing inputs.
