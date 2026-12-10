# Custom Pack Plugin Sample: Kubernetes Deployment Guard (`k8s_guard`)

Ready-to-run sample workspace demonstrating how to package organization-specific rules into a portable WebAssembly validator plugin (`packs/k8s-guard.wasm`), configure it per repository in `rigor.toml`, and enforce deterministic guardrails out of the box.

## Files

- `packs/k8s-guard.wasm` — Pre-compiled portable Wasm plugin pack (runs immediately with zero setup).
- `pack.toml` — Declarative source manifest defining 4 production Kubernetes rules (`K8S_NO_LATEST_TAG`, `K8S_NO_PRIVILEGED`, `K8S_APPROVED_REGISTRY`, `K8S_REQUIRE_RESOURCE_LIMITS`).
- `rigor.toml` — Registers `[validators.k8s_guard]` with team config (`allowed_registry = "ghcr.io/acme/"`) and activates `k8s_guard` + `secrets-scan` on `L2`.
- `k8s/rejected-deployment.yaml` — Unsafe LLM-generated `Deployment` (uses `:latest`, `hostNetwork: true`, `privileged: true`, unapproved registry, and omits `resources.limits`).
- `k8s/verified-deployment.yaml` — Hardened production `Deployment` that passes every gate.

## Run Out of the Box

```bash
cd examples/k8s-pack-plugin

# 1. Confirm `k8s_guard` is registered as an active `custom-wasm` pack on L2:
rigor packs

# 2. Inspect the embedded rules inside the .wasm plugin:
rigor packs inspect packs/k8s-guard.wasm

# 3. Validate the unsafe candidate (exits 1 with 4 actionable diagnostics):
rigor validate k8s/rejected-deployment.yaml

# 4. Validate the hardened manifest (exits 0):
rigor validate k8s/verified-deployment.yaml
```

## Customize & Rebuild the Plugin

Edit `pack.toml` (no external Wasm toolchain required) and recompile:

```bash
rigor packs build pack.toml --out packs/k8s-guard.wasm
```

Or adjust `[validators.k8s_guard].config` in `rigor.toml` (for example `allowed_registry = "123456789012.dkr.ecr.eu-west-1.amazonaws.com/"`) without rebuilding `packs/k8s-guard.wasm`.
