# Phase 4: Execution Engine, Decision Model Loop & L4 Consensus

**Crate Focus:** `crates/rigor-core` (engine, loop state machine, consensus, audit trace) + integration tests with `rigor-validators` / mock `LlmProvider`.
**Dependencies:** Phase 1 (`rigor-core`), Phase 2 (`rigor-validators`), Phase 3 (`rigor-providers` traits/contracts).

---

## Objective
Implement the core `ExecutionEngine` closed-loop state machine (`Generate -> Validate -> Decide`) supporting all four Rigor Levels (`L1`–`L4`), error-signature stuck detection, L3 decision-model escalation, L4 multi-sample consensus + rubric judge, `FailMode` (`Open`/`Closed`), and structured audit receipts.

---

## Deliverables & Exact File Structure

```text
crates/rigor-core/src/
├── engine.rs          # ExecutionEngine, ExecutionRequest, ExecutionResult, AttemptRecord
├── consensus.rs       # L4 parallel N-sample runner, deterministic filter, cross-model judge
├── prompt_repair.rs   # Structured repair-prompt builder & error-signature hashing
└── audit.rs           # AuditReceipt struct (JSONL-serializable, zero secrets)
```
(Update `crates/rigor-core/src/lib.rs` to export these modules.)

---

## Detailed Requirements

### 4.1 Execution Request & Result (`engine.rs`)
- `ExecutionRequest`:
  - `messages: Vec<ChatMessage>`
  - `policy: EffectivePolicy` (resolved `RigorLevel`, `FailMode`, `LevelPolicy`, active `ModelsConfig`, `schema: Option<serde_json::Value>`)
  - `credentials: CredentialMap`
  - `validation_ctx_template: ValidationContext` (workspace root, file path, language hints)
- `ExecutionResult`:
  - `output: String`
  - `verified: bool` (`true` if all validators passed; `false` only possible under `FailMode::Open`)
  - `attempts: u8`
  - `escalated: bool`
  - `models_used: Vec<String>`
  - `final_issues: Vec<ValidationIssue>` (empty when `verified == true`)
  - `audit: AuditReceipt`

### 4.2 Closed-Loop State Machine (`engine.rs` & `prompt_repair.rs`)
Implement `ExecutionEngine::run(&self, req: ExecutionRequest) -> Result<ExecutionResult, EngineError>`:
1. **RigorLevel::Off Bypass:** If level is `Off`, perform a single `llm.generate(...)` call and return immediately (`verified: true`, `attempts: 1`, no validators run).
2. **L1–L3 Loop:**
   - Track `current_model = policy.models.generator`, `escalated = false`, `last_error_signature: Option<String>`, `best_candidate: Option<(String, Vec<ValidationIssue>)>` (keep candidate with fewest issues for `FailMode::Open`).
   - Loop `attempt in 0..=policy.max_retries`:
     1. **Generate:** Call `self.llm.generate(...)` with `schema` (if configured) and `temperature` (e.g., `0.0` for L3 if unset).
     2. **Validate:** Run all configured validators for the active level via `ValidatorRunner` (abstracted trait or validator slice passed into `ExecutionEngine` so `rigor-core` stays decoupled from `rigor-validators` internals!).
     3. **Pass:** If `issues.is_empty()`, return `Ok(ExecutionResult { verified: true, ... })`.
     4. **Max Retries Check:** If `attempt == policy.max_retries`:
        - Under `FailMode::Closed`: return `Err(EngineError::MaxRetriesExceeded { attempts, issues, audit })`.
        - Under `FailMode::Open`: return `Ok(ExecutionResult { output: best_candidate, verified: false, final_issues: issues, ... })`.
     5. **Stuck Detection (`prompt_repair.rs`):** Compute deterministic signature from sorted `(validator, path, message)` tuples; `is_stuck = Some(&sig) == last_error_signature.as_ref()`.
     6. **Decide:**
        - **Fast-path (`!policy.use_decision_model && !is_stuck`):** Append assistant candidate + concise repair message listing ONLY the structured `ValidationIssue`s.
        - **Escalation Threshold Check:** If `escalation_threshold` is reached and `!escalated` and decision model is not overriding it, or when decision model returns `RouterAction::EscalateModel`, switch `current_model = policy.models.escalate` and set `escalated = true`.
        - **Decision Model (`policy.use_decision_model || is_stuck`):** Call `self.llm.decide(...)`:
          - `RetrySameModel { repair_hint }` -> append candidate + error trace + `repair_hint`.
          - `EscalateModel { reason, repair_hint }` -> switch to `escalate` model, set `escalated = true`, append escalation context + `repair_hint`.
          - `Abort { reason }` -> fail closed with `EngineError::AbortedByDecisionModel` (or return best candidate if `FailMode::Open`).

### 4.3 L4 Consensus Mode (`consensus.rs`)
When `policy.level == RigorLevel::L4`:
1. Spawn `N = policy.consensus_samples` (default 3) parallel generation tasks via `tokio::task::JoinSet`, running each through deterministic validators.
2. **Filter:** Keep all candidates where deterministic validation passed (`issues.is_empty()`).
   - If **0** candidates pass: fall back to the repair/decision loop (up to `max_retries`) using the candidate with the fewest issues as seed; fail closed/open per `FailMode` if still unresolved.
   - If **1** candidate passes: return it immediately (`verified: true`).
   - If **>1** candidates pass:
     - Normalize/canonicalize JSON (if JSON) or whitespace-trim strings: if all valid candidates are identical, return immediately without an extra LLM call!
     - If valid candidates **diverge**, invoke the rubric/judge model (`policy.models.judge` or `policy.models.decision` / `escalate`) constrained to a `ConsensusPick { selected_index: usize, rationale: String }` schema to select the most accurate/complete candidate, and return it.

### 4.4 Audit Receipt (`audit.rs`)
- Record `request_id` (UUID/timestamp), `rigor_level`, `fail_mode`, `attempts`, `escalated`, `verified`, `models_used`, `validators_executed`, `per_attempt_issue_counts`, `duration_ms`.
- Guarantee zero prompt/secret leakage by default (optional flag if user opts into storing sanitized error traces).

---

## Verification & Acceptance Criteria
Write deterministic unit & integration tests inside `rigor-core` using a programmable `MockLlmProvider` and mock/test `Validator`s:
- **L1/L2 Self-Healing:** Mock generator returns invalid JSON on attempt 0, valid JSON on attempt 1 -> passes in 2 attempts (`verified == true`, `escalated == false`).
- **Stuck Detection -> Decision Model:** Generator repeats identical error twice in L2 -> triggers `decide()` mock.
- **L3 Escalation:** Decision model returns `EscalateModel` -> verify attempt 2 invokes `escalate` model and passes.
- **L3 Abort & FailMode::Closed vs Open:** `RouterAction::Abort` returns `Err` in `Closed` mode and `Ok(verified: false)` in `Open` mode.
- **L4 Consensus:** Spawn 3 samples where 1 fails deterministic validator, 2 pass with different values -> judge model selects index among valid candidates only (never selects the invalid candidate).
- Gate commands:
  - `cargo fmt --all -- --check`
  - `cargo clippy --workspace --all-targets -- -D warnings`
  - `cargo test --workspace`
