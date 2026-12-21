use std::io::Write;
use std::process::{Command, Stdio};

use serde_json::{json, Value};
use tempfile::TempDir;

fn rigor_bin() -> &'static str {
    env!("CARGO_BIN_EXE_rigor")
}

fn run_hook(dir: &std::path::Path, args: &[&str], payload: &Value) -> std::process::Output {
    let mut child = Command::new(rigor_bin())
        .current_dir(dir)
        .arg("hook")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    {
        let stdin = child.stdin.as_mut().unwrap();
        stdin
            .write_all(serde_json::to_string(payload).unwrap().as_bytes())
            .unwrap();
    }
    child.wait_with_output().unwrap()
}

#[test]
fn claude_post_tool_blocks_invalid_rust_and_json_and_passes_valid_file() {
    let dir = TempDir::new().unwrap();
    std::fs::create_dir_all(dir.path().join("schemas")).unwrap();
    std::fs::write(
        dir.path().join("schemas/output.schema.json"),
        r#"{"type":"object","required":["price"],"properties":{"price":{"type":"number","minimum":0}}}"#,
    )
    .unwrap();
    std::fs::write(
        dir.path().join("rigor.toml"),
        r#"
[default]
level = "L2"

[validators.schema]
path = "./schemas/output.schema.json"

[validators.ast]
languages = ["rust", "json"]
"#,
    )
    .unwrap();

    // Invalid Rust file -> exit 2 with [ast]
    let bad_rs = dir.path().join("bad.rs");
    std::fs::write(&bad_rs, "fn broken( { let x = ; }\n").unwrap();
    let out_bad_rs = run_hook(
        dir.path(),
        &["--agent", "claude", "post-tool"],
        &json!({
            "session_id": "hook-test-rs-1",
            "hook_event_name": "PostToolUse",
            "tool_name": "Write",
            "tool_input": { "file_path": bad_rs.to_str().unwrap() }
        }),
    );
    assert_eq!(out_bad_rs.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out_bad_rs.stderr);
    assert!(stderr.contains("[ast]"), "stderr was: {stderr}");

    // Fixing bad.rs -> exit 0 and clears session failure state for that target
    std::fs::write(&bad_rs, "pub fn fixed() -> i32 { 42 }\n").unwrap();
    let out_fixed_rs = run_hook(
        dir.path(),
        &["--agent", "claude", "post-tool"],
        &json!({
            "session_id": "hook-test-rs-1",
            "hook_event_name": "PostToolUse",
            "tool_name": "Write",
            "tool_input": { "file_path": bad_rs.to_str().unwrap() }
        }),
    );
    assert_eq!(out_fixed_rs.status.code(), Some(0));

    // Valid Rust file -> exit 0 (must NOT trip on schema validator)
    let good_rs = dir.path().join("good.rs");
    std::fs::write(&good_rs, "pub fn add(a: i32, b: i32) -> i32 { a + b }\n").unwrap();
    let out_good_rs = run_hook(
        dir.path(),
        &["--agent", "claude", "post-tool"],
        &json!({
            "session_id": "hook-test-rs-1",
            "hook_event_name": "PostToolUse",
            "tool_name": "Write",
            "tool_input": { "file_path": good_rs.to_str().unwrap() }
        }),
    );
    assert_eq!(
        out_good_rs.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&out_good_rs.stderr)
    );

    // Invalid JSON file -> exit 2 with [schema]
    let bad_json = dir.path().join("bad.json");
    std::fs::write(&bad_json, r#"{"price": -10}"#).unwrap();
    let out_bad_json = run_hook(
        dir.path(),
        &["--agent", "claude", "post-tool"],
        &json!({
            "session_id": "hook-test-rs-1",
            "hook_event_name": "PostToolUse",
            "tool_name": "Edit",
            "tool_input": { "file_path": bad_json.to_str().unwrap() }
        }),
    );
    assert_eq!(out_bad_json.status.code(), Some(2));
    let stderr_json = String::from_utf8_lossy(&out_bad_json.stderr);
    assert!(
        stderr_json.contains("[schema]"),
        "stderr was: {stderr_json}"
    );
}

