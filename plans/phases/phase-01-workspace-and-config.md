# Phase 1: Workspace Foundation, Core Domain Types & Config Precedence Engine

**Crate Focus:** Workspace root `Cargo.toml` + `crates/rigor-core` (and minimal stub `Cargo.toml` files for sibling crates if needed, or workspace members added incrementally—creating the full workspace layout upfront keeps Cargo resolution consistent).
**Dependencies:** None (starting phase).

---

## Objective
Establish the multi-crate Rust workspace and implement the complete configuration, precedence, directive-parsing, and core trait abstractions in `rigor-core` with zero network or heavy validator dependencies.

---

## Deliverables & Exact File Structure

```text
rigor/
├── Cargo.toml                         # Workspace root with [workspace.package] & [workspace.dependencies]
├── crates/
│   ├── rigor-core/
│   │   ├── Cargo.toml
│   │   └── src/
│   │       ├── lib.rs
│   │       ├── types.rs               # RigorLevel, FailMode, ValidationIssue, ValidationContext, RouterAction, ChatMessage
│   │       ├── config.rs              # RigorConfig, LevelPolicy, ModelsConfig, ValidatorsConfig, ProviderConfig, merge logic
│   │       ├── directive.rs           # Prompt directive parser (`/rigor L3`, `/strict 3`) & HTTP header extraction
│   │       ├── traits.rs              # Validator, LlmProvider traits & Request/Response DTOs
│   │       ├── error.rs               # CoreError, ConfigError, EngineError
│   │       └── secret.rs              # Redacted SecretString & CredentialMap (zero-leak Debug/Display)
│   ├── rigor-validators/              # Stub lib.rs + Cargo.toml (fleshed out in Phase 2)
│   ├── rigor-providers/               # Stub lib.rs + Cargo.toml (fleshed out in Phase 3)
│   ├── rigor-proxy/                   # Stub lib.rs + Cargo.toml (fleshed out in Phase 5)
│   └── rigor-cli/                     # Stub main.rs + Cargo.toml (fleshed out in Phase 6)
└── assets/                            # Empty placeholder or .gitkeep (fleshed out in Phase 7)
```

---

## Detailed Requirements

### 1.1 Workspace `Cargo.toml`
- Define `[workspace]` with `members = ["crates/*"]` and `resolver = "2"`.
- Define `[workspace.package]` (`version = "0.1.0"`, `edition = "2021"`, `license = "MIT"`, `repository = "..."`).
- Define shared `[workspace.dependencies]`: `tokio`, `serde`, `serde_json`, `toml`, `thiserror`, `async-trait`, `tracing`, `regex`.

### 1.2 Core Domain Types (`crates/rigor-core/src/types.rs`)
Implement and derive `Debug, Clone, PartialEq, Eq, Serialize, Deserialize` where appropriate:
- `RigorLevel`: `Off`, `L1`, `L2`, `L3`, `L4`.
  - Implement `FromStr` supporting case-insensitive `"off"`, `"0"`, `"l1"`/`"1"`/`"syntactic"`, `"l2"`/`"2"`/`"semantic"`, `"l3"`/`"3"`/`"verified"`, `"l4"`/`"4"`/`"consensus"`.
- `FailMode`: `Closed` (default), `Open`.
- `ValidationIssue`:
  - `validator: String`
  - `path: Option<String>` (JSON pointer `/items/0/price` or `file:line:col`)
  - `message: String`
  - `fatal: bool`
- `ValidationContext`:
  - `candidate: String`
  - `content_type: Option<String>`
  - `language: Option<String>`
  - `workspace_root: Option<PathBuf>`
  - `file_path: Option<PathBuf>`
  - `schema_override: Option<serde_json::Value>`
- `RouterAction`:
  - `#[serde(tag = "action", rename_all = "snake_case")]`
  - Variants:
    - `RetrySameModel { repair_hint: String }`
    - `EscalateModel { reason: String, repair_hint: String }`
    - `Abort { reason: String }`
- `ChatMessage` & `Role` (`System`, `User`, `Assistant`, `Tool`), plus `TokenUsage`.

