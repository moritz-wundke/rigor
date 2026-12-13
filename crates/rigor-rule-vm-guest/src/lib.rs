//! Wasm Rule VM Guest for portable distilled Rigor validation packs.
//!
//! Compiles to `cdylib` (`wasm32-wasip1`) for execution inside `WasmValidator` and as `rlib`
//! so host tests and `rigor-distill` can evaluate the exact same rule schemas natively.

use regex::Regex;
use rhai::{Dynamic, Engine, Scope};
use serde::{Deserialize, Serialize};

/// Name of the W3C Wasm custom section storing [`RulePackManifest`] JSON.
pub const RIGOR_RULES_SECTION: &str = "rigor_rules_v1";

/// Input JSON structure passed from `WasmValidator` into `validate`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GuestValidationInput {
    pub candidate: String,
    #[serde(default)]
    pub file_path: Option<String>,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub config: serde_json::Value,
}

/// Output JSON structure returned from `validate` to `WasmValidator`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuestValidationOutput {
    pub passed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pack_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pack_version: Option<String>,
    #[serde(default)]
    pub issues: Vec<GuestValidationIssue>,
}

/// Structured rule violation returned by a distilled or custom Wasm pack.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuestValidationIssue {
    pub validator: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rule_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remediation_hint: Option<String>,
    pub fatal: bool,
}

/// Portable rule pack manifest embedded in Wasm custom section `rigor_rules_v1`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RulePackManifest {
    pub pack_name: String,
    #[serde(default = "default_version")]
    pub pack_version: String,
    #[serde(default)]
    pub rules: Vec<PackRule>,
}

fn default_version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

/// Single deterministic invariant inside a [`RulePackManifest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackRule {
    pub id: String,
    #[serde(default = "default_glob")]
    pub path_glob: String,
    pub evaluator: RuleEvaluator,
    pub message: String,
    #[serde(default)]
    pub remediation_hint: Option<String>,
    #[serde(default = "default_true")]
    pub fatal: bool,
}

fn default_glob() -> String {
    "*".to_string()
}

const fn default_true() -> bool {
    true
}

/// Supported deterministic evaluation strategies inside `rigor-rule-vm-guest`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RuleEvaluator {
    ContainsDeny { needle: String },
    RegexDeny { pattern: String },
    Rhai { script: String },
}

/// Evaluates every applicable rule in `manifest` against `input`.
pub fn evaluate_manifest(
    manifest: &RulePackManifest,
    input: &GuestValidationInput,
) -> GuestValidationOutput {
    let mut issues = Vec::new();

    for rule in &manifest.rules {
        if !path_matches_glob(input.file_path.as_deref(), &rule.path_glob) {
            continue;
        }
        if let Some((detail, match_line)) = evaluate_single_rule(rule, input) {
            let path = match (&input.file_path, match_line) {
                (Some(fp), Some(line)) => Some(format!("{fp}:{line}")),
                (Some(fp), None) => Some(fp.clone()),
                (None, _) => None,
            };
            issues.push(GuestValidationIssue {
                validator: manifest.pack_name.clone(),
                rule_id: Some(rule.id.clone()),
                path,
                message: detail,
                remediation_hint: rule.remediation_hint.clone(),
                fatal: rule.fatal,
            });
        }
    }

    GuestValidationOutput {
        passed: issues.is_empty(),
        pack_name: Some(manifest.pack_name.clone()),
        pack_version: Some(manifest.pack_version.clone()),
        issues,
    }
}

