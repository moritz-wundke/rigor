# Phase 9: Sandboxed Wasm Plugins, Observation-to-Wasm Distillation (`rigor distill`) & Benchmarks

**Crate Focus:** `crates/rigor-validators` (`wasm.rs`), `crates/rigor-rule-vm-guest`, `crates/rigor-distill`, `crates/rigor-cli` (`cmd_distill.rs`), and `rigor-bench/`
**Dependencies:** Phases 2, 4, and 8 (`ValidatorRegistry`, `ExecutionEngine`, `rigor-telemetry`).

---

## Objective
1. Ship a polyglot sandboxed **WebAssembly validator plugin host** (`extism` / Wasmtime with CPU fuel caps, timeouts, and custom-section self-inspection) so teams can run custom `.wasm` validators safely.
2. Implement the **Observation-to-Wasm Distillation pipeline (`rigor distill`)** that mines recurring `repair_traces` from `.rigor/telemetry.db`, synthesizes deterministic candidate rules, verifies them against a **False-Positive Oracle** (must catch `>= 80%` of historical failures and produce `0` false positives across historical chosen traces and live repository files), and emits standalone portable `.wasm` packs (`rigor_rules_v1` Wasm custom section over `rigor-rule-vm-guest`) without requiring `rustc` on end-user machines.
3. Ship the reproducible **`rigor-bench`** benchmark suite proving `Cheap Model + Rigor L3` beats unguarded frontier models on accuracy and cost per verified output.

---

## Deliverables & Exact File Structure

```text
rigor/
├── crates/
│   ├── rigor-validators/
│   │   ├── Cargo.toml                  # Optional/default `extism` dependency (`wasm-plugins` feature)
│   │   └── src/
│   │       └── wasm.rs                 # WasmValidator host loader, rigor_rules_v1 extractor & rigor_get_own_wasm_bytes host fn
│   ├── rigor-rule-vm-guest/            # extism-pdk Wasm guest (`cdylib`, wasm32-wasip1)
│   │   ├── Cargo.toml
│   │   └── src/lib.rs                  # Reads rigor_manifest / rigor_rules_v1 and evaluates Rhai / RegexDeny / ContainsDeny rules
│   ├── rigor-distill/                  # Observation-to-Wasm distillation engine
│   │   ├── Cargo.toml
│   │   └── src/
│   │       ├── lib.rs                  # synthesize_rule_from_cluster + run_distill_pipeline
│   │       ├── miner.rs                # TraceMiner: structural delta clustering over SQLite repair_traces + RulePackManifest
│   │       ├── oracle.rs               # FalsePositiveOracle: >=80% negative recall, 0 chosen/repo false positives
│   │       └── emitter.rs              # LEB128 Wasm Custom Section (`rigor_rules_v1`) emitter + SHA-256 digest
│   └── rigor-cli/src/
│       └── cmd_distill.rs              # `rigor distill [--min-occurrences 3] [--out .rigor/packs/custom-invariants.wasm]`
├── rigor-bench/                        # Reproducible benchmark crate
│   ├── Cargo.toml
│   ├── datasets/
│   │   ├── 01_nested_schema.jsonl      # Nested JSON + Rhai cross-field invariant tasks
│   │   ├── 02_safe_sql.jsonl           # Multi-join analytics SQL + dialect/safety tasks
│   │   └── 03_rust_ts_ast.jsonl        # Self-contained Rust/TypeScript AST & compiler tasks
│   ├── configs/
│   │   ├── baseline_frontier.toml
│   │   ├── baseline_cheap.toml
│   │   └── rigor_l3_cheap.toml
│   ├── src/
│   │   └── main.rs                     # Async benchmark runner (bounded concurrency, token & µs overhead tracking)
│   └── scripts/
│       └── report.py                   # Generates Cost-per-1k-Verified-Outputs & Pass@1 Markdown/CSV summary
└── Makefile                            # `make bench-free` (Ollama) & `make bench-cloud` (BYOK) targets
```

---

## Detailed Requirements

### 9.1 Sandboxed Wasm Validator Host (`crates/rigor-validators/src/wasm.rs`)
- Wire contract (host <-> Wasm guest linear memory):
  - Input JSON: `{ "candidate": "...", "file_path": "...", "language": "...", "config": { ... } }`
  - Output JSON: `{ "passed": bool, "pack_name"?: "...", "pack_version"?: "...", "issues": [{ "validator": "...", "rule_id"?: "...", "path": "...", "message": "...", "remediation_hint"?: "...", "fatal": bool }] }`
