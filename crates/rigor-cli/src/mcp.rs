use std::fs;
use std::io::{BufRead, Write};
use std::path::{Component, Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;

use anyhow::{Context, Result};
use rigor_core::{
    resolve_effective_policy_with_overrides, ChatMessage, CredentialMap, EffectivePolicy,
    ExecutionEngine, ExecutionRequest, LlmProvider, RigorConfig, RigorLevel, Role, TelemetrySink,
    ValidationContext,
};
use rigor_providers::MultiProviderRouter;
use rigor_telemetry::{format_adaptive_hints, TelemetryStore};
use rigor_validators::{extract::language_from_context, ValidatorRegistry};
use serde_json::{json, Value};

use crate::cli::{config_base_dir, open_telemetry_store, McpArgs};
use crate::cmd_stage;

/// Runtime context for the stdio MCP server.
pub struct McpContext {
    pub config: RigorConfig,
    pub validators: Arc<ValidatorRegistry>,
    pub llm: Arc<dyn LlmProvider>,
    pub telemetry: Option<Arc<TelemetryStore>>,
    pub workspace_root: PathBuf,
    pub level_override: Option<RigorLevel>,
}

impl McpContext {
    /// Builds an [`McpContext`] from CLI options and loaded config.
    pub fn from_config(
        config: RigorConfig,
        workspace_root: PathBuf,
        validator_base: Option<&Path>,
        db_path: Option<&Path>,
        level_override: Option<RigorLevel>,
    ) -> Result<Self> {
        let validators = Arc::new(ValidatorRegistry::from_config_with_base(
            &config,
            Some(validator_base.unwrap_or(&workspace_root)),
        )?);
        let llm = Arc::new(MultiProviderRouter::new(config.clone())?);
        let telemetry = open_telemetry_store(&config, db_path, Some(&workspace_root))?;
        Ok(Self {
            config,
            validators,
            llm,
            telemetry,
            workspace_root,
            level_override,
        })
    }
}

/// Starts the newline-delimited JSON-RPC 2.0 MCP server on stdin/stdout.
pub async fn execute(
    args: &McpArgs,
    config_path: Option<&Path>,
    db_path: Option<&Path>,
    level_override: Option<RigorLevel>,
) -> Result<()> {
    let workspace_root = match &args.workspace {
        Some(p) => p.clone(),
        None => std::env::current_dir().context("failed to determine current directory")?,
    };
    let effective_config_path = config_path.map(Path::to_path_buf).or_else(|| {
        let candidate = workspace_root.join("rigor.toml");
        candidate.exists().then_some(candidate)
    });
    let config = RigorConfig::load(effective_config_path.as_deref())?;
    let validator_base = config_base_dir(effective_config_path.as_deref());
    let ctx = McpContext::from_config(
        config,
        workspace_root,
        validator_base,
        db_path,
        level_override,
    )?;

    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    handle_mcp_stream(stdin.lock(), stdout.lock(), &ctx).await
}

/// Processes newline-delimited JSON-RPC 2.0 requests from `reader` and writes responses to `writer`.
pub async fn handle_mcp_stream<R: BufRead, W: Write>(
    reader: R,
    mut writer: W,
    ctx: &McpContext,
) -> Result<()> {
    for line in reader.lines() {
        let raw = line?;
        if raw.trim().is_empty() {
            continue;
        }

        let req: Value = match serde_json::from_str(&raw) {
            Ok(v) => v,
            Err(err) => {
                let resp = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": {
                        "code": -32700,
                        "message": format!("Parse error: {err}")
                    }
                });
                writeln!(writer, "{}", serde_json::to_string(&resp)?)?;
                writer.flush()?;
                continue;
            }
        };

        let id = req.get("id").cloned();
        let method = req.get("method").and_then(|m| m.as_str()).unwrap_or("");

        // Notifications (messages without an `id`) must not receive a response.
        let Some(req_id) = id else {
            continue;
        };

        let result = match method {
            "initialize" => Ok(json!({
                "protocolVersion": "2024-11-05",
                "capabilities": { "tools": {} },
                "serverInfo": {
                    "name": "rigor",
                    "version": env!("CARGO_PKG_VERSION"),
                }
            })),
            "tools/list" => Ok(tools_list_payload()),
            "tools/call" => {
                let params = req.get("params").unwrap_or(&Value::Null);
                let tool_name = params.get("name").and_then(|n| n.as_str()).unwrap_or("");
                let args = params.get("arguments").unwrap_or(&Value::Null);
                handle_tool_call(tool_name, args, ctx).await
            }
            _ => Err((-32601, format!("Method not found: {method}"))),
        };

        let response = match result {
            Ok(res_val) => json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": res_val
            }),
            Err((code, msg)) => json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "error": { "code": code, "message": msg }
            }),
        };

        writeln!(writer, "{}", serde_json::to_string(&response)?)?;
        writer.flush()?;
    }

    Ok(())
}

