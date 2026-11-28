use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde_json::{json, Map, Value};

use crate::cli::InstallArgs;

const ASSET_SKILL_MD: &str = include_str!("../../../assets/SKILL.md");
const ASSET_CURSOR_RULE: &str = include_str!("../../../assets/cursor-rule.mdc");
const ASSET_AGENTS_SNIPPET: &str = include_str!("../../../assets/agents-snippet.md");

const RIGOR_START_MARKER: &str = "<!-- rigor:start -->";
const RIGOR_END_MARKER: &str = "<!-- rigor:end -->";
const GIT_HOOK_START_MARKER: &str = "# rigor:start";
const GIT_HOOK_END_MARKER: &str = "# rigor:end";

const GIT_PRE_COMMIT_SNIPPET: &str = r#"# rigor:start
if command -v rigor >/dev/null 2>&1; then
  for f in $(git diff --cached --name-only --diff-filter=ACM); do
    case "$f" in
      *.rs|*.py|*.ts|*.tsx|*.cs|*.sql|*.json|*.asmdef)
        rigor validate --file "$f" || exit 1
        ;;
    esac
  done
fi
# rigor:end"#;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WriteStatus {
    Created,
    Updated,
    Unchanged,
}

impl WriteStatus {
    fn label(self) -> &'static str {
        match self {
            Self::Created => "created",
            Self::Updated => "updated",
            Self::Unchanged => "unchanged",
        }
    }
}

struct PlannedWrite {
    path: PathBuf,
    content: String,
    status: WriteStatus,
    executable: bool,
}

#[derive(Debug, Clone, Copy)]
struct InstallTargets {
    claude: bool,
    codex: bool,
    cursor: bool,
    gemini: bool,
    mcp: bool,
    git_hook: bool,
}

/// Executes `rigor install` using the current working directory (and `$HOME` with `--global`).
pub fn execute(args: &InstallArgs) -> Result<()> {
    let cwd = std::env::current_dir().context("failed to determine current directory")?;
    let home = if args.global {
        Some(resolve_home_dir()?)
    } else {
        None
    };
    run_install(&cwd, home.as_deref(), args)
}

/// Runs installation planning & writing against explicit `project_root` and optional `global_home`.
pub fn run_install(
    project_root: &Path,
    global_home: Option<&Path>,
    args: &InstallArgs,
) -> Result<()> {
    let base_dir = global_home.unwrap_or(project_root);
    let targets = resolve_targets(args, base_dir)?;

    let mut plans: Vec<PlannedWrite> = Vec::new();

    if targets.claude {
        plans.push(plan_text_file(
            base_dir.join(".claude/skills/rigor/SKILL.md"),
            ASSET_SKILL_MD.to_string(),
        )?);
        plans.push(plan_claude_settings(
            base_dir.join(".claude/settings.json"),
        )?);
    }

    if targets.codex {
        plans.push(plan_codex_hooks(base_dir.join(".codex/hooks.json"))?);
        let agents_md_path = if global_home.is_some() {
            base_dir.join(".codex/AGENTS.md")
        } else {
            project_root.join("AGENTS.md")
        };
        plans.push(plan_agents_markdown(agents_md_path)?);
    }

    if targets.cursor {
        plans.push(plan_text_file(
            base_dir.join(".cursor/rules/rigor.mdc"),
            ASSET_CURSOR_RULE.to_string(),
        )?);
        plans.push(plan_cursor_hooks(base_dir.join(".cursor/hooks.json"))?);
    }

    if targets.gemini {
        plans.push(plan_text_file(
            base_dir.join(".gemini/skills/rigor/SKILL.md"),
            ASSET_SKILL_MD.to_string(),
        )?);
        plans.push(plan_gemini_settings(
            base_dir.join(".gemini/settings.json"),
        )?);
    }

    if targets.mcp {
        plans.push(plan_mcp_file(base_dir.join(".mcp.json"), "mcpServers")?);
        if targets.cursor || base_dir.join(".cursor").is_dir() {
            plans.push(plan_mcp_file(
                base_dir.join(".cursor/mcp.json"),
                "mcpServers",
            )?);
        }
        if global_home.is_none() && project_root.join(".vscode").is_dir() {
            plans.push(plan_mcp_file(
                project_root.join(".vscode/mcp.json"),
                "servers",
            )?);
        }
    }

    if targets.git_hook {
        if global_home.is_some() {
            bail!("`--git-hook` installs into a repository's `.git/hooks/pre-commit` and cannot be combined with `--global`");
        }
        plans.push(plan_git_pre_commit_hook(project_root)?);
    }

    apply_plans(&plans, args.dry_run)
}

