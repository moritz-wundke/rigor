# Rigor

**Process-in-the-Loop (PITL) deterministic verification engine, OpenAI/Anthropic Hold-and-Verify proxy, MCP server, and cross-agent lifecycle hook runner.**

Instead of hoping prompts like *"please output valid JSON and follow all rules"* stick across long sessions, Rigor puts fast deterministic validators **inside** the execution loop (`Generate -> Validate -> Decide -> Repair`), catching schema violations, syntax errors, destructive SQL, business-rule invariants, build/test failures, and sandboxed WebAssembly checks before responses or file edits leave the loop.

---

## Why PITL vs. Prompt-Only Rules (`CLAUDE.md` / System Prompts)

| Approach | Token Overhead on Every Turn | Deterministic Guarantee | Self-Healing & Escalation | Offline Training Data |
| --- | --- | --- | --- | --- |
| Prompt-only (`CLAUDE.md` / rules) | High (thousands of tokens permanently) | Probabilistic (models still drift) | Manual re-prompting | None |
| **Rigor PITL** | **~0 tokens** unless a chronic blind spot triggers (`~35` tokens via Adaptive Hints) | **100%** against JSON Schema, Tree-sitter AST, `sqlparser`, Rhai, commands, and Wasm | Automatic surgical repair loop + weak-to-strong escalation + fail-closed `422` / exit `2` | Captures verified `(rejected, chosen)` DPO & SFT JSONL pairs in `.rigor/telemetry.db` |

---

## Run Rigor in 5 Minutes

