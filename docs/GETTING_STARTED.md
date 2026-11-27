# Rigor Getting Started & 5-Minute End-to-End Guide

**Rigor** is a Process-in-the-Loop (PITL) deterministic verification engine for AI coding agents and LLM applications. Instead of relying solely on prompt instructions (*"please output valid JSON and don't break architectural rules"*), Rigor places sub-millisecond deterministic gates (`schema`, `ast`, `sql`, `rhai`, `command`, `wasm`, and domain packs like `unity-architecture` and `security-all`) directly inside the generation loop:

$$\text{Generate} \longrightarrow \text{Validate} \longrightarrow \text{Decide} \longrightarrow \text{Repair / Escalate}$$

This guide covers:
1. **[Installation](#1-installation)** (Binary & Agent Integrations)
2. **[Getting Started](#2-getting-started)** (Initializing a Workspace & Strictness Levels)
3. **[5-Minute End-to-End Usage Guide](#3-5-minute-end-to-end-usage-guide)** (All 4 Operating Modes)
4. **[Built-in Validator Packs & Presets](#4-built-in-validator-packs--presets)**

---

## 1. Installation

### Prerequisites
- **Rust Toolchain:** Rust `1.85+` (`rustup update stable`) when building from source.
- *(Optional)* An API key exported in your environment (`ANTHROPIC_API_KEY`, `OPENAI_API_KEY`, or `GEMINI_API_KEY`) or a local [Ollama](https://ollama.com) instance when using `rigor run` or `rigor proxy`. Offline validation (`rigor validate` and `rigor hook`) requires **zero** network access or API keys.

### Option A: Install via Cargo (Recommended for Local Use)

Install the `rigor` binary directly into `~/.cargo/bin` (which is already on your `$PATH`):

```bash
cargo install --path crates/rigor-cli
```

Verify the installation:

```bash
rigor --version
```

### Option B: Build a Standalone Release Binary

```bash
cargo build --release --bin rigor
# Copy onto your PATH:
cp target/release/rigor /usr/local/bin/rigor
```

---

## 2. Getting Started

### Step 1: Initialize Your Workspace (`rigor init`)

From the root of any repository, scaffold a `rigor.toml` configuration and starter JSON Schema (`schemas/output.schema.json`):

```bash
rigor init --preset auto
```

`--preset auto` inspects your project files and picks the matching preset automatically:

| Detected Project File | Resolved Preset | Default Validators & Languages |
| :--- | :--- | :--- |
| `ProjectSettings/ProjectVersion.txt` | `unity` | `unity-architecture` (`.asmdef` DAG, C# hot-loop gate, `#if UNITY_EDITOR` & `/Domain/` separation), `ast` (`c_sharp`, `json`), `secrets-scan` |
| `Cargo.toml` | `rust` | `schema`, `ast` (`rust`, `json`, `sql`), `rhai`, `command` (`cargo check --message-format=json`) |
| `pyproject.toml` / `requirements.txt` | `python` | `schema`, `ast` (`python`, `json`, `sql`), `rhai`, `command` (`pytest -q`) |
| `tsconfig.json` / `package.json` | `typescript` | `schema`, `ast` (`typescript`, `json`, `sql`), `rhai`, `command` (`npx tsc --noEmit`) |
| *(fallback / explicit)* | `generic`, `json`, `sql`, `fintech` | Multi-language AST (`rust`, `typescript`, `python`, `sql`, `json`), JSON Schema, and Rhai invariants |

> [!TIP]
> You can always choose a preset explicitly (e.g. `rigor init --preset fintech --force` or `rigor init --preset unity --force`).

### Step 2: Install Agent Hooks, Rules, Skills & MCP (`rigor install`)

Rigor integrates non-destructively with **Claude Code**, **Codex CLI**, **Cursor**, **Gemini CLI**, and **VS Code / MCP** clients.

Preview what `rigor install` will create or update without modifying any files:

```bash
rigor install --all --dry-run
```

Apply the integrations to your project workspace (or pass `--global` to install once in `~/`):

```bash
# Auto-detect existing agent folders in the workspace (or install all if none exist yet)
rigor install --all

# Or target specific agents explicitly:
rigor install --claude --cursor --codex --gemini --mcp
```

What gets wired up:
- **Claude Code:** `.claude/skills/rigor/SKILL.md` + `PostToolUse` (`Write|Edit|MultiEdit`), `Stop`, and `UserPromptSubmit` hooks in `.claude/settings.json`.
- **Cursor:** `.cursor/rules/rigor.mdc` + `postToolUse`, `stop`, and `beforeSubmitPrompt` hooks in `.cursor/hooks.json` + `.cursor/mcp.json`.
- **Codex CLI:** `PreToolUse` (`shell_command`), `PostToolUse` (`apply_patch`), and `Stop` hooks in `.codex/hooks.json` + `<!-- rigor:start -->` block in `AGENTS.md`.
- **Gemini CLI:** `.gemini/skills/rigor/SKILL.md` + `AfterTool` (`write_file|replace`) and `AfterAgent` hooks in `.gemini/settings.json`.
- **MCP Configs:** Registers `rigor mcp` in `.mcp.json` (and `.vscode/mcp.json` when `.vscode/` is present).

### Understanding Strictness Levels (`off`, `L1`–`L4`)

| Level | When to Use | What Runs |
| :--- | :--- | :--- |
| `off` | Brainstorming or raw passthrough | Zero validation overhead |
| `L1` | Fast JSON / schema checks | `schema` (`1` retry) |
| `L2` | **Default** everyday coding & data validation | `schema`, `ast` (Tree-sitter + `sqlparser`), `rhai` (or `unity-architecture` + `secrets-scan`) (`3` retries) |
| `L3` | Verified builds/tests + automatic escalation | `L2` + `command` (`cargo check`, `pytest`, `tsc`) + Decision Model routing & weak-to-strong escalation (`4` retries) |
| `L4` | Critical changes / high-assurance pipelines | `L3` + multi-sample parallel consensus (`consensus_samples = 3`) + judge selection |

---

## 3. 5-Minute End-to-End Usage Guide

Below is a hands-on tour you can complete in **5 minutes** in a temporary directory.

### Minute 1: Scaffold a Fintech Workspace & Inspect the Rules

Create a clean sandbox directory and initialize the `fintech` preset, which includes both a JSON Schema (`schemas/output.schema.json`) and a Rhai business-rule invariant in `rigor.toml`:

```bash
mkdir -p /tmp/rigor-demo && cd /tmp/rigor-demo
rigor init --preset fintech
```

Open `rigor.toml` and look at `[validators.rhai]`:

```toml
[validators.rhai]
script = """
if output.total_amount < 0.0 {
    throw "total_amount must be non-negative";
}
if output.currency == "EUR" && output.vat_rate == () {
    throw "EUR invoices require an explicit vat_rate";
}
true
"""
```

### Minute 2: Offline Deterministic Validation (`rigor validate`)

Let's validate three payloads using `rigor validate` (or its alias `rigor check`):

#### 1. Catch a business-rule & schema violation in `<1ms`

```bash
echo '{"total_amount": -10, "currency": "EUR", "vat_rate": null}' \
  | rigor validate --stdin --lang json
```

Output (exits with status `1`, or `2` when `--hook-style` is passed):

```text
[RIGOR L2] ✗ Failed (2 issue(s), 410µs):
  - [schema] /total_amount: -10 is less than the minimum of 0
  - [rhai]: total_amount must be non-negative
```

Fix `total_amount` to `120.0`, and Rigor immediately catches the cross-field EUR VAT invariant that plain JSON Schema alone doesn't express:

```bash
echo '{"total_amount": 120.0, "currency": "EUR", "vat_rate": null}' \
  | rigor validate --stdin --lang json
```

```text
[RIGOR L2] ✗ Failed (1 issue(s), 320µs):
  - [rhai]: EUR invoices require an explicit vat_rate
```

Now pass a valid EUR invoice:

```bash
echo '{"total_amount": 120.0, "currency": "EUR", "vat_rate": 0.19}' \
  | rigor validate --stdin --lang json
```

```text
[RIGOR L2] ✓ Verified (290µs)
```

#### 2. Catch syntax errors & destructive SQL in code blocks

Rigor automatically extracts fenced code blocks from Markdown responses or validates source files directly:

```bash
cat << 'EOF' | rigor validate --stdin
Here is the migration query:
```sql
SELECT id, email FROM users WHERE active = true;
DROP TABLE users;
```
EOF
```

```text
[RIGOR L2] ✗ Failed (2 issue(s), 540µs):
  - [sql] sql:statement:2: destructive SQL statement `DROP` is disallowed by policy
```

> [!NOTE]
> When `[validators.schema]` has an explicit `path = "./schemas/output.schema.json"` configured (as in `fintech`), `rigor validate --stdin` also runs the `schema` validator unless the target is a non-`.json` file path via `rigor hook` or `schema` is omitted from the level's validator list. To validate pure source code files (`src/main.rs`, `app.ts`, `Player.cs`), either run `rigor hook` or comment out `path = ...` under `[validators.schema]` when JSON Schema validation isn't needed for raw CLI checks.

### Minute 3: Simulate an AI Coding Agent Hook (`rigor hook`)

When an agent like Claude Code, Cursor, Codex, or Gemini edits a file, `rigor hook` intercepts the edit, scopes validators to the file extension (automatically skipping JSON `schema` checks on `.rs`, `.py`, `.ts`, or `.cs` files), and records telemetry in `.rigor/telemetry.db`.

1. Create a broken Rust file:

```bash
cat << 'EOF' > broken.rs
pub fn calculate_total(price: f64 -> f64 {
    price * 1.19
}
EOF
```

2. Simulate a Claude Code `PostToolUse` hook event after the agent writes `broken.rs`:

```bash
echo '{"session_id":"demo-1","tool_name":"Write","tool_input":{"file_path":"broken.rs"}}' \
  | rigor hook --agent claude post-tool
echo "Exit code: $?"
```

Output (exit code `2` blocks the agent turn and feeds the exact line/column diagnostic back to the agent):

```text
RIGOR VALIDATION FAILED (2 issue(s)) [level=L2, attempt=1/3]:
- [ast] /tmp/rigor-demo/broken.rs:1:35: syntax error near `-> f64`
- [ast] /tmp/rigor-demo/broken.rs:1:42: missing syntax token `)` near `{`
Exit code: 2
```

3. Fix `broken.rs` and re-run the hook (just as the agent does on its repair turn):

```bash
cat << 'EOF' > broken.rs
pub fn calculate_total(price: f64) -> f64 {
    price * 1.19
}
EOF

echo '{"session_id":"demo-1","tool_name":"Write","tool_input":{"file_path":"broken.rs"}}' \
  | rigor hook --agent claude post-tool
echo "Exit code: $?"
```

Output:
```text
Exit code: 0
```

Because attempt 1 failed and attempt 2 succeeded, Rigor automatically captured a **verified `(rejected, chosen)` DPO/SFT repair trace** in `.rigor/telemetry.db`!

### Minute 4: Inspect Telemetry, Adaptive Hints & Export Training Data

Run `rigor stats` to see your workspace's gate telemetry and captured self-healing traces:

```bash
rigor stats
```

```text
Rule ID              Checks Failures  Fail Rate  STATUS
------------------------------------------------------------------
ast                       1        1     100.0%  [LAZY GATE]
rhai                      1        0       0.0%  [LAZY GATE]

Verified DPO/SFT repair pairs: 1
```

Export captured repair pairs as a Direct Preference Optimization (`dpo`) or Supervised Fine-Tuning (`sft`) JSONL dataset:

```bash
rigor export-dataset --format dpo --output repairs.dpo.jsonl
cat repairs.dpo.jsonl
```

> [!TIP]
> **Zero-Token Lazy Gates -> Adaptive Micro-Hints:** By default, rules stay out of the LLM prompt (`[LAZY GATE]`, `0` prompt tokens). If a model repeatedly fails the same rule on the same file pattern (`>= 40%` fail rate across `>= 5` checks in the last `30` runs), Rigor flips that rule to `[AUTO-HINT ACTIVE]` and injects a `~35`-token guardrail into `rigor run`, `rigor proxy`, or `rigor mcp` (`get_adaptive_hints`) until the model's failure rate recovers.

### Minute 5: Closed-Loop Generation (`rigor run` & `rigor proxy`)

When you connect an LLM provider (via `ANTHROPIC_API_KEY`, `OPENAI_API_KEY`, `GEMINI_API_KEY`, or local Ollama), Rigor runs the full `Generate -> Validate -> Decide -> Repair` loop automatically:

#### Single-Shot CLI Execution (`rigor run`)

```bash
# Override strictness inline with /rigor L3 or via --level L3
rigor run --audit "/rigor L2 Generate a JSON invoice for 250.00 EUR with 19% VAT."
```

#### Transparent Hold-and-Verify HTTP/SSE Proxy (`rigor proxy`)

Start the local reverse proxy:

```bash
rigor proxy --host 127.0.0.1 --port 8787
```

Point any OpenAI or Anthropic SDK/client at `http://127.0.0.1:8787`:

```bash
curl -s http://127.0.0.1:8787/v1/messages \
  -H "Content-Type: application/json" \
  -H "x-api-key: $ANTHROPIC_API_KEY" \
  -H "X-Rigor-Level: L2" \
  -d '{
    "model": "anthropic/claude-sonnet-4-6",
    "max_tokens": 256,
    "messages": [
      {"role": "user", "content": "Return a JSON invoice for 99.50 EUR with 19% VAT."}
    ]
  }'
```

Even on streaming requests (`"stream": true`), Rigor holds upstream SSE tokens while validating and repairing behind the scenes (sending `: rigor-validating` SSE heartbeats so clients never time out), then streams the verified completion along with response headers:
- `X-Rigor-Level: L2`
- `X-Rigor-Verified: true`
- `X-Rigor-Attempts: 1`
- `X-Rigor-Escalated: false`

---

## 4. Built-in Validator Packs & Presets

In addition to core validators (`schema`, `ast`, `sql`, `rhai`, `command`, `arch_ast`, and custom `[validators.<name>]` Wasm plugins), you can drop any built-in pack name directly into `validators = [...]` under `[levels.L1]`..`[levels.L4]` in `rigor.toml`:

| Pack Name | What It Enforces |
| :--- | :--- |
| `sql-safe` | `sqlparser` AST check blocking `DROP`, `TRUNCATE`, `ALTER ... DROP`, and un-filtered `DELETE`/`UPDATE` without `WHERE` |
| `json-strict` | Enforces valid JSON syntax even when no JSON Schema file is configured |
| `code-ast` | Multi-language Tree-sitter syntax validation across `rust`, `python`, `typescript`/`tsx`, `json`, and `c_sharp` |
| `secrets-scan` | Regex + Shannon entropy detector for leaked API keys, AWS credentials, private keys, and high-entropy tokens |
| `pii-guard` | Checksum-verified PII/PHI detector (Luhn credit cards, IBAN, SSN) |
| `security-all` | Composite pack running both `secrets-scan` and `pii-guard` |
| `arch-ast` | Tree-sitter S-expression architectural query gate (default Rust safety rules or custom `[validators.arch_ast].deny_patterns`) |
| `unity-asmdef` | Workspace-wide Unity `*.asmdef` dependency graph validator (3-color DFS cycle detection, `Core -> Domain -> Gameplay -> UI` layer direction, Editor/Test assembly isolation) |
| `unity-csharp` | Unity C# AST gate blocking `GetComponent`, `Camera.main`, `GameObject.Find*`, LINQ, and heap allocations inside `Update`/`FixedUpdate`/`LateUpdate`, plus public mutable fields on `MonoBehaviour`/`ScriptableObject` |
| `unity-separation` | Preprocessor-aware `#if UNITY_EDITOR` AST guard check + `/Domain/` and `/Simulation/` engine-independence purity gate |
| `unity-architecture` | Composite Unity pack running `unity-asmdef`, `unity-csharp`, and `unity-separation` together |
