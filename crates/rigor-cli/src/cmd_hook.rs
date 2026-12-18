use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context, Result};
use rigor_core::{
    build_gate_events, normalize_path_pattern, parse_prompt_directive, resolve_effective_policy,
    EffectivePolicy, FailMode, RepairTraceInput, RigorConfig, RigorLevel, ValidationContext,
    ValidationIssue,
};
use rigor_telemetry::TelemetryStore;
use rigor_validators::ValidatorRegistry;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::cli::{config_base_dir, open_telemetry_store, HookArgs};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HookAgent {
    Claude,
    Codex,
    Cursor,
    Gemini,
    Generic,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HookEvent {
    PreTool,
    PostTool,
    Stop,
    UserPrompt,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct HookSessionState {
    pub active_level: Option<RigorLevel>,
    pub stop_attempts: u32,
    pub attempts_by_target: BTreeMap<String, u32>,
    pub last_failed_content: BTreeMap<String, String>,
    pub last_issues: BTreeMap<String, Vec<ValidationIssue>>,
    pub last_updated: String,
}

/// Executes `rigor hook --agent <AGENT> <EVENT>` reading hook JSON from stdin.
pub async fn execute(
    args: &HookArgs,
    config_path: Option<&Path>,
    db_path: Option<&Path>,
    level_override: Option<RigorLevel>,
) -> Result<ExitCode> {
    let mut raw_stdin = String::new();
    std::io::stdin()
        .read_to_string(&mut raw_stdin)
        .context("failed to read hook payload from stdin")?;

    let payload: Value = if raw_stdin.trim().is_empty() {
        Value::Object(Default::default())
    } else {
        serde_json::from_str(&raw_stdin).context("hook stdin must be valid JSON")?
    };

    let agent = resolve_agent(&args.agent, &payload)?;
    let event = resolve_event(&args.event, &payload)?;
    let workspace_root = resolve_workspace_root(&payload)?;

    let effective_config_path = config_path.map(Path::to_path_buf).or_else(|| {
        let local = workspace_root.join("rigor.toml");
        local.exists().then_some(local)
    });
    let cfg = RigorConfig::load(effective_config_path.as_deref())?;
    let validator_base =
        config_base_dir(effective_config_path.as_deref()).unwrap_or(&workspace_root);
    let telemetry = open_telemetry_store(&cfg, db_path, Some(&workspace_root))?;

    let session_id = extract_sanitized_session_id(&payload);
    let state_path = session_state_path(&session_id);
    let mut state = load_session_state(&state_path);

    match event {
        HookEvent::UserPrompt => handle_user_prompt(&payload, &state_path, &mut state),
        HookEvent::PreTool => {
            let policy =
                resolve_effective_policy(&cfg, level_override.or(state.active_level), None);
            handle_pre_tool(&cfg, &policy, agent, &payload)
        }
        HookEvent::PostTool => {
            let policy =
                resolve_effective_policy(&cfg, level_override.or(state.active_level), None);
            if policy.level == RigorLevel::Off {
                return Ok(ExitCode::SUCCESS);
            }
            let registry = ValidatorRegistry::from_config_with_base(&cfg, Some(validator_base))?;
            handle_post_tool(
                &cfg,
                &policy,
                &registry,
                telemetry.as_deref(),
                agent,
                &session_id,
                &workspace_root,
                &payload,
                &state_path,
                &mut state,
            )
            .await
        }
        HookEvent::Stop => {
            let policy =
                resolve_effective_policy(&cfg, level_override.or(state.active_level), None);
            if policy.level == RigorLevel::Off {
                state.stop_attempts = 0;
                save_session_state(&state_path, &mut state);
                return Ok(ExitCode::SUCCESS);
            }
            let registry = ValidatorRegistry::from_config_with_base(&cfg, Some(validator_base))?;
            handle_stop(
                &cfg,
                &policy,
                &registry,
                telemetry.as_deref(),
                agent,
                &session_id,
                &workspace_root,
                &payload,
                &state_path,
                &mut state,
            )
            .await
        }
    }
}

fn resolve_agent(raw: &str, payload: &Value) -> Result<HookAgent> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "claude" => Ok(HookAgent::Claude),
        "codex" => Ok(HookAgent::Codex),
        "cursor" => Ok(HookAgent::Cursor),
        "gemini" => Ok(HookAgent::Gemini),
        "auto" => Ok(detect_agent_from_payload(payload)),
        other => {
            bail!("unknown `--agent` value `{other}`; expected auto|claude|codex|cursor|gemini")
        }
    }
}