/// Validates a [`RulePackManifest`] at build time, catching empty identifiers, duplicate rule IDs,
/// invalid regular expressions, and Rhai syntax errors before emitting a `.wasm` pack.
pub fn validate_manifest(manifest: &RulePackManifest) -> Result<(), String> {
    if manifest.pack_name.trim().is_empty() {
        return Err("pack_name must not be empty".to_string());
    }
    if manifest.rules.is_empty() {
        return Err(format!(
            "pack `{}` must define at least one rule",
            manifest.pack_name
        ));
    }

    let rhai_engine = Engine::new();
    let mut seen_ids = std::collections::BTreeSet::new();
    for rule in &manifest.rules {
        let id = rule.id.trim();
        if id.is_empty() {
            return Err("rule `id` must not be empty".to_string());
        }
        if !seen_ids.insert(id.to_string()) {
            return Err(format!("duplicate rule id `{id}` in pack manifest"));
        }
        if rule.message.trim().is_empty() {
            return Err(format!("rule `{id}` must provide a non-empty `message`"));
        }
        match &rule.evaluator {
            RuleEvaluator::ContainsDeny { needle } => {
                if needle.is_empty() {
                    return Err(format!(
                        "rule `{id}` (`contains_deny`) must have a non-empty `needle`"
                    ));
                }
            }
            RuleEvaluator::RegexDeny { pattern } => {
                if pattern.is_empty() {
                    return Err(format!(
                        "rule `{id}` (`regex_deny`) must have a non-empty `pattern`"
                    ));
                }
                Regex::new(pattern)
                    .map_err(|e| format!("rule `{id}` has invalid regex `{pattern}`: {e}"))?;
            }
            RuleEvaluator::Rhai { script } => {
                if script.trim().is_empty() {
                    return Err(format!(
                        "rule `{id}` (`rhai`) must have a non-empty `script`"
                    ));
                }
                rhai_engine
                    .compile(script)
                    .map_err(|e| format!("rule `{id}` has invalid Rhai script: {e}"))?;
            }
        }
    }
    Ok(())
}

fn line_number_at(text: &str, byte_offset: usize) -> usize {
    let clamped = byte_offset.min(text.len());
    1 + text.as_bytes()[..clamped]
        .iter()
        .filter(|&&b| b == b'\n')
        .count()
}

fn evaluate_single_rule(
    rule: &PackRule,
    input: &GuestValidationInput,
) -> Option<(String, Option<usize>)> {
    match &rule.evaluator {
        RuleEvaluator::ContainsDeny { needle } => {
            if !needle.is_empty() {
                input.candidate.find(needle).map(|idx| {
                    (
                        rule.message.clone(),
                        Some(line_number_at(&input.candidate, idx)),
                    )
                })
            } else {
                None
            }
        }
        RuleEvaluator::RegexDeny { pattern } => match Regex::new(pattern) {
            Ok(re) => re.find(&input.candidate).map(|m| {
                (
                    format!("{} (matched `{}`)", rule.message, m.as_str().trim()),
                    Some(line_number_at(&input.candidate, m.start())),
                )
            }),
            Err(err) => Some((format!("invalid rule regex `{pattern}`: {err}"), None)),
        },
        RuleEvaluator::Rhai { script } => evaluate_rhai(rule, script, input).map(|msg| (msg, None)),
    }
}

fn evaluate_rhai(rule: &PackRule, script: &str, input: &GuestValidationInput) -> Option<String> {
    let mut engine = Engine::new();
    engine.set_max_operations(50_000);
    engine.set_max_expr_depths(32, 16);

    let mut scope = Scope::new();
    scope.push("code", input.candidate.clone());
    scope.push("candidate", input.candidate.clone());
    scope.push(
        "file_path",
        input.file_path.as_deref().unwrap_or("").to_string(),
    );
    scope.push(
        "language",
        input.language.as_deref().unwrap_or("").to_string(),
    );

    let cfg_value = if input.config.is_null() {
        serde_json::json!({})
    } else {
        input.config.clone()
    };
    if let Ok(cfg_dyn) = rhai::serde::to_dynamic(&cfg_value) {
        scope.push("config", cfg_dyn);
    }

    if let Ok(parsed_json) = serde_json::from_str::<serde_json::Value>(&input.candidate) {
        if let Ok(dyn_val) = rhai::serde::to_dynamic(&parsed_json) {
            scope.push("output", dyn_val);
        }
    }

    match engine.eval_with_scope::<Dynamic>(&mut scope, script) {
        Ok(val) => {
            if let Ok(b) = val.as_bool() {
                if b {
                    None
                } else {
                    Some(rule.message.clone())
                }
            } else if let Ok(s) = val.into_string() {
                if s.trim().is_empty() {
                    None
                } else {
                    Some(s)
                }
            } else {
                None
            }
        }
        Err(err) => Some(format!("{}: {err}", rule.message)),
    }
}