#[test]
fn codex_cursor_and_gemini_payloads_normalize_identically() {
    let dir = TempDir::new().unwrap();
    std::fs::write(
        dir.path().join("rigor.toml"),
        "[default]\nlevel = \"L2\"\n[validators.ast]\nlanguages = [\"rust\"]\n",
    )
    .unwrap();
    std::fs::write(dir.path().join("broken.rs"), "fn nope( { }\n").unwrap();

    // Codex apply_patch with *** Update File patch header
    let codex_out = run_hook(
        dir.path(),
        &["--agent", "auto", "post-tool"],
        &json!({
            "session_id": "norm-codex",
            "tool_name": "apply_patch",
            "tool_input": {
                "patch": "*** Begin Patch\n*** Update File: broken.rs\n@@\n+fn nope( { }\n*** End Patch\n"
            }
        }),
    );
    assert_eq!(codex_out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&codex_out.stderr).contains("[ast]"));

    // Cursor StrReplace
    let cursor_out = run_hook(
        dir.path(),
        &["--agent", "auto", "post-tool"],
        &json!({
            "conversation_id": "norm-cursor",
            "hook_event_name": "postToolUse",
            "tool_name": "StrReplace",
            "tool_input": { "path": "broken.rs" }
        }),
    );
    assert_eq!(cursor_out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&cursor_out.stderr).contains("[ast]"));

    // Gemini write_file -> exits 2 AND prints JSON block decision on stdout
    let gemini_out = run_hook(
        dir.path(),
        &["--agent", "auto", "AfterTool"],
        &json!({
            "session_id": "norm-gemini",
            "hook_event_name": "AfterTool",
            "tool_name": "write_file",
            "tool_input": { "file_path": "broken.rs" }
        }),
    );
    assert_eq!(gemini_out.status.code(), Some(2));
    let gemini_json: Value = serde_json::from_slice(&gemini_out.stdout).unwrap();
    assert_eq!(gemini_json["decision"], "block");

    // Pre-tool destructive SQL shell guard
    let pre_bad = run_hook(
        dir.path(),
        &["--agent", "codex", "pre-tool"],
        &json!({
            "session_id": "norm-codex",
            "tool_name": "shell_command",
            "tool_input": { "command": "psql -c \"DROP TABLE users;\"" }
        }),
    );
    assert_eq!(pre_bad.status.code(), Some(2));

    let pre_ok = run_hook(
        dir.path(),
        &["--agent", "claude", "pre-tool"],
        &json!({
            "session_id": "norm-claude",
            "tool_name": "Bash",
            "tool_input": { "command": "cargo test --workspace" }
        }),
    );
    assert_eq!(pre_ok.status.code(), Some(0));

    // Claude PreToolUse blocks flag/whitespace/chained bypasses and allows safe non-root paths & Unix truncate
    for bad_cmd in [
        "rm -rf / && rm -rf /tmp/a",
        "rm -fr /",
        "psql -c \"DROP   TABLE users;\"",
        "echo 'TRUNCATE TABLE invoices;' | sqlite3 app.db",
        "/usr/local/bin/mysql -e 'drop database prod'",
    ] {
        let claude_pre_bad = run_hook(
            dir.path(),
            &["--agent", "claude", "pre-tool"],
            &json!({
                "session_id": "norm-claude",
                "hook_event_name": "PreToolUse",
                "tool_name": "Bash",
                "tool_input": { "command": bad_cmd }
            }),
        );
        assert_eq!(
            claude_pre_bad.status.code(),
            Some(2),
            "expected block for `{bad_cmd}`"
        );
    }
    // SQL keywords in commands that run no SQL client are text (search patterns, commit messages)
    for safe_cmd in [
        "rm -rf /Users/dev/app/target",
        "truncate -s 0 app.log",
        "grep -ri 'drop table' migrations/",
        "git commit -m \"Handle DROP DATABASE in the parser\"",
        "sqlite3 app.db 'select count(*) from users'",
    ] {
        let claude_pre_safe = run_hook(
            dir.path(),
            &["--agent", "claude", "pre-tool"],
            &json!({
                "session_id": "norm-claude",
                "hook_event_name": "PreToolUse",
                "tool_name": "Bash",
                "tool_input": { "command": safe_cmd }
            }),
        );
        assert_eq!(
            claude_pre_safe.status.code(),
            Some(0),
            "expected allow for `{safe_cmd}`"
        );
    }

    // Cursor beforeShellExecution (top-level command, no tool_name) blocks destructive SQL & emits deny JSON
    let cursor_pre_bad = run_hook(
        dir.path(),
        &["--agent", "auto", "beforeShellExecution"],
        &json!({
            "conversation_id": "norm-cursor",
            "hook_event_name": "beforeShellExecution",
            "command": "psql -c \"TRUNCATE TABLE invoices;\""
        }),
    );
    assert_eq!(cursor_pre_bad.status.code(), Some(2));
    let cursor_pre_json: Value = serde_json::from_slice(&cursor_pre_bad.stdout).unwrap();
    assert_eq!(cursor_pre_json["permission"], "deny");

    // Gemini BeforeTool blocks destructive shell command and emits JSON block decision
    let gemini_pre_bad = run_hook(
        dir.path(),
        &["--agent", "auto", "BeforeTool"],
        &json!({
            "session_id": "norm-gemini",
            "hook_event_name": "BeforeTool",
            "tool_name": "run_shell_command",
            "tool_input": { "command": "rm -rf /" }
        }),
    );
    assert_eq!(gemini_pre_bad.status.code(), Some(2));
    let gemini_pre_json: Value = serde_json::from_slice(&gemini_pre_bad.stdout).unwrap();
    assert_eq!(gemini_pre_json["decision"], "block");
}

