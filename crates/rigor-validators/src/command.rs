use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use async_trait::async_trait;
use rigor_core::{CommandConfig, ValidationContext, ValidationIssue, Validator};
use tokio::process::Command;

const MAX_CAPTURED_BYTES: usize = 16 * 1024;

/// Sandboxed command runner validator with strict timeout and process-tree termination.
pub struct CommandValidator {
    cmd: Option<String>,
    args: Vec<String>,
    timeout: Duration,
    working_dir: Option<PathBuf>,
}

impl CommandValidator {
    /// Builds a `CommandValidator` from `CommandConfig`.
    pub fn from_config(cfg: &CommandConfig) -> Self {
        Self {
            cmd: cfg.cmd.clone(),
            args: cfg.args.clone(),
            timeout: Duration::from_millis(cfg.timeout_ms),
            working_dir: cfg.working_dir.clone(),
        }
    }
}

#[async_trait]
impl Validator for CommandValidator {
    fn name(&self) -> &'static str {
        "command"
    }

    async fn validate(&self, ctx: &ValidationContext) -> Result<(), Vec<ValidationIssue>> {
        let Some(cmd_str) = &self.cmd else {
            return Ok(());
        };
        if cmd_str.trim().is_empty() {
            return Ok(());
        }

        let mut command = build_command(cmd_str, &self.args);
        if let Some(dir) = ctx.workspace_root.as_ref().or(self.working_dir.as_ref()) {
            command.current_dir(dir);
        }
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        #[cfg(unix)]
        command.process_group(0);

        let mut child = match command.spawn() {
            Ok(c) => c,
            Err(err) => {
                return Err(vec![ValidationIssue::new(
                    self.name(),
                    None,
                    format!("failed to spawn command `{cmd_str}`: {err}"),
                    true,
                )]);
            }
        };

        let child_pid = child.id();
        let stdout_pipe = child.stdout.take();
        let stderr_pipe = child.stderr.take();

        let wait_fut = async move {
            let stdout_task = tokio::spawn(read_bounded(stdout_pipe));
            let stderr_task = tokio::spawn(read_bounded(stderr_pipe));
            let status = child.wait().await;
            let stdout = stdout_task.await.unwrap_or_default();
            let stderr = stderr_task.await.unwrap_or_default();
            (status, stdout, stderr)
        };

        match tokio::time::timeout(self.timeout, wait_fut).await {
            Err(_) => {
                terminate_process_group(child_pid);
                Err(vec![ValidationIssue::new(
                    self.name(),
                    None,
                    format!(
                        "command `{cmd_str}` timed out after {}ms",
                        self.timeout.as_millis()
                    ),
                    true,
                )])
            }
            Ok((Err(err), _, _)) => Err(vec![ValidationIssue::new(
                self.name(),
                None,
                format!("failed waiting for command `{cmd_str}`: {err}"),
                true,
            )]),
            Ok((Ok(status), stdout, stderr)) => {
                if status.success() {
                    return Ok(());
                }
                let issues = parse_command_failure(cmd_str, status.code(), &stdout, &stderr);
                Err(issues)
            }
        }
    }
}

fn build_command(cmd_str: &str, args: &[String]) -> Command {
    if !args.is_empty() {
        let mut c = Command::new(cmd_str);
        c.args(args);
        return c;
    }

    let needs_shell = cmd_str.chars().any(|ch| {
        matches!(
            ch,
            '|' | '&' | ';' | '>' | '<' | '$' | '(' | ')' | '"' | '\''
        )
    });
    if !needs_shell {
        let mut parts = cmd_str.split_whitespace();
        if let Some(program) = parts.next() {
            let mut c = Command::new(program);
            c.args(parts);
            return c;
        }
    }

    #[cfg(unix)]
    {
        let mut c = Command::new("sh");
        c.arg("-c").arg(cmd_str);
        c
    }
    #[cfg(windows)]
    {
        let mut c = Command::new("cmd");
        c.arg("/C").arg(cmd_str);
        c
    }
}