/// Matches an optional path against a simple glob (`*`, `**`, `*.ext`, `dir/*.ext`,
/// comma-separated patterns, or `{ext1,ext2}` alternatives).
pub fn path_matches_glob(path: Option<&str>, glob: &str) -> bool {
    let g = glob.trim();
    if g.is_empty() || g == "*" || g == "**/*" {
        return true;
    }
    let Some(raw_path) = path.map(str::trim).filter(|s| !s.is_empty()) else {
        return true;
    };

    let patterns = expand_glob_alternatives(g);
    if patterns.len() > 1 {
        return patterns
            .iter()
            .any(|alt| path_matches_single_glob(raw_path, alt));
    }
    path_matches_single_glob(raw_path, g)
}

fn expand_glob_alternatives(glob: &str) -> Vec<String> {
    if let (Some(open), Some(close)) = (glob.find('{'), glob.find('}')) {
        if open < close {
            let prefix = &glob[..open];
            let suffix = &glob[close + 1..];
            return glob[open + 1..close]
                .split(',')
                .map(|part| format!("{prefix}{}{suffix}", part.trim()))
                .filter(|s| !s.is_empty())
                .collect();
        }
    }
    if glob.contains(',') {
        return glob
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
    }
    vec![glob.to_string()]
}

fn path_matches_single_glob(raw_path: &str, g: &str) -> bool {
    let norm_path = raw_path.replace('\\', "/");
    let norm_path = norm_path.strip_prefix("./").unwrap_or(&norm_path);
    let norm_glob = g.trim().replace('\\', "/");
    let norm_glob = norm_glob.strip_prefix("./").unwrap_or(&norm_glob);

    if let Some(ext_glob) = norm_glob.strip_prefix("*.") {
        return norm_path
            .rsplit('.')
            .next()
            .is_some_and(|ext| ext == ext_glob && norm_path.contains('.'));
    }

    let regex_str = glob_to_regex(norm_glob);
    Regex::new(&regex_str).is_ok_and(|re| re.is_match(norm_path))
}

fn glob_to_regex(glob: &str) -> String {
    let mut out = String::from("^");
    let chars: Vec<char> = glob.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        match chars[i] {
            '*' => {
                if i + 1 < chars.len() && chars[i + 1] == '*' {
                    out.push_str(".*");
                    i += 2;
                    if i < chars.len() && chars[i] == '/' {
                        i += 1;
                    }
                } else {
                    out.push_str("[^/]*");
                    i += 1;
                }
            }
            '?' => {
                out.push_str("[^/]");
                i += 1;
            }
            c => {
                if "\\.+^$|()[]{}".contains(c) {
                    out.push('\\');
                }
                out.push(c);
                i += 1;
            }
        }
    }
    out.push('$');
    out
}

/// Extracts a named W3C WebAssembly Custom Section (`0x00`) payload from raw `.wasm` bytes.
pub fn extract_custom_section(wasm_bytes: &[u8], target_name: &str) -> Option<Vec<u8>> {
    if wasm_bytes.len() < 8 || &wasm_bytes[..8] != b"\0asm\x01\0\0\0" {
        return None;
    }

    let mut pos = 8usize;
    while pos < wasm_bytes.len() {
        let section_id = wasm_bytes[pos];
        pos += 1;
        let (section_len, next_pos) = read_leb128_u32(wasm_bytes, pos)?;
        pos = next_pos;
        let end = pos.checked_add(section_len as usize)?;
        if end > wasm_bytes.len() {
            return None;
        }

        if section_id == 0 {
            let section_data = &wasm_bytes[pos..end];
            let (name_len, name_start) = read_leb128_u32(section_data, 0)?;
            let name_end = name_start.checked_add(name_len as usize)?;
            if name_end <= section_data.len() {
                let name = std::str::from_utf8(&section_data[name_start..name_end]).ok()?;
                if name == target_name {
                    return Some(section_data[name_end..].to_vec());
                }
            }
        }
        pos = end;
    }
    None
}

