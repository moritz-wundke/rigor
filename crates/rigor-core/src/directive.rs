use std::path::{Component, Path};
use std::str::FromStr;

use base64::Engine as _;

use crate::config::{LevelPolicy, ModelsConfig, RigorConfig};
use crate::error::CoreError;
use crate::types::{FailMode, RigorLevel};

/// Effective resolved policy for a single execution turn.
#[derive(Debug, Clone, PartialEq)]
pub struct EffectivePolicy {
    pub level: RigorLevel,
    pub fail_mode: FailMode,
    pub policy: LevelPolicy,
    pub models: ModelsConfig,
    pub schema: Option<serde_json::Value>,
}

/// Resolves the effective policy using strict precedence (highest wins):
/// 1. `prompt_directive` (`/rigor L3`, `/strict 2`)
/// 2. `cli_or_header_level` (`--level` or `X-Rigor-Level`)
/// 3. `config.default.level` (project `rigor.toml` -> global `config.toml` -> built-in default)
pub fn resolve_effective_policy(
    config: &RigorConfig,
    cli_or_header_level: Option<RigorLevel>,
    prompt_directive: Option<RigorLevel>,
) -> EffectivePolicy {
    resolve_effective_policy_with_overrides(
        config,
        cli_or_header_level,
        prompt_directive,
        None,
        None,
    )
}

/// Resolves the effective policy with optional `FailMode` and JSON Schema overrides
/// (e.g., from HTTP `X-Rigor-Fail-Mode` / `X-Rigor-Schema` headers or CLI flags).
pub fn resolve_effective_policy_with_overrides(
    config: &RigorConfig,
    cli_or_header_level: Option<RigorLevel>,
    prompt_directive: Option<RigorLevel>,
    fail_mode_override: Option<FailMode>,
    schema_override: Option<serde_json::Value>,
) -> EffectivePolicy {
    let level = prompt_directive
        .or(cli_or_header_level)
        .unwrap_or(config.default.level);
    let fail_mode = fail_mode_override.unwrap_or(config.default.fail_mode);
    let policy = config.levels.policy_for(level);
    let schema = schema_override.or_else(|| config.validators.schema.inline.clone());

    EffectivePolicy {
        level,
        fail_mode,
        policy,
        models: config.models.clone(),
        schema,
    }
}

/// Parses and strips `/rigor <level>` or `/strict <level>` directives from a user prompt.
///
/// Directives inside fenced markdown code blocks (`` ``` `` or `~~~`) and inline backtick spans
/// are ignored and preserved verbatim. If multiple valid directives appear, the last one wins.
/// If no valid directive is found, the original prompt is returned unchanged.
pub fn parse_prompt_directive(prompt: &str) -> (Option<RigorLevel>, String) {
    let mut detected: Option<RigorLevel> = None;
    let mut fence: Option<(char, usize)> = None;
    let mut out_lines: Vec<String> = Vec::new();
    let mut any_stripped = false;

    for raw_line in prompt.split_inclusive('\n') {
        let (line_body, line_ending) = split_line_ending(raw_line);

        if let Some((fence_char, fence_len)) = fence {
            if is_closing_fence(line_body, fence_char, fence_len) {
                fence = None;
            }
            out_lines.push(raw_line.to_string());
            continue;
        }

        if let Some((fence_char, fence_len)) = detect_opening_fence(line_body) {
            fence = Some((fence_char, fence_len));
            out_lines.push(raw_line.to_string());
            continue;
        }

        let (line_level, stripped_line, changed) = strip_directives_on_line(line_body);
        if let Some(lvl) = line_level {
            detected = Some(lvl);
        }

        if changed {
            any_stripped = true;
            if !stripped_line.trim().is_empty() {
                out_lines.push(format!("{stripped_line}{line_ending}"));
            }
            // If the line became blank solely because we stripped a directive, omit the whole line.
        } else {
            out_lines.push(raw_line.to_string());
        }
    }

    if !any_stripped {
        return (None, prompt.to_string());
    }

    let mut cleaned = out_lines.concat();
    // If the final line was dropped, the previous line may still carry a trailing newline
    // that only existed to separate it from the directive line.
    if !prompt.ends_with('\n') && cleaned.ends_with('\n') {
        if cleaned.ends_with("\r\n") {
            cleaned.truncate(cleaned.len() - 2);
        } else {
            cleaned.pop();
        }
    }

    (detected, cleaned)
}