fn detect_agent_from_payload(payload: &Value) -> HookAgent {
    let event_name = payload
        .get("hook_event_name")
        .and_then(Value::as_str)
        .unwrap_or("");
    let tool_name = extract_tool_name(payload).unwrap_or("");

    if matches!(
        event_name,
        "BeforeTool" | "AfterTool" | "AfterAgent" | "BeforeAgent"
    ) || matches!(tool_name, "write_file" | "replace" | "run_shell_command")
    {
        return HookAgent::Gemini;
    }
    if matches!(tool_name, "apply_patch" | "shell_command") {
        return HookAgent::Codex;
    }
    if payload.get("conversation_id").is_some()
        || matches!(
            event_name,
            "postToolUse" | "preToolUse" | "beforeShellExecution" | "beforeSubmitPrompt" | "stop"
        )
        || matches!(tool_name, "StrReplace" | "Shell")
    {
        return HookAgent::Cursor;
    }
    if matches!(
        event_name,
        "PreToolUse" | "PostToolUse" | "UserPromptSubmit" | "Stop"
    ) || matches!(tool_name, "Write" | "Edit" | "MultiEdit" | "Bash")
    {
        return HookAgent::Claude;
    }
    HookAgent::Generic
}

fn resolve_event(raw: &str, payload: &Value) -> Result<HookEvent> {
    let candidate = if raw.eq_ignore_ascii_case("auto") {
        payload
            .get("hook_event_name")
            .and_then(Value::as_str)
            .unwrap_or(raw)
    } else {
        raw
    };

    match candidate.trim().to_ascii_lowercase().as_str() {
        "pre-tool" | "pretool" | "pretooluse" | "beforetool" | "beforeshellexecution" => {
            Ok(HookEvent::PreTool)
        }
        "post-tool" | "posttool" | "posttooluse" | "aftertool" => Ok(HookEvent::PostTool),
        "stop" | "afteragent" => Ok(HookEvent::Stop),
        "user-prompt" | "userprompt" | "userpromptsubmit" | "beforeagent"
        | "beforesubmitprompt" => Ok(HookEvent::UserPrompt),
        other => {
            bail!("unknown hook event `{other}`; expected pre-tool|post-tool|stop|user-prompt")
        }
    }
}

fn resolve_workspace_root(payload: &Value) -> Result<PathBuf> {
    if let Some(cwd_str) = payload
        .get("cwd")
        .or_else(|| payload.get("workspace_root"))
        .and_then(Value::as_str)
    {
        let p = PathBuf::from(cwd_str);
        if p.is_dir() {
            return Ok(p);
        }
    }
    std::env::current_dir().context("failed to determine workspace root")
}

fn extract_sanitized_session_id(payload: &Value) -> String {
    let raw = payload
        .get("session_id")
        .or_else(|| payload.get("conversation_id"))
        .or_else(|| payload.get("thread_id"))
        .and_then(Value::as_str)
        .unwrap_or("default");

    let sanitized: String = raw
        .chars()
        .take(96)
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();

    if sanitized.is_empty() {
        "default".to_string()
    } else {
        sanitized
    }
}

fn session_state_path(session_id: &str) -> PathBuf {
    std::env::temp_dir().join(format!("rigor-hook-{session_id}.json"))
}

