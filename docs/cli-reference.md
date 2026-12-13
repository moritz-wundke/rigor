---
id: cli-reference
title: CLI & Wire Protocol Reference
sidebar_label: CLI Reference
sidebar_position: 5
---

# CLI & Wire Protocol Reference

## Global Flags

Accepted before any subcommand:

| Flag | Description |
| :--- | :--- |
| `--config <PATH>` | Override path to `rigor.toml` |
| `--db <PATH>` | Override path to SQLite telemetry database (default: `.rigor/telemetry.db`) |
| `--level <off\|L1\|L2\|L3\|L4>` | Override strictness level for this invocation |
| `-v`, `--verbose` | Enable diagnostic trace logging on `stderr` |

---

## Subcommands

| Command | Summary |
| :--- | :--- |
| `rigor init [--preset <NAME>] [--install] [--force]` | Scaffold `rigor.toml` and `schemas/output.schema.json` (and optionally wire agent hooks + `.gitignore` with `--install`). Presets: `auto`, `generic`, `json`, `rust`, `python`, `typescript`, `sql`, `fintech`, `unity`. |
| `rigor doctor [--json]` | Check workspace `rigor.toml`, schemas/Wasm packs, command binaries, redacted provider credential readiness, telemetry DB schema health, and installed agent hooks. |
| `rigor validate [PATH...] [--file <PATH>] [--stdin] [--schema <PATH>] [--lang <LANG>] [--json] [--hook-style]` | Run offline deterministic validation on files, directories (recursively), or `stdin`. Alias: `rigor check`. Exits `1` on failure (`2` with `--hook-style`). |
| `rigor run [<PROMPT>] [--prompt-file <PATH>] [--stdin] [--system <TEXT>] [--schema <PATH>] [--target-path <PATH>] [--fail-mode <closed\|open>] [--audit]` | Execute a prompt through the closed-loop `ExecutionEngine`. |
| `rigor proxy [--host 127.0.0.1] [--port 8787] [--bind <HOST:PORT>]` | Start the Hold-and-Verify HTTP/SSE reverse proxy (`--port 0` binds an ephemeral port). |
| `rigor mcp [--workspace <PATH>]` | Start the stdio JSON-RPC 2.0 MCP server. |
| `rigor hook [--agent auto\|claude\|codex\|cursor\|gemini] <pre-tool\|post-tool\|stop\|user-prompt>` | Handle agent lifecycle events with session retry tracking. |
| `rigor install [--all] [--claude] [--codex] [--cursor] [--gemini] [--mcp] [--global] [--dry-run]` | Non-destructively install agent hooks, skills, rules, and MCP configs (auto-detects existing agent directories by default). |
| `rigor uninstall [--all] [--claude] [--codex] [--cursor] [--gemini] [--mcp] [--global] [--dry-run]` | Non-destructively remove Rigor hooks, skills, rules, and MCP entries. |
| `rigor packs [list] [--json]` | List all core validators, built-in packs, custom Wasm plugins, and active levels. |
| `rigor packs build <MANIFEST> [--out <PATH>] [--base-wasm <PATH>] [--json]` | Compile a declarative `.toml` or `.json` rule-pack manifest into a portable `.wasm` plugin. |
| `rigor packs inspect <WASM_PATH> [--json]` | Inspect the SHA-256 digest, runtime mode, and embedded rules inside a `.wasm` validator pack. |
| `rigor stage <status\|run\|reset>` | Inspect, execute, or reset multi-stage deterministic choreography (`[[stages]]`). |
| `rigor stats [--json]` | Display per-rule failure rates, adaptive hint status, and captured repair pair counts. |
| `rigor export-dataset [--format dpo\|sft] --output <PATH> [--rule <FILTER>]` | Export verified self-healing traces to DPO or SFT JSONL. |
| `rigor distill [--min-occurrences 3] [--out <PATH>] [--pack-name <NAME>]` | Mine recurring repair traces into an oracle-verified `.wasm` rule pack. |

---

## Wire Protocol & Overrides

Highest precedence wins (`inline directive > HTTP header / CLI flag > rigor.toml`).

### Inline Prompt Directives

Automatically stripped before forwarding to the upstream LLM (ignored inside Markdown code fences and inline backticks):

- `/rigor off` | `/rigor L1` | `/rigor L2` | `/rigor L3` | `/rigor L4`
- `/strict 0` | `/strict 1` | `/strict 2` | `/strict 3` | `/strict 4`

### HTTP Request Headers (`rigor proxy`)

| Header | Accepted Values |
| :--- | :--- |
| `X-Rigor-Level` | `off`, `L1`, `L2`, `L3`, `L4` |
| `X-Rigor-Fail-Mode` | `closed` (returns `422` when unverified), `open` (returns last candidate with `X-Rigor-Verified: false`) |
| `X-Rigor-Schema` | Inline JSON string, `base64:<encoded>`, or safe workspace-relative path |
| `X-Rigor-Target-Path` | Safe workspace-relative file path for AST language scoping and adaptive hints |
| `X-Provider-Key-<provider>` | Per-request BYOK credential for `<provider>` (e.g. `X-Provider-Key-openai`) |

### HTTP Response Headers (`rigor proxy`)

| Header | Meaning |
| :--- | :--- |
| `X-Rigor-Level` | Effective strictness level executed (`off`–`L4`) |
| `X-Rigor-Verified` | `true` if all active validators passed, `false` otherwise |
| `X-Rigor-Attempts` | Total generation + repair attempts executed |
| `X-Rigor-Escalated` | `true` if weak-to-strong model escalation triggered |
| `X-Rigor-Adaptive-Hints` | Count of rolling adaptive micro-hints injected on attempt `0` |
| `X-Rigor-Mode` | `hold-and-verify` on streaming SSE responses |

---

## Rigor 1.0 Stability & SemVer Guarantees

Across all `1.x` releases, Rigor guarantees backwards compatibility for:

1. **Configuration & Choreography (`rigor.toml`):** `[default]`, `[models]`, `[providers.*]`, `[levels.L1..L4]`, `[validators.*]`, `[telemetry]`, and `[[stages]]` keys and semantics.
2. **CLI Surface & Exit Codes:** Documented subcommands, flags, `--json` output fields, and process exit codes (`0` = verified, `1` = validation failure / CLI error, `2` = blocking agent hook convention).
3. **Proxy Wire Protocol:** `/v1/messages`, `/v1/chat/completions`, `/v1/responses`, `/v1/models`, `/health`, `X-Rigor-*` headers, `/rigor` & `/strict` prompt directives, and `: rigor-validating` SSE keep-alive comments.
4. **MCP Tool Schemas:** `verify_output`, `validate_file`, `get_adaptive_hints`, and `verify_stage` JSON-RPC 2.0 input/output contracts.
5. **Wasm Plugin ABI & Telemetry Schema:** The `rigor_rules_v1` Wasm custom section manifest schema, Extism guest exports (`validate`, `pack_info`), and `.rigor/telemetry.db` SQLite schema migrations (`PRAGMA user_version`).
