# Phase 6: Core CLI Commands & MCP Server

**Crate Focus:** `crates/rigor-cli` (CLI subcommands + stdio MCP server)
**Dependencies:** Phases 4 & 5 (`rigor-core`, `rigor-validators`, `rigor-providers`, `rigor-proxy`).

---

## Objective
Implement the `rigor` CLI binary (`clap` derive) covering `init`, `validate` (alias `check`), `run`, `proxy`, and `mcp` (Model Context Protocol stdio server), wiring together all lower crates cleanly.

---

## Deliverables & Exact File Structure

```text
crates/rigor-cli/
├── Cargo.toml
└── src/
    ├── main.rs                # Entrypoint, tracing initialization, CLI dispatch & exit codes
    ├── cli.rs                 # Clap command/subcommand definitions
    ├── cmd_init.rs            # `rigor init` (scaffolds rigor.toml + schemas/output.schema.json)
    ├── cmd_validate.rs        # `rigor validate` / `rigor check` (offline deterministic validation)
    ├── cmd_run.rs             # `rigor run` (single-shot prompt through ExecutionEngine)
    ├── cmd_proxy.rs           # `rigor proxy` (starts rigor-proxy HTTP/SSE server)
    └── mcp.rs                 # `rigor mcp` (JSON-RPC 2.0 stdio MCP server)
```
(Note: `cmd_hook.rs` and `cmd_install.rs` will be added in Phase 7; reserve their subcommands or add stubs if helpful.)

---

## Detailed Requirements

### 6.1 CLI Structure (`cli.rs`, `main.rs`)
- Global flags:
  - `--config <PATH>` (override `./rigor.toml`)
  - `--level <L1|L2|L3|L4|off>`
  - `--verbose` / `-v` (controls `tracing_subscriber` stderr logging — **CRITICAL:** when running `rigor mcp`, logs MUST go strictly to `stderr` so `stdout` remains pure JSON-RPC!).
- Subcommands:
  1. `rigor init [--force] [--preset <auto|generic|json|rust|python|typescript|sql|fintech>]` (also alias `--template`):
     - `auto` inspects workspace markers (`Cargo.toml` -> `rust`, `pyproject.toml`/`requirements.txt` -> `python`, `package.json`/`tsconfig.json` -> `typescript`, else `generic`).
  2. `rigor validate` (visible alias `check`):
     - `--file <PATH>` or `--stdin`
     - `--schema <PATH>`
     - `--lang <rust|python|typescript|sql|json>`
     - `--json` (machine-readable `ValidationIssue` JSON output)
     - Prints crisp PITL status summary with microsecond validation timing (`[RIGOR L2] ✓ Verified (140µs)` / `✗ Failed (...)`) to `stderr` (or machine JSON to `stdout` under `--json`).
     - Exits `0` on pass, `1` on validation failure (or `2` when `--hook-style` / hook mode is used).
  3. `rigor run <PROMPT>` (or `--prompt-file <PATH>`):
     - Executes `ExecutionEngine::run` end-to-end using BYOK env keys and prints verified output to `stdout` (and optional `--audit` / microsecond PITL summary to `stderr`).
  4. `rigor proxy [--host 127.0.0.1] [--port 8787]` (also `--bind <HOST:PORT>`):
     - Loads `RigorConfig`, constructs `ValidatorRegistry` + `MultiProviderRouter` + `ExecutionEngine`, and serves `rigor-proxy` with graceful `Ctrl+C` (`tokio::signal::ctrl_c`) shutdown.
  5. `rigor mcp [--workspace <PATH>]`:
     - Starts the stdio MCP server.

### 6.2 `rigor init` (`cmd_init.rs`)
- Writes a clean, well-commented starter `rigor.toml` and `schemas/output.schema.json` in the current working directory.
- Refuses to overwrite existing files unless `--force` is passed.
- Presets adjust `[validators.ast].languages`, `[validators.rhai].script`, and `[validators.command].cmd` appropriately (e.g., `cargo check --message-format=json` for `rust`, invoice ledger rules for `fintech`).

### 6.3 `rigor mcp` Stdio Server (`mcp.rs`)
Implement a clean, zero-bloat **Model Context Protocol (JSON-RPC 2.0 over newline-delimited stdin/stdout)** server supporting:
- `initialize` -> returns MCP `protocolVersion`, `capabilities: { "tools": {} }`, `serverInfo: { "name": "rigor", "version": "..." }`.
- `notifications/initialized` -> handled silently (no response).
- `tools/list` -> exposes two tools:
  1. `verify_output`:
     - Input schema: `{ candidate: string (required), level?: string, schema?: object, language?: string, file_path?: string }`
     - Runs `ValidatorRegistry` against `candidate` (and optionally runs repair loop if `auto_repair: true` is requested and credentials exist, defaulting to deterministic validation).
     - Returns `{ content: [{ type: "text", text: ... }], isError: !passed }`.
  2. `validate_file`:
     - Input schema: `{ path: string (required), level?: string }`
     - Reads the target file safely (canonicalized within workspace root — reject path traversal outside workspace!) and runs deterministic validators for that file's language/config.
- `tools/call` -> dispatches to `verify_output` / `validate_file` and handles unknown methods/tools with proper JSON-RPC error codes (`-32601`, `-32602`).

---

## Verification & Acceptance Criteria
- CLI integration tests (`crates/rigor-cli/tests/cli_basic.rs`):
  - `rigor init` inside a `tempfile::TempDir` creates `rigor.toml` and `schemas/output.schema.json`; re-running without `--force` fails cleanly.
  - `rigor validate --file valid.json` exits `0`; `rigor validate --file invalid.json --json` exits non-zero and outputs valid JSON containing `ValidationIssue`s.
  - `rigor mcp`: spawn child process or test stdio handler directly with `initialize` -> `tools/list` -> `tools/call` (`verify_output` on valid & invalid payloads), asserting strict valid JSON-RPC lines on `stdout` with zero stray log lines.
- Gate commands:
  - `cargo fmt --all -- --check`
  - `cargo clippy --workspace --all-targets -- -D warnings`
  - `cargo test --workspace`