fn resolve_home_dir() -> Result<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .context("could not resolve home directory from HOME/USERPROFILE")
}

fn resolve_targets(args: &InstallArgs, base_dir: &Path) -> Result<InstallTargets> {
    if args.claude || args.codex || args.cursor || args.gemini || args.mcp || args.git_hook {
        return Ok(InstallTargets {
            claude: args.claude,
            codex: args.codex,
            cursor: args.cursor,
            gemini: args.gemini,
            mcp: args.mcp,
            git_hook: args.git_hook,
        });
    }

    if args.all {
        let has_claude = base_dir.join(".claude").is_dir();
        let has_codex = base_dir.join(".codex").is_dir() || base_dir.join("AGENTS.md").is_file();
        let has_cursor = base_dir.join(".cursor").is_dir();
        let has_gemini = base_dir.join(".gemini").is_dir();
        let has_mcp = base_dir.join(".mcp.json").is_file() || base_dir.join(".vscode").is_dir();

        if has_claude || has_codex || has_cursor || has_gemini || has_mcp {
            return Ok(InstallTargets {
                claude: has_claude,
                codex: has_codex,
                cursor: has_cursor,
                gemini: has_gemini,
                mcp: true,
                git_hook: false,
            });
        }

        return Ok(InstallTargets {
            claude: true,
            codex: true,
            cursor: true,
            gemini: true,
            mcp: true,
            git_hook: false,
        });
    }

    bail!("specify at least one target flag (`--all`, `--claude`, `--codex`, `--cursor`, `--gemini`, `--mcp`, or `--git-hook`)")
}

fn apply_plans(plans: &[PlannedWrite], dry_run: bool) -> Result<()> {
    for plan in plans {
        if !dry_run && plan.status != WriteStatus::Unchanged {
            if let Some(parent) = plan.path.parent() {
                fs::create_dir_all(parent)
                    .with_context(|| format!("failed to create `{}`", parent.display()))?;
            }
            fs::write(&plan.path, &plan.content)
                .with_context(|| format!("failed to write `{}`", plan.path.display()))?;
            if plan.executable {
                set_executable_permissions(&plan.path)?;
            }
        }
        let prefix = if dry_run { "[DRY-RUN] " } else { "[RIGOR] " };
        eprintln!("{prefix}{} ({})", plan.path.display(), plan.status.label());
    }
    Ok(())
}

#[cfg(unix)]
fn set_executable_permissions(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mut perms = fs::metadata(path)?.permissions();
    perms.set_mode(perms.mode() | 0o755);
    fs::set_permissions(path, perms)
        .with_context(|| format!("failed to chmod +x `{}`", path.display()))
}

#[cfg(not(unix))]
fn set_executable_permissions(_path: &Path) -> Result<()> {
    Ok(())
}

fn plan_text_file(path: PathBuf, content: String) -> Result<PlannedWrite> {
    let status = if !path.exists() {
        WriteStatus::Created
    } else {
        let existing = fs::read_to_string(&path)
            .with_context(|| format!("failed to read `{}`", path.display()))?;
        if existing == content {
            WriteStatus::Unchanged
        } else {
            WriteStatus::Updated
        }
    };
    Ok(PlannedWrite {
        path,
        content,
        status,
        executable: false,
    })
}

fn plan_git_pre_commit_hook(project_root: &Path) -> Result<PlannedWrite> {
    let git_dir = project_root.join(".git");
    if !git_dir.exists() {
        bail!(
            "no `.git` directory found in `{}` (run inside a Git repository)",
            project_root.display()
        );
    }
    let hook_path = git_dir.join("hooks").join("pre-commit");
    let existing = if hook_path.exists() {
        fs::read_to_string(&hook_path)
            .with_context(|| format!("failed to read `{}`", hook_path.display()))?
    } else {
        String::new()
    };
    let merged = merge_git_hook(&existing, GIT_PRE_COMMIT_SNIPPET);
    let mut plan = plan_text_file(hook_path, merged)?;
    plan.executable = true;
    Ok(plan)
}

