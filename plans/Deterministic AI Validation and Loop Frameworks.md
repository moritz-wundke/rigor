# **Deterministic AI Validation and Loop Frameworks**

[https\://gemini.google.com/app/6a29ccb077306ceb](https://gemini.google.com/app/6a29ccb077306ceb)

*User prompt: I want to build something similar to caveman but instread for token optimization it should focus on deterministic outcome and validation. The degree of accuracy should be able to be selected. Can this be mixed with a decision model in a loop? Are there existing projects already?*

Response: Yes — what you are describing is a well-established pattern in production AI engineering (often called **schema-enforced generation**, **verification-in-the-loop**, or **neuro-symbolic guardrails**), and mixing it with a decision model in a feedback loop is one of the best ways to trade off latency/cost against deterministic accuracy.

While **Caveman** works by injecting prompt-level constraints (a SKILL.md or proxy rule) to compress output style, true determinism cannot rely on prompt instructions alone. Instead, it requires pairing **generation constraints** with **programmatic verification**.

### **1\. Mixing with a Decision Model in a Loop**

You can combine a generator LLM, a deterministic validator, and a decision/routing model into a **closed-loop state machine**:

> 1. **Generate (Constrained Decoding):** The generator produces an output bound to a strict grammar or JSON schema (so syntax errors are mathematically impossible).  
> 2. **Validate (Deterministic Checks):** Code executes hard checks (type checking, regex, AST parsing, SQL/code execution, math verification, or business rules).  
> 3. **Decide (Decision Model / Router):** If validation fails—or if the selected accuracy tier requires higher confidence—a lightweight decision model (or deterministic router) evaluates the error trace and chooses the next action:  
   * **Pass:** Return output.  
   * **Retry with Error Feedback:** Feed the exact compiler/validator error back into the generator.  
   * **Escalate:** Route to a stronger/larger model, trigger tool/RAG grounding, or request human-in-the-loop approval.  
   * **Abort / Fail Closed:** Stop after *N* retries to prevent infinite loops or cost explosions.

### **2\. Designing a "Selectable Degree of Accuracy"**

Just as Caveman offers compression levels (lite, full, ultra), your system can expose an **Accuracy / Rigor Dial** that dynamically configures the loop:

| Rigor Level | Generation Constraint | Validation Checks | Loop & Decision Behavior | Best For |
| :---- | :---- | :---- | :---- | :---- |
| **L1: Syntactic (Fast)** | JSON Schema / Regex constrained decoding | Schema & type validation only (e.g., Pydantic/Zod) | Single pass; 0–1 retry on parse error | UI formatting, tagging, low-latency routing |
| **L2: Semantic (Standard)** | Schema \+ domain value constraints (enums, ranges) | Deterministic business rules \+ cross-field assertions | Up to 2–3 repair loops feeding error traces back to the model | Data extraction, API payload generation |
| **L3: Verified (Strict)** | Strict grammar \+ temperature=0 | Sandbox execution (code/SQL), unit tests, or formal solver checks | Decision model inspects edge cases; escalates to stronger model on failure | Financial logic, database mutations, code generation |
| **L4: Consensus (Maximum)** | Multi-sample or multi-model generation | Deterministic checks \+ LLM-as-a-Judge / rubric verification | Requires agreement across *N* runs; fails closed or escalates to human if unresolved | High-stakes compliance, automated trading, critical ops |

### **3\. Existing Projects to Study or Build On**

Several mature open-source tools already solve pieces of this architecture. Depending on whether you want a **library**, a **decoding engine**, or an **agent skill/proxy** like Caveman, look at:

> * **Constrained Decoding (Syntax-level determinism):**  
  * **Outlines (Dottxt)** & **Guidance (Microsoft):** Manipulate token logits during inference using finite-state machines/CFGs so the model *cannot* emit tokens that violate your regex, JSON schema, or grammar.  
  * **XGrammar / llama.cpp grammars:** High-speed grammar-constrained decoding for local and self-hosted models.  
> * **Validation \+ Retry Loops (Application-level):**  
  * **Instructor:** Wraps LLM clients with Pydantic/Zod schemas and automatically runs a validation-and-retry loop, passing validation errors back to the LLM until it conforms.  
  * **Guardrails AI:** Lets you attach composable validators (regex, schema, custom Python functions, toxicity/factuality checks) with configurable on\_fail policies (reask, fix, filter, refrain).  
  * **DSPy (Assertions / Suggestions):** Treats prompts as compiled modules where you define programmatic Assert (hard constraint) and Suggest (soft constraint) rules that trigger automatic backtracking and self-refinement.  
> * **Workflow & Graph Orchestration (Decision Loops):**  
  * **LangGraph / PydanticAI:** Built specifically for cyclic state machines where deterministic validation nodes and LLM decision nodes route execution between retries, tool calls, and escalations.  
  * **Promptfoo:** Useful if you want offline/CI deterministic assertions (JSON, XML, SQL authority lists, custom JS/Python checks) to benchmark how each accuracy setting performs.

### **How to Position Your Project (The "Caveman" Angle)**

Most existing tools (Instructor, Outlines, LangGraph) require developers to write boilerplate code inside their application. There is a real gap for a **drop-in proxy or agent skill** (like Caveman) where a user or agent simply toggles a rigor flag (e.g., /strict 1 to /strict 4), and the middleware automatically handles schema inference, deterministic sandbox validation, and the decision-model retry loop behind the scenes.

Are you thinking of building this as an **API proxy/middleware** (sitting between any client and LLM provider) or as an **agent skill/plugin** for coding agents like Claude Code and Cursor?

**Sources**

> 1. [How Deterministic Controls Turn AI Output Into Reliable Prompt](https://engineering.salesforce.com/how-deterministic-controls-turn-ai-output-into-reliable-prompt-templates/)  
> 2. [Reducing LLM Output Tokens by up to 75% with a Prompt Skill](https://betterstack.com/community/guides/ai/caveman-llm/)

---

*User prompt: Both and in rust*

Response: Building both an **API proxy/middleware** and an **agent skill/plugin** in **Rust** is a great fit—Rust gives you sub-millisecond overhead for proxy routing, grammar masking, and deterministic AST/schema validation, while compiling down to a single cross-platform binary (just like how Caveman distributes a CLI \+ SKILL.md hooks).

### **1\. Unified Rust Architecture (Dual-Mode Binary)**

You can ship a single Rust workspace (cargo build \--release) that operates in two modes, sharing the exact same validation and decision-loop core:

> * **Mode A: Transparent HTTP/SSE Proxy (yourtool proxy)**  
  * Uses **axum** \+ **hyper** \+ **reqwest** to sit between any client (Claude Code, Cursor, OpenAI SDKs) and upstream LLM providers.  
  * Intercepts requests, injects structured-output schemas or system constraints based on an HTTP header (e.g., X-Rigor-Level: 3\) or inline slash command (/strict 3), buffers/streams the response, runs the deterministic validation loop, and returns only verified output.  
> * **Mode B: Agent Skill \+ CLI Hook (yourtool verify \+ SKILL.md)**  
  * Pairs a lightweight SKILL.md / .cursorrules file (which instructs the coding agent to invoke your binary or follow rigor rules) with a **Claude Code PostToolUse / Stop hook**.  
  * When the agent finishes a turn or writes code/JSON, the hook triggers your Rust binary to run deterministic checks (compiler, linter, JSON schema, custom assertions) and blocks completion—feeding the exact compiler/validator error back to the agent—until it passes.

### **2\. The Rust Crate Stack**

Rust has a strong ecosystem for constrained generation, deterministic validation, and state-machine loops:

| Layer | Recommended Crates | Role in Your System |
| :---- | :---- | :---- |
| **Proxy & Streaming** | axum, tokio, reqwest, eventsource-stream | Intercepts OpenAI/Anthropic API traffic, handles SSE streaming, and manages retry budgets. |
| **Constrained Decoding** | llguidance, schemars | llguidance (Microsoft's Rust core powering vLLM/SGLang/OpenAI structured outputs) enforces CFGs/JSON schemas at \~50μs/token for local models (mistral.rs / llama.cpp). schemars auto-generates JSON Schemas from Rust structs for hosted APIs. |
| **Deterministic Validators** | jsonschema, tree-sitter, sqlparser, regex, rhai / wasmtime | jsonschema for structural checks; tree-sitter & sqlparser for instant syntax/AST checks; rhai (embedded scripting) or wasmtime (sandboxed Wasm) for user-defined business rules without recompiling. |
| **Decision Loop & LLM Client** | rig-core, async-openai, statig | rig-core provides a unified Rust abstraction across 20+ providers with typed tool/structured extraction. statig gives you a clean, zero-allocation hierarchical state machine for the Generate \-\> Validate \-\> Decide loop. |
| **CLI & Distribution** | clap, serde, toml | Handles init commands (auto-installing SKILL.md and hooks into .claude/, .cursor/, etc., just like Caveman's CLI). |

### **3\. Implementing the Decision Loop & Rigor Dial in Rust**

You can model the core loop as a typed state machine driven by a RigorConfig struct:

`use serde::{Deserialize, Serialize};`

`#[derive(Debug, Clone, Copy, Serialize, Deserialize)]`  
`pub enum RigorLevel {`  
    `L1Syntactic,  // Schema + regex check, max 1 retry`  
    `L2Semantic,   // Schema + Rhai/Wasm business rules, max 3 retries with error trace`  
    `L3Verified,   // L2 + external sandbox/compiler check + decision model escalation`  
    `L4Consensus,  // N-sample generation + deterministic check + cross-model judge`  
`}`

`pub enum LoopDecision {`  
    `Accept(String),`  
    `RetryWithFeedback { error_trace: String, attempt: u8 },`  
    `EscalateModel { target_model: String, reason: String },`  
    `FailClosed { errors: Vec<String> },`  
`}`

#### **How the Decision Model Fits In**

When deterministic validation (jsonschema, tree-sitter, or a rhai rule script) fails on attempt *k*:

> 1. **Deterministic Fast-Path:** If it is a pure syntax/schema error and *k*\<max\_retries, skip the decision LLM and immediately inject the structured jsonschema error path back into the generator prompt.  
> 2. **Decision Model Routing (L3/L4):** If the error is semantic, repetitive (same error twice), or ambiguous, send (original\_prompt, candidate\_output, validator\_error\_trace) to a fast, cheap router model (e.g., Haiku / Flash / local small model via llguidance) constrained to output LoopDecision. It decides whether to rewrite the prompt hint, escalate to a frontier reasoning model, or abort.

### **4\. Recommended Build Order**

> 1. **Core Engine Crate (rigor-core):** Implement the Validator trait (starting with jsonschema \+ tree-sitter \+ rhai custom rules) and the statig state machine loop with selectable RigorLevel.  
> 2. **CLI \+ Agent Skill (rigor-cli):** Add a rigor install command that drops a SKILL.md and configures Claude Code / Cursor hooks to run rigor check on outputs, plus a rigor proxy subcommand on localhost.  
> 3. **Local Grammar Backend (Optional):** Wire in llguidance \+ mistral.rs if you want offline, token-masked determinism in addition to hosted APIs.

Would you like to sketch out the exact **wire protocol / config format** (how users define custom validation rules and rigor levels per project) or dive into the **Claude Code hook \+ proxy interception** implementation first?

**Sources**

> 1. [Shawnchee/caveman-skill: save tokens? claude? vibe ... \- GitHub](https://github.com/Shawnchee/caveman-skill)  
> 2. [llguidance \- PyPI](https://pypi.org/project/llguidance/)

---

*User prompt: Both*

Response: Here is a complete architectural blueprint covering both the **project configuration / wire protocol** and the **Rust proxy \+ agent hook implementation**.

## **1\. Project Configuration & Wire Protocol (rigor.toml)**

To feel as frictionless as Caveman while giving teams deterministic control, users drop a rigor.toml in their repo (or \~/.config/rigor/config.toml) and toggle rigor via slash commands (/rigor 3), HTTP headers (X-Rigor-Level: 3), or CLI flags.

`# rigor.toml`  
`[default]`  
`level = "L2" # L1 | L2 | L3 | L4`  
`fail_mode = "closed" # "closed" (return error) | "open" (return best-effort with warning header)`

`[models]`  
`generator = "anthropic/claude-sonnet-4-6"`  
`decision  = "anthropic/claude-haiku-4-5"   # Fast router for error diagnosis`  
`escalate  = "anthropic/claude-opus-4-6"    # Used when L3/L4 decision model escalates`

`# Per-level policies`  
`[levels.L1]`  
`max_retries = 1`  
`use_decision_model = false`  
`validators = ["schema"]`

`[levels.L2]`  
`max_retries = 3`  
`use_decision_model = false`  
`validators = ["schema", "ast", "rhai"]`

`[levels.L3]`  
`max_retries = 4`  
`use_decision_model = true`  
`escalation_threshold = 2 # Escalate to stronger model after 2 failed attempts`  
`validators = ["schema", "ast", "rhai", "command"]`

`[levels.L4]`  
`max_retries = 3`  
`consensus_samples = 3`  
`use_decision_model = true`  
`validators = ["schema", "ast", "rhai", "command"]`

`# Deterministic Validator Definitions`  
`[validators.schema]`  
`path = "./schemas/output.schema.json"`

`[validators.ast]`  
`languages = ["rust", "sql", "json"] # Verified via tree-sitter / sqlparser`

`[validators.rhai]`  
`# Embedded deterministic business rules (zero external runtime needed)`  
`script = """`  
  `if output.total_amount < 0.0 {`  
    `throw "total_amount must be non-negative";`  
  `}`  
  `if output.currency == "EUR" && output.vat_rate == () {`  
    `throw "EUR invoices require an explicit vat_rate";`  
  `}`  
  `true`  
`"""`

`[validators.command]`  
`# Sandboxed shell/compiler verification (runs on generated code/files)`  
`cmd = "cargo check --message-format=json"`  
`timeout_ms = 5000`

### **Wire Protocol (How Clients & Agents Control Rigor)**

Your proxy and CLI recognize three precedence layers (highest wins):

> 1. **Inline Prompt Directive:** User types /rigor L3 or /strict 3 in Claude Code / Cursor chat \-\> stripped before forwarding upstream, sets RigorLevel::L3 for that turn.  
> 2. **HTTP Header (Proxy Mode):** X-Rigor-Level: L3 and optional X-Rigor-Schema: \<base64-or-path\>.  
> 3. **Repository Config (rigor.toml):** Fallback default for the workspace.

## **2\. Rust Workspace Layout**

`rigor/`  
`├── Cargo.toml                  # Workspace root`  
`├── crates/`  
`│   ├── rigor-core/             # State machine, RigorConfig, Validator trait, Decision loop`  
`│   ├── rigor-validators/       # jsonschema, tree-sitter, sqlparser, rhai, shell sandbox`  
`│   ├── rigor-proxy/            # Axum HTTP/SSE reverse proxy (OpenAI & Anthropic wire formats)`  
``│   └── rigor-cli/              # Binary (`rigor`), `init` installer, Claude/Cursor hook runner``  
`└── assets/`  
    `` └── SKILL.md                # Embedded via `include_str!` for `rigor install` ``

## **3\. Core Decision Loop (rigor-core)**

Here is how the deterministic validators and the decision model interact inside the loop:

`use async_trait::async_trait;`  
`use serde::{Deserialize, Serialize};`

`#[derive(Debug, Clone, Serialize, Deserialize)]`  
`pub struct ValidationIssue {`  
    `pub validator: String,`  
    `pub path: Option<String>, // e.g. JSON pointer "/items/0/price" or line:col`  
    `pub message: String,`  
    `pub fatal: bool,`  
`}`

`#[async_trait]`  
`pub trait Validator: Send + Sync {`  
    `fn name(&self) -> &'static str;`  
    `async fn validate(&self, candidate: &str) -> Result<(), Vec<ValidationIssue>>;`  
`}`

`#[derive(Debug, Clone, Serialize, Deserialize)]`  
`#[serde(tag = "action", rename_all = "snake_case")]`  
`pub enum RouterAction {`  
    `RetrySameModel { repair_hint: String },`  
    `EscalateModel { reason: String, repair_hint: String },`  
    `Abort { reason: String },`  
`}`

`pub struct ExecutionEngine {`  
    `pub validators: Vec<Box<dyn Validator>>,`  
    `pub llm: Box<dyn LlmProvider>,`  
`}`

`impl ExecutionEngine {`  
    `pub async fn run(&self, prompt: &str, cfg: &LevelPolicy) -> Result<String, EngineError> {`  
        `let mut current_model = cfg.generator_model.clone();`  
        `let mut messages = vec![Message::user(prompt)];`  
        `let mut last_error_signature = String::new();`

        `for attempt in 0..=cfg.max_retries {`  
            `// 1. Generate (with JSON Schema / grammar constrained decoding if supported)`  
            `let candidate = self.llm.generate(&current_model, &messages, cfg.schema.as_ref()).await?;`

            `// 2. Run all deterministic validators`  
            `let mut issues = Vec::new();`  
            `for v in &self.validators {`  
                `if let Err(mut errs) = v.validate(&candidate).await {`  
                    `issues.append(&mut errs);`  
                `}`  
            `}`

            `// 3. Deterministic Pass!`  
            `if issues.is_empty() {`  
                `return Ok(candidate);`  
            `}`

            `if attempt == cfg.max_retries {`  
                `return Err(EngineError::MaxRetriesExceeded(issues));`  
            `}`

            `let trace = serde_json::to_string_pretty(&issues)?;`  
            `let sig = format!("{:?}", issues.iter().map(|i| &i.message).collect::<Vec<_>>());`  
            `let is_stuck = sig == last_error_signature;`  
            `last_error_signature = sig;`

            `// 4. Decision Step: Fast-path deterministic retry vs. Decision Model`  
            `if !cfg.use_decision_model && !is_stuck {`  
                `messages.push(Message::assistant(&candidate));`  
                `messages.push(Message::user(format!(`  
                    `"Validation failed. Fix ONLY these deterministic errors and return valid output:\n{trace}"`  
                `)));`  
            `} else {`  
                `// Ask cheap decision model (constrained to RouterAction JSON schema)`  
                `let decision = self.llm.decide(&cfg.decision_model, prompt, &candidate, &trace, attempt).await?;`  
                `match decision {`  
                    `RouterAction::RetrySameModel { repair_hint } => {`  
                        `messages.push(Message::assistant(&candidate));`  
                        `messages.push(Message::user(format!("Error trace:\n{trace}\nGuidance: {repair_hint}")));`  
                    `}`  
                    `RouterAction::EscalateModel { repair_hint, .. } => {`  
                        `current_model = cfg.escalate_model.clone();`  
                        `messages.push(Message::assistant(&candidate));`  
                        `messages.push(Message::user(format!("Escalated review. Fix errors:\n{trace}\nGuidance: {repair_hint}")));`  
                    `}`  
                    `RouterAction::Abort { reason } => {`  
                        `return Err(EngineError::AbortedByDecisionModel(reason, issues));`  
                    `}`  
                `}`  
            `}`  
        `}`  
        `unreachable!()`  
    `}`  
`}`

## **4\. Mode A: Transparent HTTP/SSE Proxy (rigor-proxy)**

When running rigor proxy \--port 8787, clients set ANTHROPIC\_BASE\_URL=\[http\://127.0.0.1:8787\](http\://127.0.0.1:8787) or OPENAI\_BASE\_URL=\[http\://127.0.0.1:8787/v1\](http\://127.0.0.1:8787/v1).

**Key Streaming Challenge & Solution:** You cannot stream unverified tokens directly to the user if you want deterministic guarantees. Instead, use **Hold-and-Verify SSE**:

> 1. While the internal loop runs (Generate \-\> Validate \-\> Decide), the proxy emits SSE keep-alive comments (: rigor-validating attempt=1\\n\\n) so HTTP clients never time out.  
> 2. Once ExecutionEngine::run returns a verified payload, the proxy replays it as standard OpenAI/Anthropic SSE chunks (plus response headers X-Rigor-Attempts: 2 and X-Rigor-Verified: true).

`use axum::{`  
    `extract::State,`  
    `http::{HeaderMap, StatusCode},`  
    `response::{IntoResponse, Response, Sse, sse::Event},`  
    `routing::post,`  
    `Json, Router,`  
`};`  
`use std::sync::Arc;`

`pub fn router(engine: Arc<ExecutionEngine>) -> Router {`  
    `Router::new()`  
        `.route("/v1/messages", post(handle_anthropic))`  
        `.route("/v1/chat/completions", post(handle_openai))`  
        `.with_state(engine)`  
`}`

`async fn handle_anthropic(`  
    `State(engine): State<Arc<ExecutionEngine>>,`  
    `headers: HeaderMap,`  
    `Json(mut payload): Json<serde_json::Value>,`  
`) -> Response {`  
    ``// 1. Extract rigor level from header or inline `/rigor L3` command in user message``  
    `let level = extract_and_strip_rigor_directive(&headers, &mut payload);`  
    `let policy = engine.resolve_policy(level);`

    `// 2. Run deterministic verification loop`  
    `match engine.run_from_messages(&payload, &policy).await {`  
        `Ok(verified) => {`  
            `let mut resp = Json(verified.response_body).into_response();`  
            `resp.headers_mut().insert("X-Rigor-Verified", "true".parse().unwrap());`  
            `resp.headers_mut().insert("X-Rigor-Attempts", verified.attempts.to_string().parse().unwrap());`  
            `resp`  
        `}`  
        `Err(err) => (`  
            `StatusCode::UNPROCESSABLE_ENTITY,`  
            `Json(serde_json::json!({`  
                `"error": "rigor_validation_failed",`  
                `"details": err.to_string()`  
            `})),`  
        `).into_response(),`  
    `}`  
`}`

## **5\. Mode B: Agent Skill \+ Claude Code / Cursor Hook (rigor-cli)**

Just like Caveman's CLI installer, running rigor install \--claude writes two files into the user's project or \~/.claude/:

### **A. .claude/skills/rigor/SKILL.md**

Teaches the agent the /rigor levels and instructs it to respect schema/validator constraints before finishing.

### **B. .claude/settings.json (Deterministic Stop & PostToolUse Hooks)**

Claude Code supports deterministic hooks that intercept tool execution or turn completion. If your Rust binary exits with **code 2**, Claude Code blocks the action and feeds stderr straight back to the agent as a mandatory correction prompt:

`{`  
  `"hooks": {`  
    `"PostToolUse": [`  
      `{`  
        `"matcher": "Write|Edit",`  
        `"hooks": [`  
          `{`  
            `"type": "command",`  
            `"command": "rigor hook post-tool"`  
          `}`  
        `]`  
      `}`  
    `],`  
    `"Stop": [`  
      `{`  
        `"hooks": [`  
          `{`  
            `"type": "command",`  
            `"command": "rigor hook stop"`  
          `}`  
        `]`  
      `}`  
    `]`  
  `}`  
`}`

### **C. The Rust Hook Handler (rigor hook)**

`use std::io::{self, Read};`  
`use std::process::ExitCode;`

`pub async fn run_hook(stage: &str, engine: &ExecutionEngine) -> ExitCode {`  
    `let mut stdin_buf = String::new();`  
    `if io::stdin().read_to_string(&mut stdin_buf).is_err() {`  
        `return ExitCode::SUCCESS;`  
    `}`

    `let hook_event: serde_json::Value = serde_json::from_str(&stdin_buf).unwrap_or_default();`  
      
    `// Prevent infinite hook loops if Claude Code already retried > max_retries`  
    `if hook_event["stop_hook_active"].as_bool().unwrap_or(false) {`  
        `// Optional: check attempt counter stored in /tmp/rigor-<session_id>.json`  
    `}`

    `// Run configured validators (schema, tree-sitter AST, rhai rules, cargo/pytest check)`  
    `match engine.validate_workspace_or_payload(&hook_event, stage).await {`  
        `Ok(()) => ExitCode::SUCCESS, // Exit 0: allow agent to proceed/finish`  
        `Err(issues) => {`  
            `// Exit 2: Claude Code blocks completion and feeds stderr back to the LLM`  
            `eprintln!("RIGOR VALIDATION FAILED ({} issues):", issues.len());`  
            `for issue in issues {`  
                `eprintln!("- [{}] {}: {}", issue.validator, issue.path.unwrap_or_default(), issue.message);`  
            `}`  
            `ExitCode::from(2)`  
        `}`  
    `}`  
`}`

### **Why This Dual Setup Works So Well**

> * **Zero-code adoption:** Developers can drop rigor into any existing project via rigor install without changing application code.  
> * **Single source of truth:** Whether an LLM call goes through the **HTTP proxy** (production runtime) or through **Claude Code / Cursor hooks** (development time), both execute the exact same rigor.toml rules, rhai assertions, and decision-model escalation loop.

If you'd like, we can write out the full Cargo.toml dependencies and a working starter implementation for rigor-validators (combining jsonschema, tree-sitter, and rhai).

---

*User prompt: Create the plan for this*

Response: Here is a phased engineering roadmap to take **Rigor** from an empty Rust workspace to a release-ready, dual-mode (HTTP proxy \+ coding agent skill/hook) deterministic verification engine.

## **Phase 1: Workspace Foundation & Config Engine (Week 1\)**

**Goal:** Establish the multi-crate Rust workspace, configuration parser, and core domain types with zero network dependencies.

> * **1.1 Initialize Cargo Workspace:**  
  * Create workspace root with crates: rigor-core, rigor-validators, rigor-proxy, and rigor-cli.  
  * Configure shared workspace dependencies (tokio, serde, serde\_json, thiserror, tracing, async-trait).  
> * **1.2 Implement RigorConfig & Precedence Resolver:**  
  * Parse rigor.toml (project-level) merged over \~/.config/rigor/config.toml (global defaults).  
  * Define RigorLevel (L1, L2, L3, L4), FailMode (Open, Closed), and LevelPolicy structs.  
  * Implement directive parser to extract and strip /rigor L1..L4 or /strict 1..4 from user prompts and X-Rigor-\* HTTP headers.  
> * **1.3 Define Core Traits:**  
  * Validator trait (async fn validate(\&self, ctx: \&ValidationContext) \-\> Result\<(), Vec\<ValidationIssue\>\>).  
  * LlmProvider trait (abstracting completion generation and structured decision routing).  
> * **Milestone:** cargo test \-p rigor-core passes unit tests for config merging, precedence resolution, and directive stripping.

## **Phase 2: Deterministic Validators Suite (Week 2\)**

**Goal:** Build the deterministic verification plugins inside rigor-validators so each rigor level has concrete enforcement power.

> * **2.1 Structural & Schema Validator (jsonschema):**  
  * Load external JSON Schema files or inline schemas; extract exact JSON pointer paths (/items/0/price) on failure.  
  * Add automatic JSON extraction helper (handling markdown code fences cleanly when providers don't support native structured outputs).  
> * **2.2 Syntax & AST Validator (tree-sitter \+ sqlparser):**  
  * Parse generated code blocks (Rust, Python, TypeScript, JSON) with tree-sitter and report exact (line, column) syntax error nodes without needing a full compiler.  
  * Validate SQL queries with sqlparser (optionally blocking destructive statements like DROP/TRUNCATE via policy).  
> * **2.3 Embedded Business Rules (rhai):**  
  * Expose the parsed candidate JSON/payload as an object map inside a sandboxed rhai::Engine with strict operation/recursion limits so user-defined rules in rigor.toml execute safely in microseconds.  
> * **2.4 Sandboxed Command Runner (tokio::process):**  
  * Execute external verification commands (cargo check, pytest, tsc \--noEmit) with strict timeouts, working-directory isolation, and stderr/JSON diagnostic capture.  
> * **Milestone:** Standalone rigor validate \--file output.json \--config rigor.toml runs all four validator types and emits structured ValidationIssue traces.

## **Phase 3: Decision Loop & Consensus Engine (Week 3\)**

**Goal:** Wire up the Generate \-\> Validate \-\> Decide state machine and multi-provider LLM client.

> * **3.1 Provider Adapters:**  
  * Implement OpenAI-compatible and Anthropic Messages API clients using reqwest, mapping RigorConfig schemas into native response\_format / tool-use constrained schemas where supported.  
> * **3.2 State Machine & Error-Trace Loop:**  
  * Implement the bounded retry loop with error-signature tracking (detecting when the generator repeats the exact same mistake).  
  * Build structured repair prompts that feed back only the failing ValidationIssue list rather than bloating context.  
> * **3.3 Decision Model Router (L3):**  
  * Constrain the decision model (e.g., Haiku / Flash) to output RouterAction (RetrySameModel, EscalateModel, Abort).  
  * Trigger the decision model when use\_decision\_model \= true or when identical error signatures repeat.  
> * **3.4 Consensus & Rubric Mode (L4):**  
  * Spawn *N* parallel generation tasks (tokio::JoinSet), filter out any candidate that fails deterministic validators, and run a cross-model judge/tie-breaker if multiple valid candidates diverge.  
> * **Milestone:** End-to-end integration test proving an intentionally broken schema/logic prompt self-heals on attempt 2 (L2) or escalates to a stronger model on repeated failure (L3).

## **Phase 4: Transparent HTTP/SSE Proxy (Week 4\)**

**Goal:** Ship rigor proxy as a drop-in local middleware compatible with existing SDKs, Claude Code, and Cursor.

> * **4.1 Axum Server & Wire Translation:**  
  * Implement /v1/messages (Anthropic) and /v1/chat/completions (OpenAI) endpoints.  
  * Pass through requests transparently when RigorLevel is unset/disabled, adding \<1ms overhead.  
> * **4.2 Hold-and-Verify SSE Streaming:**  
  * When stream: true is requested under an active rigor level, return an Sse stream immediately.  
  * Emit SSE keep-alive comments (: rigor-validating\\n\\n) while the internal loop runs, then replay the verified response as compliant delta events once validation succeeds.  
> * **4.3 Observability Headers & Audit Logs:**  
  * Attach X-Rigor-Level, X-Rigor-Attempts, X-Rigor-Escalated, and X-Rigor-Verified headers to every response, plus optional JSONL trace logging for debugging.  
> * **Milestone:** Pointing ANTHROPIC\_BASE\_URL=\[http\://127.0.0.1:8787\](http\://127.0.0.1:8787) at rigor proxy works seamlessly with standard CLI/SDK clients.

## **Phase 5: Agent Skill, Hooks & Distribution (Week 5\)**

**Goal:** Deliver the zero-friction "Caveman-style" developer experience for Claude Code, Cursor, and CI pipelines.

> * **5.1 Hook Runner (rigor hook):**  
  * Implement rigor hook post-tool and rigor hook stop reading Claude Code's stdin JSON payload.  
  * Track per-session attempt counts in /tmp/rigor-\<session\_id\>.json so hooks never trap the agent in an infinite loop; exit with code 2 and formatted stderr diagnostics on failure.  
> * **5.2 One-Command Installer (rigor install):**  
  * Embed SKILL.md and .cursorrules templates into the binary via include\_str\!.  
  * Implement rigor install \--claude, rigor install \--cursor, and rigor init (scaffolds a starter rigor.toml).  
> * **5.3 Cross-Platform Packaging:**  
  * Set up GitHub Actions with cargo-dist to build precompiled binaries for macOS (ARM64/x64), Linux, and Windows, plus a curl \| sh installer and Homebrew tap.  
> * **Milestone:** Running rigor init && rigor install \--claude in a fresh repo enables /rigor L3 enforcement inside Claude Code in under 30 seconds.

### **Recommended Immediate Next Step**

Start with **Phase 1 \+ Phase 2** in a local CLI-only loop (rigor check) before writing any proxy or HTTP code—once your Validator trait and rhai/tree-sitter/jsonschema pipeline are solid, both the Axum proxy and Claude Code hooks become thin wrappers around the exact same engine.

---

*User prompt: Can we hook other models in? Could we also allow users to use thier API keys? As a business model could this offer value?*

Response: Yes — **multi-model hooking** and **Bring Your Own Key (BYOK)** are not only straightforward to build into your Rust architecture, they are actually the industry-standard expectation for AI gateways and developer proxies in 2026\.

### **1\. Hooking Other Models In (Provider-Agnostic Routing)**

Because your proxy sits at the HTTP layer, swapping or mixing models across providers becomes a configuration change rather than an application code change.

> * **Unified Adapter Layer:** Most LLM providers (OpenAI, Anthropic, Gemini, Groq, DeepSeek, Fireworks, AWS Bedrock, Ollama/vLLM) either speak the **OpenAI Chat Completions wire format** natively or map cleanly via a thin adapter (in Rust, rig-core or a custom ProviderAdapter trait handles this).  
> * **Cross-Vendor Decision Loops:** You aren't locked into one ecosystem for the loop. For example, a user can configure:  
  * **Generator:** deepseek/deepseek-v3 or anthropic/claude-sonnet-4-6 (cheap/fast primary workhorse)  
  * **Decision Router:** google/gemini-2.5-flash or a local ollama/qwen3-8b (ultra-low latency error diagnosis)  
  * **Escalation Model:** openai/gpt-5 or anthropic/claude-opus-4-6 (only invoked when deterministic validation fails twice)  
> * **Automatic Failover:** If Provider A returns a 429 rate limit or 503 outage mid-loop, the Rust proxy can seamlessly fail over the next retry attempt to Provider B.

### **2\. Allowing Users to Use Their Own API Keys (BYOK)**

Supporting **BYOK** is essential—especially for enterprise and developer-tool adoption, where teams refuse to pay token markups or hand over raw credential custody to a third party.

In your Rust proxy/CLI, you can support BYOK in three ways:

> 1. **Header Passthrough (Zero-Storage / Stateless):** The client sends their own provider key directly in the request (e.g., Authorization: Bearer sk-... or X-Provider-Key-Anthropic: ...). Your Rust binary keeps it strictly in memory for the duration of the validation loop and never writes it to disk.  
> 2. **Local Keyring / .env Vault (CLI / Self-Hosted Mode):** For rigor proxy or rigor hook, users store keys in standard environment variables (OPENAI\_API\_KEY, ANTHROPIC\_API\_KEY, GEMINI\_API\_KEY) or OS Keychain, mapped cleanly in rigor.toml.  
> 3. **Scoped Virtual Keys (Hosted / Team Mode):** Teams upload encrypted provider keys once (using envelope encryption / KMS) and issue scoped rigor\_live\_... virtual keys with per-project spend caps and retry budgets.

### **3\. Does This Offer Real Value as a Business Model?**

**Yes — with a clear strategic angle.** Basic LLM routing alone is becoming commoditized by open-source proxies (LiteLLM, Bifrost) and cloud platforms (Cloudflare, Vercel). However, **deterministic verification \+ agent-loop enforcement** solves a much sharper, higher-value pain point: **reliability in production and autonomous coding.**

#### **Why Companies Will Pay for This**

> 1. **Eliminating "Silent Agent Failures":** Coding agents and automated workflows burn massive tokens and break builds because they hallucinate schemas, invalid SQL, or subtly broken business logic. Paying for a deterministic verification layer that *guarantees* outputs pass tree-sitter, jsonschema, rhai rules, and unit tests before entering production has immediate ROI.  
> 2. **Inference Cost Arbitrage:** By pairing a cheap generator model \+ deterministic validator \+ escalation loop, teams can run 85% of traffic on low-cost models while only paying frontier model prices on the 15% of edge cases that fail verification—cutting inference spend by 20–40% while *increasing* accuracy.  
> 3. **Compliance & Auditability:** Regulated industries (fintech, healthcare, legal) cannot deploy LLMs without cryptographic/deterministic proof that outputs obeyed hard rules. Every verified response generates an audit receipt (X-Rigor-Verified, rule hashes, retry traces).

#### **Proven Commercialization Models (Open-Core \+ BYOK)**

The most successful infrastructure projects in this space (like Portkey, Helicone, Kong, and LLM Gateway) follow an **Open-Core \+ BYOK** playbook:

| Tier | Target User | What They Get | Monetization |
| :---- | :---- | :---- | :---- |
| **OSS CLI & Local Proxy** (MIT / Apache 2.0) | Individual devs, open-source community | Single Rust binary, SKILL.md / Claude & Cursor hooks, local rigor.toml validation (jsonschema, tree-sitter, rhai), 100% BYOK. | **Free** (drives bottom-up developer adoption like Caveman). |
| **Pro / Team Cloud** | Startups & engineering teams | Managed cloud gateway, shared rule registries, central BYOK vault (no token markup, or tiny \~2–5% routing fee on managed credits), observability dashboard for failure rates & retry savings. | $29–$**99 / seat / mo** or usage-based per **verified request** (e.g., \$0.50 per 1,000 verified checks). |
| **Enterprise / Self-Hosted** | Fintech, healthcare, large orgs | High-throughput Rust proxy deployed in their VPC (Kubernetes/Helm), SSO/RBAC, tamper-proof compliance audit logs, custom Wasm/formal-verification rule packs, SLA. | $25k–$**100k+ annual contract**. |

#### **The Key Differentiator to Protect Your Moat**

Do **not** compete on "how many LLM providers we support" (everyone has 40–250 providers now). Compete on:

> * **Zero-latency Rust execution** (microsecond AST/schema/Rhai checks vs. bloated Python proxies that choke under load).  
> * **Pre-built Deterministic Rule Packs** (e.g., drop-in verified packs for SQL safety, PCI/HIPAA redaction, OpenAPI compliance, Terraform/Kubernetes validation, and financial ledger invariants).  
> * **Seamless Developer UX** (the Caveman-style /rigor 3 toggle that works identically in local IDE agents and production API pipelines).

**Sources**

> 1. [Bring Your Own Key AI Platform Guide 2026 \| Zentor Blog](https://zentor.ai/blog/byok-ai-platform-2026-guide)  
> 2. [API Gateway vs. AI Gateway: Key Differences & Best Use Cases](https://konghq.com/blog/learning-center/api-gateway-vs--ai-gateway)

---

*User prompt: Can this work in claude, codex, cursor and oder IDEs?*

Response: Yes — **Claude Code, OpenAI Codex CLI, Cursor, and major IDEs (VS Code, JetBrains)** have converged on standardized lifecycle hook protocols, ACP (Agent Client Protocol) bridges, and custom base-URL overrides, so a single Rust binary can support all of them cleanly.

### **1\. Native Hook Compatibility Across Coding Agents**

All three major agentic tools (Claude Code, Codex CLI, and Cursor) share the exact same enforcement mechanism: **exiting with status code 2 (or returning a JSON deny/block payload) halts the agent and feeds stderr back to the model as a mandatory fix instruction**.

| Client | Hook Config Location | Event Names (Pre / Post / Done) | Tool Matcher Names | Notes |
| :---- | :---- | :---- | :---- | :---- |
| **Claude Code** | .claude/settings.json | PreToolUse / PostToolUse / Stop | Bash, Write, Edit | Native nested JSON format; supports UserPromptSubmit for stripping /rigor L3. |
| **Codex CLI** | .codex/hooks.json | PreToolUse / PostToolUse / Stop | shell\_command, apply\_patch | Uses the same event shape as Claude Code; prompts the user to trust project hooks on first run. |
| **Cursor IDE** | .cursor/hooks.json (or .claude/settings.json) | preToolUse / postToolUse / stop | Shell, Write, StrReplace | Cursor natively auto-imports .claude/settings.json hooks by default, and adds native loop\_limit protection. |
| **Gemini CLI** | .gemini/settings.json | BeforeTool / AfterTool / AfterAgent | run\_shell\_command, write\_file, replace | Same exit-code/JSON blocking semantics via a thin event adapter. |

#### **How Your Rust CLI Unifies Them (rigor hook \--agent \<auto\|claude\|codex\|cursor\>)**

Instead of maintaining separate validation scripts per IDE, your Rust hook subcommand normalizes the incoming stdin JSON payload using tool equivalence sets:

> * **Write/Edit events** (Write, Edit, StrReplace, apply\_patch, write\_file) → run tree-sitter AST, jsonschema, and rhai rules on the modified file.  
> * **Shell events** (Bash, Shell, shell\_command, run\_shell\_command) → run pre-execution policy checks (e.g., blocking destructive SQL/shell commands).  
> * **Stop / Turn-end events** (Stop, stop, AfterAgent) → run full workspace verification (cargo check, pytest, tsc) before allowing the agent to finish.

### **2\. Supporting Other IDEs (VS Code, JetBrains, Zed, Windsurf, Neovim)**

For IDEs that don't expose native lifecycle hooks directly—or when developers use different agent extensions inside them—your dual-mode architecture covers every integration path:

> 1. **JetBrains IDEs (IntelliJ, RustRover, PyCharm, WebStorm):**  
   * JetBrains supports **Claude, Codex, and Cursor agents natively via the ACP (Agent Client Protocol) registry**, meaning any hooks you install for Claude Code, Codex, or Cursor automatically execute when those agents run inside JetBrains.  
> 2. **Any OpenAI/Anthropic-Compatible IDE Extension (Cline, Roo Code, Continue, Windsurf, Zed, Neovim):**  
   * All of these extensions let users set a **Custom Base URL** (\[http\://127.0.0.1:8787\](http\://127.0.0.1:8787)) and pass their own API key. Pointing them at rigor proxy enforces your deterministic Generate \-\> Validate \-\> Decide loop transparently across any model or IDE.  
> 3. **MCP Server Mode (rigor mcp):**  
   * Adding a lightweight **Model Context Protocol (MCP)** stdio server to your Rust binary exposes a verify\_output tool to **every** MCP-capable IDE (VS Code Copilot, Windsurf, Zed, Claude Desktop, Cursor), paired with SKILL.md / .cursorrules instructing the agent to call verify\_output before completing tasks.

### **3\. Updated rigor install CLI UX**

You can make onboarding across all of these tools a single command in your Rust CLI (mirroring Caveman's installer):

`rigor install --all        # Auto-detects installed tools and configures hooks/skills`  
`rigor install --claude     # Writes .claude/settings.json + .claude/skills/rigor/SKILL.md`  
`rigor install --codex      # Writes .codex/hooks.json + AGENTS.md rules`  
`rigor install --cursor     # Writes .cursor/hooks.json + .cursor/rules/rigor.mdc`  
``rigor install --mcp        # Registers `rigor mcp` in VS Code / Zed / Windsurf MCP configs``

This gives you **three universal integration layers** from one Rust binary:

> 1. **Native Lifecycle Hooks** (Claude Code, Codex CLI, Cursor, Gemini CLI, JetBrains ACP) — hard deterministic blocking on file edits and turn completion.  
> 2. **HTTP/SSE Proxy** (Cline, Continue, custom SDKs, production backends) — transparent validation \+ model escalation loop.  
> 3. **MCP \+ SKILL.md / AGENTS.md** (VS Code, Windsurf, Zed, Neovim) — portable agent-invoked verification anywhere MCP is supported.

**Sources**

> 1. [GitHub \- mherod/swiz: Cross-agent hook manager for AI coding](https://github.com/mherod/swiz)  
> 2. [Using Claude, Codex, and Cursor agents in JetBrains IDEs](https://youtrack.jetbrains.com/articles/SUPPORT-A-3700/Using-Claude-Codex-and-Cursor-agents-in-JetBrains-IDEs)

---

