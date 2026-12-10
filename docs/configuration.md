---
id: configuration
title: Configuration, Levels & Validator Packs
sidebar_label: Config & Packs
sidebar_position: 4
---

# Configuration, Levels & Validator Packs

Rigor loads settings in increasing precedence:
1. Built-in defaults
2. User config (`$XDG_CONFIG_HOME/rigor/config.toml` or `~/.config/rigor/config.toml`)
3. Workspace `./rigor.toml` (or `--config <PATH>`)
4. CLI flags (`--level`) / HTTP headers (`X-Rigor-Level`)
5. Inline prompt directives (`/rigor L3`, `/strict 3`)

---

## Strictness Levels (`off`, `L1`–`L4`)

| Level | Purpose | Default Validators | Retries & Routing |
| :--- | :--- | :--- | :--- |
| `off` | Raw passthrough | None | `0` retries, zero overhead |
| `L1` | Fast structure check | `schema` | `1` retry |
| `L2` | **Default** everyday coding & data gates | `schema`, `ast` (Tree-sitter + SQL), `rhai` | `3` retries |
| `L3` | Verified builds/tests + smart escalation | `L2` + `command` (`cargo check`, `pytest`, `tsc`) | `4` retries + Decision Model + weak-to-strong escalation |
| `L4` | High-assurance critical changes | `L3` | Parallel consensus (`consensus_samples = 3`) + judge |

---

## Minimal `rigor.toml` Example

```toml
[default]
level = "L2"          # off | L1 | L2 | L3 | L4
fail_mode = "closed"  # closed (HTTP 422 / exit 1) | open

[models]
generator = "anthropic/claude-sonnet-4-6"
decision  = "anthropic/claude-haiku-4-5"
escalate  = "anthropic/claude-opus-4-6"
fallback  = ["openai/gpt-4o"]

# Optional local or custom OpenAI-compatible provider
[providers.ollama]
base_url = "http://localhost:11434/v1"
flavor = "openai_compatible"

[levels.L2]
max_retries = 3
validators = ["schema", "ast", "rhai", "secrets-scan"]

[levels.L3]
max_retries = 4
use_decision_model = true
escalation_threshold = 2
validators = ["schema", "ast", "rhai", "secrets-scan", "command"]

[validators.schema]
path = "./schemas/output.schema.json"
strict_json = false

[validators.ast]
languages = ["rust", "typescript", "python", "sql", "json"]
sql_allow_destructive = false

[validators.rhai]
script = """
if output.total_amount < 0.0 {
    throw "total_amount must be non-negative";
}
true
"""

[validators.command]
cmd = "cargo check --message-format=json"
timeout_ms = 5000
```

### Credentials & Zero-Secret Guarantee

Model specs use `<provider>/<model>` (`anthropic/...`, `openai/...`, `gemini/...`, `ollama/...`). Credentials resolve per request from:
1. Incoming HTTP headers (`Authorization: Bearer ...`, `x-api-key`, `x-goog-api-key`, `X-Provider-Key-<provider>`)
2. Custom provider `api_key_env` in `rigor.toml`
3. Standard env vars (`ANTHROPIC_API_KEY`, `OPENAI_API_KEY`, `GEMINI_API_KEY` / `GOOGLE_API_KEY`)

Rigor holds keys in redacted wrappers and **never** writes secrets to `stdout`, `stderr`, `.rigor/audit.jsonl`, or `.rigor/telemetry.db`.

---

## Built-In Validator Packs

Run `rigor packs` at any time to inspect all core validators, built-in packs, and custom Wasm plugins active in your workspace:

```bash
rigor packs
```

Drop any pack ID directly into `validators = [...]` under `[levels.L1]`–`[levels.L4]`:

| Pack ID | What It Enforces |
| :--- | :--- |
| `sql-safe` | `sqlparser` AST gate blocking `DROP`, `TRUNCATE`, `ALTER ... DROP`, and `DELETE`/`UPDATE` without `WHERE` |
| `json-strict` | Enforces valid JSON syntax even when no schema file is attached |
| `code-ast` | Multi-language Tree-sitter syntax check across `rust`, `python`, `typescript`/`tsx`, `json`, and `c_sharp` |
| `secrets-scan` | Regex + Shannon entropy detector for API keys, AWS credentials, private keys, and high-entropy tokens |
| `pii-guard` | Checksum-verified PII detector (Luhn credit cards, IBAN, SSN) |
| `security-all` | Composite security pack (`secrets-scan` + `pii-guard`) |
| `arch-ast` | Tree-sitter S-expression architectural query gate (`[validators.arch_ast].deny_patterns`) |
| `unity-asmdef` | Workspace Unity `*.asmdef` DAG cycle check, `Core -> Domain -> Gameplay -> UI` layering, Editor/Test isolation |
| `unity-csharp` | Blocks `GetComponent`, `Camera.main`, `GameObject.Find*`, LINQ, and allocations inside `Update`/`FixedUpdate`/`LateUpdate` |
| `unity-separation` | `#if UNITY_EDITOR` guard check + `/Domain/` and `/Simulation/` engine-independence gate |
| `unity-architecture` | Composite Unity pack (`unity-asmdef` + `unity-csharp` + `unity-separation`) |

### Custom Sandboxed Wasm Validators

Build a portable `.wasm` pack directly from a declarative `pack.toml` / `pack.json` manifest (`rigor packs build`), attach any [Extism](https://extism.org)-compatible `.wasm` validator, or synthesize one from your own repair history (`rigor distill`):

```bash
rigor packs build pack.toml --out packs/k8s-guard.wasm
rigor packs inspect packs/k8s-guard.wasm
```

```toml
[levels.L2]
validators = ["k8s_guard", "secrets-scan"]

[validators.k8s_guard]
wasm = "./packs/k8s-guard.wasm"
max_fuel = 1000000
timeout_ms = 500
config = { allowed_registry = "ghcr.io/acme/" }
```

Wasm validators run inside Wasmtime with network and filesystem access disabled by default. See the runnable **[Custom Wasm Pack Plugin](./samples/custom-pack-plugin.mdx)** sample (`examples/k8s-pack-plugin/`).

---

## Zero-Token Lazy Gates, Adaptive Hints & Dataset Export

- **Lazy Gates (`0` prompt tokens):** Rules stay completely out of LLM prompts by default.
- **Adaptive Micro-Hints (`~35` tokens):** If a `(model_id, path_pattern, rule_id)` breaches `fail_rate >= 40%` across at least `5` checks in the last `30` runs, Rigor automatically injects a compact guardrail hint until the model's failure rate recovers.
- **DPO / SFT Training Data:** Export self-healed `(prompt, rejected, chosen)` traces from `.rigor/telemetry.db`:

```bash
rigor export-dataset --format dpo --output repairs.dpo.jsonl
rigor distill --min-occurrences 3
```