/// Parses an `X-Rigor-Level` header value.
pub fn parse_level_header(value: &str) -> Result<RigorLevel, CoreError> {
    RigorLevel::from_str(value)
}

/// Parses an `X-Rigor-Fail-Mode` header value.
pub fn parse_fail_mode_header(value: &str) -> Result<FailMode, CoreError> {
    FailMode::from_str(value)
}

/// Parses an `X-Rigor-Schema` header or CLI schema value.
///
/// Supports:
/// 1. Raw JSON (`{...}` or `[...]`)
/// 2. Base64-encoded JSON
/// 3. Validated relative file path inside `workspace_root` (rejects traversal outside root).
pub fn parse_schema_override(
    raw: &str,
    workspace_root: Option<&Path>,
) -> Result<serde_json::Value, CoreError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(CoreError::Directive("schema override is empty".to_string()));
    }

    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        return serde_json::from_str(trimmed)
            .map_err(|e| CoreError::Directive(format!("invalid inline JSON schema: {e}")));
    }

    if let Ok(decoded) = base64::engine::general_purpose::STANDARD.decode(trimmed) {
        if let Ok(val) = serde_json::from_slice::<serde_json::Value>(&decoded) {
            return Ok(val);
        }
    }

    let root = workspace_root.ok_or_else(|| {
        CoreError::Directive(
            "schema override is neither valid JSON/base64 nor allowed as a file path without workspace_root"
                .to_string(),
        )
    })?;

    let rel = Path::new(trimmed);
    if rel.is_absolute()
        || rel.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err(CoreError::Directive(format!(
            "schema path `{trimmed}` must be a relative path inside the workspace"
        )));
    }

    let canonical_root = std::fs::canonicalize(root)
        .map_err(|e| CoreError::Directive(format!("failed to resolve workspace root: {e}")))?;
    let target = canonical_root.join(rel);
    let canonical_target = std::fs::canonicalize(&target).map_err(|e| {
        CoreError::Directive(format!("failed to resolve schema path `{trimmed}`: {e}"))
    })?;

    if !canonical_target.starts_with(&canonical_root) {
        return Err(CoreError::Directive(format!(
            "schema path `{trimmed}` escapes workspace root"
        )));
    }

    let bytes = std::fs::read(&canonical_target).map_err(|e| {
        CoreError::Directive(format!("failed to read schema file `{trimmed}`: {e}"))
    })?;
    serde_json::from_slice(&bytes)
        .map_err(|e| CoreError::Directive(format!("invalid JSON in schema file `{trimmed}`: {e}")))
}

fn split_line_ending(line: &str) -> (&str, &str) {
    if let Some(stripped) = line.strip_suffix("\r\n") {
        (stripped, "\r\n")
    } else if let Some(stripped) = line.strip_suffix('\n') {
        (stripped, "\n")
    } else {
        (line, "")
    }
}

fn detect_opening_fence(line: &str) -> Option<(char, usize)> {
    let trimmed = line.trim_start();
    let first = trimmed.chars().next()?;
    if first != '`' && first != '~' {
        return None;
    }
    let len = trimmed.bytes().take_while(|&b| b == first as u8).count();
    if len >= 3 {
        // Backtick info strings cannot contain backticks in CommonMark.
        if first == '`' && trimmed[len..].contains('`') {
            return None;
        }
        Some((first, len))
    } else {
        None
    }
}

fn is_closing_fence(line: &str, fence_char: char, min_len: usize) -> bool {
    let trimmed = line.trim_start();
    let len = trimmed
        .bytes()
        .take_while(|&b| b == fence_char as u8)
        .count();
    len >= min_len && trimmed[len..].trim().is_empty()
}

