# Workflow Friction & Seamless Onboarding Improvement Notes

During the end-to-end walkthrough of `rigor init` -> `rigor install` -> `rigor validate` -> `rigor hook` -> `rigor stats`, we identified **7 high-impact workflow friction points** that currently require workarounds or add unnecessary steps for a new user.

Addressing these will make the 5-minute onboarding flow genuinely zero-friction.

---

## 1. [Critical] `rigor init` Scaffolds `path = "./schemas/output.schema.json"` for Non-JSON Code Presets (`rust`, `python`, `typescript`, `generic`), Causing `rigor validate --file src/lib.rs` to Fail on Non-JSON Files

### What Happens Today
1. A user runs `rigor init --preset auto` in a Rust, Python, or TypeScript repo.
2. `cmd_init.rs` generates `rigor.toml` with:
   ```toml
   [levels.L2]
   validators = ["schema", "ast", "rhai"]

   [validators.schema]
   path = "./schemas/output.schema.json"
   strict_json = false
   ```
3. The user immediately tests Rigor on a source file:
   ```bash
   rigor validate --file src/lib.rs
   ```
4. **Result:** Validation fails on every valid `.rs`, `.py`, or `.ts` file with:
   ```text
   [RIGOR L2] ✗ Failed (1 issue(s), 151µs):
     - [schema]: Invalid JSON: expected value at line 1 column 1
   ```

### Why It Happens
- In `crates/rigor-validators/src/schema.rs` (`SchemaValidator::validate`), the early return that skips non-JSON files only triggers when `active_validator.is_none()`:
  ```rust
  if active_validator.is_none() {
      if !self.strict_json {
          return Ok(());
      }
      if let Some(lang) = language_from_context(ctx) {
          if lang != "json" {
              return Ok(());
          }
      }
  }
  ```
- Because `rigor init` always writes `path = "./schemas/output.schema.json"`, `self.compiled` is `Some(...)`, so `SchemaValidator` tries to parse `src/lib.rs` as JSON.
- Note that `cmd_hook.rs` works around this via `scope_policy_for_post_tool()` (which strips `"schema"` when `is_non_json_file(file_path)` is true), whereas `cmd_validate.rs` and `mcp.rs` (`validate_file`) do **not** apply that scoping!

### Recommended Fix
1. **In `SchemaValidator::validate` (or `cmd_validate.rs` / `mcp.rs`):** When `ctx.file_path` has a known non-JSON extension (e.g., `.rs`, `.py`, `.ts`, `.tsx`, `.cs`, `.sql`) or `ctx.language` is explicitly set to a non-JSON language (`--lang rust`, `--lang sql`), automatically skip `SchemaValidator` unless `--schema` was explicitly passed on the CLI.
2. **In `cmd_init.rs`:** For code-first presets (`rust`, `python`, `typescript`, `sql`, `unity`, `generic`), comment out `# path = "./schemas/output.schema.json"` by default (keep it active by default only for `json` and `fintech` presets).

---

## 2. [High] `rigor validate` Requires `--file <PATH>` Instead of Accepting Positional File Paths (`rigor validate src/lib.rs`)

### What Happens Today
Every CLI user and agent naturally types:
```bash
rigor validate src/lib.rs
# or
rigor check src/lib.rs
```
Currently, Clap rejects this with:
```text
error: unexpected argument 'src/lib.rs' found
```
Because `ValidateArgs` only accepts `--file <PATH>` or `--stdin`.

### Recommended Fix
- Accept an optional positional file argument (`pub target: Option<PathBuf>`) on `ValidateArgs` (falling back to `--file` for backwards compatibility), and even better:
  - If stdin is piped (`!std::io::stdin().is_terminal()`) and no file path is provided, automatically read from `stdin` without requiring `--stdin`.

---

## 3. [Medium] `rigor install` With No Flags Errors Out Instead of Defaulting to Auto-Detect