### 1.3 Configuration & Merging (`crates/rigor-core/src/config.rs`)
Support the full `rigor.toml` schema:
- `[default]`: `level` (`RigorLevel`), `fail_mode` (`FailMode`), `audit_log_path: Option<PathBuf>`.
- `[models]`: `generator`, `decision`, `escalate`, plus optional `fallback: Vec<String>` and `judge: Option<String>` (for L4 consensus).
- `[providers.<name>]`: optional custom base URLs / API flavors (`openai_compatible`, `anthropic`, `gemini`, `ollama`) and `api_key_env: Option<String>`.
- `[levels.L1] .. [levels.L4]`:
  - `max_retries: u8`
  - `use_decision_model: bool`
  - `escalation_threshold: Option<u8>`
  - `consensus_samples: Option<usize>` (default 3 for L4)
  - `temperature: Option<f32>`
  - `validators: Vec<String>`
- `[validators.schema]`: `path: Option<PathBuf>`, `inline: Option<serde_json::Value>`, `strict_json: bool`.
- `[validators.ast]`: `languages: Vec<String>`, `sql_allow_destructive: bool` (default `false`).
- `[validators.rhai]`: `script: Option<String>`, `path: Option<PathBuf>`, `max_operations: u64` (default `50_000`), `max_depth: usize` (default `32`).
- `[validators.command]`: `cmd: Option<String>`, `args: Vec<String>`, `timeout_ms: u64` (default `5_000`), `working_dir: Option<PathBuf>`.
- **Config Loading & Merging:**
  1. Built-in sensible defaults for L1–L4 (matching the initial plan table).
  2. Global config from `$XDG_CONFIG_HOME/rigor/config.toml` or `~/.config/rigor/config.toml` (if present).
  3. Project config from `./rigor.toml` or explicit `--config <path>` (overrides global fields).
  - Use an overlay/partial-config pattern (`PartialRigorConfig` with `Option<...>` fields) so project-level files only override specified keys without wiping global defaults.

### 1.4 Directive & Precedence Resolver (`crates/rigor-core/src/directive.rs`)
Implement strict precedence (highest wins):
1. **Inline Prompt Directive:** Regex/parser detecting `/rigor <level>` or `/strict <level>` (e.g., `/rigor L3`, `/strict 3`, `/rigor off`) at line start or whitespace boundaries in the latest user prompt. Must return `(Option<RigorLevel>, cleaned_prompt)` with the directive cleanly stripped without mangling surrounding text or code blocks.
2. **HTTP Headers / CLI Flags:** `X-Rigor-Level`, `X-Rigor-Fail-Mode`, `X-Rigor-Schema` (raw JSON, base64 JSON, or validated relative path).
3. **Project `rigor.toml` -> Global `config.toml` -> Built-in Defaults.**
- Provide `resolve_effective_policy(config: &RigorConfig, cli_or_header_level: Option<RigorLevel>, prompt_directive: Option<RigorLevel>) -> EffectivePolicy`.

### 1.5 Core Traits & Secret Wrapper (`traits.rs`, `secret.rs`)
- `SecretString`: wraps `String`, implements `Debug` and `Display` printing `"[REDACTED]"` so secrets never leak in logs or errors.
- `CredentialMap`: `HashMap<String, SecretString>` keyed by provider name (e.g., `"anthropic"`, `"openai"`, `"gemini"`).
- `#[async_trait] pub trait Validator: Send + Sync`:
  - `fn name(&self) -> &'static str;`
  - `async fn validate(&self, ctx: &ValidationContext) -> Result<(), Vec<ValidationIssue>>;`
- `#[async_trait] pub trait LlmProvider: Send + Sync`:
  - `async fn generate(&self, req: GenerateRequest) -> Result<GenerateResponse, ProviderError>;`
  - `async fn decide(&self, req: DecideRequest) -> Result<RouterAction, ProviderError>;`

---

## Verification & Acceptance Criteria
- Unit tests in `rigor-core`:
  - `RigorLevel::from_str` covers all valid forms and rejects invalid inputs.
  - Global + project TOML merging preserves unset global values and overrides specified ones.
  - Directive parser extracts `/rigor L3` and `/strict 2` cleanly, ignores directives inside fenced markdown code blocks (`` ``` ``), and preserves rest of prompt.
  - Precedence resolver confirms Prompt Directive > Header/CLI > Project Config > Global Config.
  - `SecretString` `Debug`/`Display` never outputs secret bytes.
- Gate commands:
  - `cargo fmt --all -- --check`
  - `cargo clippy --workspace --all-targets -- -D warnings`
  - `cargo test --workspace`
