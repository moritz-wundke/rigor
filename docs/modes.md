---
id: modes
title: 4 Ways to Run Rigor
sidebar_label: 4 Ways to Run
sidebar_position: 3
---

# 4 Ways to Run Rigor

Pick the integration pattern that fits your stack. You can use one or combine all four against the same `rigor.toml`.

| Mode | Command | API Key Needed? | Best For |
| :--- | :--- | :--- | :--- |
| **1. Coding Agent Hooks** | `rigor install --all` | No | Claude Code, Cursor, Codex CLI, Gemini CLI |
| **2. Hold-and-Verify Proxy** | `rigor proxy` | BYOK / Ollama | Apps using OpenAI or Anthropic SDKs |
| **3. MCP Server** | `rigor mcp` | No (optional for `auto_repair`) | Tool-calling agents over stdio JSON-RPC 2.0 |
| **4. CLI & CI Gates** | `rigor validate` / `rigor stage` | No | Pre-commit checks, GitHub Actions, staged pipelines |

---

## 1. AI Coding Agent Hooks (`rigor install`)

Wire Rigor into your coding agents non-destructively (workspace-local by default, or pass `--global` for `~/`):

```bash
# Auto-detect installed agents in the repo (or install all if none exist yet)
rigor install --all

# Or target specific agents
rigor install --claude --cursor --codex --gemini --mcp
```

### What Gets Installed

- **Claude Code:** `.claude/skills/rigor/SKILL.md` + `PostToolUse` (`Write|Edit|MultiEdit`), `Stop`, and `UserPromptSubmit` hooks in `.claude/settings.json`.
- **Cursor:** `.cursor/rules/rigor.mdc` + `postToolUse`, `stop`, and `beforeSubmitPrompt` hooks in `.cursor/hooks.json`.
- **Codex CLI:** `PreToolUse`, `PostToolUse`, and `Stop` hooks in `.codex/hooks.json` + guidance block in `AGENTS.md`.
- **Gemini CLI:** `.gemini/skills/rigor/SKILL.md` + `AfterTool` and `AfterAgent` hooks in `.gemini/settings.json`.
- **MCP:** Registers `rigor mcp` in `.mcp.json` (and `.vscode/mcp.json` when `.vscode/` exists).

To remove Rigor entries cleanly without touching your other hooks or settings:

```bash
rigor uninstall --all
```

### Simulating a Hook Locally

```bash
echo '{"session_id":"demo","tool_name":"Write","tool_input":{"file_path":"src/main.rs"}}' \
  | rigor hook --agent claude post-tool
```

When a rule fails, `rigor hook` exits with status `2` (blocking the agent turn) and prints line-accurate diagnostics so the agent repairs the edit immediately. An automatic infinite-loop guard releases after `max_retries`.

---

## 2. Hold-and-Verify HTTP/SSE Proxy (`rigor proxy`)

Drop Rigor in front of any OpenAI- or Anthropic-compatible SDK by changing a single `base_url`:

```bash
rigor proxy --host 127.0.0.1 --port 8787
```

### Supported Endpoints

- `POST /v1/messages` — Anthropic Messages API (streaming & non-streaming)
- `POST /v1/chat/completions` — OpenAI Chat Completions API (streaming & non-streaming)
- `POST /v1/responses` — OpenAI Responses API
- `GET /v1/models` — Configured generator, decision, escalate, and fallback models
- `GET /health` — Readiness probe (`{"status": "ok", "version": "..."}`)

### SDK Drop-In Examples

```python
# Python (OpenAI SDK)
from openai import OpenAI

client = OpenAI(
    base_url="http://127.0.0.1:8787/v1",
    default_headers={"X-Rigor-Level": "L2"},
)
```

```typescript
// TypeScript (Anthropic SDK)
import Anthropic from "@anthropic-ai/sdk";

const client = new Anthropic({
  baseURL: "http://127.0.0.1:8787",
  defaultHeaders: { "X-Rigor-Level": "L2" },
});
```

On streaming (`stream: true`) calls, Rigor buffers candidate tokens while validating, emits `: rigor-validating` SSE keep-alive comments so clients never time out, repairs any failures upstream, and then streams the verified deltas. If all retries fail in `fail_mode = "closed"`, Rigor returns HTTP `422 Unprocessable Entity` with structured diagnostics.

---

## 3. Model Context Protocol Server (`rigor mcp`)

`rigor install --mcp` registers `rigor mcp` automatically, or you can add it to any MCP client config manually:

```json
{
  "mcpServers": {
    "rigor": {
      "command": "rigor",
      "args": ["mcp"]
    }
  }
}
```

### Exposed MCP Tools

- `verify_output` — Validate candidate JSON, SQL, or source code against `rigor.toml` (with optional `auto_repair: true`).
- `validate_file` — Safely validate a workspace-relative file path.
- `get_adaptive_hints` — Fetch active rolling micro-hints (`~35` tokens) for chronic model blind spots on a target path.
- `verify_stage` — Verify an artifact against a declared `[[stages]]` choreography step and lock prerequisites.

---

## 4. Offline CLI & Multi-Stage Choreography

### Recursive Directory & File Validation (`rigor validate`)

Run sub-millisecond checks in pre-commit hooks or CI jobs:

```bash
# Validate a single file or entire directory tree
rigor validate src/
rigor check schemas/invoice.json --schema examples/invoice.schema.json

# Machine-readable JSON output for CI scripts
rigor validate src/ --json
```

### Multi-Stage Choreography (`rigor stage`)

Enforce ordered agent workflows (e.g. *schema must verify before migration SQL, which must verify before Rust implementation*) by declaring `[[stages]]` in `rigor.toml`:

```toml
[[stages]]
name = "schema"
gate_ids = ["json-strict"]

[[stages]]
name = "migration"
required_prior_stages = ["schema"]
gate_ids = ["sql-safe"]
```

Run and inspect stages from the CLI:

```bash
rigor stage status
rigor stage run schema --file api.json
rigor stage run migration --file 001_init.sql
```