fn tools_list_payload() -> Value {
    json!({
        "tools": [
            {
                "name": "verify_output",
                "description": "Deterministically validate candidate JSON, SQL, or source code against Rigor rules.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "candidate": { "type": "string", "description": "Candidate output text to validate" },
                        "level": { "type": "string", "description": "Rigor level override (off|L1|L2|L3|L4)" },
                        "schema": { "type": "object", "description": "Optional inline JSON Schema override" },
                        "language": { "type": "string", "description": "Language hint (rust|python|typescript|sql|json)" },
                        "file_path": { "type": "string", "description": "Optional workspace-relative file path hint" },
                        "auto_repair": { "type": "boolean", "description": "Run ExecutionEngine closed-loop repair if validation fails" }
                    },
                    "required": ["candidate"]
                }
            },
            {
                "name": "validate_file",
                "description": "Safely read and deterministically validate a file inside the workspace root.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Workspace-relative path to the file" },
                        "level": { "type": "string", "description": "Rigor level override (off|L1|L2|L3|L4)" }
                    },
                    "required": ["path"]
                }
            },
            {
                "name": "get_adaptive_hints",
                "description": "Retrieve active rolling adaptive process guardrails for a model and optional file path.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "model_id": { "type": "string", "description": "Optional model identifier (defaults to '*' or configured generator)" },
                        "path": { "type": "string", "description": "Optional target file path for structural glob matching" }
                    }
                }
            },
            {
                "name": "verify_stage",
                "description": "Execute a declared [[stages]] choreography stage, enforcing prior stage prerequisites and locking verified artifacts.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "stage": { "type": "string", "description": "Stage name declared in [[stages]] of rigor.toml" },
                        "candidate": { "type": "string", "description": "Inline artifact content to verify" },
                        "path": { "type": "string", "description": "Optional workspace-relative file path to verify" },
                        "artifact_id": { "type": "string", "description": "Optional logical artifact ID" },
                        "language": { "type": "string", "description": "Optional language hint" }
                    },
                    "required": ["stage"]
                }
            }
        ]
    })
}

async fn handle_tool_call(
    tool_name: &str,
    args: &Value,
    ctx: &McpContext,
) -> std::result::Result<Value, (i32, String)> {
    match tool_name {
        "verify_output" => handle_verify_output(args, ctx).await,
        "validate_file" => handle_validate_file(args, ctx).await,
        "get_adaptive_hints" => handle_get_adaptive_hints(args, ctx),
        "verify_stage" => handle_verify_stage(args, ctx).await,
        _ => Err((-32601, format!("Unknown tool: {tool_name}"))),
    }
}

