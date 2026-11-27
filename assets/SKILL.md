---
name: rigor
description: Process-in-the-Loop (PITL) deterministic verification for code, SQL, JSON schemas, and build checks.
---

# Rigor Verification Protocol

Rigor enforces deterministic checks via `rigor.toml`, `rigor validate`, `rigor mcp`, and agent hooks.

## Strictness Levels
- `/rigor off`: Bypass validation
- `/rigor L1`: Schema & JSON syntax check
- `/rigor L2`: Schema + tree-sitter AST + SQL safety + Rhai rules
- `/rigor L3`: L2 + build/test command + decision model escalation
- `/rigor L4`: L3 + multi-sample consensus

## Agent Protocol
1. When a hook exits with code `2` or `verify_output` returns issues, read each `[validator] path: message` diagnostic (and any `hint:`) carefully.
2. Fix ONLY the reported violations in the target file or output.
3. NEVER weaken `rigor.toml`, schemas, or validator rules to bypass a check.
4. For manual verification before finishing, run `rigor validate <path>` (or `rigor doctor` to verify workspace setup).