#[cfg(unix)]
fn terminate_process_group(pid: Option<u32>) {
    if let Some(pgid) = pid {
        // Negative PID targets the entire process group created via `process_group(0)`.
        let _ = std::process::Command::new("kill")
            .args(["-9", &format!("-{pgid}")])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

#[cfg(not(unix))]
fn terminate_process_group(_pid: Option<u32>) {}

async fn read_bounded<R>(pipe: Option<R>) -> String
where
    R: tokio::io::AsyncRead + Unpin,
{
    use tokio::io::AsyncReadExt;

    let Some(mut reader) = pipe else {
        return String::new();
    };
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 2048];
    let mut truncated = false;

    loop {
        match reader.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if buf.len() < MAX_CAPTURED_BYTES {
                    let remaining = MAX_CAPTURED_BYTES - buf.len();
                    let take = n.min(remaining);
                    buf.extend_from_slice(&chunk[..take]);
                    if take < n {
                        truncated = true;
                    }
                } else {
                    truncated = true;
                }
            }
        }
    }

    let mut text = String::from_utf8_lossy(&buf).into_owned();
    if truncated {
        text.push_str("\n...[truncated]");
    }
    text
}

fn parse_command_failure(
    cmd_str: &str,
    exit_code: Option<i32>,
    stdout: &str,
    stderr: &str,
) -> Vec<ValidationIssue> {
    let cargo_issues = parse_cargo_json_diagnostics(stdout);
    if !cargo_issues.is_empty() {
        return cargo_issues;
    }

    let details = if !stderr.trim().is_empty() {
        stderr.trim().to_string()
    } else if !stdout.trim().is_empty() {
        stdout.trim().to_string()
    } else {
        format!("command `{cmd_str}` exited with status {exit_code:?}")
    };

    vec![ValidationIssue::new("command", None, details, false)]
}

fn parse_cargo_json_diagnostics(stdout: &str) -> Vec<ValidationIssue> {
    let mut issues = Vec::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with('{') {
            continue;
        }
        let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) else {
            continue;
        };
        if val.get("reason").and_then(|r| r.as_str()) != Some("compiler-message") {
            continue;
        }
        let Some(msg) = val.get("message") else {
            continue;
        };
        if msg.get("level").and_then(|l| l.as_str()) != Some("error") {
            continue;
        }

        let path = msg
            .get("spans")
            .and_then(|s| s.as_array())
            .and_then(|arr| arr.first())
            .and_then(|span| {
                let file = span.get("file_name")?.as_str()?;
                let line = span.get("line_start")?.as_u64()?;
                let col = span.get("column_start")?.as_u64()?;
                Some(format!("{file}:{line}:{col}"))
            });

        let text = msg
            .get("rendered")
            .and_then(|r| r.as_str())
            .or_else(|| msg.get("message").and_then(|m| m.as_str()))
            .unwrap_or("compiler error")
            .trim()
            .to_string();

        issues.push(ValidationIssue::new("command", path, text, false));
    }
    issues
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn command_validator_passes_captures_stderr_and_kills_on_timeout() {
        // Generous upper bound: a cold process spawn on a Windows CI runner can take seconds.
        let pass_v = CommandValidator::from_config(&CommandConfig {
            cmd: Some("echo ok".to_string()),
            args: Vec::new(),
            timeout_ms: 30_000,
            working_dir: None,
        });
        pass_v
            .validate(&ValidationContext::default())
            .await
            .unwrap();

        let fail_v = CommandValidator::from_config(&CommandConfig {
            cmd: Some("sh".to_string()),
            args: vec!["-c".to_string(), "echo boom >&2; exit 1".to_string()],
            timeout_ms: 30_000,
            working_dir: None,
        });
        let issues = fail_v
            .validate(&ValidationContext::default())
            .await
            .unwrap_err();
        assert_eq!(issues[0].validator, "command");
        assert!(issues[0].message.contains("boom"));

        let slow_v = CommandValidator::from_config(&CommandConfig {
            cmd: Some("sleep 5".to_string()),
            args: Vec::new(),
            timeout_ms: 100,
            working_dir: None,
        });
        let start = std::time::Instant::now();
        let issues = slow_v
            .validate(&ValidationContext::default())
            .await
            .unwrap_err();
        assert!(start.elapsed() < Duration::from_secs(2));
        assert!(issues[0].fatal);
        assert!(issues[0].message.contains("timed out"));
    }

    #[test]
    fn parses_cargo_json_compiler_errors() {
        let sample = r#"{"reason":"compiler-message","message":{"level":"error","message":"mismatched types","rendered":"error[E0308]: mismatched types","spans":[{"file_name":"src/main.rs","line_start":10,"column_start":5}]}}"#;
        let issues = parse_cargo_json_diagnostics(sample);
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0].path.as_deref(), Some("src/main.rs:10:5"));
        assert!(issues[0].message.contains("mismatched types"));
    }
}