fn strip_directives_on_line(line: &str) -> (Option<RigorLevel>, String, bool) {
    let bytes = line.as_bytes();
    let mut i = 0;
    let mut in_inline_code = false;
    let mut backtick_run = 0usize;
    let mut found_spans: Vec<(usize, usize, RigorLevel)> = Vec::new();

    while i < bytes.len() {
        if bytes[i] == b'`' {
            let run = bytes[i..].iter().take_while(|&&b| b == b'`').count();
            if !in_inline_code {
                in_inline_code = true;
                backtick_run = run;
            } else if run == backtick_run {
                in_inline_code = false;
                backtick_run = 0;
            }
            i += run;
            continue;
        }

        if !in_inline_code && bytes[i] == b'/' {
            let at_boundary = i == 0 || bytes[i - 1].is_ascii_whitespace();
            if at_boundary {
                if let Some((end_idx, level)) = try_parse_directive_at(&line[i..]) {
                    found_spans.push((i, i + end_idx, level));
                    i += end_idx;
                    continue;
                }
            }
        }

        // Advance by one UTF-8 character.
        let ch_len = line[i..].chars().next().map_or(1, char::len_utf8);
        i += ch_len;
    }

    if found_spans.is_empty() {
        return (None, line.to_string(), false);
    }

    let last_level = found_spans.last().map(|(_, _, lvl)| *lvl);
    let mut result = String::with_capacity(line.len());
    let mut cursor = 0usize;

    for (start, end, _) in found_spans {
        let prefix = &line[cursor..start];
        result.push_str(prefix);

        // Trim extra horizontal whitespace created at the splice point.
        let had_leading_space = result.ends_with([' ', '\t']);
        let rest = &line[end..];
        let trailing_ws_len = rest
            .bytes()
            .take_while(|b| *b == b' ' || *b == b'\t')
            .count();

        if result.trim().is_empty() && cursor == 0 {
            // Directive was at the start of the line; also drop whitespace right after it.
            result.clear();
            cursor = end + trailing_ws_len;
        } else if had_leading_space && trailing_ws_len > 0 {
            // Collapse whitespace on both sides to the single space before the directive.
            cursor = end + trailing_ws_len;
        } else if had_leading_space && rest.trim().is_empty() {
            // Directive was at the end of the line; trim whitespace preceding it.
            while result.ends_with([' ', '\t']) {
                result.pop();
            }
            cursor = end + trailing_ws_len;
        } else {
            cursor = end;
        }
    }
    result.push_str(&line[cursor..]);
    let trimmed_end = result.trim_end_matches([' ', '\t']).to_string();

    (last_level, trimmed_end, true)
}