fn merge_git_hook(existing: &str, snippet: &str) -> String {
    let trimmed_snippet = snippet.trim();
    if let Some(start_idx) = existing.find(GIT_HOOK_START_MARKER) {
        if let Some(rel_end) = existing[start_idx..].find(GIT_HOOK_END_MARKER) {
            let end_idx = start_idx + rel_end + GIT_HOOK_END_MARKER.len();
            let mut out = String::with_capacity(existing.len() + trimmed_snippet.len());
            out.push_str(&existing[..start_idx]);
            out.push_str(trimmed_snippet);
            out.push_str(&existing[end_idx..]);
            if !out.ends_with('\n') {
                out.push('\n');
            }
            return out;
        }
    }

    if existing.trim().is_empty() {
        return format!("#!/bin/sh\nset -e\n\n{trimmed_snippet}\n");
    }

    format!("{}\n\n{trimmed_snippet}\n", existing.trim_end())
}

fn read_json_object(path: &Path) -> Result<Map<String, Value>> {
    if !path.exists() {
        return Ok(Map::new());
    }
    let raw =
        fs::read_to_string(path).with_context(|| format!("failed to read `{}`", path.display()))?;
    if raw.trim().is_empty() {
        return Ok(Map::new());
    }
    let val: Value = serde_json::from_str(&raw)
        .with_context(|| format!("existing config `{}` is not valid JSON", path.display()))?;
    match val {
        Value::Object(map) => Ok(map),
        _ => bail!("existing config `{}` must be a JSON object", path.display()),
    }
}

fn ensure_object_field<'a>(
    map: &'a mut Map<String, Value>,
    key: &str,
    path: &Path,
) -> Result<&'a mut Map<String, Value>> {
    let entry = map
        .entry(key.to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    entry
        .as_object_mut()
        .with_context(|| format!("`{key}` in `{}` must be a JSON object", path.display()))
}

fn merge_hook_entry(
    hooks: &mut Map<String, Value>,
    event_key: &str,
    new_entry: Value,
    path: &Path,
) -> Result<()> {
    let arr_val = hooks
        .entry(event_key.to_string())
        .or_insert_with(|| Value::Array(Vec::new()));
    let arr = arr_val.as_array_mut().with_context(|| {
        format!(
            "`hooks.{event_key}` in `{}` must be an array",
            path.display()
        )
    })?;

    if let Some(existing) = arr.iter_mut().find(|item| entry_is_rigor_hook(item)) {
        *existing = new_entry;
    } else {
        arr.push(new_entry);
    }
    Ok(())
}

fn entry_is_rigor_hook(item: &Value) -> bool {
    if item
        .get("command")
        .and_then(Value::as_str)
        .is_some_and(|c| c.contains("rigor hook"))
    {
        return true;
    }
    if let Some(sub_hooks) = item.get("hooks").and_then(Value::as_array) {
        return sub_hooks.iter().any(|h| {
            h.get("command")
                .and_then(Value::as_str)
                .is_some_and(|c| c.contains("rigor hook"))
        });
    }
    false
}

fn serialize_json_plan(path: PathBuf, root: Map<String, Value>) -> Result<PlannedWrite> {
    let mut rendered = serde_json::to_string_pretty(&Value::Object(root))?;
    rendered.push('\n');
    plan_text_file(path, rendered)
}

fn plan_claude_settings(path: PathBuf) -> Result<PlannedWrite> {
    let mut root = read_json_object(&path)?;
    let hooks = ensure_object_field(&mut root, "hooks", &path)?;

    merge_hook_entry(
        hooks,
        "PreToolUse",
        json!({
            "matcher": "Bash",
            "hooks": [{ "type": "command", "command": "rigor hook --agent claude pre-tool" }]
        }),
        &path,
    )?;
    merge_hook_entry(
        hooks,
        "PostToolUse",
        json!({
            "matcher": "Write|Edit|MultiEdit",
            "hooks": [{ "type": "command", "command": "rigor hook --agent claude post-tool" }]
        }),
        &path,
    )?;
    merge_hook_entry(
        hooks,
        "Stop",
        json!({
            "hooks": [{ "type": "command", "command": "rigor hook --agent claude stop" }]
        }),
        &path,
    )?;
    merge_hook_entry(
        hooks,
        "UserPromptSubmit",
        json!({
            "hooks": [{ "type": "command", "command": "rigor hook --agent claude user-prompt" }]
        }),
        &path,
    )?;

    serialize_json_plan(path, root)
}

