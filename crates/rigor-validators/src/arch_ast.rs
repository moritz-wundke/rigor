use async_trait::async_trait;
use rigor_core::{ArchAstConfig, ArchAstRuleConfig, ValidationContext, ValidationIssue, Validator};
use tree_sitter::{Parser, Query, QueryCursor, StreamingIterator};

use crate::ast::tree_sitter_language;
use crate::extract::{extract_blocks_for_context, normalize_language};

/// Configurable Tree-sitter S-expression architectural validator (`TreeSitterGate`).
pub struct TreeSitterGate {
    rules: Vec<ArchAstRuleConfig>,
}

impl TreeSitterGate {
    /// Constructs a `TreeSitterGate` from `[validators.arch_ast]` configuration.
    pub fn from_config(cfg: &ArchAstConfig) -> Self {
        Self {
            rules: cfg.deny_patterns.clone(),
        }
    }

    /// Constructs a `TreeSitterGate` directly from explicit S-expression deny rules.
    pub fn new(rules: Vec<ArchAstRuleConfig>) -> Self {
        Self { rules }
    }

    /// Built-in default Rust safety rules (bans `.unwrap()` and `unsafe` blocks).
    pub fn default_rust_safety() -> Self {
        Self::new(vec![
            ArchAstRuleConfig {
                id: "RUST_NO_UNWRAP".to_string(),
                language: "rust".to_string(),
                query: r#"((call_expression function: (field_expression field: (field_identifier) @violation)) (#eq? @violation "unwrap"))"#.to_string(),
                message: "Avoid calling `.unwrap()` directly".to_string(),
                remediation_hint: Some("Propagate error with `?` or use `.ok_or(...)` / `expect(...)` with justification".to_string()),
                fatal: false,
            },
            ArchAstRuleConfig {
                id: "RUST_NO_UNSAFE".to_string(),
                language: "rust".to_string(),
                query: "(unsafe_block) @violation".to_string(),
                message: "`unsafe` block disallowed by architectural policy".to_string(),
                remediation_hint: Some("Use safe Rust abstractions or isolate inside an approved crate".to_string()),
                fatal: true,
            },
        ])
    }
}

#[async_trait]
impl Validator for TreeSitterGate {
    fn name(&self) -> &'static str {
        "arch_ast"
    }

    async fn validate(&self, ctx: &ValidationContext) -> Result<(), Vec<ValidationIssue>> {
        if self.rules.is_empty() {
            return Ok(());
        }

        let blocks = extract_blocks_for_context(ctx);
        let file_label = ctx
            .file_path
            .as_deref()
            .and_then(|p| p.to_str())
            .map(str::to_string);

        let mut issues = Vec::new();
        for block in blocks {
            let Some(ts_lang) = tree_sitter_language(&block.lang) else {
                continue;
            };
            let label = file_label.as_deref().unwrap_or(&block.lang);

            let matching_rules: Vec<&ArchAstRuleConfig> = self
                .rules
                .iter()
                .filter(|r| normalize_language(&r.language) == block.lang)
                .collect();
            if matching_rules.is_empty() {
                continue;
            }

            let mut parser = Parser::new();
            if parser.set_language(&ts_lang).is_err() {
                continue;
            }
            let Some(tree) = parser.parse(&block.content, None) else {
                continue;
            };

            let src_bytes = block.content.as_bytes();
            for rule in matching_rules {
                let query = match Query::new(&ts_lang, &rule.query) {
                    Ok(q) => q,
                    Err(err) => {
                        issues.push(
                            ValidationIssue::new(
                                self.name(),
                                Some(label.to_string()),
                                format!("invalid tree-sitter query for rule `{}`: {err}", rule.id),
                                true,
                            )
                            .with_rule_id(&rule.id),
                        );
                        continue;
                    }
                };

                let violation_idx = query.capture_index_for_name("violation");
                let mut cursor = QueryCursor::new();
                let mut matches = cursor.matches(&query, tree.root_node(), src_bytes);

                while let Some(m) = matches.next() {
                    let target_capture = violation_idx
                        .and_then(|idx| m.captures.iter().find(|c| c.index == idx))
                        .or_else(|| m.captures.first());
                    let Some(cap) = target_capture else {
                        continue;
                    };
                    let pos = cap.node.start_position();
                    let line = block.start_line + pos.row;
                    let col = pos.column + 1;

                    let mut issue = ValidationIssue::new(
                        self.name(),
                        Some(format!("{label}:{line}:{col}")),
                        format!("[{}] {}", rule.id, rule.message),
                        rule.fatal,
                    )
                    .with_rule_id(&rule.id);
                    if let Some(hint) = &rule.remediation_hint {
                        issue = issue.with_remediation_hint(hint);
                    }
                    issues.push(issue);
                }
            }
        }

        if issues.is_empty() {
            Ok(())
        } else {
            Err(issues)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    #[tokio::test]
    async fn tree_sitter_gate_catches_unwrap_and_unsafe_with_line_col() {
        let gate = TreeSitterGate::default_rust_safety();
        let ctx = ValidationContext {
            candidate: "fn ok() -> i32 { 1 }\nfn bad(v: Option<i32>) -> i32 {\n    unsafe { 1 };\n    v.unwrap()\n}\n".to_string(),
            file_path: Some(PathBuf::from("src/lib.rs")),
            ..Default::default()
        };

        let issues = gate.validate(&ctx).await.unwrap_err();
        assert_eq!(issues.len(), 2);
        assert!(issues
            .iter()
            .any(|i| i.rule_id.as_deref() == Some("RUST_NO_UNSAFE")
                && i.path.as_deref() == Some("src/lib.rs:3:5")));
        assert!(issues
            .iter()
            .any(|i| i.rule_id.as_deref() == Some("RUST_NO_UNWRAP")
                && i.path.as_deref() == Some("src/lib.rs:4:7")));
    }
}