### What Happens Today
Running `rigor install` or `rigor install --dry-run` fails with:
```text
error: specify at least one target flag (`--all`, `--claude`, `--codex`, `--cursor`, `--gemini`, or `--mcp`)
```
Even though `--all` already implements smart auto-detection (checking for `.claude`, `.cursor`, `.codex`, `.gemini`, `.mcp.json`, `.vscode` and installing all if none exist).

### Recommended Fix
- Make `rigor install` (with no target flags) default to the auto-detection behavior of `--all`, printing which detected agent integrations were configured.

---

## 4. [Medium] `rigor init` Gives No "Next Steps" Output and Does Not Offer `--install`

### What Happens Today
`rigor init` prints a single line:
```text
[RIGOR] Initialized `/path/to/rigor.toml` and `/path/to/schemas/output.schema.json` (preset: rust)
```
A new user has to check the README to know whether to run `rigor install --all`, `rigor validate`, or `rigor proxy` next. Furthermore, initializing a repo almost always goes hand-in-hand with installing agent hooks and adding `.rigor/` to `.gitignore`.

### Recommended Fix
1. Add an `--install` flag to `rigor init` (e.g., `rigor init --install`) that scaffolds `rigor.toml` + installs detected agent hooks + ensures `.rigor/` is in `.gitignore` in one command.
2. Print a concise 3-line "Next steps" hint after `rigor init`:
   ```text
   Next steps:
     1. rigor install --all               # Wire up Claude, Cursor, Codex, Gemini & MCP hooks
     2. rigor validate --file <path>      # Run offline deterministic validation
     3. rigor proxy                       # Start Hold-and-Verify HTTP/SSE proxy on :8787
   ```

---

## 5. [Medium] `rigor validate` Does Not Record Telemetry by Default (`rigor stats` Shows Empty After CLI Checks)

### What Happens Today
If a user follows a tutorial where they run `rigor validate` several times and then runs `rigor stats` to inspect failure rates, `rigor stats` prints:
```text
(no attempt-0 gate telemetry recorded yet)
```
Because `cmd_validate.rs` does not open `TelemetryStore` or record gate events (only `rigor hook`, `rigor run`, and `rigor proxy` record telemetry).

### Recommended Fix
- Have `cmd_validate.rs` optionally record gate events to `TelemetryStore` when `cfg.telemetry.enabled` is `true` (or provide a `--no-telemetry` flag for pure stateless checks) so `rigor stats` immediately reflects CLI validation activity during onboarding.

---

## 6. [Medium] No `rigor doctor` / Environment & Credential Readiness Command

### What Happens Today
When a user configures `rigor.toml` with `generator = "anthropic/claude-sonnet-4-6"` or `ollama/qwen2.5-coder:7b` and runs `rigor run` or `rigor proxy`, they only discover missing API keys, unreachable local Ollama endpoints, or missing `cargo`/`pytest`/`tsc` binaries when a request fails at runtime.

### Recommended Fix
Add a `rigor doctor` subcommand that checks in `<100ms`:
- `rigor.toml` and `schemas/output.schema.json` validity
- Configured `[validators.command]` binary availability on `$PATH`
- Provider API key presence (`ANTHROPIC_API_KEY`, `OPENAI_API_KEY`, `GEMINI_API_KEY`, or custom `api_key_env`) without printing secrets
- Installed agent hook status (`.claude/settings.json`, `.cursor/hooks.json`, `.mcp.json`, etc.)

---

## 7. [Low] `Makefile` & `cargo install` Convenience Targets

### What Happens Today
The `Makefile` has `test`, `lint`, `bench-mock`, `bench-free`, and `bench-cloud`, but no `install` or `build` target. The `README.md` suggests `cargo build --release --bin rigor`, which leaves the binary in `./target/release/rigor` (not on `$PATH`), causing subsequent `rigor init` commands in the Quickstart to fail with `command not found: rigor` unless the user adds it to `$PATH` or runs `cargo install --path crates/rigor-cli`.

### Recommended Fix
- Update `README.md` Quickstart to lead with `cargo install --path crates/rigor-cli` (which puts `rigor` directly on `$PATH` via `~/.cargo/bin/rigor`) and add `make install` to the `Makefile`.
