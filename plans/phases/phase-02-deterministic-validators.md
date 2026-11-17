# Phase 2: Deterministic Validators Suite

**Crate Focus:** `crates/rigor-validators`
**Dependencies:** Phase 1 (`rigor-core` types and `Validator` trait).
**Can Run in Parallel With:** Phase 3 (`rigor-providers`).

---

## Objective
Implement all deterministic verification plugins inside `rigor-validators` (`jsonschema`, `tree-sitter` AST, `sqlparser`, `rhai` business rules, and `tokio::process` command sandbox), plus a `ValidatorRegistry` that builds active validators from `RigorConfig`.

---

## Deliverables & Exact File Structure

```text
crates/rigor-validators/
├── Cargo.toml
└── src/
    ├── lib.rs                 # Public exports + ValidatorRegistry::from_config(...)
    ├── extract.rs             # Markdown code fence & JSON extraction helpers
    ├── schema.rs              # SchemaValidator (jsonschema)
    ├── ast.rs                 # AstValidator (tree-sitter: rust, python, typescript, json)
    ├── sql.rs                 # SqlValidator (sqlparser + destructive statement policy)
    ├── rhai_rules.rs          # RhaiValidator (sandboxed embedded rule evaluation)
    ├── command.rs             # CommandValidator (tokio::process with timeout & diagnostics)
    └── packs.rs               # Built-in starter rule packs (e.g., `sql-safe`, `json-strict`)
```

---

## Detailed Requirements

### 2.1 Candidate Extraction Helper (`extract.rs`)
LLMs frequently wrap JSON or code in markdown fences (` ```json ... ``` `) when native constrained decoding is unavailable.
- Implement `extract_json_candidate(raw: &str) -> &str` (or `Cow<'_, str>`):
  - If raw trims to `{...}` or `[...]`, return as-is.
  - Otherwise extract the first fenced block tagged `json` (or untagged) if present, or fall back to raw string.
- Implement `extract_code_blocks(raw: &str, default_lang: Option<&str>) -> Vec<CodeBlock { lang, content, start_line }>`:
  - Extracts fenced blocks with language tags (`rust`/`rs`, `python`/`py`, `typescript`/`ts`, `sql`, `json`), or treats the entire payload as a single block when `default_lang` or `ctx.file_path` extension is provided.

### 2.2 JSON Schema Validator (`schema.rs`)
- Load schema from `ValidationContext::schema_override`, `SchemaConfig::inline`, or `SchemaConfig::path` (cached/compiled on construction when static; compiled on demand when overridden per request).
- Parse candidate JSON cleanly; if invalid JSON, return a `ValidationIssue { validator: "schema", path: None, message: "Invalid JSON: ...", fatal: true }`.
- Validate using `jsonschema` crate (check exact API of resolved version in `Cargo.lock`) and map every validation error into a `ValidationIssue` with exact JSON pointer path (e.g., `/items/0/price`) and clear message.

### 2.3 Multi-Language AST Validator (`ast.rs`)
- Use `tree-sitter` with grammar crates:
  - `tree-sitter-rust`
  - `tree-sitter-python`
  - `tree-sitter-typescript` (`LANGUAGE_TYPESCRIPT` / `LANGUAGE_TSX`)
  - `tree-sitter-json`
- Walk the resulting `Tree` for `ERROR` or `MISSING` nodes (`node.is_error() || node.is_missing()`).
- Emit `ValidationIssue` with `validator: "ast"`, `path: Some(format!("{}:{}:{}", file_or_lang, row + 1, col + 1))`, and concise snippet/node context.
- Support language selection from `ValidationContext::language`, `ValidationContext::file_path` extension, or fenced code block tags, filtered by `AstConfig::languages`.
- **Note:** Verify `tree-sitter` + grammar crate version compatibility in `Cargo.toml` during implementation so all four grammars compile cleanly together.