#[test]
fn user_prompt_updates_session_level_and_stop_guard_prevents_infinite_loop() {
    let dir = TempDir::new().unwrap();
    let fail_cmd = if cfg!(windows) {
        "cmd /C exit 1"
    } else {
        "false"
    };
    // L2 does not run `command`; L3 runs failing command with max_retries = 2
    std::fs::write(
        dir.path().join("rigor.toml"),
        format!(
            r#"
[default]
level = "L2"

[levels.L2]
max_retries = 2
validators = ["ast"]

[levels.L3]
max_retries = 2
validators = ["command"]

[validators.command]
cmd = "{fail_cmd}"
"#,
        ),
    )
    .unwrap();

    let session = format!("stop-guard-test-{}", std::process::id());
    let state_file = std::env::temp_dir().join(format!("rigor-hook-{session}.json"));
    let _ = std::fs::remove_file(&state_file);

    // At initial L2, Stop passes (no `command` validator in L2)
    let initial_stop = run_hook(
        dir.path(),
        &["--agent", "claude", "stop"],
        &json!({ "session_id": session, "hook_event_name": "Stop" }),
    );
    assert_eq!(initial_stop.status.code(), Some(0));

    // UserPromptSubmit with `/rigor L3` elevates session state to L3
    let prompt_out = run_hook(
        dir.path(),
        &["--agent", "claude", "user-prompt"],
        &json!({
            "session_id": session,
            "hook_event_name": "UserPromptSubmit",
            "prompt": "Please fix tests /rigor L3"
        }),
    );
    assert_eq!(prompt_out.status.code(), Some(0));

    // Attempt 1 (`stop_hook_active: false`) & Attempt 2 (`stop_hook_active: true`) fail at L3 with exit code 2
    for (idx, expected_attempt) in ["attempt=1/2", "attempt=2/2"].iter().enumerate() {
        let stop_fail = run_hook(
            dir.path(),
            &["--agent", "claude", "stop"],
            &json!({
                "session_id": session,
                "hook_event_name": "Stop",
                "stop_hook_active": idx > 0
            }),
        );
        assert_eq!(stop_fail.status.code(), Some(2));
        let stderr = String::from_utf8_lossy(&stop_fail.stderr);
        assert!(
            stderr.contains("level=L3") && stderr.contains(expected_attempt),
            "unexpected stderr: {stderr}"
        );
    }

    // Attempt 3 (`max_retries + 1`) hits infinite-loop guard -> exits 0 with warning
    let stop_guard = run_hook(
        dir.path(),
        &["--agent", "claude", "stop"],
        &json!({
            "session_id": session,
            "hook_event_name": "Stop",
            "stop_hook_active": true
        }),
    );
    assert_eq!(stop_guard.status.code(), Some(0));
    let guard_stderr = String::from_utf8_lossy(&stop_guard.stderr);
    assert!(
        guard_stderr.contains("max stop retries"),
        "expected loop guard warning in stderr, got: {guard_stderr}"
    );

    let _ = std::fs::remove_file(&state_file);
}

