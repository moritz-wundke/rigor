use std::collections::BTreeSet;

use async_trait::async_trait;
use rigor_core::{AstConfig, ValidationContext, ValidationIssue, Validator};
use tree_sitter::{Language, Node, Parser};

use crate::extract::{extract_blocks_for_context, normalize_language};

/// Multi-language tree-sitter syntax validator (`rust`, `python`, `typescript`/`tsx`, `json`).
pub struct AstValidator {
    languages: BTreeSet<String>,
}

impl AstValidator {
    /// Creates an `AstValidator` filtering to the languages configured in `AstConfig`.
    pub fn from_config(cfg: &AstConfig) -> Self {
        let mut languages = BTreeSet::new();
        for lang in &cfg.languages {
            let norm = normalize_language(lang);
            if norm == "typescript" {
                languages.insert("tsx".to_string());
            }
            languages.insert(norm);
        }
        Self { languages }
    }
}

#[async_trait]
impl Validator for AstValidator {
    fn name(&self) -> &'static str {
        "ast"
    }

    async fn validate(&self, ctx: &ValidationContext) -> Result<(), Vec<ValidationIssue>> {
        let blocks = extract_blocks_for_context(ctx);
        let file_label = ctx
            .file_path
            .as_deref()
            .and_then(|p| p.to_str())
            .map(str::to_string);

        let mut issues = Vec::new();
        for block in blocks {
            if !self.languages.contains(&block.lang) {
                continue;
            }
            let Some(ts_lang) = tree_sitter_language(&block.lang) else {
                continue;
            };
            let label = file_label.as_deref().unwrap_or(&block.lang);
            collect_syntax_errors(
                &block.content,
                ts_lang,
                label,
                block.start_line,
                &mut issues,
            );
        }

        if issues.is_empty() {
            Ok(())
        } else {
            Err(issues)
        }
    }
}

pub(crate) fn tree_sitter_language(lang: &str) -> Option<Language> {
    match lang {
        "rust" => Some(tree_sitter_rust::LANGUAGE.into()),
        "python" => Some(tree_sitter_python::LANGUAGE.into()),
        "typescript" => Some(tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into()),
        "tsx" => Some(tree_sitter_typescript::LANGUAGE_TSX.into()),
        "json" => Some(tree_sitter_json::LANGUAGE.into()),
        "c_sharp" => Some(tree_sitter_c_sharp::LANGUAGE.into()),
        _ => None,
    }
}

fn collect_syntax_errors(
    source: &str,
    language: Language,
    label: &str,
    start_line: usize,
    issues: &mut Vec<ValidationIssue>,
) {
    let mut parser = Parser::new();
    if parser.set_language(&language).is_err() {
        issues.push(ValidationIssue::new(
            "ast",
            Some(label.to_string()),
            "failed to initialize tree-sitter grammar".to_string(),
            true,
        ));
        return;
    }

    let Some(tree) = parser.parse(source, None) else {
        issues.push(ValidationIssue::new(
            "ast",
            Some(label.to_string()),
            "tree-sitter failed to parse candidate".to_string(),
            true,
        ));
        return;
    };

    let root = tree.root_node();
    if !root.has_error() {
        return;
    }

    let mut stack: Vec<Node<'_>> = vec![root];
    while let Some(node) = stack.pop() {
        if node.is_error() || node.is_missing() {
            let pos = node.start_position();
            let line = start_line + pos.row;
            let col = pos.column + 1;
            let snippet = node_snippet(source, &node);
            let message = if node.is_missing() {
                format!("missing syntax token `{}` near `{snippet}`", node.kind())
            } else {
                format!("syntax error near `{snippet}`")
            };
            issues.push(ValidationIssue::new(
                "ast",
                Some(format!("{label}:{line}:{col}")),
                message,
                false,
            ));
            // Do not descend into children of an already-reported ERROR node.
            continue;
        }

        if node.has_error() {
            let mut cursor = node.walk();
            let children: Vec<_> = node.children(&mut cursor).collect();
            for child in children.into_iter().rev() {
                if child.has_error() || child.is_error() || child.is_missing() {
                    stack.push(child);
                }
            }
        }
    }
}

fn node_snippet(source: &str, node: &Node<'_>) -> String {
    let start = node.start_byte().min(source.len());
    let end = node.end_byte().min(source.len());
    let raw = source
        .get(start..end)
        .unwrap_or("")
        .lines()
        .next()
        .unwrap_or("")
        .trim();
    if raw.is_empty() {
        node.kind().to_string()
    } else if raw.chars().count() > 48 {
        let truncated: String = raw.chars().take(48).collect();
        format!("{truncated}...")
    } else {
        raw.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all_langs_validator() -> AstValidator {
        AstValidator::from_config(&AstConfig::default())
    }

    #[tokio::test]
    async fn validates_rust_python_typescript_and_json() {
        let v = all_langs_validator();

        for (lang, valid, broken) in [
            (
                "rust",
                "fn add(a: i32, b: i32) -> i32 { a + b }",
                "fn add(a: i32 -> { }",
            ),
            (
                "python",
                "def greet(name):\n    return f'hi {name}'",
                "def greet(:\n    pass",
            ),
            ("typescript", "const x: number = 42;", "const x: number = ;"),
            ("json", r#"{"a": [1, 2, 3]}"#, r#"{"a": [1, 2,]}"#),
        ] {
            let ok_ctx = ValidationContext {
                candidate: valid.to_string(),
                language: Some(lang.to_string()),
                ..Default::default()
            };
            assert!(v.validate(&ok_ctx).await.is_ok(), "{lang} valid failed");

            let bad_ctx = ValidationContext {
                candidate: broken.to_string(),
                language: Some(lang.to_string()),
                ..Default::default()
            };
            let issues = v.validate(&bad_ctx).await.unwrap_err();
            assert!(!issues.is_empty(), "{lang} broken should fail");
            assert_eq!(issues[0].validator, "ast");
            let path = issues[0].path.as_deref().unwrap();
            assert!(
                path.starts_with(&format!("{lang}:")),
                "unexpected path `{path}` for {lang}"
            );
        }
    }
}
