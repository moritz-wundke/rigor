<!-- rigor:start -->
## Rigor Deterministic Verification (PITL)

- This workspace uses **Rigor** (`rigor.toml`) for deterministic Process-in-the-Loop validation (`schema`, `ast`, `sql`, `rhai`, `command`).
- Strictness levels can be directed per prompt via `/rigor L1`..`/rigor L4` (or `/strict 1`..`4`).
- If a `rigor` hook exits with code `2`, inspect every `[validator] path: message` error on stderr, fix only the failing code/output, and re-verify (`rigor validate --file <path>`). Never weaken schemas or `rigor.toml` rules to silence failures.
<!-- rigor:end -->