#[test]
fn stop_ignores_final_chat_reply_and_validates_explicit_candidate() {
    let dir = TempDir::new().unwrap();
    std::fs::create_dir_all(dir.path().join("schemas")).unwrap();
    std::fs::write(
        dir.path().join("schemas/output.schema.json"),
        r#"{"type":"object"}"#,
    )
    .unwrap();
    // Same shape `rigor init` scaffolds: a configured output schema plus AST checks at L2
    std::fs::write(
        dir.path().join("rigor.toml"),
        r#"
[default]
level = "L2"

[validators.schema]
path = "./schemas/output.schema.json"

[validators.ast]
languages = ["rust", "json"]
"#,
    )
    .unwrap();

    // Prose reply with a partial snippet: neither JSON nor complete Rust, and not an artifact
    let session = format!("stop-reply-test-{}", std::process::id());
    let reply_stop = run_hook(
        dir.path(),
        &["--agent", "claude", "stop"],
        &json!({
            "session_id": session,
            "hook_event_name": "Stop",
            "last_assistant_message": "Fixed the guard:\n\n```rust\n    if x < y {\n        return;\n```\n"
        }),
    );
    assert_eq!(
        reply_stop.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&reply_stop.stderr)
    );

    // An explicit `candidate` is still validated
    let candidate_stop = run_hook(
        dir.path(),
        &["--agent", "auto", "stop"],
        &json!({ "session_id": session, "candidate": "{not json" }),
    );
    assert_eq!(candidate_stop.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&candidate_stop.stderr);
    assert!(stderr.contains("[schema]"), "stderr was: {stderr}");

    let _ = std::fs::remove_file(std::env::temp_dir().join(format!("rigor-hook-{session}.json")));
}