fn load_session_state(path: &Path) -> HookSessionState {
    fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save_session_state(path: &Path, state: &mut HookSessionState) {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    state.last_updated = secs.to_string();
    if let Ok(json) = serde_json::to_string_pretty(state) {
        let _ = fs::write(path, json);
    }
}

fn handle_user_prompt(
    payload: &Value,
    state_path: &Path,
    state: &mut HookSessionState,
) -> Result<ExitCode> {
    let prompt = payload
        .get("prompt")
        .or_else(|| payload.get("user_prompt"))
        .or_else(|| payload.get("message"))
        .or_else(|| payload.get("text"))
        .or_else(|| payload.get("input").and_then(|i| i.get("prompt")))
        .and_then(Value::as_str)
        .unwrap_or("");

    let (parsed_level, _) = parse_prompt_directive(prompt);
    if let Some(lvl) = parsed_level {
        state.active_level = Some(lvl);
        eprintln!("[RIGOR] Session rigor level updated to {lvl}");
    }
    state.stop_attempts = 0;
    save_session_state(state_path, state);
    Ok(ExitCode::SUCCESS)
}

fn handle_pre_tool(
    cfg: &RigorConfig,
    policy: &EffectivePolicy,
    agent: HookAgent,
    payload: &Value,
) -> Result<ExitCode> {
    if policy.level == RigorLevel::Off {
        return Ok(ExitCode::SUCCESS);
    }

    let tool_name = extract_tool_name(payload).unwrap_or("");
    if !tool_name.is_empty() && !is_shell_tool(tool_name) {
        return Ok(ExitCode::SUCCESS);
    }

    let input = extract_tool_input(payload);
    let command = input
        .get("command")
        .or_else(|| input.get("cmd"))
        .and_then(Value::as_str)
        .or_else(|| input.as_str())
        .unwrap_or("");
    if command.trim().is_empty() {
        return Ok(ExitCode::SUCCESS);
    }

    if let Some(reason) =
        detect_unsafe_shell_command(command, cfg.validators.ast.sql_allow_destructive)
    {
        let label = if tool_name.is_empty() {
            "shell"
        } else {
            tool_name
        };
        let issue = ValidationIssue::new("pre_tool_safety", Some(label.to_string()), reason, true);
        return Ok(emit_failure(policy, agent, 1, &[issue]));
    }

    Ok(ExitCode::SUCCESS)
}

#[allow(clippy::too_many_arguments)]
async fn handle_post_tool(
    cfg: &RigorConfig,
    policy: &EffectivePolicy,
    registry: &ValidatorRegistry,
    telemetry: Option<&TelemetryStore>,
    agent: HookAgent,
    session_id: &str,
    workspace_root: &Path,
    payload: &Value,
    state_path: &Path,
    state: &mut HookSessionState,
) -> Result<ExitCode> {
    let tool_name = extract_tool_name(payload).unwrap_or("");
    if !tool_name.is_empty() && !is_write_or_edit_tool(tool_name) {
        return Ok(ExitCode::SUCCESS);
    }

    let input = extract_tool_input(payload);
    let raw_file_path = extract_modified_file_path(payload, input);
    let resolved_path = raw_file_path.as_ref().map(|p| {
        if p.is_relative() {
            workspace_root.join(p)
        } else {
            p.clone()
        }
    });

    let inline_content = input
        .get("content")
        .or_else(|| input.get("file_text"))
        .or_else(|| input.get("new_string"))
        .or_else(|| payload.get("content"))
        .and_then(Value::as_str)
        .map(str::to_string);

    let candidate = match resolved_path.as_ref().filter(|p| p.is_file()) {
        Some(disk_path) => fs::read_to_string(disk_path)
            .with_context(|| format!("failed to read modified file `{}`", disk_path.display()))?,
        None => match inline_content {
            Some(text) => text,
            None => return Ok(ExitCode::SUCCESS),
        },
    };

    let rel_or_raw = resolved_path
        .as_deref()
        .and_then(|p| p.strip_prefix(workspace_root).ok())
        .or(raw_file_path.as_deref())
        .and_then(|p| p.to_str());
    let path_pattern = normalize_path_pattern(rel_or_raw);
    let target_key = resolved_path
        .as_ref()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "<inline>".to_string());

    let ctx = ValidationContext {
        candidate: candidate.clone(),
        file_path: resolved_path.clone(),
        workspace_root: Some(workspace_root.to_path_buf()),
        schema_override: policy.schema.clone(),
        language: None,
        content_type: None,
    };

    let scoped_policy = scope_policy_for_post_tool(policy, resolved_path.as_deref());
    let prev_attempts = state
        .attempts_by_target
        .get(&target_key)
        .copied()
        .unwrap_or(0);
    let event_attempt = prev_attempts.min(255) as u8;

    match registry.validate_for_level(&scoped_policy, &ctx).await {
        Ok(()) => {
            if let Some(store) = telemetry {
                let events = build_gate_events(
                    Some(session_id.to_string()),
                    &cfg.models.generator,
                    &path_pattern,
                    &scoped_policy.policy.validators,
                    &[],
                    event_attempt,
                );
                let _ = store.record_gate_events(&events);

                if cfg.telemetry.capture_repair_pairs {
                    if let (Some(rejected_output), Some(diagnostics)) = (
                        state.last_failed_content.remove(&target_key),
                        state.last_issues.remove(&target_key),
                    ) {
                        let prompt = format!(
                            "Fix validation errors in `{}`",
                            rel_or_raw.unwrap_or(&target_key)
                        );
                        let _ = store.record_repair_trace(&RepairTraceInput {
                            model_id: cfg.models.generator.clone(),
                            path_pattern,
                            prompt,
                            rejected_output,
                            chosen_output: candidate,
                            diagnostics,
                            attempts_to_fix: prev_attempts.clamp(1, 255) as u8,
                        });
                    }
                }
            }
            state.attempts_by_target.remove(&target_key);
            state.last_failed_content.remove(&target_key);
            state.last_issues.remove(&target_key);
            save_session_state(state_path, state);
            Ok(ExitCode::SUCCESS)
        }
        Err(issues) => {
            if let Some(store) = telemetry {
                let events = build_gate_events(
                    Some(session_id.to_string()),
                    &cfg.models.generator,
                    &path_pattern,
                    &scoped_policy.policy.validators,
                    &issues,
                    event_attempt,
                );
                let _ = store.record_gate_events(&events);
            }
            let attempt = prev_attempts + 1;
            state.attempts_by_target.insert(target_key.clone(), attempt);
            state
                .last_failed_content
                .insert(target_key.clone(), candidate);
            state.last_issues.insert(target_key, issues.clone());
            save_session_state(state_path, state);
            Ok(emit_failure(policy, agent, attempt, &issues))
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn handle_stop(
    cfg: &RigorConfig,
    policy: &EffectivePolicy,
    registry: &ValidatorRegistry,
    telemetry: Option<&TelemetryStore>,
    agent: HookAgent,
    session_id: &str,
    workspace_root: &Path,
    payload: &Value,
    state_path: &Path,
    state: &mut HookSessionState,
) -> Result<ExitCode> {
    let stop_hook_active = payload
        .get("stop_hook_active")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let effective_attempts = state.stop_attempts;

    if effective_attempts >= u32::from(policy.policy.max_retries) {
        eprintln!(
            "[RIGOR {}] Warning: max stop retries ({}) reached for session `{session_id}` (stop_hook_active={stop_hook_active}); allowing completion to prevent infinite loop.",
            policy.level, policy.policy.max_retries
        );
        state.stop_attempts = 0;
        save_session_state(state_path, state);
        return Ok(ExitCode::SUCCESS);
    }

    let file_path = payload
        .get("file_path")
        .or_else(|| payload.get("path"))
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .map(|p| {
            if p.is_relative() {
                workspace_root.join(p)
            } else {
                p
            }
        });

    // Agent Stop payloads carry the final chat reply (`last_assistant_message`): prose with
    // illustrative snippets, not an artifact. Edited files are gated by the post-tool hook, so
    // Stop validates only an explicit `candidate` or a file the payload names, and otherwise
    // runs the `command` gate alone.
    let mut candidate = payload
        .get("candidate")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    if candidate.is_empty() {
        if let Some(ref fp) = file_path {
            if fp.is_file() {
                candidate = fs::read_to_string(fp)
                    .with_context(|| format!("failed to read `{}`", fp.display()))?;
            }
        }
    }

    let rel_or_raw = file_path
        .as_deref()
        .and_then(|p| p.strip_prefix(workspace_root).ok().or(Some(p)))
        .and_then(|p| p.to_str());
    let path_pattern = normalize_path_pattern(rel_or_raw);

    let stop_policy = scope_policy_for_stop(policy, !candidate.is_empty(), file_path.as_deref());
    let ctx = ValidationContext {
        candidate,
        file_path,
        workspace_root: Some(workspace_root.to_path_buf()),
        schema_override: policy.schema.clone(),
        language: None,
        content_type: None,
    };

    let event_attempt = effective_attempts.min(255) as u8;
    match registry.validate_for_level(&stop_policy, &ctx).await {
        Ok(()) => {
            if let Some(store) = telemetry {
                let events = build_gate_events(
                    Some(session_id.to_string()),
                    &cfg.models.generator,
                    &path_pattern,
                    &stop_policy.policy.validators,
                    &[],
                    event_attempt,
                );
                let _ = store.record_gate_events(&events);
            }
            state.stop_attempts = 0;
            save_session_state(state_path, state);
            Ok(ExitCode::SUCCESS)
        }
        Err(issues) => {
            if let Some(store) = telemetry {
                let events = build_gate_events(
                    Some(session_id.to_string()),
                    &cfg.models.generator,
                    &path_pattern,
                    &stop_policy.policy.validators,
                    &issues,
                    event_attempt,
                );
                let _ = store.record_gate_events(&events);
            }
            let next_attempt = effective_attempts + 1;
            state.stop_attempts = next_attempt;
            save_session_state(state_path, state);
            Ok(emit_failure(policy, agent, next_attempt, &issues))
        }
    }
}

fn scope_policy_for_post_tool(
    policy: &EffectivePolicy,
    file_path: Option<&Path>,
) -> EffectivePolicy {
    let mut scoped = policy.clone();
    let skip_schema = is_non_json_file(file_path);

    scoped.policy.validators.retain(|name| {
        if name == "command" {
            return false;
        }
        if skip_schema && name == "schema" {
            return false;
        }
        true
    });
    scoped
}

fn scope_policy_for_stop(
    policy: &EffectivePolicy,
    has_candidate: bool,
    file_path: Option<&Path>,
) -> EffectivePolicy {
    let mut scoped = policy.clone();
    if !has_candidate {
        scoped.policy.validators.retain(|name| name == "command");
        return scoped;
    }
    if is_non_json_file(file_path) {
        scoped.policy.validators.retain(|name| name != "schema");
    }
    scoped
}

fn is_non_json_file(file_path: Option<&Path>) -> bool {
    file_path
        .and_then(|p| p.extension())
        .and_then(|e| e.to_str())
        .map(|ext| !ext.eq_ignore_ascii_case("json"))
        .unwrap_or(false)
}

fn extract_tool_name(payload: &Value) -> Option<&str> {
    payload
        .get("tool_name")
        .or_else(|| payload.get("toolName"))
        .or_else(|| payload.get("tool"))
        .and_then(Value::as_str)
}

fn extract_tool_input(payload: &Value) -> &Value {
    payload
        .get("tool_input")
        .or_else(|| payload.get("toolInput"))
        .or_else(|| payload.get("input"))
        .unwrap_or(payload)
}

fn is_write_or_edit_tool(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "write"
            | "edit"
            | "multiedit"
            | "strreplace"
            | "apply_patch"
            | "write_file"
            | "replace"
            | "edit_file"
    )
}

fn is_shell_tool(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "bash" | "shell" | "shell_command" | "run_shell_command"
    )
}

fn extract_modified_file_path(payload: &Value, input: &Value) -> Option<PathBuf> {
    if let Some(p) = input
        .get("file_path")
        .or_else(|| input.get("path"))
        .or_else(|| input.get("target_file"))
        .or_else(|| payload.get("file_path"))
        .or_else(|| payload.get("path"))
        .and_then(Value::as_str)
    {
        return Some(PathBuf::from(p));
    }

    // Codex `apply_patch` payloads frequently carry a patch block (`*** Update File: <path>`).
    let patch_text = input
        .get("patch")
        .or_else(|| input.get("input"))
        .and_then(Value::as_str)
        .or_else(|| input.as_str())?;
    for line in patch_text.lines() {
        for prefix in ["*** Update File: ", "*** Add File: "] {
            if let Some(rest) = line.trim().strip_prefix(prefix) {
                let trimmed = rest.trim();
                if !trimmed.is_empty() {
                    return Some(PathBuf::from(trimmed));
                }
            }
        }
    }
    None
}

fn detect_unsafe_shell_command(command: &str, sql_allow_destructive: bool) -> Option<String> {
    if is_catastrophic_rm(command) {
        return Some("blocked catastrophic filesystem command (`rm -rf /`)".to_string());
    }
    let compact: String = command.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.contains(":(){:|:&};:") {
        return Some("blocked fork-bomb shell pattern".to_string());
    }

    // SQL keywords only count when the command runs a SQL client: `grep 'drop table'` or a
    // commit message that mentions it is text, not a statement.
    if !sql_allow_destructive && invokes_sql_client(command) {
        let normalized = command
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_ascii_lowercase();
        let destructive_sql = ["drop table", "drop database", "truncate table"];
        for kw in destructive_sql {
            if normalized.contains(kw) {
                return Some(format!(
                    "destructive SQL statement (`{}`) blocked by policy (sql_allow_destructive = false)",
                    kw.to_ascii_uppercase()
                ));
            }
        }
    }
    None
}

const SQL_CLIENTS: &[&str] = &[
    "psql",
    "mysql",
    "mariadb",
    "sqlite3",
    "duckdb",
    "sqlcmd",
    "sqlplus",
    "snowsql",
    "bq",
    "clickhouse",
    "clickhouse-client",
    "cockroach",
    "usql",
    "trino",
    "beeline",
    "spark-sql",
];

/// Returns `true` when any word of `command` names a SQL client binary (path prefixes allowed).
fn invokes_sql_client(command: &str) -> bool {
    command
        .split(|c: char| c.is_whitespace() || matches!(c, ';' | '|' | '&' | '(' | ')' | '`'))
        .map(|tok| tok.trim_matches(['"', '\'']))
        .map(|tok| tok.rsplit('/').next().unwrap_or(tok))
        .any(|bin| SQL_CLIENTS.contains(&bin))
}

fn is_catastrophic_rm(command: &str) -> bool {
    for segment in command.split([';', '|', '&', '\n']) {
        let tokens: Vec<&str> = segment.split_whitespace().collect();
        let mut idx = 0;
        while idx < tokens.len()
            && (tokens[idx] == "sudo" || tokens[idx] == "env" || tokens[idx].contains('='))
        {
            idx += 1;
        }
        let Some(&bin) = tokens.get(idx) else {
            continue;
        };
        if bin != "rm" && !bin.ends_with("/rm") {
            continue;
        }

        let mut recursive = false;
        let mut targets_root = false;
        let mut end_of_flags = false;
        for &tok in &tokens[idx + 1..] {
            let unquoted = tok.trim_matches(['"', '\'']);
            if !end_of_flags && unquoted == "--" {
                end_of_flags = true;
                continue;
            }
            if !end_of_flags && unquoted.starts_with("--") {
                if unquoted == "--recursive" {
                    recursive = true;
                } else if unquoted == "--no-preserve-root" {
                    targets_root = true;
                }
                continue;
            }
            if !end_of_flags && unquoted.starts_with('-') && unquoted.len() > 1 {
                if unquoted[1..].chars().any(|c| c == 'r' || c == 'R') {
                    recursive = true;
                }
                continue;
            }
            if matches!(unquoted, "/" | "/*" | "/.") {
                targets_root = true;
            }
        }
        if recursive && targets_root {
            return true;
        }
    }
    false
}

fn emit_failure(
    policy: &EffectivePolicy,
    agent: HookAgent,
    attempt: u32,
    issues: &[ValidationIssue],
) -> ExitCode {
    let mut lines = Vec::with_capacity(issues.len() + 1);
    lines.push(format!(
        "RIGOR VALIDATION FAILED ({} issue(s)) [level={}, attempt={}/{}]:",
        issues.len(),
        policy.level,
        attempt,
        policy.policy.max_retries
    ));
    for issue in issues {
        match &issue.path {
            Some(p) => lines.push(format!("- [{}] {p}: {}", issue.validator, issue.message)),
            None => lines.push(format!("- [{}]: {}", issue.validator, issue.message)),
        }
    }
    let formatted = lines.join("\n");

    if policy.fail_mode == FailMode::Open {
        eprintln!("[RIGOR fail_mode=open] {formatted}");
        return ExitCode::SUCCESS;
    }

    eprintln!("{formatted}");
    if agent == HookAgent::Gemini {
        let decision = json!({
            "decision": "block",
            "reason": formatted,
        });
        if let Ok(text) = serde_json::to_string(&decision) {
            println!("{text}");
        }
    } else if agent == HookAgent::Cursor {
        let decision = json!({
            "permission": "deny",
            "user_message": formatted,
            "agent_message": formatted,
        });
        if let Ok(text) = serde_json::to_string(&decision) {
            println!("{text}");
        }
    }

    ExitCode::from(2)
}