fn read_leb128_u32(bytes: &[u8], start: usize) -> Option<(u32, usize)> {
    let mut result: u32 = 0;
    let mut shift: u32 = 0;
    let mut idx = start;
    loop {
        let byte = *bytes.get(idx)?;
        idx += 1;
        let low = u32::from(byte & 0x7F);
        if shift >= 32 || (shift == 28 && low > 0x0F) {
            return None;
        }
        result |= low << shift;
        if byte & 0x80 == 0 {
            return Some((result, idx));
        }
        shift += 7;
    }
}

#[cfg(target_arch = "wasm32")]
mod wasm_entry {
    use extism_pdk::{config, host_fn, plugin_fn, FnResult};

    use super::{
        evaluate_manifest, extract_custom_section, GuestValidationInput, RulePackManifest,
        RIGOR_RULES_SECTION,
    };

    #[host_fn]
    extern "ExtismHost" {
        fn rigor_get_own_wasm_bytes() -> Vec<u8>;
    }

    #[plugin_fn]
    pub fn validate(input_json: String) -> FnResult<String> {
        let input: GuestValidationInput = serde_json::from_str(&input_json)?;
        let manifest_json = match config::get("rigor_manifest")? {
            Some(s) => s,
            None => {
                let own_bytes = unsafe { rigor_get_own_wasm_bytes()? };
                let raw =
                    extract_custom_section(&own_bytes, RIGOR_RULES_SECTION).ok_or_else(|| {
                        anyhow::anyhow!("missing `{RIGOR_RULES_SECTION}` custom section")
                    })?;
                String::from_utf8(raw)?
            }
        };

        let manifest: RulePackManifest = serde_json::from_str(&manifest_json)?;
        let out = evaluate_manifest(&manifest, &input);
        Ok(serde_json::to_string(&out)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glob_matching_supports_wildcards_and_extensions() {
        assert!(path_matches_glob(Some("src/api/orders.rs"), "src/api/*.rs"));
        assert!(!path_matches_glob(
            Some("src/api/orders.py"),
            "src/api/*.rs"
        ));
        assert!(path_matches_glob(Some("src/a/b/c.rs"), "**/*.rs"));
        assert!(path_matches_glob(Some("foo.cs"), "*.cs"));
        assert!(path_matches_glob(None, "src/api/*.rs"));
    }

    #[test]
    fn evaluates_contains_regex_and_rhai_rules() {
        let manifest = RulePackManifest {
            pack_name: "distilled_invariants".to_string(),
            pack_version: "0.1.0".to_string(),
            rules: vec![
                PackRule {
                    id: "no_unwrap".to_string(),
                    path_glob: "*.rs".to_string(),
                    evaluator: RuleEvaluator::ContainsDeny {
                        needle: ".unwrap()".to_string(),
                    },
                    message: "Avoid .unwrap() in production code".to_string(),
                    remediation_hint: Some("Use ? or expect()".to_string()),
                    fatal: false,
                },
                PackRule {
                    id: "no_todo_macro".to_string(),
                    path_glob: "*.rs".to_string(),
                    evaluator: RuleEvaluator::RegexDeny {
                        pattern: r"todo!\s*\(".to_string(),
                    },
                    message: "Unfinished todo!() macro".to_string(),
                    remediation_hint: None,
                    fatal: true,
                },
                PackRule {
                    id: "rhai_no_sleep".to_string(),
                    path_glob: "*.rs".to_string(),
                    evaluator: RuleEvaluator::Rhai {
                        script: r#"!code.contains("std::thread::sleep")"#.to_string(),
                    },
                    message: "Blocking sleep prohibited".to_string(),
                    remediation_hint: None,
                    fatal: false,
                },
            ],
        };

        let bad = evaluate_manifest(
            &manifest,
            &GuestValidationInput {
                candidate: "fn f() { x.unwrap(); todo!(); std::thread::sleep(d); }".to_string(),
                file_path: Some("src/lib.rs".to_string()),
                language: Some("rust".to_string()),
                config: serde_json::Value::Null,
            },
        );
        assert!(!bad.passed);
        assert_eq!(bad.issues.len(), 3);

        let ok = evaluate_manifest(
            &manifest,
            &GuestValidationInput {
                candidate: "fn f() -> Result<(), E> { Ok(()) }".to_string(),
                file_path: Some("src/lib.rs".to_string()),
                language: Some("rust".to_string()),
                config: serde_json::Value::Null,
            },
        );
        assert!(ok.passed);
        assert!(ok.issues.is_empty());
    }

    #[test]
    fn evaluates_rhai_config_brace_globs_line_numbers_and_manifest_validation() {
        assert!(path_matches_glob(
            Some("k8s/deployment.yaml"),
            "*.{yaml,yml}"
        ));
        assert!(path_matches_glob(Some("k8s/service.yml"), "*.{yaml,yml}"));
        assert!(!path_matches_glob(Some("src/main.rs"), "*.{yaml,yml}"));

        let manifest = RulePackManifest {
            pack_name: "k8s_guard".to_string(),
            pack_version: "0.1.0".to_string(),
            rules: vec![
                PackRule {
                    id: "K8S_NO_LATEST".to_string(),
                    path_glob: "*.{yaml,yml}".to_string(),
                    evaluator: RuleEvaluator::RegexDeny {
                        pattern: r"image:\s*[^\s#]+:latest\b".to_string(),
                    },
                    message: "Unpinned :latest tag is disallowed".to_string(),
                    remediation_hint: Some("Pin an immutable version tag".to_string()),
                    fatal: true,
                },
                PackRule {
                    id: "K8S_REGISTRY".to_string(),
                    path_glob: "*.{yaml,yml}".to_string(),
                    evaluator: RuleEvaluator::Rhai {
                        script: r#"
                            let prefix = if "allowed_registry" in config { config.allowed_registry } else { "" };
                            if prefix != "" && !candidate.contains(prefix) {
                                return `image must use registry ${prefix}`;
                            }
                            true
                        "#
                        .to_string(),
                    },
                    message: "Disallowed container registry".to_string(),
                    remediation_hint: None,
                    fatal: true,
                },
            ],
        };

        assert!(validate_manifest(&manifest).is_ok());

        // Line 3 matches `:latest`, and `config.allowed_registry` triggers custom message
        let out = evaluate_manifest(
            &manifest,
            &GuestValidationInput {
                candidate: "apiVersion: v1\nkind: Pod\nimage: nginx:latest\n".to_string(),
                file_path: Some("k8s/pod.yaml".to_string()),
                language: Some("yaml".to_string()),
                config: serde_json::json!({ "allowed_registry": "ghcr.io/acme/" }),
            },
        );
        assert!(!out.passed);
        assert_eq!(out.issues.len(), 2);
        assert_eq!(out.issues[0].path.as_deref(), Some("k8s/pod.yaml:3"));
        assert!(out.issues[1]
            .message
            .contains("image must use registry ghcr.io/acme/"));

        // Null config defaults cleanly to an empty map `{}` without Rhai runtime error
        let out_null_cfg = evaluate_manifest(
            &manifest,
            &GuestValidationInput {
                candidate: "apiVersion: v1\nkind: Pod\nimage: nginx:1.27.0\n".to_string(),
                file_path: Some("k8s/pod.yaml".to_string()),
                language: Some("yaml".to_string()),
                config: serde_json::Value::Null,
            },
        );
        assert!(out_null_cfg.passed);

        // Invalid regex is caught by validate_manifest
        let bad_manifest = RulePackManifest {
            pack_name: "bad".to_string(),
            pack_version: "0.1.0".to_string(),
            rules: vec![PackRule {
                id: "BAD_RE".to_string(),
                path_glob: "*".to_string(),
                evaluator: RuleEvaluator::RegexDeny {
                    pattern: "[unclosed".to_string(),
                },
                message: "bad".to_string(),
                remediation_hint: None,
                fatal: true,
            }],
        };
        assert!(validate_manifest(&bad_manifest).is_err());
    }
}
