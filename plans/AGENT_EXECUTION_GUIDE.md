# Rigor — End-to-End Agent Execution Guide

This guide coordinates coding agents building **Rigor**, a dual-mode (HTTP/SSE proxy + coding agent skill/hook/MCP) deterministic AI validation and closed-loop verification framework in Rust, based on [Deterministic AI Validation and Loop Frameworks.md](file:///Users/moritz.wundke/personal/rigor/plans/Deterministic%20AI%20Validation%20and%20Loop%20Frameworks.md).

---

## 1. System Architecture & Crate Dependency DAG

Rigor compiles into a single cross-platform binary (`rigor`) from a 5-crate Rust workspace:

```text
                       ┌──────────────────┐
                       │    rigor-cli     │  Binary (`rigor`): CLI, MCP server,
                       │  (assets/ embedded)│  cross-agent hooks, installer
                       └────────┬─────────┘
             ┌──────────────────┼──────────────────┐
             ▼                  ▼                  ▼
    ┌─────────────────┐ ┌──────────────┐ ┌───────────────────┐
    │   rigor-proxy   │ │rigor-providers│ │ rigor-validators  │
    │ Axum HTTP/SSE   │ │ Anthropic,   │ │ jsonschema, rhai, │
    │ Hold-and-Verify │ │ OpenAI, BYOK │ │ tree-sitter, sql, │
    └────────┬────────┘ │ Gemini,Local │ │ sandboxed command │
             │          └──────┬───────┘ └─────────┬─────────┘
             └─────────────────┼───────────────────┘
                               ▼
                       ┌──────────────────┐
                       │    rigor-core    │  Config, precedence, directives,
                       │                  │  Validator & LlmProvider traits,
                       └──────────────────┘  ExecutionEngine, L1–L4, Consensus
```

### Strict Layering Rules (No Circular Dependencies)
1. `rigor-core` has **zero** HTTP client, web server, tree-sitter, or scripting dependencies.
2. `rigor-validators` depends **only** on `rigor-core` + validator libraries.
3. `rigor-providers` depends **only** on `rigor-core` + HTTP/TLS/streaming libraries.
4. `rigor-proxy` depends on `rigor-core`, `rigor-validators`, and `rigor-providers` (or receives trait objects constructed from them).
5. `rigor-cli` wires all crates together and embeds `assets/` templates via `include_str!`.

---

## 2. Phase Map & Execution Order

Execute phases in dependency order. Phases marked as parallel-capable may be delegated to separate agents on branched workspaces once their upstream dependencies pass.

| Phase | Spec File | Focus | Depends On | Parallelizable With |
| :--- | :--- | :--- | :--- | :--- |
| **Phase 1** | [phase-01-workspace-and-config.md](file:///Users/moritz.wundke/personal/rigor/plans/phases/phase-01-workspace-and-config.md) | Cargo workspace, `rigor-core` traits, `RigorConfig`, precedence, directive parser | — | — |
| **Phase 2** | [phase-02-deterministic-validators.md](file:///Users/moritz.wundke/personal/rigor/plans/phases/phase-02-deterministic-validators.md) | `rigor-validators`: `jsonschema`, `tree-sitter`, `sqlparser`, `rhai`, command runner | Phase 1 | Phase 3 |
| **Phase 3** | [phase-03-providers-and-byok.md](file:///Users/moritz.wundke/personal/rigor/plans/phases/phase-03-providers-and-byok.md) | `rigor-providers`: OpenAI, Anthropic, Gemini, Ollama, BYOK secrets, failover | Phase 1 | Phase 2 |
| **Phase 4** | [phase-04-decision-loop-and-consensus.md](file:///Users/moritz.wundke/personal/rigor/plans/phases/phase-04-decision-loop-and-consensus.md) | `ExecutionEngine` state machine, stuck detection, L3 decision router, L4 consensus | Phases 1, 2, 3 | — |
| **Phase 5** | [phase-05-http-sse-proxy.md](file:///Users/moritz.wundke/personal/rigor/plans/phases/phase-05-http-sse-proxy.md) | `rigor-proxy`: Axum `/v1/messages` & `/v1/chat/completions`, Hold-and-Verify SSE, audit logs | Phase 4 | Phase 6 |
| **Phase 6** | [phase-06-cli-and-mcp-server.md](file:///Users/moritz.wundke/personal/rigor/plans/phases/phase-06-cli-and-mcp-server.md) | `rigor init`, `validate`/`check`, `run`, `proxy` wiring, `rigor mcp` stdio server | Phases 4, 5 | Phase 7 (after CLI skeleton) |
| **Phase 7** | [phase-07-cross-agent-hooks-and-installer.md](file:///Users/moritz.wundke/personal/rigor/plans/phases/phase-07-cross-agent-hooks-and-installer.md) | `rigor hook` (Claude, Codex, Cursor, Gemini), session loop guard, `rigor install`, `assets/` | Phase 6 | — |
| **Phase 8** | [phase-08-e2e-verification-docs-and-release.md](file:///Users/moritz.wundke/personal/rigor/plans/phases/phase-08-e2e-verification-docs-and-release.md) | Workspace E2E suite, mock HTTP + hook fixtures, `README.md`, CI & `cargo-dist` release | Phases 5, 6, 7 | — |

---

## 3. Shared Engineering Conventions for All Agents

1. **Rust Edition & Toolchain:** Use Rust 2021 or 2024 edition consistently in workspace `Cargo.toml` (target `rust-version = "1.85"` or current installed toolchain). Verify crate APIs against the resolved crate versions in `Cargo.lock` rather than guessing outdated signatures.
2. **Error Handling:**
   - Library crates (`rigor-core`, `rigor-validators`, `rigor-providers`, `rigor-proxy`) use `thiserror` with strongly typed error enums.
   - Binary crate (`rigor-cli`) may use `anyhow` at the top level while converting hook/exit codes explicitly (`ExitCode::from(2)` for hook validation blocks).
3. **Security & BYOK Hygiene (Non-Negotiable):**
   - Never serialize, log, print in `Debug`, or write API keys / `Authorization` / `x-api-key` headers to disk, audit JSONL files, or stderr traces.
   - Wrap secrets in a zero-leak `SecretString` (custom struct implementing redacted `Debug`/`Display` or the `secrecy` crate).
   - Command validators (`[validators.command]`) must enforce explicit timeouts and kill child process trees on timeout.
   - Rhai scripts must enforce max operations and max recursion depth to prevent DoS.
4. **Non-Destructive Config Installation:**
   - `rigor install` must parse existing `.claude/settings.json`, `.codex/hooks.json`, `.cursor/hooks.json`, `.gemini/settings.json`, and MCP config JSON files and **merge** Rigor hooks/servers rather than overwriting unrelated user settings.
5. **Phase Completion Gate (Mandatory Before Handover):**
   Every agent completing a phase MUST run and observe passing output for:
   - `cargo fmt --all -- --check`
   - `cargo clippy --workspace --all-targets -- -D warnings`
   - `cargo test --workspace` (plus any phase-specific integration tests listed in the phase spec)
   - Never skip tests, relax assertions, or mark a phase done with failing compiler/clippy warnings.
