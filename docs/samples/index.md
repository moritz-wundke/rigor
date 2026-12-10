---
id: samples-index
slug: /samples
title: Samples
sidebar_label: Overview & Template
sidebar_position: 1
---

# Samples

Real-world recipes showing how Rigor enforces deterministic guarantees across structured data, SQL migrations, AI coding agents, and game/application architecture.

Every sample follows the same concise **5-part format** so you can scan or add new ones quickly:
1. **Preamble** — Scenario context, strictness level, active validators, and runtime surface.
2. **Why** — Where prompt-only instructions drift and what Rigor guarantees deterministically.
3. **Usage** — Minimal `rigor.toml` / CLI command to run the sample locally.
4. **Input / Output** — Rejected candidate vs. verified/repaired payload.
5. **What to Expect** — Exact diagnostics, exit codes / headers, and captured telemetry.

---

## Sample Catalog

| Sample | Surface | Active Gates | Level | Time |
| :--- | :--- | :--- | :--- | :--- |
| **[Fintech Invoice Invariants](./fintech-invoice.mdx)** | CLI / HTTP Proxy | `schema`, `rhai` | `L2` | ~1 min |
| **[Safe SQL Migration Guard](./safe-sql.mdx)** | CLI / MCP | `ast` (`sql-safe`) | `L2` | ~1 min |
| **[Agent Hook Self-Repair & DPO Capture](./agent-hook-repair.mdx)** | Claude / Cursor Hook | `ast` (Tree-sitter Rust) | `L2` | ~2 min |
| **[Unity Hot-Loop & Asmdef Gate](./unity-architecture.mdx)** | Agent Hook / CI | `unity-architecture`, `secrets-scan` | `L2` | ~2 min |
| **[Custom Wasm Pack Plugin (K8s Guard)](./custom-pack-plugin.mdx)** | CLI / Agent Hook / Proxy | `k8s_guard` (`custom-wasm`), `secrets-scan` | `L2` | ~2 min |

---

## Adding a New Sample (Copy-Paste Template)

Create a new file under `docs/samples/<your-sample>.mdx` and add its ID to `website/sidebars.ts`:

````markdown
---
title: "<Short Sample Title>"
sidebar_label: "<Sidebar Title>"
---

import Tabs from '@theme/Tabs';
import TabItem from '@theme/TabItem';

# <Short Sample Title>

## Preamble

| Surface | Level | Active Validators | API Key Required |
| :--- | :--- | :--- | :--- |
| `rigor validate` / `rigor proxy` | `L2` | `schema`, `ast`, `rhai` | No (offline) |

1–2 sentences summarizing what this sample verifies and where it fits in your workflow.

## Why

Explain the failure mode of prompt-only rules (e.g. cross-field math, destructive statements, architectural drift) and the exact deterministic invariant Rigor enforces.

## Usage

```bash
# Minimal setup & invocation commands
```

## Input / Output

<Tabs>
  <TabItem value="rejected" label="Rejected Input (Attempt 1)" default>

```json
{}
```

  </TabItem>
  <TabItem value="verified" label="Verified Output (Repaired)" >

```json
{}
```

  </TabItem>
</Tabs>

## What to Expect

```text
# Exact Rigor diagnostic output on failure, followed by verified pass output
```
````
