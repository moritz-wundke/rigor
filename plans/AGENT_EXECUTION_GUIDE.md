# Rigor — End-to-End Agent Execution Guide

This guide coordinates coding agents building **Rigor**, a dual-mode (HTTP/SSE proxy + coding agent skill/hook/MCP) deterministic AI validation and closed-loop verification framework in Rust, based on [Deterministic AI Validation and Loop Frameworks.md](file:///Users/moritz.wundke/personal/rigor/plans/Deterministic%20AI%20Validation%20and%20Loop%20Frameworks.md).

---

## 1. System Architecture & Crate Dependency DAG

Rigor compiles into a single cross-platform binary (`rigor`) from the Rust workspace (plus `rigor-bench` and `rigor-rule-vm-guest`):

```text
                       ┌──────────────────┐
                       │    rigor-cli     │  Binary (`rigor`): CLI, MCP server,
                       │  (assets/ embedded)│  hooks, installer, stats, distill
                       └────────┬─────────┘
   ┌────────────────────┬───────┴──────────┬──────────────────┬─────────────────┐
   ▼                    ▼                  ▼                  ▼                 ▼
┌───────────┐  ┌──────────────┐  ┌──────────────────┐ ┌──────────────┐ ┌──────────────┐
│rigor-proxy│  │rigor-providers│ │ rigor-validators │ │rigor-telemetry│ │rigor-distill │
│Axum HTTP/ │  │Anthropic,    │  │ jsonschema, rhai,│ │SQLite WAL,   │ │TraceMiner,   │
│SSE Hold-  │  │OpenAI, BYOK, │  │ tree-sitter, sql,│ │AdaptiveHints,│ │FP Oracle,    │
│and-Verify │  │Gemini, Local │  │ command, extism  │ │DPO/SFT export│ │.wasm emitter │
└─────┬─────┘  └──────┬───────┘  └────────┬─────────┘ └──────┬───────┘ └──────┬───────┘
      └───────────────┼───────────────────┼──────────────────┼────────────────┘
                      ▼                   ▼                  ▼
              ┌──────────────────────────────────────────────────┐
              │                   rigor-core                     │
              │ Config, directives, traits, ExecutionEngine, L1-4│
              └──────────────────────────────────────────────────┘
```

### Strict Layering Rules (No Circular Dependencies)
1. `rigor-core` has **zero** HTTP client, web server, tree-sitter, SQLite, Wasm, or scripting dependencies.
2. `rigor-validators` depends **only** on `rigor-core` + validator libraries (and optional `extism` Wasm host).
3. `rigor-providers` depends **only** on `rigor-core` + HTTP/TLS/streaming libraries.
4. `rigor-telemetry` depends **only** on `rigor-core` + `rusqlite` (`bundled`) for local `.rigor/telemetry.db` persistence.
5. `rigor-distill` depends on `rigor-core`, `rigor-telemetry`, and rule evaluators (`rhai`, `tree-sitter`, `sha2`) for offline `.wasm` rule pack synthesis.
6. `rigor-proxy` depends on `rigor-core`, `rigor-validators`, `rigor-providers`, and optionally `rigor-telemetry`.
7. `rigor-cli` wires all crates together and embeds `crates/rigor-cli/assets/` templates (and prebuilt `rigor_rule_vm_guest.wasm` when enabled) via `include_str!` / `include_bytes!`.

---

## 2. Phase Map & Execution Order

Execute phases in dependency order. Phases marked as parallel-capable may be delegated to separate agents on branched workspaces once their upstream dependencies pass.

| Phase | Spec File | Focus | Depends On | Parallelizable With | Status |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **Phase 1** | [phase-01-workspace-and-config.md](file:///Users/moritz.wundke/personal/rigor/plans/phases/phase-01-workspace-and-config.md) | Cargo workspace, `rigor-core` traits, `RigorConfig`, precedence, directive parser | — | — | Done |
| **Phase 2** | [phase-02-deterministic-validators.md](file:///Users/moritz.wundke/personal/rigor/plans/phases/phase-02-deterministic-validators.md) | `rigor-validators`: `jsonschema`, `tree-sitter`, `sqlparser`, `rhai`, command runner | Phase 1 | Phase 3 | Done |
| **Phase 3** | [phase-03-providers-and-byok.md](file:///Users/moritz.wundke/personal/rigor/plans/phases/phase-03-providers-and-byok.md) | `rigor-providers`: OpenAI, Anthropic, Gemini, Ollama, BYOK secrets, failover | Phase 1 | Phase 2 | Done |
| **Phase 4** | [phase-04-decision-loop-and-consensus.md](file:///Users/moritz.wundke/personal/rigor/plans/phases/phase-04-decision-loop-and-consensus.md) | `ExecutionEngine` state machine, stuck detection, L3 decision router, L4 consensus | Phases 1, 2, 3 | — | Done |
| **Phase 5** | [phase-05-http-sse-proxy.md](file:///Users/moritz.wundke/personal/rigor/plans/phases/phase-05-http-sse-proxy.md) | `rigor-proxy`: Axum `/v1/messages` & `/v1/chat/completions`, Hold-and-Verify SSE, audit logs | Phase 4 | Phase 6 | Done |
| **Phase 6** | [phase-06-cli-and-mcp-server.md](file:///Users/moritz.wundke/personal/rigor/plans/phases/phase-06-cli-and-mcp-server.md) | `rigor init` (preset auto-detect), `validate`/`check`, `run`, `proxy`, `rigor mcp` stdio server | Phases 4, 5 | Phase 7 (after CLI skeleton) | Next |
| **Phase 7** | [phase-07-cross-agent-hooks-and-installer.md](file:///Users/moritz.wundke/personal/rigor/plans/phases/phase-07-cross-agent-hooks-and-installer.md) | `rigor hook` (Claude, Codex, Cursor, Gemini), session loop guard, `rigor install`, PITL `assets/` | Phase 6 | Phase 8 | Pending |
| **Phase 8** | [phase-08-telemetry-and-adaptive-hints.md](file:///Users/moritz.wundke/personal/rigor/plans/phases/phase-08-telemetry-and-adaptive-hints.md) | `rigor-telemetry` SQLite store, Adaptive Micro-Hints, `ExecutionEngine` DPO/SFT capture, `stats`, `export-dataset` | Phases 5, 6, 7 | — | Pending |
| **Phase 9** | [phase-09-wasm-plugins-and-benchmarks.md](file:///Users/moritz.wundke/personal/rigor/plans/phases/phase-09-wasm-plugins-and-benchmarks.md) | `extism` Wasm host (`wasm.rs`), `rigor-rule-vm-guest`, `rigor-distill` (`rigor distill`), and `rigor-bench` suite | Phases 2, 4, 8 | — | Pending |
| **Phase 10** | [phase-10-e2e-verification-docs-and-release.md](file:///Users/moritz.wundke/personal/rigor/plans/phases/phase-10-e2e-verification-docs-and-release.md) | Workspace E2E suite, mock HTTP + hook/telemetry/distill fixtures, PITL `README.md`, CI & release | Phases 6–9 | — | Pending |
| **Phase 11** | [phase-11-out-of-the-box-packs-and-choreography.md](file:///Users/moritz.wundke/personal/rigor/plans/phases/phase-11-out-of-the-box-packs-and-choreography.md) | Out-of-the-Box Validator Packs (Tree-sitter S-expr rules, Secret/PII scanner, Unity C#/.asmdef pack) & Multi-Stage Process Choreography | Phase 10 | — | Pending (Post-v0.1 Packs) |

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

## 4. Think Before Coding

**Don't assume. Don't hide confusion. Surface tradeoffs.**

Before implementing:
- State your assumptions explicitly. If uncertain, ask.
- If multiple interpretations exist, present them - don't pick silently.
- If a simpler approach exists, say so. Push back when warranted.
- If something is unclear, stop. Name what's confusing. Ask.
- Ensure your system design is compatible with runtime feature flagging if the scope size would require it or the feature contains inherent risks

## 5. Simplicity First

**Minimum code that solves the problem. Nothing speculative.**

- No features beyond what was asked.
- No abstractions for single-use code.
- No "flexibility" or "configurability" that wasn't requested.
- No error handling for impossible scenarios.
- If you write 200 lines and it could be 50, rewrite it.

Ask yourself: "Would a senior engineer say this is overcomplicated?" If yes, simplify.

## 6. Surgical Changes

**Touch only what you must. Clean up only your own mess.**

When editing existing code:
- Don't "improve" adjacent code, comments, or formatting.
- Don't refactor things that aren't broken.
- Match existing style, even if you'd do it differently.
- If you notice unrelated dead code, mention it - don't delete it.

When your changes create orphans:
- Remove imports/variables/functions that YOUR changes made unused.
- Don't remove pre-existing dead code unless asked.

The test: Every changed line should trace directly to the user's request.

## 7. Goal-Driven Execution

**Define success criteria. Loop until verified.**

Transform tasks into verifiable goals:
- "Add validation" → "Write tests for invalid inputs, then make them pass"
- "Fix the bug" → "Write a test that reproduces it, then make it pass"
- "Refactor X" → "Ensure tests pass before and after"

For multi-step tasks, state a brief plan:
```
1. [Step] → verify: [check]
2. [Step] → verify: [check]
3. [Step] → verify: [check]
```

Strong success criteria let you loop independently. Weak criteria ("make it work") require constant clarification.