fn try_parse_directive_at(slice: &str) -> Option<(usize, RigorLevel)> {
    let cmd_len = if slice.len() >= 6 && slice[..6].eq_ignore_ascii_case("/rigor") {
        6
    } else if slice.len() >= 7 && slice[..7].eq_ignore_ascii_case("/strict") {
        7
    } else {
        return None;
    };

    let after_cmd = &slice[cmd_len..];
    let ws_len = after_cmd
        .bytes()
        .take_while(|&b| b == b' ' || b == b'\t')
        .count();
    if ws_len == 0 {
        return None;
    }

    let arg_start = cmd_len + ws_len;
    let arg_slice = &slice[arg_start..];
    let arg_len = arg_slice
        .bytes()
        .take_while(|b| !b.is_ascii_whitespace())
        .count();
    if arg_len == 0 {
        return None;
    }

    let level_token = &arg_slice[..arg_len];
    let level = RigorLevel::from_str(level_token).ok()?;
    Some((arg_start + arg_len, level))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn directive_parser_extracts_and_strips_cleanly() {
        let (lvl, cleaned) = parse_prompt_directive("/rigor L3\nImplement a parser");
        assert_eq!(lvl, Some(RigorLevel::L3));
        assert_eq!(cleaned, "Implement a parser");

        let (lvl, cleaned) = parse_prompt_directive("Please /strict 2 validate this JSON");
        assert_eq!(lvl, Some(RigorLevel::L2));
        assert_eq!(cleaned, "Please validate this JSON");

        let (lvl, cleaned) = parse_prompt_directive("Summarize this\n/rigor off");
        assert_eq!(lvl, Some(RigorLevel::Off));
        assert_eq!(cleaned, "Summarize this");

        let (lvl, cleaned) = parse_prompt_directive("Line 1\n  /strict 4  \nLine 2");
        assert_eq!(lvl, Some(RigorLevel::L4));
        assert_eq!(cleaned, "Line 1\nLine 2");
    }

    #[test]
    fn directive_parser_ignores_fenced_and_inline_code_blocks() {
        let prompt = "Here is an example:\n```markdown\n/rigor L3\n```\nExplain it.";
        let (lvl, cleaned) = parse_prompt_directive(prompt);
        assert_eq!(lvl, None);
        assert_eq!(cleaned, prompt);

        let inline_prompt = "What does `/strict 4` do in chat?";
        let (lvl, cleaned) = parse_prompt_directive(inline_prompt);
        assert_eq!(lvl, None);
        assert_eq!(cleaned, inline_prompt);
    }

    #[test]
    fn directive_parser_ignores_paths_and_invalid_levels() {
        let path_prompt = "Check docs/rigor L3 notes and /rigor unknown";
        let (lvl, cleaned) = parse_prompt_directive(path_prompt);
        assert_eq!(lvl, None);
        assert_eq!(cleaned, path_prompt);
    }

    #[test]
    fn directive_parser_handles_crlf_tilde_fences_and_multiple_directives() {
        let tilde_prompt = "Example:\n~~~\n/rigor L4\n~~~\nActual /strict 1 task";
        let (lvl, cleaned) = parse_prompt_directive(tilde_prompt);
        assert_eq!(lvl, Some(RigorLevel::L1));
        assert_eq!(cleaned, "Example:\n~~~\n/rigor L4\n~~~\nActual task");

        let crlf_prompt = "/rigor L1\r\nWrite code /strict 3";
        let (lvl, cleaned) = parse_prompt_directive(crlf_prompt);
        assert_eq!(lvl, Some(RigorLevel::L3));
        assert_eq!(cleaned, "Write code");

        let only_directive = "/rigor off";
        let (lvl, cleaned) = parse_prompt_directive(only_directive);
        assert_eq!(lvl, Some(RigorLevel::Off));
        assert_eq!(cleaned, "");
    }

    #[test]
    fn precedence_prompt_overrides_header_overrides_config() {
        let mut cfg = RigorConfig::default();
        cfg.default.level = RigorLevel::L1;

        // Config fallback
        let p = resolve_effective_policy(&cfg, None, None);
        assert_eq!(p.level, RigorLevel::L1);

        // Header/CLI overrides config
        let p = resolve_effective_policy(&cfg, Some(RigorLevel::L2), None);
        assert_eq!(p.level, RigorLevel::L2);

        // Prompt directive overrides Header/CLI and config
        let p = resolve_effective_policy(&cfg, Some(RigorLevel::L2), Some(RigorLevel::L4));
        assert_eq!(p.level, RigorLevel::L4);
        assert_eq!(p.policy.consensus_samples, Some(3));
    }

    #[test]
    fn schema_override_supports_raw_base64_and_safe_relative_paths() {
        let raw = r#"{"type":"object"}"#;
        assert_eq!(
            parse_schema_override(raw, None).unwrap(),
            serde_json::json!({"type": "object"})
        );

        let b64 = base64::engine::general_purpose::STANDARD.encode(raw);
        assert_eq!(
            parse_schema_override(&b64, None).unwrap(),
            serde_json::json!({"type": "object"})
        );

        let dir = TempDir::new().unwrap();
        let schemas = dir.path().join("schemas");
        std::fs::create_dir_all(&schemas).unwrap();
        std::fs::write(schemas.join("out.json"), raw).unwrap();

        assert_eq!(
            parse_schema_override("schemas/out.json", Some(dir.path())).unwrap(),
            serde_json::json!({"type": "object"})
        );

        // Traversal and absolute paths must be rejected
        assert!(parse_schema_override("../secret.json", Some(dir.path())).is_err());
        assert!(parse_schema_override("/etc/passwd", Some(dir.path())).is_err());
        assert!(parse_schema_override("schemas/out.json", None).is_err());
    }
}