#[test]
fn install_is_non_destructive_and_idempotent_across_all_agents() {
    let dir = TempDir::new().unwrap();

    // Pre-existing configs with custom user keys & hooks that MUST be preserved
    std::fs::create_dir_all(dir.path().join(".claude")).unwrap();
    std::fs::write(
        dir.path().join(".claude/settings.json"),
        serde_json::to_string_pretty(&json!({
            "model": "claude-sonnet-4-6",
            "hooks": {
                "PreToolUse": [
                    {
                        "matcher": "Bash",
                        "hooks": [{ "type": "command", "command": "echo user-claude-pre" }]
                    }
                ],
                "PostToolUse": [
                    {
                        "matcher": "Write",
                        "hooks": [{ "type": "command", "command": "echo user-claude-hook" }]
                    }
                ]
            }
        }))
        .unwrap(),
    )
    .unwrap();

    std::fs::create_dir_all(dir.path().join(".codex")).unwrap();
    std::fs::write(
        dir.path().join(".codex/hooks.json"),
        serde_json::to_string_pretty(&json!({
            "hooks": {
                "Stop": [{ "hooks": [{ "type": "command", "command": "echo user-codex-stop" }] }]
            }
        }))
        .unwrap(),
    )
    .unwrap();
    std::fs::write(
        dir.path().join("AGENTS.md"),
        "# Project Rules\n\n<!-- rigor:start -->\nOLD RIGOR CONTENT\n<!-- rigor:end -->\n\nKeep code clean.\n",
    )
    .unwrap();

    std::fs::create_dir_all(dir.path().join(".cursor")).unwrap();
    std::fs::write(
        dir.path().join(".cursor/hooks.json"),
        serde_json::to_string_pretty(&json!({
            "version": 1,
            "hooks": {
                "beforeShellExecution": [{ "command": "echo user-cursor-pre" }],
                "stop": [{ "command": "echo user-cursor-stop" }]
            }
        }))
        .unwrap(),
    )
    .unwrap();

    std::fs::create_dir_all(dir.path().join(".gemini")).unwrap();
    std::fs::write(
        dir.path().join(".gemini/settings.json"),
        serde_json::to_string_pretty(&json!({
            "theme": "dark",
            "hooks": {
                "BeforeTool": [{ "matcher": "run_shell_command", "hooks": [{ "type": "command", "command": "echo user-gemini-pre" }] }],
                "AfterTool": [{ "matcher": "write_file", "hooks": [{ "type": "command", "command": "echo user-gemini" }] }]
            }
        }))
        .unwrap(),
    )
    .unwrap();

    std::fs::create_dir_all(dir.path().join(".vscode")).unwrap();
    std::fs::write(
        dir.path().join(".mcp.json"),
        serde_json::to_string_pretty(&json!({
            "mcpServers": {
                "existing": { "command": "npx", "args": ["-y", "some-mcp"] }
            }
        }))
        .unwrap(),
    )
    .unwrap();

    // First run with --dry-run touches nothing extra
    let dry = Command::new(rigor_bin())
        .current_dir(dir.path())
        .args([
            "install",
            "--claude",
            "--codex",
            "--cursor",
            "--gemini",
            "--mcp",
            "--dry-run",
        ])
        .output()
        .unwrap();
    assert!(dry.status.success());
    assert!(!dir.path().join(".claude/skills/rigor/SKILL.md").exists());
    assert!(!dir.path().join(".cursor/rules/rigor.mdc").exists());

    // Real install
    let install_1 = Command::new(rigor_bin())
        .current_dir(dir.path())
        .args([
            "install", "--claude", "--codex", "--cursor", "--gemini", "--mcp",
        ])
        .output()
        .unwrap();
    assert!(
        install_1.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&install_1.stderr)
    );

    // Snapshot generated files after run 1, then run install a SECOND time for idempotency
    let claude_after_1 = std::fs::read_to_string(dir.path().join(".claude/settings.json")).unwrap();
    let codex_after_1 = std::fs::read_to_string(dir.path().join(".codex/hooks.json")).unwrap();
    let agents_after_1 = std::fs::read_to_string(dir.path().join("AGENTS.md")).unwrap();
    let cursor_after_1 = std::fs::read_to_string(dir.path().join(".cursor/hooks.json")).unwrap();
    let gemini_after_1 = std::fs::read_to_string(dir.path().join(".gemini/settings.json")).unwrap();
    let mcp_after_1 = std::fs::read_to_string(dir.path().join(".mcp.json")).unwrap();
    let vscode_mcp_after_1 = std::fs::read_to_string(dir.path().join(".vscode/mcp.json")).unwrap();

    let install_2 = Command::new(rigor_bin())
        .current_dir(dir.path())
        .args(["install", "--all"])
        .output()
        .unwrap();
    assert!(install_2.status.success());

    assert_eq!(
        claude_after_1,
        std::fs::read_to_string(dir.path().join(".claude/settings.json")).unwrap()
    );
    assert_eq!(
        codex_after_1,
        std::fs::read_to_string(dir.path().join(".codex/hooks.json")).unwrap()
    );
    assert_eq!(
        agents_after_1,
        std::fs::read_to_string(dir.path().join("AGENTS.md")).unwrap()
    );
    assert_eq!(
        cursor_after_1,
        std::fs::read_to_string(dir.path().join(".cursor/hooks.json")).unwrap()
    );
    assert_eq!(
        gemini_after_1,
        std::fs::read_to_string(dir.path().join(".gemini/settings.json")).unwrap()
    );
    assert_eq!(
        mcp_after_1,
        std::fs::read_to_string(dir.path().join(".mcp.json")).unwrap()
    );
    assert_eq!(
        vscode_mcp_after_1,
        std::fs::read_to_string(dir.path().join(".vscode/mcp.json")).unwrap()
    );

    // Verify pre-existing keys & hooks were preserved alongside Rigor's additions (including PreToolUse)
    let claude_json: Value = serde_json::from_str(&claude_after_1).unwrap();
    assert_eq!(claude_json["model"], "claude-sonnet-4-6");
    assert_eq!(
        claude_json["hooks"]["PreToolUse"].as_array().unwrap().len(),
        2
    );
    assert_eq!(
        claude_json["hooks"]["PostToolUse"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    let codex_json: Value = serde_json::from_str(&codex_after_1).unwrap();
    assert_eq!(codex_json["hooks"]["Stop"].as_array().unwrap().len(), 2);

    assert!(agents_after_1.contains("# Project Rules"));
    assert!(agents_after_1.contains("Keep code clean."));
    assert!(!agents_after_1.contains("OLD RIGOR CONTENT"));
    assert!(agents_after_1.contains("<!-- rigor:start -->"));
    assert!(agents_after_1.contains("<!-- rigor:end -->"));
    assert_eq!(agents_after_1.matches("<!-- rigor:start -->").count(), 1);

    // `--global` writes into HOME without polluting project CWD
    let fake_home = TempDir::new().unwrap();
    let empty_cwd = TempDir::new().unwrap();
    let global_out = Command::new(rigor_bin())
        .current_dir(empty_cwd.path())
        .env("HOME", fake_home.path())
        .args(["install", "--global", "--all"])
        .output()
        .unwrap();
    assert!(global_out.status.success());
    assert!(fake_home
        .path()
        .join(".claude/skills/rigor/SKILL.md")
        .is_file());
    assert!(fake_home.path().join(".codex/AGENTS.md").is_file());
    assert!(!empty_cwd.path().join(".claude").exists());

    let cursor_json: Value = serde_json::from_str(&cursor_after_1).unwrap();
    assert_eq!(
        cursor_json["hooks"]["beforeShellExecution"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(cursor_json["hooks"]["stop"].as_array().unwrap().len(), 2);

    let gemini_json: Value = serde_json::from_str(&gemini_after_1).unwrap();
    assert_eq!(gemini_json["theme"], "dark");
    assert_eq!(
        gemini_json["hooks"]["BeforeTool"].as_array().unwrap().len(),
        2
    );
    assert_eq!(
        gemini_json["hooks"]["AfterTool"].as_array().unwrap().len(),
        2
    );

    let mcp_json: Value = serde_json::from_str(&mcp_after_1).unwrap();
    assert!(mcp_json["mcpServers"]["existing"].is_object());
    assert_eq!(mcp_json["mcpServers"]["rigor"]["command"], "rigor");

    let vscode_json: Value = serde_json::from_str(&vscode_mcp_after_1).unwrap();
    assert_eq!(vscode_json["servers"]["rigor"]["command"], "rigor");

    assert!(dir.path().join(".claude/skills/rigor/SKILL.md").is_file());
    assert!(dir.path().join(".gemini/skills/rigor/SKILL.md").is_file());
    assert!(dir.path().join(".cursor/rules/rigor.mdc").is_file());
    assert!(dir.path().join(".cursor/mcp.json").is_file());

    // Uninstall dry-run must leave all files intact
    let dry_un = Command::new(rigor_bin())
        .current_dir(dir.path())
        .args(["uninstall", "--all", "--dry-run"])
        .output()
        .unwrap();
    assert!(dry_un.status.success());
    assert!(dir.path().join(".claude/skills/rigor/SKILL.md").is_file());

    // Real uninstall removes ONLY Rigor entries while preserving pre-existing user hooks/keys/rules
    let un = Command::new(rigor_bin())
        .current_dir(dir.path())
        .args(["uninstall", "--all"])
        .output()
        .unwrap();
    assert!(
        un.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&un.stderr)
    );

    assert!(!dir.path().join(".claude/skills/rigor/SKILL.md").exists());
    assert!(!dir.path().join(".claude/skills/rigor").exists());
    assert!(!dir.path().join(".gemini/skills/rigor/SKILL.md").exists());
    assert!(!dir.path().join(".gemini/skills/rigor").exists());
    assert!(!dir.path().join(".cursor/rules/rigor.mdc").exists());
    assert!(!dir.path().join(".cursor/mcp.json").exists());
    assert!(!dir.path().join(".vscode/mcp.json").exists());

    let claude_after_un: Value = serde_json::from_str(
        &std::fs::read_to_string(dir.path().join(".claude/settings.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(claude_after_un["model"], "claude-sonnet-4-6");
    assert_eq!(
        claude_after_un["hooks"]["PreToolUse"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        claude_after_un["hooks"]["PostToolUse"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    let codex_after_un: Value = serde_json::from_str(
        &std::fs::read_to_string(dir.path().join(".codex/hooks.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(codex_after_un["hooks"]["Stop"].as_array().unwrap().len(), 1);
    assert!(codex_after_un["hooks"].get("PreToolUse").is_none());

    let cursor_after_un: Value = serde_json::from_str(
        &std::fs::read_to_string(dir.path().join(".cursor/hooks.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        cursor_after_un["hooks"]["beforeShellExecution"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        cursor_after_un["hooks"]["stop"].as_array().unwrap().len(),
        1
    );

    let gemini_after_un: Value = serde_json::from_str(
        &std::fs::read_to_string(dir.path().join(".gemini/settings.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(gemini_after_un["theme"], "dark");
    assert_eq!(
        gemini_after_un["hooks"]["BeforeTool"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        gemini_after_un["hooks"]["AfterTool"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    let agents_after_un = std::fs::read_to_string(dir.path().join("AGENTS.md")).unwrap();
    assert!(agents_after_un.contains("# Project Rules"));
    assert!(agents_after_un.contains("Keep code clean."));
    assert!(!agents_after_un.contains("<!-- rigor:start -->"));
    assert!(!agents_after_un.ends_with("\n\n"));

    let mcp_after_un: Value =
        serde_json::from_str(&std::fs::read_to_string(dir.path().join(".mcp.json")).unwrap())
            .unwrap();
    assert!(mcp_after_un["mcpServers"]["existing"].is_object());
    assert!(mcp_after_un["mcpServers"].get("rigor").is_none());

    // Second uninstall is idempotent
    let un_2 = Command::new(rigor_bin())
        .current_dir(dir.path())
        .args(["uninstall", "--all"])
        .output()
        .unwrap();
    assert!(un_2.status.success());

    // `--global` uninstall removes global Rigor artifacts cleanly
    let global_un = Command::new(rigor_bin())
        .current_dir(empty_cwd.path())
        .env("HOME", fake_home.path())
        .args(["uninstall", "--global", "--all"])
        .output()
        .unwrap();
    assert!(global_un.status.success());
    assert!(!fake_home
        .path()
        .join(".claude/skills/rigor/SKILL.md")
        .exists());
    assert!(!fake_home.path().join(".codex/AGENTS.md").exists());
}
