# Changelog

All notable changes to **Rigor** will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Fixed
- **Agent `Stop` hook no longer validates the final chat reply.** `last_assistant_message`, `response`, and `message` are prose, not artifacts: with a configured output schema (the `rigor init` default) every prose reply failed as invalid JSON, and partial fenced snippets failed the `ast` gate, blocking the turn up to `max_retries` times. `Stop` now validates only an explicit `candidate` or a payload `file_path`, and otherwise runs the `command` gate alone.
- **Pre-tool destructive-SQL check only fires for SQL client invocations.** `DROP TABLE`, `DROP DATABASE`, and `TRUNCATE TABLE` text now blocks a shell command only when it runs a SQL client (`psql`, `mysql`, `mariadb`, `sqlite3`, `duckdb`, `sqlcmd`, `sqlplus`, `snowsql`, `bq`, `clickhouse`, `cockroach`, `usql`, `trino`, `beeline`, `spark-sql`), so `grep 'drop table'` and commit messages pass.

## [1.0.0] - 2026-12-13

### Added
- **Process-in-the-Loop (PITL) Closed-Loop Execution Engine (`rigor-core`):**
  - Strictness levels `off`, `L1`, `L2`, `L3`, and `L4` (multi-sample consensus + deterministic filtering + LLM judge + repair).
  - Surgical diagnostic repair prompts with `rule_id` and `remediation_hint` context, stuck-loop detection, weak-to-strong escalation, and fail-closed / fail-open modes.
  - Inline prompt directives (`/rigor off|L1..L4`, `/strict 0..4`) stripped outside code fences before forwarding upstream.
  - Multi-stage deterministic choreography (`[[stages]]` with `required_prior_stages`, `rigor stage status|run|reset`, and `.rigor/stages.json` lock verification).
- **Deterministic Validators & Built-in Packs (`rigor-validators`):**
  - `schema` (`jsonschema` Draft 2020-12 with JSON Pointer error paths and non-JSON file scoping).
  - `ast` (`tree-sitter` syntax gates for Rust, Python, TypeScript/TSX, C#, and JSON) and `sql` (`sqlparser` blocking `DROP`, `TRUNCATE`, and unconditioned `DELETE`/`UPDATE`).
  - `rhai` sandboxed business-rule invariant evaluator with operation, call-depth, and memory caps (`eval` disabled).
  - `command` workspace build/test gate with process timeouts and JSON compiler diagnostic extraction.
  - `arch-ast` (`TreeSitterGate` configurable S-expression architectural queries).
  - `secrets-scan` & `pii-guard` (`security-all` pack: regex + Shannon entropy secret detection and Luhn/IBAN/SSN checksum-verified PII detection).
  - `unity-architecture` pack (`unity-asmdef` 3-color DFS cycle & layer flow gate, `unity-csharp` `Update`/`FixedUpdate` allocation gate, and `unity-separation` `#if UNITY_EDITOR` & `/Domain/` purity gate).
  - Sandboxed WebAssembly validator plugins (`extism` / Wasmtime with fuel & timeout caps and zero default host filesystem/network access) plus declarative `pack.toml` compilation (`rigor packs list|build|inspect`).
- **Hold-and-Verify HTTP/SSE Proxy (`rigor-proxy`):**
  - Drop-in reverse proxy supporting Anthropic `POST /v1/messages`, OpenAI `POST /v1/chat/completions`, OpenAI `POST /v1/responses`, `GET /v1/models`, and `GET /health`.
  - Streaming SSE Hold-and-Verify mode emitting `: rigor-validating` heartbeats until upstream completions pass verification, plus `X-Rigor-*` request/response headers.
- **Multi-Provider Routing & Zero-Secret BYOK (`rigor-providers`):**
  - Native adapters for Anthropic, OpenAI / OpenAI-compatible endpoints, Google Gemini, and local Ollama with transient failover routing (`429` / `5xx`) and redacted `SecretString` credential wrappers.
- **CLI, MCP Server & Cross-Agent Lifecycle Hooks (`rigor-cli`):**
  - Full CLI (`init`, `validate`/`check`, `run`, `proxy`, `mcp`, `hook`, `install`, `uninstall`, `packs`, `stage`, `stats`, `export-dataset`, `distill`, and `doctor`).
  - Stdio JSON-RPC 2.0 MCP server exposing `verify_output`, `validate_file`, `get_adaptive_hints`, and `verify_stage`.
  - Non-destructive cross-agent installer/uninstaller and hook normalizer (`PreToolUse`, `PostToolUse`, `Stop`, `UserPromptSubmit`) for Claude Code, Cursor, Codex CLI, and Gemini CLI with infinite-loop session guards.
- **SQLite Telemetry, Adaptive Micro-Hints & Wasm Distillation (`rigor-telemetry`, `rigor-distill`, `rigor-rule-vm-guest`):**
  - WAL-mode `.rigor/telemetry.db` (`PRAGMA user_version = 1`), rolling adaptive micro-hints that decay back to `0` tokens on recovery, DPO/SFT JSONL dataset exporter, and false-positive-oracle verified `.wasm` rule distillation (`rigor distill`).
- **Distribution & Benchmarks (`rigor-bench`, `scripts/`, `Dockerfile`):**
  - Reproducible mock, local Ollama, and cloud BYOK benchmark suite (`rigor-bench`).
  - Cross-platform release binaries with SHA-256 checksums, build provenance attestations, verified `install.sh` / `install.ps1` installers, multi-stage `Dockerfile`, and crates.io packages under `rigor-*`.
