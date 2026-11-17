# Phase 10: End-to-End Verification, Documentation & Release Packaging

**Scope:** Entire repository (`tests/`, `.github/`, `README.md`, release config)
**Dependencies:** Phases 5, 6, 7, 8, and 9 complete.

---

## Objective
Validate the complete Rigor system end-to-end across all integration modes (HTTP/SSE proxy, cross-agent hooks, MCP server, SQLite telemetry/adaptive hints, and Wasm plugins), harden edge cases, write comprehensive PITL user documentation (`README.md` + example configs), and configure CI + cross-platform release packaging.

---

## Deliverables & Exact File Structure

```text
rigor/
├── README.md                              # Complete PITL user & developer documentation
├── examples/
│   ├── rigor.toml                         # Annotated reference rigor.toml
│   └── invoice.schema.json                # Sample schema matching Rhai invoice example
├── tests/ (or workspace e2e crate/tests)  # Full binary + proxy + hook + MCP + telemetry E2E tests
└── .github/
    └── workflows/
        ├── ci.yml                         # fmt, clippy, workspace test across Linux/macOS/Windows
        └── release.yml                    # Cross-platform binary build & release (cargo-dist / tarballs)
```

---

## Detailed Requirements

### 10.1 End-to-End Verification Suite
Create comprehensive E2E tests exercising the compiled `rigor` binary and `rigor-proxy` together against local mock upstream OpenAI/Anthropic HTTP servers:
1. **Proxy E2E (`rigor proxy`):**
   - Start mock upstream OpenAI & Anthropic servers returning broken JSON on attempt 1 and valid JSON on attempt 2.
   - Start `rigor proxy` on ephemeral port (`--port 0` or assigned free port) with `rigor.toml` configured for L2/L3.
   - Send both non-streaming and `stream: true` requests via `reqwest` with `X-Rigor-Level: L3` and inline `/rigor L2` directives.
   - Assert: verified output, `X-Rigor-Verified: true`, `X-Rigor-Attempts: 2`, directive stripped from upstream request, SSE keep-alives + valid delta stream, BYOK headers never persisted in audit JSONL or `.rigor/telemetry.db`, and adaptive micro-hints activate when threshold is crossed.
2. **Agent Hook E2E (`rigor install` + `rigor hook` + `rigor stats` / `export-dataset`):**
   - Run `rigor init` and `rigor install --all` in a fresh temp repo.
   - Pipe Claude/Codex/Cursor/Gemini hook JSON payloads into `rigor hook` targeting broken and fixed files; verify exit code `2` -> fix -> exit code `0` lifecycle, and verify `rigor stats` & `rigor export-dataset --format dpo` reflect the repaired trace.
3. **MCP Server E2E (`rigor mcp`):**
   - Spawn `rigor mcp` child process, perform `initialize` handshake, call `verify_output` (failing then passing), `validate_file`, and `get_adaptive_hints`, then close stdin cleanly and assert exit code `0`.

### 10.2 Documentation & Examples (`README.md`, `examples/`)
Update `/Users/moritz.wundke/personal/rigor/README.md` with accurate, tested instructions (only documenting flags, paths, and behaviors that actually exist in the implemented code!):
- Process-in-the-Loop (PITL) overview & Why PITL beats prompt-only rules (`CLAUDE.md` zero-token-bloat comparison).
- Quickstart (install/build, `rigor init`, `rigor install --claude` / `--all`, `rigor proxy`).
- Rigor Levels (`L1`–`L4`) and `rigor.toml` configuration reference.
- Wire protocol (`/rigor L3`, `/strict 3`, `X-Rigor-Level`, `X-Rigor-Schema`, `X-Rigor-Fail-Mode`, `X-Rigor-Target-Path`).
- Multi-model & BYOK setup (Anthropic, OpenAI, Gemini, DeepSeek, Ollama, header passthrough).
- Cross-agent & IDE integration guide (Claude Code, Codex CLI, Cursor, Gemini CLI, JetBrains ACP, VS Code / Windsurf / Zed via MCP or Proxy).
- Telemetry, Adaptive Micro-Hints, `rigor stats`, DPO/SFT export, Wasm plugin authoring, `rigor distill`, and `rigor-bench`.
- Security & BYOK guarantees.

### 10.3 CI & Release Automation (`.github/workflows/`)
- `ci.yml`:
  - Runs on `push` and `pull_request` across `ubuntu-latest`, `macos-latest`, and `windows-latest`.
  - Steps: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`.
- `release.yml` (tag push `v*`):
  - Builds release binaries (`cargo build --release`) for `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`, `x86_64-apple-darwin`, `aarch64-apple-darwin`, `x86_64-pc-windows-msvc` (or `cargo-dist` configuration) and packages archives + SHA256 checksums.

---

## Final Release Readiness Gate
Before declaring the core v0.1 release complete, run and verify **all** of the following locally on the final commit:
1. `cargo fmt --all -- --check`
2. `cargo clippy --workspace --all-targets -- -D warnings`
3. `cargo test --workspace` (every unit, integration, and E2E test passes with zero skipped/ignored failures)
4. `cargo build --release` succeeds cleanly and `./target/release/rigor --help` shows all subcommands (`init`, `validate`, `run`, `proxy`, `mcp`, `hook`, `install`, `stats`, `export-dataset`, `distill`).
