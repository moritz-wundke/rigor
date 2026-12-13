# Security Policy

## Supported Versions

| Version | Supported |
| :--- | :--- |
| `1.0.x` | Yes |
| `< 1.0` | No |

## Reporting a Vulnerability

Please **do not** open a public GitHub issue for security vulnerabilities.

Instead, report vulnerabilities privately via **[GitHub Private Vulnerability Reporting](https://github.com/moritz-wundke/rigor/security/advisories/new)** on the repository. Include:
- Affected Rigor version and subcommand / crate (`rigor proxy`, `rigor mcp`, `rigor hook`, `rigor-validators`, etc.)
- Minimal reproduction configuration (`rigor.toml`) and payload
- Impact assessment

We aim to acknowledge reports within **48 hours** and publish a patched release and advisory once verified.

---

## Security Architecture & Guarantees

1. **Zero-Persistence BYOK Credentials:**
   - API keys resolved from HTTP headers (`Authorization`, `x-api-key`, `x-goog-api-key`, `X-Provider-Key-<provider>`) or environment variables are wrapped in `SecretString` (`Debug` and `Display` always render `[REDACTED]`).
   - Rigor never writes credentials or authorization headers to `stdout`, `stderr`, `.rigor/audit.jsonl`, or `.rigor/telemetry.db`.
2. **Workspace Path Traversal Protection:**
   - `X-Rigor-Schema`, `X-Rigor-Target-Path`, `rigor run --target-path`, and MCP file tools (`validate_file`, `verify_stage`) reject absolute paths, `..` parent traversal, and symlinks escaping the canonical workspace root.
3. **Sandboxed Rule Execution:**
   - **Rhai (`[validators.rhai]`):** Enforces `max_operations`, `max_depth`, string/array/map memory caps, and disables dynamic `eval`.
   - **WebAssembly (`[validators.<custom>]`):** Executes inside `extism` / Wasmtime with fresh per-call linear memory, instruction fuel limits (`max_fuel`), wall-clock timeouts (`timeout_ms`), and **no** WASI filesystem or network capabilities by default.
   - **Command Validator (`[validators.command]`):** Runs only explicit user-configured workspace commands from trusted `rigor.toml` files (never from untrusted HTTP headers or LLM outputs) under enforced wall-clock timeouts.