async fn handle_verify_output(
    args: &Value,
    ctx: &McpContext,
) -> std::result::Result<Value, (i32, String)> {
    let candidate = args
        .get("candidate")
        .and_then(|v| v.as_str())
        .ok_or_else(|| {
            (
                -32602,
                "Missing required string argument `candidate`".to_string(),
            )
        })?
        .to_string();

    let level_arg = parse_optional_level(args.get("level"))?;
    let schema_override = args.get("schema").filter(|v| !v.is_null()).cloned();
    if let Some(ref s) = schema_override {
        if !s.is_object() && !s.is_boolean() {
            return Err((
                -32602,
                "`schema` must be a JSON object or boolean".to_string(),
            ));
        }
    }

    let language = args
        .get("language")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let file_path = args
        .get("file_path")
        .and_then(|v| v.as_str())
        .map(PathBuf::from);
    let auto_repair = args
        .get("auto_repair")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let has_explicit_schema = schema_override.is_some();
    let base_policy = resolve_effective_policy_with_overrides(
        &ctx.config,
        level_arg.or(ctx.level_override),
        None,
        None,
        schema_override.clone(),
    );

    let mut val_ctx = ValidationContext {
        candidate: candidate.clone(),
        language,
        file_path,
        workspace_root: Some(ctx.workspace_root.clone()),
        schema_override: None,
        content_type: None,
    };
    let policy = scope_mcp_policy(&base_policy, &val_ctx, has_explicit_schema);
    val_ctx.schema_override = policy.schema.clone();

    match ctx.validators.validate_for_level(&policy, &val_ctx).await {
        Ok(()) => Ok(json!({
            "content": [{ "type": "text", "text": format!("PASS: Verified at {}", policy.level) }],
            "isError": false
        })),
        Err(issues) if !auto_repair => {
            let text = serde_json::to_string_pretty(&json!({
                "passed": false,
                "level": policy.level.as_str(),
                "issues": issues,
            }))
            .unwrap_or_default();
            Ok(json!({
                "content": [{ "type": "text", "text": text }],
                "isError": true
            }))
        }
        Err(initial_issues) => {
            let runner = Arc::clone(&ctx.validators) as Arc<dyn rigor_core::ValidatorRunner>;
            let mut engine = ExecutionEngine::new(Arc::clone(&ctx.llm), runner);
            if let Some(ref store) = ctx.telemetry {
                let sink = Arc::clone(store) as Arc<dyn TelemetrySink>;
                engine = engine.with_telemetry(sink, ctx.config.telemetry.capture_repair_pairs);
            }
            let repair_prompt = format!(
                "Fix the following validation errors in the candidate output and return ONLY the corrected output.\nErrors: {}\n\nCandidate:\n{}",
                serde_json::to_string(&initial_issues).unwrap_or_default(),
                candidate
            );
            let exec_req = ExecutionRequest {
                messages: vec![ChatMessage::new(Role::User, repair_prompt)],
                policy,
                credentials: CredentialMap::new(),
                validation_ctx_template: val_ctx,
                max_tokens: None,
                temperature: None,
                store_error_traces: false,
            };
            match engine.run(exec_req).await {
                Ok(res) => Ok(json!({
                    "content": [{ "type": "text", "text": res.output }],
                    "isError": !res.verified
                })),
                Err(err) => Ok(json!({
                    "content": [{ "type": "text", "text": format!("Auto-repair failed: {err}") }],
                    "isError": true
                })),
            }
        }
    }
}

async fn handle_validate_file(
    args: &Value,
    ctx: &McpContext,
) -> std::result::Result<Value, (i32, String)> {
    let raw_path = args.get("path").and_then(|v| v.as_str()).ok_or_else(|| {
        (
            -32602,
            "Missing required string argument `path`".to_string(),
        )
    })?;

    let safe_path = resolve_safe_workspace_path(&ctx.workspace_root, raw_path)?;
    let content = fs::read_to_string(&safe_path)
        .map_err(|e| (-32602, format!("Failed to read `{raw_path}`: {e}")))?;

    let level_arg = parse_optional_level(args.get("level"))?;
    let base_policy = resolve_effective_policy_with_overrides(
        &ctx.config,
        level_arg.or(ctx.level_override),
        None,
        None,
        None,
    );

    let mut val_ctx = ValidationContext {
        candidate: content,
        file_path: Some(safe_path),
        workspace_root: Some(ctx.workspace_root.clone()),
        schema_override: None,
        language: None,
        content_type: None,
    };
    let policy = scope_mcp_policy(&base_policy, &val_ctx, false);
    val_ctx.schema_override = policy.schema.clone();

    match ctx.validators.validate_for_level(&policy, &val_ctx).await {
        Ok(()) => Ok(json!({
            "content": [{ "type": "text", "text": format!("PASS: `{raw_path}` verified at {}", policy.level) }],
            "isError": false
        })),
        Err(issues) => {
            let text = serde_json::to_string_pretty(&json!({
                "passed": false,
                "path": raw_path,
                "level": policy.level.as_str(),
                "issues": issues,
            }))
            .unwrap_or_default();
            Ok(json!({
                "content": [{ "type": "text", "text": text }],
                "isError": true
            }))
        }
    }
}

fn scope_mcp_policy(
    policy: &EffectivePolicy,
    ctx: &ValidationContext,
    has_explicit_schema: bool,
) -> EffectivePolicy {
    let mut scoped = policy.clone();
    let is_non_json = language_from_context(ctx)
        .as_deref()
        .is_some_and(|l| !matches!(l, "json" | "asmdef"));

    if is_non_json {
        scoped.policy.validators.retain(|name| {
            if name == "rhai" {
                return false;
            }
            if name == "schema" && !has_explicit_schema {
                return false;
            }
            true
        });
        if !has_explicit_schema {
            scoped.schema = None;
        }
    }
    scoped
}