fn plan_codex_hooks(path: PathBuf) -> Result<PlannedWrite> {
    let mut root = read_json_object(&path)?;
    let hooks = ensure_object_field(&mut root, "hooks", &path)?;

    merge_hook_entry(
        hooks,
        "PreToolUse",
        json!({
            "matcher": "shell_command",
            "hooks": [{ "type": "command", "command": "rigor hook --agent codex pre-tool" }]
        }),
        &path,
    )?;
    merge_hook_entry(
        hooks,
        "PostToolUse",
        json!({
            "matcher": "apply_patch",
            "hooks": [{ "type": "command", "command": "rigor hook --agent codex post-tool" }]
        }),
        &path,
    )?;
    merge_hook_entry(
        hooks,
        "Stop",
        json!({
            "hooks": [{ "type": "command", "command": "rigor hook --agent codex stop" }]
        }),
        &path,
    )?;

    serialize_json_plan(path, root)
}

fn plan_cursor_hooks(path: PathBuf) -> Result<PlannedWrite> {
    let mut root = read_json_object(&path)?;
    root.entry("version".to_string())
        .or_insert_with(|| json!(1));
    let hooks = ensure_object_field(&mut root, "hooks", &path)?;

    merge_hook_entry(
        hooks,
        "beforeShellExecution",
        json!({ "command": "rigor hook --agent cursor pre-tool" }),
        &path,
    )?;
    merge_hook_entry(
        hooks,
        "postToolUse",
        json!({ "command": "rigor hook --agent cursor post-tool" }),
        &path,
    )?;
    merge_hook_entry(
        hooks,
        "stop",
        json!({ "command": "rigor hook --agent cursor stop" }),
        &path,
    )?;
    merge_hook_entry(
        hooks,
        "beforeSubmitPrompt",
        json!({ "command": "rigor hook --agent cursor user-prompt" }),
        &path,
    )?;

    serialize_json_plan(path, root)
}

fn plan_gemini_settings(path: PathBuf) -> Result<PlannedWrite> {
    let mut root = read_json_object(&path)?;
    let hooks = ensure_object_field(&mut root, "hooks", &path)?;

    merge_hook_entry(
        hooks,
        "BeforeTool",
        json!({
            "matcher": "run_shell_command",
            "hooks": [{ "type": "command", "command": "rigor hook --agent gemini pre-tool" }]
        }),
        &path,
    )?;
    merge_hook_entry(
        hooks,
        "AfterTool",
        json!({
            "matcher": "write_file|replace",
            "hooks": [{ "type": "command", "command": "rigor hook --agent gemini post-tool" }]
        }),
        &path,
    )?;
    merge_hook_entry(
        hooks,
        "AfterAgent",
        json!({
            "hooks": [{ "type": "command", "command": "rigor hook --agent gemini stop" }]
        }),
        &path,
    )?;

    serialize_json_plan(path, root)
}

fn plan_mcp_file(path: PathBuf, servers_key: &str) -> Result<PlannedWrite> {
    let mut root = read_json_object(&path)?;
    let servers = ensure_object_field(&mut root, servers_key, &path)?;
    servers.insert(
        "rigor".to_string(),
        json!({
            "command": "rigor",
            "args": ["mcp"]
        }),
    );
    serialize_json_plan(path, root)
}

fn plan_agents_markdown(path: PathBuf) -> Result<PlannedWrite> {
    let existing = if path.exists() {
        fs::read_to_string(&path).with_context(|| format!("failed to read `{}`", path.display()))?
    } else {
        String::new()
    };
    let next = merge_agents_markdown(&existing, ASSET_AGENTS_SNIPPET);
    plan_text_file(path, next)
}

fn merge_agents_markdown(existing: &str, snippet: &str) -> String {
    let trimmed_snippet = snippet.trim();
    if let Some(start_idx) = existing.find(RIGOR_START_MARKER) {
        if let Some(rel_end) = existing[start_idx..].find(RIGOR_END_MARKER) {
            let end_idx = start_idx + rel_end + RIGOR_END_MARKER.len();
            let mut out = String::with_capacity(existing.len() + trimmed_snippet.len());
            out.push_str(&existing[..start_idx]);
            out.push_str(trimmed_snippet);
            out.push_str(&existing[end_idx..]);
            if !out.ends_with('\n') {
                out.push('\n');
            }
            return out;
        }
    }

    if existing.trim().is_empty() {
        return format!("{trimmed_snippet}\n");
    }

    format!("{}\n\n{trimmed_snippet}\n", existing.trim_end())
}

