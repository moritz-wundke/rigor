use std::fs;
use std::path::Path;

use anyhow::{bail, Context, Result};

use crate::cli::{InitArgs, InstallArgs};
use crate::cmd_install;

const DEFAULT_OUTPUT_SCHEMA: &str = r#"{
  "$schema": "https://json-schema.org/draft/2020-12/schema",
  "title": "RigorOutput",
  "type": "object",
  "additionalProperties": true
}
"#;

const FINTECH_INVOICE_SCHEMA: &str = r#"{
  "$schema": "https://json-schema.org/draft/2020-12/schema",
  "title": "Invoice",
  "type": "object",
  "required": ["total_amount", "currency"],
  "properties": {
    "total_amount": { "type": "number", "minimum": 0 },
    "currency": { "type": "string", "enum": ["USD", "EUR", "GBP"] },
    "vat_rate": { "type": ["number", "null"], "minimum": 0, "maximum": 1 }
  }
}
"#;

/// Executes `rigor init` in the current working directory.
pub fn execute(args: &InitArgs) -> Result<()> {
    let cwd = std::env::current_dir().context("failed to determine current directory")?;
    run_init_in(&cwd, &args.preset, args.force)?;

    if args.install {
        let install_args = InstallArgs {
            all: true,
            ..Default::default()
        };
        cmd_install::run_install(&cwd, None, &install_args)?;
        ensure_gitignore_entry(&cwd, ".rigor/")?;
        eprintln!(
            "\nNext steps:\n  1. rigor doctor                  # Verify config, binaries & provider keys\n  2. rigor validate <path>         # Run offline deterministic validation\n  3. rigor proxy                   # Start Hold-and-Verify HTTP/SSE proxy on :8787"
        );
    } else {
        eprintln!(
            "\nNext steps:\n  1. rigor install                 # Wire up Claude, Cursor, Codex, Gemini & MCP hooks\n  2. rigor validate <path>         # Run offline deterministic validation\n  3. rigor doctor                  # Verify config, binaries & provider keys"
        );
    }
    Ok(())
}

fn ensure_gitignore_entry(dir: &Path, entry: &str) -> Result<()> {
    let path = dir.join(".gitignore");
    let existing = if path.exists() {
        fs::read_to_string(&path).with_context(|| format!("failed to read `{}`", path.display()))?
    } else {
        String::new()
    };

    if existing.lines().any(|line| line.trim() == entry) {
        return Ok(());
    }

    let mut updated = existing;
    if !updated.is_empty() && !updated.ends_with('\n') {
        updated.push('\n');
    }
    updated.push_str(entry);
    updated.push('\n');
    fs::write(&path, updated).with_context(|| format!("failed to write `{}`", path.display()))?;
    eprintln!("[RIGOR] Added `{entry}` to `{}`", path.display());
    Ok(())
}

/// Scaffolds `rigor.toml` and `schemas/output.schema.json` inside `dir`.
pub fn run_init_in(dir: &Path, preset: &str, force: bool) -> Result<()> {
    let resolved = resolve_preset(dir, preset)?;
    let config_path = dir.join("rigor.toml");
    let schema_path = dir.join("schemas").join("output.schema.json");

    if !force {
        if config_path.exists() {
            bail!(
                "refusing to overwrite existing `{}` (pass --force to overwrite)",
                config_path.display()
            );
        }
        if schema_path.exists() {
            bail!(
                "refusing to overwrite existing `{}` (pass --force to overwrite)",
                schema_path.display()
            );
        }
    }

    if let Some(parent) = schema_path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create `{}`", parent.display()))?;
    }

    let (toml_body, schema_body) = render_preset(resolved);
    fs::write(&config_path, toml_body)
        .with_context(|| format!("failed to write `{}`", config_path.display()))?;
    fs::write(&schema_path, schema_body)
        .with_context(|| format!("failed to write `{}`", schema_path.display()))?;

    eprintln!(
        "[RIGOR] Initialized `{}` and `{}` (preset: {resolved})",
        config_path.display(),
        schema_path.display()
    );
    Ok(())
}

