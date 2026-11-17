# Phase 7: Cross-Agent Lifecycle Hooks, Embedded Assets & Installer

**Crate Focus:** `crates/rigor-cli` (`cmd_hook.rs`, `cmd_install.rs`) + `assets/`
**Dependencies:** Phase 6 (`rigor-cli` skeleton & `ValidatorRegistry`).

---

## Objective
Deliver the zero-friction, Caveman-style cross-agent experience: unified `rigor hook` normalizing stdin JSON across **Claude Code, Codex CLI, Cursor IDE, and Gemini CLI** with infinite-loop session guards and exit-code-2 blocking, plus `rigor install` non-destructively installing embedded skills, rules, hooks, and MCP configs.

---

## Deliverables & Exact File Structure

```text
rigor/
├── assets/
│   ├── SKILL.md                   # Embedded skill teaching agents /rigor L1..L4 & verify usage
│   ├── cursor-rule.mdc            # Embedded .cursor/rules/rigor.mdc template
│   └── agents-snippet.md          # Embedded AGENTS.md section for Codex CLI
└── crates/rigor-cli/src/
    ├── cmd_hook.rs                # `rigor hook` cross-agent event normalizer & session loop guard
    └── cmd_install.rs             # `rigor install` non-destructive config merger & asset writer
```
(Wire `Hook` and `Install` subcommands into `cli.rs` and `main.rs`.)

---

## Detailed Requirements

### 7.1 Embedded Assets (`assets/`)
Embed via `include_str!("../../../assets/...")`:
- `assets/SKILL.md`: Concise Process-in-the-Loop (PITL) skill (~150 tokens) with YAML frontmatter (`name: rigor`, `description: ...`) explaining `/rigor L1`..`/rigor L4`, `rigor.toml`, and the Agent Protocol (read `[validator] path: message` traces when a hook exits `2`, fix only reported violations, never weaken schemas/rules).
- `assets/cursor-rule.mdc`: Cursor `.mdc` rule (`alwaysApply: true` or globs) enforcing `rigor validate` / `rigor.toml` compliance.
- `assets/agents-snippet.md`: Self-contained markdown section bounded by `<!-- rigor:start -->` and `<!-- rigor:end -->` markers for idempotent insertion/updating in `AGENTS.md`.

### 7.2 Cross-Agent Hook Handler (`cmd_hook.rs`)
CLI signature:
`rigor hook --agent <auto|claude|codex|cursor|gemini> <pre-tool|post-tool|stop|user-prompt>`

#### A. Unified Payload Normalization
Parse stdin JSON (`serde_json::Value`) and normalize across agents:
- **Agent Auto-Detection (`--agent auto`):** Inspect JSON keys (`hook_event_name`, `tool_name`, `session_id`, `conversation_id`, etc.) or fall back gracefully to generic field extraction.
- **Tool Equivalence Sets:**
  - **Write/Edit tools:** `Write`, `Edit`, `MultiEdit`, `StrReplace`, `apply_patch`, `write_file`, `replace` -> extract modified file path (`tool_input.file_path`, `tool_input.path`, `file_path`) and/or written content, then run configured validators (`schema`, `ast`, `sql`, `rhai`) scoped to that file!
  - **Shell tools (Pre-Tool):** `Bash`, `Shell`, `shell_command`, `run_shell_command` -> inspect command string (`tool_input.command`) against safety rules (e.g., block destructive SQL/command patterns if policy forbids them).
  - **Stop / Turn-End (`stop`, `Stop`, `AfterAgent`):** Run full configured level validators (including `[validators.command]` e.g. `cargo check` / `pytest` / `tsc --noEmit` when enabled for the active rigor level).
  - **UserPromptSubmit (`user-prompt`):** Inspect prompt text for `/rigor L1..L4` / `/strict 1..4` and persist session rigor level override in session state so subsequent `post-tool` / `stop` hooks in that session enforce the requested level!