fn parse_optional_level(
    val: Option<&Value>,
) -> std::result::Result<Option<RigorLevel>, (i32, String)> {
    let Some(raw) = val.and_then(|v| v.as_str()) else {
        return Ok(None);
    };
    RigorLevel::from_str(raw)
        .map(Some)
        .map_err(|e| (-32602, format!("Invalid `level`: {e}")))
}

fn resolve_safe_workspace_path(
    workspace_root: &Path,
    raw_path: &str,
) -> std::result::Result<PathBuf, (i32, String)> {
    let rel = Path::new(raw_path);
    if rel.is_absolute()
        || rel.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err((
            -32602,
            format!("Path `{raw_path}` must be relative and stay inside workspace"),
        ));
    }

    let canonical_root = fs::canonicalize(workspace_root)
        .map_err(|e| (-32602, format!("Invalid workspace root: {e}")))?;
    let target = canonical_root.join(rel);
    let canonical_target = fs::canonicalize(&target)
        .map_err(|e| (-32602, format!("Failed to resolve `{raw_path}`: {e}")))?;

    if !canonical_target.starts_with(&canonical_root) {
        return Err((-32602, format!("Path `{raw_path}` escapes workspace root")));
    }

    Ok(canonical_target)
}

fn handle_get_adaptive_hints(
    args: &Value,
    ctx: &McpContext,
) -> std::result::Result<Value, (i32, String)> {
    let model_id = args
        .get("model_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("*");
    let file_path = args.get("path").and_then(Value::as_str);

    let hints = match &ctx.telemetry {
        Some(store) => {
            let t_cfg = &ctx.config.telemetry;
            store
                .select_adaptive_hints(
                    model_id,
                    file_path,
                    t_cfg.adaptive_window_size,
                    t_cfg.adaptive_min_samples,
                    t_cfg.adaptive_fail_threshold,
                    t_cfg.adaptive_max_hints,
                )
                .map_err(|e| (-32603, format!("Telemetry query failed: {e}")))?
        }
        None => Vec::new(),
    };

    let prompt_injection = format_adaptive_hints(&hints);
    let payload = json!({
        "status": if hints.is_empty() { "nominal" } else { "active" },
        "model_id": model_id,
        "path": file_path,
        "hints": hints,
        "prompt_injection": prompt_injection,
    });
    let text = serde_json::to_string_pretty(&payload).unwrap_or_default();

    Ok(json!({
        "content": [{ "type": "text", "text": text }],
        "isError": false
    }))
}

async fn handle_verify_stage(
    args: &Value,
    ctx: &McpContext,
) -> std::result::Result<Value, (i32, String)> {
    let stage = args
        .get("stage")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| {
            (
                -32602,
                "Missing required string argument `stage`".to_string(),
            )
        })?;

    let (content, file_path) = if let Some(raw_path) = args.get("path").and_then(Value::as_str) {
        let safe = resolve_safe_workspace_path(&ctx.workspace_root, raw_path)?;
        let text = fs::read_to_string(&safe)
            .map_err(|e| (-32602, format!("Failed to read `{raw_path}`: {e}")))?;
        (text, Some(safe))
    } else if let Some(candidate) = args.get("candidate").and_then(Value::as_str) {
        (candidate.to_string(), None)
    } else {
        return Err((
            -32602,
            "Provide either `candidate` or `path` for `verify_stage`".to_string(),
        ));
    };

    let artifact_id = args
        .get("artifact_id")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| format!("{stage}-artifact"));
    let lang_hint = args
        .get("language")
        .and_then(Value::as_str)
        .map(str::to_string);

    let req = cmd_stage::StageRunRequest {
        stage: stage.to_string(),
        artifact_id,
        content,
        file_path,
        lang_hint,
    };

    let stage_result =
        cmd_stage::run_stage_in_workspace(&ctx.config, &ctx.validators, &ctx.workspace_root, req)
            .await
            .map_err(|err| (-32603, err.to_string()))?;

    match stage_result {
        Ok(outcome) => {
            let text = serde_json::to_string_pretty(&cmd_stage::stage_outcome_json(&outcome))
                .unwrap_or_default();
            Ok(json!({
                "content": [{ "type": "text", "text": text }],
                "isError": false
            }))
        }
        Err(err) => {
            let text = serde_json::to_string_pretty(&cmd_stage::stage_error_json(stage, &err))
                .unwrap_or_default();
            Ok(json!({
                "content": [{ "type": "text", "text": text }],
                "isError": true
            }))
        }
    }
}
