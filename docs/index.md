---
id: index
slug: /
title: Introduction to Rigor
sidebar_label: Introduction
sidebar_position: 1
---

# Rigor

**Process-in-the-Loop (PITL) deterministic verification engine, OpenAI/Anthropic Hold-and-Verify proxy, MCP server, and cross-agent lifecycle hook runner.**

Instead of hoping prompts like *"please output valid JSON and follow all architectural rules"* stick across long sessions, Rigor puts sub-millisecond deterministic gates **inside** the execution loop (`Generate → Validate → Decide → Repair`). Start out of the box with **built-in validator packs** (multi-language AST & architecture, Unity C# / `.asmdef` gates, secret & PII scanning, safe SQL, JSON Schema) and extend to any domain with **pluggable Rhai invariants, CLI build/test commands, and sandboxed WebAssembly plugins**.

:::tip Ready to try it hands-on?
Jump straight to the **[5-Minute Quickstart](./quickstart.mdx)** to install `rigor`, wire up your coding agents, and run your first `<1ms` deterministic checks.
:::

---

## Why PITL vs. Prompt-Only Rules (`CLAUDE.md` / System Prompts)

Prompt files and system instructions degrade as context windows fill up—and charge you thousands of input tokens on every turn whether a rule is relevant or not. Rigor enforces invariants deterministically at runtime with near-zero token cost:

| Approach | Token Overhead on Every Turn | Deterministic Guarantee | Self-Healing & Escalation | Offline Training Data |
| :--- | :--- | :--- | :--- | :--- |
| **Prompt-only** (`CLAUDE.md` / rules) | **High** (thousands of tokens permanently) | **Probabilistic** (models still drift) | Manual re-prompting | None |
| **Rigor PITL** | **~0 tokens** unless a chronic blind spot triggers (`~35` tokens via Adaptive Hints) | **100%** against JSON Schema, Tree-sitter AST, `sqlparser`, Rhai, commands, and Wasm | Automatic surgical repair loop + weak-to-strong escalation + fail-closed `422` / exit `2` | Captures verified `(rejected, chosen)` DPO & SFT JSONL pairs in `.rigor/telemetry.db` |

---

## How the Process-in-the-Loop Engine Works

```mermaid
flowchart LR
  P["Prompt + Adaptive Hints (~0-35 tok)"] --> G["Generate (LLM / Agent Edit)"]
  G --> V["Deterministic Gates (&lt;1ms)"]
  V -- "Pass" --> O["Verified Output + Telemetry"]
  V -- "Fail" --> D["Decision Router"]
  D -- "Retry" --> R["Surgical Repair Prompt"]
  D -- "Stuck / Threshold" --> E["Escalate to Stronger Model"]
  R --> G
  E --> G
```

1. **Zero-Token Lazy Gates by Default:** Validators stay out of your prompt (`0` tokens) until needed.
2. **Sub-Millisecond Verification:** Every candidate response or file edit runs through configured gates—JSON Schema, Tree-sitter AST (`rust`, `python`, `typescript`, `c_sharp`, `json`), `sqlparser` destructive-SQL blocking, Rhai cross-field scripts, security/PII scanners, Unity architecture packs, shell build/test commands, and sandboxed Wasm rules.
3. **Surgical Self-Healing & Escalation:** When a gate fails, Rigor feeds exact line/column diagnostics and remediation hints back into a repair turn—or escalates from a fast generator model to a stronger frontier model (`L3`/`L4`) when stuck.
4. **Adaptive Micro-Hints & Distillation:** SQLite telemetry (`.rigor/telemetry.db`) tracks attempt-0 failure rates per `(model, path_pattern, rule)`. Only chronic blind spots (`>= 40%` fail rate over `>= 5` runs) inject a compact `~35`-token hint, which automatically decays back to `0` tokens once the model recovers. Verified `(rejected, chosen)` repair pairs can be exported for DPO/SFT fine-tuning or distilled into `.wasm` packs.

---

## Four Ways to Use Rigor

One `rigor.toml` powers every surface across local coding agents, backend LLM services, and CI:

- **Cross-Agent Lifecycle Hooks (`rigor install` / `rigor hook`):** Non-destructively wires into **Claude Code**, **Cursor**, **Codex CLI**, and **Gemini CLI**. Blocks broken edits (`exit 2`) and returns line-accurate diagnostics so the agent repairs its own code immediately.
- **Hold-and-Verify HTTP/SSE Proxy (`rigor proxy`):** Drop-in reverse proxy for OpenAI (`/v1/chat/completions`, `/v1/responses`) and Anthropic (`/v1/messages`) SDKs. Even on `"stream": true` SSE requests, Rigor holds unverified chunks while sending `: rigor-validating` heartbeats, repairs failures upstream, and streams only verified completions.
- **MCP Server (`rigor mcp`):** Exposes `verify_output`, `validate_file`, `get_adaptive_hints`, and `verify_stage` over stdio JSON-RPC 2.0.
- **Offline CLI & Multi-Stage Choreography (`rigor validate` / `rigor stage`):** Validate individual files, `stdin` payloads, recursive directory trees (`rigor validate src/`), or ordered multi-stage DAG pipelines (`[[stages]]`) with zero network calls or API keys.

---

## Strictness Levels at a Glance (`off`, `L1`–`L4`)

| Level | Description | Default Validators | Decision Model |
| :--- | :--- | :--- | :--- |
| `off` | Zero-overhead upstream passthrough | None | Disabled |
| `L1` | Fast syntactic / structural check | `schema` | Disabled (`1` retry) |
| `L2` | **Default** standard semantic check | `schema`, `ast` (`sql`), `rhai` | Stuck-loop fallback (`3` retries) |
| `L3` | Verified build/test + decision routing | `schema`, `ast` (`sql`), `rhai`, `command` | Enabled + escalation (`4` retries) |
| `L4` | Multi-sample consensus + filter + judge + repair | `schema`, `ast` (`sql`), `rhai`, `command` | Enabled (`consensus_samples = 3`) |

Override strictness anytime via `rigor.toml`, `--level L3`, HTTP header `X-Rigor-Level: L3`, or inline prompt directives (`/rigor L3`, `/strict 3`) that are automatically stripped before reaching the model.

---

## Multi-Provider Routing & Zero-Secret BYOK

Model identifiers use `<provider>/<model>`—for example `anthropic/claude-sonnet-4-6`, `openai/gpt-4o`, `gemini/gemini-2.5-flash`, or local `ollama/qwen2.5-coder:7b`.

Credentials resolve per request (incoming `Authorization` / `x-api-key` / `x-goog-api-key` / `X-Provider-Key-<provider>` headers → custom `api_key_env` → standard `ANTHROPIC_API_KEY` / `OPENAI_API_KEY` / `GEMINI_API_KEY` env vars), stay wrapped in redacted `SecretString` containers, and are **never** written to `stdout`, `stderr`, `.rigor/audit.jsonl`, or `.rigor/telemetry.db`.

---

## Benchmarks (`rigor-bench`)

Rigor ships with reproducible benchmark tracks (`01_nested_schema.jsonl`, `02_safe_sql.jsonl`, `03_rust_ts_ast.jsonl`) comparing raw cheap models, raw frontier models, naive blind retries, and closed-loop `rigor-l3`:

```bash
make bench-mock
# Live local (Ollama) or cloud (BYOK) targets:
# make bench-free
# make bench-cloud
```

Sample `--mock` benchmark output (`6` tasks × `4` arms = `24` runs):

| Arm | Tasks | Pass Rate | Avg Attempts | Escalation % | Cost / 1k Verified (USD) | p50 Gate Overhead (µs) |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| `cheap-raw` | 6 | 0.0% | 1.0 | 0.0% | N/A | 0.0 |
| `frontier-raw` | 6 | 83.3% | 1.0 | 0.0% | $24.3000 | 0.0 |
| `naive-retry` | 6 | 0.0% | 1.0 | 0.0% | N/A | 1.0 |
| **`rigor-l3`** | **6** | **100.0%** | **2.0** | **0.0%** | **$1.6800** | **168.0** |

---

## Where to Go Next

1. **[Run Rigor in 5 Minutes](./quickstart.mdx)** — Install `rigor`, scaffold a workspace, hook your coding agents, and run offline + closed-loop checks end to end.
2. **[4 Ways to Run Rigor](./modes.md)** — Copy-paste setups for Agent Hooks, the Hold-and-Verify HTTP/SSE Proxy, MCP Server, and CI / Stage Choreography.
3. **[Samples](./samples/index.md)** — Concise end-to-end recipes (Fintech Rhai invariants, Safe SQL migrations, Agent Hook self-repair, Unity architecture gates).
4. **[Configuration & Validator Packs](./configuration.md)** — Configure `rigor.toml`, built-in packs (`security-all`, `unity-architecture`, `sql-safe`), Wasm rules, and adaptive hints.
5. **[CLI & Wire Protocol Reference](./cli-reference.md)** — Full subcommand, flag, prompt-directive, and HTTP header reference.