/// Executes `rigor uninstall` using the current working directory (and `$HOME` with `--global`).
pub fn execute_uninstall(args: &InstallArgs) -> Result<()> {
    let cwd = std::env::current_dir().context("failed to determine current directory")?;
    let home = if args.global {
        Some(resolve_home_dir()?)
    } else {
        None
    };
    run_uninstall(&cwd, home.as_deref(), args)
}

enum UninstallAction {
    DeleteFile(PathBuf),
    WriteFile(PathBuf, String),
    Unchanged,
}

/// Non-destructively removes Rigor hooks, rules, skills, `AGENTS.md` block, and MCP entries.
pub fn run_uninstall(
    project_root: &Path,
    global_home: Option<&Path>,
    args: &InstallArgs,
) -> Result<()> {
    let base_dir = global_home.unwrap_or(project_root);
    let any_explicit = args.claude || args.codex || args.cursor || args.gemini || args.mcp;
    let targets = if any_explicit {
        InstallTargets {
            claude: args.claude,
            codex: args.codex,
            cursor: args.cursor,
            gemini: args.gemini,
            mcp: args.mcp,
            git_hook: args.git_hook,
        }
    } else {
        InstallTargets {
            claude: true,
            codex: true,
            cursor: true,
            gemini: true,
            mcp: true,
            git_hook: false,
        }
    };

    let mut actions: Vec<UninstallAction> = Vec::new();

    if targets.claude {
        actions.push(plan_delete_if_exists(
            base_dir.join(".claude/skills/rigor/SKILL.md"),
        ));
        actions.push(plan_strip_rigor_hooks(
            base_dir.join(".claude/settings.json"),
        )?);
    }

    if targets.codex {
        actions.push(plan_strip_rigor_hooks(base_dir.join(".codex/hooks.json"))?);
        let agents_md_path = if global_home.is_some() {
            base_dir.join(".codex/AGENTS.md")
        } else {
            project_root.join("AGENTS.md")
        };
        actions.push(plan_strip_agents_markdown(agents_md_path)?);
    }

    if targets.cursor {
        actions.push(plan_delete_if_exists(
            base_dir.join(".cursor/rules/rigor.mdc"),
        ));
        actions.push(plan_strip_rigor_hooks(base_dir.join(".cursor/hooks.json"))?);
    }

    if targets.gemini {
        actions.push(plan_delete_if_exists(
            base_dir.join(".gemini/skills/rigor/SKILL.md"),
        ));
        actions.push(plan_strip_rigor_hooks(
            base_dir.join(".gemini/settings.json"),
        )?);
    }

    if targets.mcp {
        actions.push(plan_strip_mcp_entry(
            base_dir.join(".mcp.json"),
            "mcpServers",
        )?);
        actions.push(plan_strip_mcp_entry(
            base_dir.join(".cursor/mcp.json"),
            "mcpServers",
        )?);
        if global_home.is_none() {
            actions.push(plan_strip_mcp_entry(
                project_root.join(".vscode/mcp.json"),
                "servers",
            )?);
        }
    }

    let prefix = if args.dry_run {
        "[DRY-RUN] "
    } else {
        "[RIGOR] "
    };
    for action in actions {
        match action {
            UninstallAction::DeleteFile(path) => {
                if !args.dry_run && path.exists() {
                    fs::remove_file(&path)
                        .with_context(|| format!("failed to remove `{}`", path.display()))?;
                    if let Some(parent) = path.parent() {
                        if parent.file_name().and_then(|n| n.to_str()) == Some("rigor") {
                            let _ = fs::remove_dir(parent);
                        }
                    }
                }
                eprintln!("{prefix}{} (removed)", path.display());
            }
            UninstallAction::WriteFile(path, content) => {
                if !args.dry_run {
                    fs::write(&path, &content)
                        .with_context(|| format!("failed to write `{}`", path.display()))?;
                }
                eprintln!("{prefix}{} (cleaned)", path.display());
            }
            UninstallAction::Unchanged => {}
        }
    }

    Ok(())
}

fn plan_delete_if_exists(path: PathBuf) -> UninstallAction {
    if path.is_file() {
        UninstallAction::DeleteFile(path)
    } else {
        UninstallAction::Unchanged
    }
}