- Enforce strict sandboxing:
  - `Manifest::new([Wasm::data(wasm_bytes)]).with_timeout(Duration::from_millis(timeout_ms))`
  - `plugin.set_fuel(max_fuel)` (configurable in `rigor.toml` via `[validators.<name>] wasm = "..."`, `max_fuel = 1_000_000`, `timeout_ms = 500`, `config = { ... }`)
  - Network and host filesystem access disabled by default.
- Self-inspection support for distilled packs:
  - Extract `rigor_rules_v1` Wasm custom section (ID `0x00`) on load and inject via `Manifest::with_config([("rigor_manifest", json_str)])`.
  - Also register the `rigor_get_own_wasm_bytes` Extism host function so portable guests can inspect their own bytes.

### 9.2 Wasm Rule VM Guest (`crates/rigor-rule-vm-guest`)
- Compiles to `cdylib` (`wasm32-wasip1`) using `extism-pdk` and `rhai` (`no_std` / `only_i64` / `only_f64` / `serde`).
- Reads `RulePackManifest` from `config::get("rigor_manifest")` with fallback to `rigor_get_own_wasm_bytes()` + `extract_custom_section(..., "rigor_rules_v1")`.
- Evaluates `RuleEvaluator::Rhai`, `RegexDeny`, and `ContainsDeny` rules filtered by `path_matches_glob`, returning structured `ValidationOutput`.

### 9.3 Observation-to-Wasm Distillation (`crates/rigor-distill` + `rigor distill`)
- **Mine (`miner.rs`):** Reads `repair_traces` from `.rigor/telemetry.db`, computes normalized line-level structural deltas `(removed_patterns, added_patterns)`, and groups recurring mistakes into `TraceCluster`s with `>= min_occurrences`.
- **Synthesize (`lib.rs`):** Generates `DistilledRule` specs from each cluster (deterministic heuristic extractor + optional LLM synthesis hook constrained to `DistilledRule` JSON schema).
- **Verify (`oracle.rs`):** `verify_candidate_rule` checks every candidate against:
  1. Historical rejected traces (`negative_recall >= 0.80`)
  2. Historical chosen traces (`chosen_false_positives == 0`)
  3. Live matching repository files (`repo_false_positives == 0`, skipping `target/`, `.git/`, `node_modules/`, `Library/`, `Temp/`).
- **Emit (`emitter.rs`):** Appends a standard W3C WebAssembly Custom Section (`0x00`, name `"rigor_rules_v1"`, LEB128 length-prefixed) onto the base `rule-vm.wasm` binary and returns its SHA-256 digest.
- **CLI (`rigor distill`):** Runs the pipeline, prints discovered rules + oracle verification stats (`0 false positives on existing codebase`), writes the `.wasm` pack, and optionally prints/activates `[validators.distilled_invariants]` in `rigor.toml`.

### 9.4 Reproducible Benchmark Suite (`rigor-bench/`)
- Datasets (`datasets/*.jsonl`): deterministic, verifiable tasks across three tracks:
  1. **Schema + Business Invariants** (`jsonschema` + `rhai` cross-field checks)
  2. **Safe Dialect SQL** (`sqlparser` AST + safety policy + schema catalog check)
  3. **Compilable Code AST** (`tree-sitter` zero-error AST + optional `rustc`/`tsc` check)
- Experimental Arms: `frontier-raw`, `cheap-raw`, `naive-retry`, `rigor-l3`.
- Records `BenchResult` (`passed_oracle`, `attempts`, `escalated_to_frontier`, `input_tokens`, `output_tokens`, `estimated_cost_usd`, `total_latency_ms`, `rigor_overhead_us`, `failure_reasons`).
- `scripts/report.py` aggregates JSON results into Pass Rate, Avg Attempts, Escalation %, Cost per 1k Verified Outputs, and p50 Rigor Engine Overhead (`µs`).
- Support `--mock` / offline deterministic mode so CI verifies `rigor-bench` without live API keys.

---

## Verification & Acceptance Criteria
- `WasmValidator` tests: valid/invalid guest responses + infinite-loop termination via `max_fuel` / timeout.
- `rigor-distill` tests:
  - `TraceMiner` clusters recurring repair traces cleanly.
  - `FalsePositiveOracle` rejects a rule that triggers a false positive on an existing repo file and accepts a zero-FP rule with `>= 80%` negative recall.
  - `WasmPackEmitter` appends a valid `rigor_rules_v1` custom section onto a minimal Wasm module (`\0asm...`), parses it back cleanly with `extract_custom_section_host`, and returns a valid SHA-256 hex digest.
- `rigor-bench` smoke test: runs `--mock` against dataset fixtures and emits valid `BenchResult` JSON.
- Gate commands:
  - `cargo fmt --all -- --check`
  - `cargo clippy --workspace --all-targets -- -D warnings`
  - `cargo test --workspace`