#### B. Infinite-Loop Session Guard
- Derive a sanitized `session_id` from payload (`session_id` / `conversation_id` / fallback `"default"` — sanitize to alphanumeric/`-`/`_` to prevent path traversal).
- Track state in `std::env::temp_dir().join(format!("rigor-hook-{session_id}.json"))`:
  - Store `{ active_level, stop_attempts, attempts_by_target, last_failed_content, last_issues, last_updated }`.
  - Storing `last_failed_content` and `last_issues` per target file lets Phase 8 (`rigor-telemetry`) record a verified `(rejected, chosen)` repair pair as soon as the agent fixes the file on the next pass!
  - Check `stop_hook_active` boolean if provided by Claude/Cursor, AND check `stop_attempts >= policy.max_retries`.
  - When max hook retries are reached, **allow completion** (`ExitCode::SUCCESS`) with a clear warning on `stderr` rather than trapping the user's coding agent forever! (Reset `stop_attempts` when validation passes or on new `user-prompt`.)

#### C. Exit Code & Output Semantics
- Pass: exit `0`.
- Fail (under `FailMode::Closed` and attempts < max): format clear, actionable diagnostics to `stderr`:
  ```text
  RIGOR VALIDATION FAILED (2 issues) [level=L3, attempt=1/4]:
  - [ast] src/main.rs:14:5: Syntax error near `let`
  - [schema] /items/0/price: -5 is less than the minimum of 0
  ```
  and exit with **`ExitCode::from(2)`**.
  - Note for Gemini CLI (`--agent gemini` or detected Gemini `AfterTool`/`AfterAgent`): also support printing valid hook JSON `{ "decision": "block", "reason": "..." }` if required by Gemini's protocol, or documented exit-code-2 / JSON mode per agent flag!

### 7.3 Non-Destructive Installer (`cmd_install.rs`)
CLI flags:
`rigor install [--all] [--claude] [--codex] [--cursor] [--gemini] [--mcp] [--global] [--dry-run]`

Implement clean, idempotent, **non-destructive merging**:
- `--claude`:
  - Writes `.claude/skills/rigor/SKILL.md` (or `~/.claude/skills/rigor/SKILL.md` with `--global`).
  - Reads existing `.claude/settings.json` (if present), merges `PostToolUse` (`Write|Edit`), `Stop`, and `UserPromptSubmit` hook entries pointing to `rigor hook --agent claude ...` without duplicating existing Rigor entries or deleting user hooks.
- `--codex`:
  - Merges hooks into `.codex/hooks.json` (`shell_command|apply_patch`, `Stop`).
  - Inserts/updates bounded `<!-- rigor:start --> ... <!-- rigor:end -->` block in `AGENTS.md`.
- `--cursor`:
  - Writes `.cursor/rules/rigor.mdc`.
  - Merges hooks into `.cursor/hooks.json` (`postToolUse`, `stop`).
- `--gemini`:
  - Writes `.gemini/skills/rigor/SKILL.md` and merges `.gemini/settings.json` (`AfterTool`, `AfterAgent`).
- `--mcp`:
  - Registers `{ "rigor": { "command": "rigor", "args": ["mcp"] } }` into `.mcp.json` / `.vscode/mcp.json` / `.cursor/mcp.json` (merging non-destructively).
- `--all`:
  - Auto-detects existing tool directories (`.claude`, `.codex`, `.cursor`, `.gemini`, `.vscode`) or installs baseline configs + prints a concise summary of every file created/updated.
- `--dry-run`: prints planned file writes/diffs without touching disk.

---

## Verification & Acceptance Criteria
- Unit & CLI tests with realistic JSON hook fixtures in `crates/rigor-cli/tests/`:
  - Claude `PostToolUse` (`Write` on invalid `.rs`/`.json` file) -> exits with **code `2`** and prints `[ast]`/`[schema]` issue on `stderr`.
  - Claude `PostToolUse` on valid file -> exits `0`.
  - Codex `apply_patch` & Cursor `StrReplace` & Gemini `write_file` payloads -> normalized and validated identically.
  - Infinite-loop guard: simulate `max_retries + 1` consecutive `Stop` failures for the same `session_id` -> final attempt exits `0` with warning rather than looping forever.
  - `UserPromptSubmit` with `/rigor L3` updates session state and subsequent `Stop` uses `L3`.
  - `rigor install --claude --codex --cursor --gemini --mcp` in a `TempDir` containing pre-existing user hooks/settings preserves every pre-existing key and is idempotent when run twice!
- Gate commands:
  - `cargo fmt --all -- --check`
  - `cargo clippy --workspace --all-targets -- -D warnings`
  - `cargo test --workspace`