> **Documentation:** **[https://moritz-wundke.github.io/rigor/](https://moritz-wundke.github.io/rigor/)**
> - [Introduction](docs/index.md) · [5-Minute Quickstart](docs/quickstart.mdx) · [4 Ways to Run](docs/modes.md) · [Samples](docs/samples/index.md) · [Config & Validator Packs](docs/configuration.md) · [CLI & Wire Reference](docs/cli-reference.md)

### 1. Install `rigor`

```bash
# macOS & Linux (prebuilt binary with SHA-256 verification):
curl -fsSL https://github.com/moritz-wundke/rigor/releases/latest/download/install.sh | sh

# Windows PowerShell:
irm https://github.com/moritz-wundke/rigor/releases/latest/download/install.ps1 | iex

# Or install via Cargo from crates.io (Rust 1.85+):
cargo install rigor-cli --locked
```

*(Prebuilt archives and `SHA256SUMS.txt` are available on [GitHub Releases](https://github.com/moritz-wundke/rigor/releases); see [`Dockerfile`](Dockerfile) for container sidecar deployments.)*

### 2. Initialize a Workspace

```bash
# Scaffold rigor.toml + wire up detected agent hooks & .gitignore in one step:
rigor init --preset auto --install
# Presets: auto | generic | json | rust | python | typescript | sql | fintech | unity
```

This creates `rigor.toml` and `schemas/output.schema.json` (and with `--install`, adds `.rigor/` to `.gitignore` and configures detected coding agents). Reference configuration, schema, and runnable custom plugin pack examples live in [examples/rigor.toml](examples/rigor.toml), [examples/invoice.schema.json](examples/invoice.schema.json), and [examples/k8s-pack-plugin/](examples/k8s-pack-plugin/).

### 3. Install Cross-Agent Hooks, Skills, Rules & MCP

```bash
# Auto-detect existing agent configs (or install all integrations)
rigor install

# Preview changes without touching disk
rigor install --dry-run

# Or target specific tools (locally or globally with --global)
rigor install --claude --codex --cursor --gemini --mcp
```

### 4. Validate Offline or Run the Hold-and-Verify Proxy

```bash
# Offline deterministic check (<1ms, zero API keys required)
rigor validate src/
echo '{"total_amount": 120.0, "currency": "EUR", "vat_rate": 0.19}' \
  | rigor validate --stdin --lang json

# Start the Hold-and-Verify HTTP/SSE proxy
rigor proxy --host 127.0.0.1 --port 8787
# Ephemeral port mode:
rigor proxy --port 0
```

Point any OpenAI- or Anthropic-compatible SDK/client base URL at `http://127.0.0.1:8787`:
- `POST /v1/messages` (Anthropic Messages API, streaming & non-streaming)
- `POST /v1/chat/completions` (OpenAI Chat Completions API, streaming & non-streaming)
- `POST /v1/responses` (OpenAI Responses API)
- `GET /v1/models` & `GET /health`

---

## Rigor Strictness Levels (`off`, `L1`–`L4`)

| Level | Description | Default Validators | Decision Model |
| --- | --- | --- | --- |
| `off` | Zero-overhead upstream passthrough | None | Disabled |
| `L1` | Fast syntactic check | `schema` | Disabled |
| `L2` | Standard semantic check | `schema`, `ast` (`sql`), `rhai` | Stuck-loop fallback only |
| `L3` | Verified build/test + decision routing | `schema`, `ast` (`sql`), `rhai`, `command` | Enabled (`escalation_threshold`) |
| `L4` | Multi-sample consensus + deterministic filter + judge + repair | `schema`, `ast` (`sql`), `rhai`, `command` | Enabled |

Configure policies in `rigor.toml` (merged in order: built-in defaults -> `$XDG_CONFIG_HOME/rigor/config.toml` / `~/.config/rigor/config.toml` -> `./rigor.toml` -> CLI flags / HTTP headers -> inline prompt directives).

---

## Wire Protocol & Overrides

Highest precedence wins (`prompt directive > CLI/HTTP header > config`):

- **Inline Prompt Directives** (automatically stripped before reaching the upstream model, ignored inside code fences/backticks):
  - `/rigor off` | `/rigor L1` | `/rigor L2` | `/rigor L3` | `/rigor L4`
  - `/strict 0` | `/strict 1` | `/strict 2` | `/strict 3` | `/strict 4`
- **HTTP Request Headers** (`rigor proxy`):
  - `X-Rigor-Level: off|L1|L2|L3|L4`
  - `X-Rigor-Fail-Mode: closed|open`
  - `X-Rigor-Schema: <inline-json | base64:<b64> | safe-relative-path>`
  - `X-Rigor-Target-Path: <safe-relative-path>` (scoping AST language detection & adaptive hints)
- **HTTP Response Headers**:
  - `X-Rigor-Level`, `X-Rigor-Verified`, `X-Rigor-Attempts`, `X-Rigor-Escalated`, `X-Rigor-Adaptive-Hints`
  - Streaming SSE responses emit `X-Rigor-Mode: hold-and-verify` and `: rigor-validating` keep-alives while validating upstream completions before replaying deltas.

---

## Multi-Provider Routing & BYOK

Model specs use `<provider>/<model>` (e.g., `anthropic/claude-sonnet-4-6`, `openai/gpt-4o`, `gemini/gemini-2.5-flash`, `ollama/qwen2.5-coder:7b`).

Credentials are resolved per request in priority order and held only in redacted `SecretString` wrappers:
1. Incoming HTTP request headers (`Authorization: Bearer ...`, `x-api-key`, `x-goog-api-key`, or `X-Provider-Key-<provider>`)
2. Custom provider `api_key_env` in `rigor.toml`
3. Standard environment variables (`ANTHROPIC_API_KEY`, `OPENAI_API_KEY`, `GEMINI_API_KEY` / `GOOGLE_API_KEY`)

Rigor **never** logs or writes API keys or auth headers to `stdout`, `stderr`, audit JSONL logs, or SQLite telemetry.

---

## CLI Reference

| Command | Purpose |
| --- | --- |
| `rigor init [--preset auto\|generic\|json\|rust\|python\|typescript\|sql\|fintech\|unity] [--install] [--force]` | Scaffold starter `rigor.toml` and `schemas/output.schema.json` (plus optional agent hook setup) |
| `rigor doctor [--json]` | Verify workspace config, schemas, command tools, provider credentials, telemetry DB, and installed hooks |
| `rigor validate\|check [PATH...] [--file <PATH> \| --stdin] [--schema <PATH>] [--lang <LANG>] [--json] [--hook-style]` | Offline deterministic validation across files, directories, or stdin |
| `rigor run [<PROMPT> \| --prompt-file <PATH> \| --stdin] [--system <TEXT>] [--audit]` | Execute a prompt through `ExecutionEngine` |
| `rigor proxy [--host <HOST>] [--port <PORT>] [--bind <HOST:PORT>]` | Start Hold-and-Verify HTTP/SSE reverse proxy |
| `rigor mcp [--workspace <PATH>]` | Start stdio JSON-RPC 2.0 MCP server (`verify_output`, `validate_file`, `get_adaptive_hints`, `verify_stage`) |
| `rigor hook [--agent auto\|claude\|codex\|cursor\|gemini] <pre-tool\|post-tool\|stop\|user-prompt>` | Cross-agent lifecycle hook handler with session infinite-loop guard |
| `rigor install [--all] [--claude] [--codex] [--cursor] [--gemini] [--mcp] [--global] [--dry-run]` | Non-destructively install skills, rules, hooks, and MCP entries |
| `rigor uninstall [--all] [--claude] [--codex] [--cursor] [--gemini] [--mcp] [--global] [--dry-run]` | Non-destructively remove Rigor skills, rules, hooks, and MCP entries |
| `rigor packs [list\|build\|inspect] [--json]` | List, compile (`pack.toml` -> `.wasm`), or inspect validator packs and custom Wasm plugins |
| `rigor stage <status\|run\|reset>` | Inspect, execute, or reset multi-stage deterministic choreography (`[[stages]]`) |
| `rigor stats [--json]` | Show rolling per-rule failure stats, active adaptive hints, and repair trace count |
| `rigor export-dataset [--format dpo\|sft] --output <PATH> [--rule <FILTER>]` | Export captured repair pairs to DPO or SFT JSONL |
| `rigor distill [--min-occurrences 3] [--out .rigor/packs/custom-invariants.wasm] [--pack-name <NAME>]` | Mine SQLite repair traces into oracle-verified Wasm packs |

Global flags accepted before any subcommand: `--config <PATH>`, `--db <PATH>`, `--level <off|L1|L2|L3|L4>`, `-v/--verbose`.

---

## Telemetry, Adaptive Hints & Wasm Distillation

- **SQLite Telemetry (`.rigor/telemetry.db`):** Tracks attempt-0 per-rule outcomes in WAL mode and records verified `(prompt, rejected, chosen, diagnostics)` pairs whenever an initial failure self-heals on a subsequent pass.
- **Adaptive Micro-Hints:** Injects compact guardrails only when a `(model_id, path_pattern, rule_id)` breaches `fail_rate >= 40%` over at least `5` samples in the last `30` runs, and decays back to `0` tokens once failure rates recover.
- **Sandboxed Wasm Plugins & `rigor distill`:** Configure custom or distilled `.wasm` validators under `[validators.<name>]` (`wasm`, `max_fuel`, `timeout_ms`, `config`), executed inside `extism`/Wasmtime with network and filesystem access disabled by default.

---

## Benchmarks (`rigor-bench`)

Run offline deterministic verification against the built-in benchmark tracks (`01_nested_schema.jsonl`, `02_safe_sql.jsonl`, `03_rust_ts_ast.jsonl`):

```bash
make bench-mock
# Live local (Ollama) or cloud (BYOK) targets:
# make bench-free
# make bench-cloud
```

Sample output from `--mock` mode (`6` tasks x `4` arms = `24` runs):

| Arm | Tasks | Pass Rate | Avg Attempts | Escalation % | Cost / 1k Verified (USD) | p50 Overhead (µs) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `cheap-raw` | 6 | 0.0% | 1.0 | 0.0% | N/A | 0.0 |
| `frontier-raw` | 6 | 83.3% | 1.0 | 0.0% | \$24.3000 | 0.0 |
| `naive-retry` | 6 | 0.0% | 1.0 | 0.0% | N/A | 1.0 |
| `rigor-l3` | 6 | 100.0% | 2.0 | 0.0% | \$1.6800 | 168.0 |

## License

[MIT](LICENSE)
