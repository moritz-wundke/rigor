use async_trait::async_trait;
use rigor_core::{ValidationContext, ValidationIssue, Validator};
use tree_sitter::{Node, Parser};

use crate::extract::extract_blocks_for_context;

const UNITY_FORBIDDEN_DOMAIN_BASES: &[&str] =
    &["MonoBehaviour", "ScriptableObject", "NetworkBehaviour"];

/// Enforces Unity Editor/Runtime preprocessor isolation (`#if UNITY_EDITOR`)
/// and `/Domain/` / `/Simulation/` engine purity using `tree-sitter-c-sharp` + preprocessor stack.
pub struct UnitySeparationGate;

impl Default for UnitySeparationGate {
    fn default() -> Self {
        Self
    }
}

#[async_trait]
impl Validator for UnitySeparationGate {
    fn name(&self) -> &'static str {
        "unity-separation"
    }

    async fn validate(&self, ctx: &ValidationContext) -> Result<(), Vec<ValidationIssue>> {
        let blocks = extract_blocks_for_context(ctx);
        let raw_path = ctx
            .file_path
            .as_deref()
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|| "script.cs".to_string());
        let lower_path = raw_path.to_ascii_lowercase();
        let in_editor_dir = lower_path.contains("/editor/") || lower_path.starts_with("editor/");
        let in_pure_domain = lower_path.contains("/domain/")
            || lower_path.starts_with("domain/")
            || lower_path.contains("/simulation/")
            || lower_path.starts_with("simulation/");

        let mut issues = Vec::new();
        for block in blocks {
            if block.lang != "c_sharp" {
                continue;
            }
            let mut parser = Parser::new();
            if parser
                .set_language(&tree_sitter_c_sharp::LANGUAGE.into())
                .is_err()
            {
                continue;
            }
            let Some(tree) = parser.parse(&block.content, None) else {
                continue;
            };

            let editor_guarded_lines = compute_unity_editor_guard_map(&block.content);
            inspect_node(
                self.name(),
                tree.root_node(),
                &block.content,
                &raw_path,
                block.start_line,
                in_editor_dir,
                in_pure_domain,
                &editor_guarded_lines,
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

/// Computes for each 0-based line index whether `#if UNITY_EDITOR` is currently active on the stack.
fn compute_unity_editor_guard_map(source: &str) -> Vec<bool> {
    let mut stack: Vec<bool> = Vec::new();
    let mut guarded = Vec::new();

    for raw_line in source.lines() {
        let trimmed = raw_line.trim();
        if let Some(cond) = trimmed.strip_prefix("#if") {
            let cond = cond.trim();
            let is_editor = cond_requires_unity_editor(cond);
            stack.push(is_editor);
        } else if let Some(cond) = trimmed.strip_prefix("#elif") {
            let cond = cond.trim();
            if let Some(top) = stack.last_mut() {
                *top = cond_requires_unity_editor(cond);
            }
        } else if trimmed.starts_with("#else") {
            if let Some(top) = stack.last_mut() {
                // Switching from `#if UNITY_EDITOR` to `#else` drops the editor guard.
                *top = false;
            }
        } else if trimmed.starts_with("#endif") {
            stack.pop();
        }
        guarded.push(stack.iter().any(|&v| v));
    }
    guarded
}

fn cond_requires_unity_editor(cond: &str) -> bool {
    cond.contains("UNITY_EDITOR") && !cond.contains("!UNITY_EDITOR")
}

#[allow(clippy::too_many_arguments)]
fn inspect_node(
    validator: &str,
    node: Node<'_>,
    source: &str,
    label: &str,
    start_line: usize,
    in_editor_dir: bool,
    in_pure_domain: bool,
    guarded_lines: &[bool],
    issues: &mut Vec<ValidationIssue>,
) {
    let row = node.start_position().row;
    let col = node.start_position().column + 1;
    let loc = Some(format!("{label}:{}:{col}", start_line + row));
    let is_editor_guarded = guarded_lines.get(row).copied().unwrap_or(false);

    match node.kind() {
        "using_directive" => {
            let text = node_text(node, source);
            let touches_editor = text.contains("UnityEditor");
            let touches_engine = text.contains("UnityEngine");

            if touches_editor && !in_editor_dir && !is_editor_guarded {
                issues.push(
                    ValidationIssue::new(
                        validator,
                        loc.clone(),
                        "Unguarded `UnityEditor` using directive leaks into runtime build".to_string(),
                        true,
                    )
                    .with_rule_id("UNITY_EDITOR_LEAK")
                    .with_remediation_hint("Wrap inside `#if UNITY_EDITOR ... #endif` or move file into an `/Editor/` folder"),
                );
            }
            if in_pure_domain && (touches_engine || touches_editor) {
                issues.push(
                    ValidationIssue::new(
                        validator,
                        loc,
                        "Pure `/Domain/` or `/Simulation/` script must not import `UnityEngine` or `UnityEditor`".to_string(),
                        true,
                    )
                    .with_rule_id("UNITY_DOMAIN_PURITY")
                    .with_remediation_hint("Keep Domain/Simulation pure C# free of engine dependencies"),
                );
            }
            return;
        }
        "member_access_expression" | "qualified_name" => {
            let text = node_text(node, source);
            if text.starts_with("UnityEditor.") && !in_editor_dir && !is_editor_guarded {
                issues.push(
                    ValidationIssue::new(
                        validator,
                        loc,
                        format!("Unguarded `{text}` usage will fail player builds"),
                        true,
                    )
                    .with_rule_id("UNITY_EDITOR_LEAK")
                    .with_remediation_hint("Wrap inside `#if UNITY_EDITOR ... #endif`"),
                );
                return;
            }
        }
        "class_declaration" if in_pure_domain => {
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                if child.kind() == "base_list" {
                    let base_text = node_text(child, source);
                    if UNITY_FORBIDDEN_DOMAIN_BASES
                        .iter()
                        .any(|b| base_text.contains(b))
                    {
                        let pos = child.start_position();
                        issues.push(
                            ValidationIssue::new(
                                validator,
                                Some(format!("{label}:{}:{}", start_line + pos.row, pos.column + 1)),
                                format!(
                                    "Pure `/Domain/` or `/Simulation/` class must not inherit Unity engine base `{base_text}`"
                                ),
                                true,
                            )
                            .with_rule_id("UNITY_DOMAIN_INHERITANCE")
                            .with_remediation_hint("Use plain C# types/interfaces in Domain/Simulation"),
                        );
                    }
                }
            }
        }
        _ => {}
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        inspect_node(
            validator,
            child,
            source,
            label,
            start_line,
            in_editor_dir,
            in_pure_domain,
            guarded_lines,
            issues,
        );
    }
}

fn node_text<'a>(node: Node<'_>, source: &'a str) -> &'a str {
    source
        .get(node.start_byte()..node.end_byte())
        .unwrap_or("")
        .trim()
}