### 2.4 SQL Syntax & Safety Validator (`sql.rs`)
- Enabled when `"sql"` is in `AstConfig::languages` (or explicitly configured as `"sql"` validator).
- Parse candidate SQL (or ```` ```sql ```` blocks) with `sqlparser` (`GenericDialect` or configurable dialect).
- Emit `ValidationIssue` on SQL syntax errors.
- Enforce safety policy (`sql_allow_destructive: false` by default): flag `DROP`, `TRUNCATE`, and `DELETE`/`UPDATE` without `WHERE` clause (configurable) as deterministic `ValidationIssue`s.

### 2.5 Sandboxed Rhai Business Rules (`rhai_rules.rs`)
- Use `rhai::Engine` configured safely:
  - Set `engine.set_max_operations(cfg.max_operations)`
  - Set `engine.set_max_call_levels(cfg.max_depth)`
  - Set `engine.set_max_string_size(...)` and `engine.set_max_array_size(...)`
  - Disable file/network/eval functions.
- Convert candidate JSON into `rhai::Dynamic` (via `rhai::serde::to_dynamic` or recursive `serde_json::Value -> Dynamic` conversion) and bind to `scope.push("output", dynamic_val)`.
- Compile script from `RhaiConfig::script` or `RhaiConfig::path` at construction time.
- Evaluate script:
  - If script throws (`EvalAltResult::ErrorRuntime(val, ..)`), map the thrown message into a `ValidationIssue`.
  - If script returns `false`, emit a `ValidationIssue` ("Rhai rule returned false").
  - If script returns `true` or `()`, validation passes.
  - Also support returning an array of error strings for multi-issue reporting!

### 2.6 Sandboxed Command Runner (`command.rs`)
- Execute configured command (e.g., `cargo check --message-format=json`, `pytest`, `tsc --noEmit`) using `tokio::process::Command`.
- Execute inside `ValidationContext::workspace_root` (falling back to `CommandConfig::working_dir` or current dir).
- Enforce `timeout_ms` via `tokio::time::timeout`; on timeout, explicitly kill the child process (`child.kill().await`) and emit a `ValidationIssue` indicating timeout.
- Parse non-zero exit status: capture bounded `stderr` / `stdout` (truncate gracefully if huge, e.g., 16 KiB) into `ValidationIssue`s. If output is Cargo JSON messages (`--message-format=json`), parse compiler error diagnostics cleanly into structured `path` (`file:line:col`) + `message` entries!

### 2.7 Validator Registry & Rule Packs (`lib.rs`, `packs.rs`)
- Implement `ValidatorRegistry`:
  - `ValidatorRegistry::from_config(cfg: &RigorConfig) -> Result<Self, ValidatorInitError>`
  - `async fn validate_for_level(&self, policy: &EffectivePolicy, ctx: &ValidationContext) -> Result<(), Vec<ValidationIssue>>`
  - Runs all validators listed in `policy.validators` (in deterministic order) and aggregates all `ValidationIssue`s rather than stopping at the first failure so the generator receives full feedback in one pass.

---

## Verification & Acceptance Criteria
- Unit tests covering every validator:
  - `SchemaValidator`: valid JSON, JSON inside markdown fences, invalid JSON, schema violation verifying exact JSON pointer `/items/0/price`.
  - `AstValidator`: valid and intentionally broken snippets for Rust, Python, TypeScript, and JSON reporting exact `line:col`.
  - `SqlValidator`: valid `SELECT`, syntax error, and blocked `DROP TABLE` under default policy.
  - `RhaiValidator`: passing business rule, thrown custom error (`EUR` missing `vat_rate`), and infinite-loop script terminated cleanly by `max_operations`.
  - `CommandValidator`: passing command (`true` / `echo ok`), failing command capturing stderr, and slow command (`sleep 5`) killed cleanly by 100ms timeout.
- Gate commands:
  - `cargo fmt --all -- --check`
  - `cargo clippy --workspace --all-targets -- -D warnings`
  - `cargo test --workspace`
