# Phase 11: Out-of-the-Box Validator Packs & Multi-Stage Process Choreography

**Crate Focus:** `crates/rigor-core` (`kernel.rs`), `crates/rigor-validators` (built-in security/architectural/domain packs)
**Dependencies:** Core v0.1 complete (Phases 1–10).

---

## Objective
Expand Rigor's out-of-the-box deterministic validator library and introduce domain-agnostic **Multi-Stage Process Choreography** (`ProcessStateMachine`) as designed in pages 12 and 25–70 of the updated specification:
1. **Domain-Agnostic Kernel & Process Choreography (`rigor-core::kernel`):** Generalize `Artifact` / `Gate` / `Diagnostic` / `Verdict` and `ProcessStateMachine` (`[[stages]]` with `required_prior_stages`) so Stage N cannot execute until Stage N-1 produces a verified upstream artifact.
2. **Built-In Cross-Domain Security & Architecture Packs:**
   - **Tree-sitter S-Expression Architectural Gate (`TreeSitterGate`):** Configurable `deny_patterns` queries in `rigor.toml` (e.g., banning `unwrap()`, `unsafe_block`, forbidden layer imports).
   - **Secret & Credential Scanner + PII/PHI Detector:** Regex + Shannon entropy secret detection (API keys, JWTs, private keys) and checksum-verified PII detection (Luhn credit cards, IBAN, SSN).
3. **Out-of-the-Box Unity Game Engine Pack (`unity-architecture`):**
   - `UnityAsmdefGate`: workspace-wide `*.asmdef` graph parser with 3-color DFS cycle detection, unidirectional layer flow (`Core -> Domain -> Gameplay -> UI`), and Editor/Test assembly isolation.
   - `UnityCSharpGate` (`tree-sitter-c-sharp`): catches `GetComponent<T>()`, `Camera.main`, `GameObject.Find*`, LINQ, and heap `new <RefType>()` allocations inside `Update`/`FixedUpdate`/`LateUpdate` (allowing value structs like `Vector3`, `Quaternion`), plus public mutable fields on `MonoBehaviour`/`ScriptableObject`.
   - `UnitySeparationGate` (`tree-sitter-c-sharp` preprocessor-aware): tracks `#if UNITY_EDITOR` / `#elif` / `#else` / `#endif` AST guard stack so unguarded `using UnityEditor;` or `UnityEditor.*` fails while guarded blocks pass; enforces `/Domain/` and `/Simulation/` purity (no `using UnityEngine;` and no `MonoBehaviour`/`ScriptableObject`/`NetworkBehaviour` inheritance).
   - Update `rigor init --preset unity` (and `auto` detection via `ProjectSettings/ProjectVersion.txt`) to scaffold the Unity `rigor.toml` profile.

---

## Deliverables & Exact File Structure

```text
crates/rigor-core/src/
├── kernel.rs                  # Artifact, ArtifactKind, Diagnostic, Verdict, Gate, ProcessStage, ProcessStateMachine
└── types.rs                   # Optional `rule_id` and `remediation_hint` fields on ValidationIssue

crates/rigor-validators/
├── Cargo.toml                 # Add `tree-sitter-c-sharp` (optional or default)
└── src/
    ├── arch_ast.rs            # Generic TreeSitterGate (S-expression deny_patterns from rigor.toml)
    ├── secrets_pii.rs         # Secret/entropy scanner & Luhn/IBAN/SSN PII detector
    ├── unity_asmdef.rs        # UnityAsmdefGate (3-color DFS cycles + layer inversion + Editor/Test isolation)
    ├── unity_csharp.rs        # UnityCSharpGate (Update/FixedUpdate hot-loop & MonoBehaviour field rules)
    ├── unity_separation.rs    # UnitySeparationGate (#if UNITY_EDITOR AST stack + Domain/Simulation purity)
    └── packs.rs               # Register `secrets-scan`, `pii-guard`, `unity-architecture`, etc.
```

---

## Verification & Acceptance Criteria
- `ProcessStateMachine` tests:
  - Blocks Stage 2 when Stage 1 prerequisite is unverified (`PrerequisiteStageIncomplete`), passes `verified_upstream` metadata once Stage 1 succeeds.
- `TreeSitterGate` & `secrets_pii` tests:
  - S-expression query catches `unwrap()` / `unsafe` blocks in Rust with exact `line:col`.
  - Secret/PII scanner flags realistic test AWS/API tokens and Luhn-valid test card numbers while ignoring dummy non-Luhn numbers.
- Unity Pack tests (`unity_asmdef_tests.rs`, `unity_csharp_tests.rs`, `unity_separation_tests.rs`):
  - `UnityAsmdefGate`: passes valid `UI -> Gameplay -> Core` hierarchy, catches 2/3-node cycles (`Game.Core -> Game.Gameplay -> Game.Core`), catches layer inversions, and blocks runtime->Editor / prod->Test references.
  - `UnityCSharpGate`: passes cached `Awake()` refs + `Vector3`/`Quaternion`, catches nested `GetComponent`/`Camera.main`/LINQ/`new List<T>()` in `Update()`, catches public mutable fields on `MonoBehaviour` while allowing `const`/`static` and plain C# POCOs.
  - `UnitySeparationGate`: allows `#if UNITY_EDITOR`-guarded code, catches leaks after `#endif` and inside `#else`, allows unguarded `UnityEditor` inside `/Editor/`, blocks `using UnityEngine;` and `MonoBehaviour`/`UnityEngine.ScriptableObject` inheritance inside `/Domain/` and `/Simulation/`.
- Gate commands:
  - `cargo fmt --all -- --check`
  - `cargo clippy --workspace --all-targets -- -D warnings`
  - `cargo test --workspace`