fn resolve_preset(dir: &Path, raw: &str) -> Result<&'static str> {
    let lower = raw.trim().to_ascii_lowercase();
    match lower.as_str() {
        "auto" => {
            if dir.join("ProjectSettings").join("ProjectVersion.txt").exists() {
                Ok("unity")
            } else if dir.join("Cargo.toml").exists() {
                Ok("rust")
            } else if dir.join("pyproject.toml").exists() || dir.join("requirements.txt").exists() {
                Ok("python")
            } else if dir.join("tsconfig.json").exists() || dir.join("package.json").exists() {
                Ok("typescript")
            } else {
                Ok("generic")
            }
        }
        "generic" => Ok("generic"),
        "json" => Ok("json"),
        "rust" => Ok("rust"),
        "python" => Ok("python"),
        "typescript" | "ts" => Ok("typescript"),
        "sql" => Ok("sql"),
        "fintech" => Ok("fintech"),
        "unity" => Ok("unity"),
        other => bail!(
            "unknown preset `{other}`; expected auto|generic|json|rust|python|typescript|sql|fintech|unity"
        ),
    }
}

fn render_preset(preset: &str) -> (String, &'static str) {
    let (languages, command_line, rhai_block, strict_json, schema) = match preset {
        "rust" => (
            r#"["rust", "json", "sql"]"#,
            r#"cmd = "cargo check --message-format=json""#,
            "# script = \"true\"",
            false,
            DEFAULT_OUTPUT_SCHEMA,
        ),
        "python" => (
            r#"["python", "json", "sql"]"#,
            r#"cmd = "pytest -q""#,
            "# script = \"true\"",
            false,
            DEFAULT_OUTPUT_SCHEMA,
        ),
        "typescript" => (
            r#"["typescript", "json", "sql"]"#,
            r#"cmd = "npx tsc --noEmit""#,
            "# script = \"true\"",
            false,
            DEFAULT_OUTPUT_SCHEMA,
        ),
        "sql" => (
            r#"["sql", "json"]"#,
            r#"# cmd = "psql --set=ON_ERROR_STOP=1 -f""#,
            "# script = \"true\"",
            false,
            DEFAULT_OUTPUT_SCHEMA,
        ),
        "json" => (
            r#"["json"]"#,
            r#"# cmd = "true""#,
            "# script = \"true\"",
            true,
            DEFAULT_OUTPUT_SCHEMA,
        ),
        "fintech" => (
            r#"["json", "sql", "rust", "python", "typescript"]"#,
            r#"# cmd = "cargo test""#,
            r#"script = """
if output.total_amount < 0.0 {
    throw "total_amount must be non-negative";
}
if output.currency == "EUR" && output.vat_rate == () {
    throw "EUR invoices require an explicit vat_rate";
}
true
""""#,
            true,
            FINTECH_INVOICE_SCHEMA,
        ),
        "unity" => (
            r#"["c_sharp", "json"]"#,
            r#"# cmd = "dotnet build""#,
            "# script = \"true\"",
            false,
            DEFAULT_OUTPUT_SCHEMA,
        ),
        _ => (
            r#"["rust", "typescript", "python", "sql", "json"]"#,
            r#"# cmd = "cargo check --message-format=json""#,
            "# script = \"true\"",
            false,
            DEFAULT_OUTPUT_SCHEMA,
        ),
    };

    let schema_path_line = if matches!(preset, "json" | "fintech") {
        r#"path = "./schemas/output.schema.json""#
    } else {
        r#"# path = "./schemas/output.schema.json""#
    };

    let (l2_validators, l3_validators) = if preset == "unity" {
        (
            r#"["unity-architecture", "ast", "secrets-scan"]"#,
            r#"["unity-architecture", "ast", "secrets-scan", "command"]"#,
        )
    } else {
        (
            r#"["schema", "ast", "rhai"]"#,
            r#"["schema", "ast", "rhai", "command"]"#,
        )
    };

    let toml = format!(
        r#"# Rigor Process-in-the-Loop (PITL) Configuration (preset: {preset})

[default]
level = "L2" # off | L1 | L2 | L3 | L4
fail_mode = "closed" # closed | open

[models]
generator = "anthropic/claude-sonnet-4-6"
decision = "anthropic/claude-haiku-4-5"
escalate = "anthropic/claude-opus-4-6"

[levels.L1]
max_retries = 1
use_decision_model = false
validators = ["schema"]

[levels.L2]
max_retries = 3
use_decision_model = false
validators = {l2_validators}

[levels.L3]
max_retries = 4
use_decision_model = true
escalation_threshold = 2
temperature = 0.0
validators = {l3_validators}

[levels.L4]
max_retries = 3
consensus_samples = 3
use_decision_model = true
validators = {l3_validators}

[validators.schema]
{schema_path_line}
strict_json = {strict_json}

[validators.ast]
languages = {languages}
sql_allow_destructive = false

[validators.rhai]
{rhai_block}
max_operations = 50000
max_depth = 32

[validators.command]
{command_line}
timeout_ms = 5000
"#
    );

    (toml, schema)
}