fn plan_strip_rigor_hooks(path: PathBuf) -> Result<UninstallAction> {
    if !path.is_file() {
        return Ok(UninstallAction::Unchanged);
    }
    let mut root = read_json_object(&path)?;
    let mut changed = false;

    if let Some(Value::Object(hooks)) = root.get_mut("hooks") {
        let mut empty_keys = Vec::new();
        for (event_key, val) in hooks.iter_mut() {
            if let Some(arr) = val.as_array_mut() {
                if strip_rigor_hooks_from_array(arr) {
                    changed = true;
                }
                if arr.is_empty() {
                    empty_keys.push(event_key.clone());
                }
            }
        }
        for k in empty_keys {
            hooks.remove(&k);
        }
        if hooks.is_empty() {
            root.remove("hooks");
        }
    }

    if !changed {
        return Ok(UninstallAction::Unchanged);
    }
    let only_cursor_version = root.len() == 1
        && root.contains_key("version")
        && path.file_name().and_then(|n| n.to_str()) == Some("hooks.json");
    if root.is_empty() || only_cursor_version {
        return Ok(UninstallAction::DeleteFile(path));
    }
    Ok(UninstallAction::WriteFile(path, render_json_object(root)?))
}

/// Removes only Rigor hook commands from an event array, preserving unrelated user hooks
/// even when they share a matcher group's nested `hooks` array.
fn strip_rigor_hooks_from_array(arr: &mut Vec<Value>) -> bool {
    let mut changed = false;
    let mut kept = Vec::with_capacity(arr.len());

    for mut item in arr.drain(..) {
        if item
            .get("command")
            .and_then(Value::as_str)
            .is_some_and(|c| c.contains("rigor hook"))
        {
            changed = true;
            continue;
        }
        if let Some(sub_hooks) = item.get_mut("hooks").and_then(Value::as_array_mut) {
            let before = sub_hooks.len();
            sub_hooks.retain(|h| {
                !h.get("command")
                    .and_then(Value::as_str)
                    .is_some_and(|c| c.contains("rigor hook"))
            });
            if sub_hooks.len() != before {
                changed = true;
            }
            if sub_hooks.is_empty() {
                continue;
            }
        }
        kept.push(item);
    }

    *arr = kept;
    changed
}

fn plan_strip_mcp_entry(path: PathBuf, servers_key: &str) -> Result<UninstallAction> {
    if !path.is_file() {
        return Ok(UninstallAction::Unchanged);
    }
    let mut root = read_json_object(&path)?;
    let mut removed = false;
    let mut empty_servers = false;
    if let Some(servers) = root.get_mut(servers_key).and_then(Value::as_object_mut) {
        removed = servers.remove("rigor").is_some();
        empty_servers = servers.is_empty();
    }
    if !removed {
        return Ok(UninstallAction::Unchanged);
    }
    if empty_servers {
        root.remove(servers_key);
    }
    if root.is_empty() {
        return Ok(UninstallAction::DeleteFile(path));
    }
    Ok(UninstallAction::WriteFile(path, render_json_object(root)?))
}

fn render_json_object(root: Map<String, Value>) -> Result<String> {
    let mut rendered = serde_json::to_string_pretty(&Value::Object(root))?;
    rendered.push('\n');
    Ok(rendered)
}

fn plan_strip_agents_markdown(path: PathBuf) -> Result<UninstallAction> {
    if !path.is_file() {
        return Ok(UninstallAction::Unchanged);
    }
    let existing = fs::read_to_string(&path)
        .with_context(|| format!("failed to read `{}`", path.display()))?;
    let Some(start_idx) = existing.find(RIGOR_START_MARKER) else {
        return Ok(UninstallAction::Unchanged);
    };
    let Some(rel_end) = existing[start_idx..].find(RIGOR_END_MARKER) else {
        return Ok(UninstallAction::Unchanged);
    };
    let end_idx = start_idx + rel_end + RIGOR_END_MARKER.len();
    let before = existing[..start_idx].trim_end();
    let after = existing[end_idx..].trim();

    let next = match (before.is_empty(), after.is_empty()) {
        (true, true) => String::new(),
        (false, true) => format!("{before}\n"),
        (true, false) => format!("{after}\n"),
        (false, false) => format!("{before}\n\n{after}\n"),
    };

    if next.is_empty() {
        Ok(UninstallAction::DeleteFile(path))
    } else {
        Ok(UninstallAction::WriteFile(path, next))
    }
}
