use async_trait::async_trait;
use rigor_core::{ValidationContext, ValidationIssue, Validator};
use tree_sitter::{Node, Parser};

use crate::extract::extract_blocks_for_context;

const HOT_LOOP_METHODS: &[&str] = &["Update", "FixedUpdate", "LateUpdate"];
const UNITY_BEHAVIOUR_BASES: &[&str] = &["MonoBehaviour", "ScriptableObject", "NetworkBehaviour"];

const ALLOWED_VALUE_TYPES: &[&str] = &[
    "Vector2",
    "Vector3",
    "Vector4",
    "Vector2Int",
    "Vector3Int",
    "Quaternion",
    "Color",
    "Color32",
    "Matrix4x4",
    "Ray",
    "Ray2D",
    "RaycastHit",
    "RaycastHit2D",
    "Bounds",
    "BoundsInt",
    "Rect",
    "RectInt",
    "LayerMask",
    "RangeInt",
];

const LINQ_METHODS: &[&str] = &[
    "Where",
    "Select",
    "SelectMany",
    "ToList",
    "ToArray",
    "ToDictionary",
    "FirstOrDefault",
    "First",
    "SingleOrDefault",
    "Any",
    "All",
    "OrderBy",
    "OrderByDescending",
    "GroupBy",
];

const FIND_METHODS: &[&str] = &[
    "Find",
    "FindWithTag",
    "FindGameObjectsWithTag",
    "FindObjectOfType",
    "FindObjectsOfType",
    "FindFirstObjectByType",
    "FindAnyObjectByType",
];

/// AST validator (`tree-sitter-c-sharp`) enforcing Unity performance and encapsulation rules:
/// - Bans `GetComponent*`, `Camera.main`, `Find*`, LINQ, and heap allocations in hot loops (`Update`/`FixedUpdate`/`LateUpdate`)
/// - Bans public mutable fields on `MonoBehaviour`/`ScriptableObject`/`NetworkBehaviour` classes
pub struct UnityCSharpGate;

impl Default for UnityCSharpGate {
    fn default() -> Self {
        Self
    }
}

#[async_trait]
impl Validator for UnityCSharpGate {
    fn name(&self) -> &'static str {
        "unity-csharp"
    }

    async fn validate(&self, ctx: &ValidationContext) -> Result<(), Vec<ValidationIssue>> {
        let blocks = extract_blocks_for_context(ctx);
        let label = ctx
            .file_path
            .as_deref()
            .and_then(|p| p.to_str())
            .unwrap_or("script.cs")
            .to_string();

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
            walk_node(
                self.name(),
                tree.root_node(),
                &block.content,
                &label,
                block.start_line,
                false,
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

fn walk_node(
    validator: &str,
    node: Node<'_>,
    source: &str,
    label: &str,
    start_line: usize,
    in_unity_behaviour: bool,
    issues: &mut Vec<ValidationIssue>,
) {
    match node.kind() {
        "class_declaration" => {
            let is_behaviour = class_inherits_unity_behaviour(node, source);
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                walk_node(
                    validator,
                    child,
                    source,
                    label,
                    start_line,
                    is_behaviour,
                    issues,
                );
            }
        }
        "method_declaration" => {
            let method_name = node
                .child_by_field_name("name")
                .map(|n| node_text(n, source))
                .unwrap_or("");
            if HOT_LOOP_METHODS.contains(&method_name) {
                if let Some(body) = node.child_by_field_name("body") {
                    scan_hot_loop(
                        validator,
                        body,
                        method_name,
                        source,
                        label,
                        start_line,
                        issues,
                    );
                }
            } else {
                let mut cursor = node.walk();
                for child in node.children(&mut cursor) {
                    walk_node(
                        validator,
                        child,
                        source,
                        label,
                        start_line,
                        in_unity_behaviour,
                        issues,
                    );
                }
            }
        }
        "field_declaration" if in_unity_behaviour => {
            check_unity_field_mutability(validator, node, source, label, start_line, issues);
        }
        _ => {
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                walk_node(
                    validator,
                    child,
                    source,
                    label,
                    start_line,
                    in_unity_behaviour,
                    issues,
                );
            }
        }
    }
}

fn scan_hot_loop(
    validator: &str,
    node: Node<'_>,
    method_name: &str,
    source: &str,
    label: &str,
    start_line: usize,
    issues: &mut Vec<ValidationIssue>,
) {
    let pos = node.start_position();
    let loc = Some(format!(
        "{label}:{}:{}",
        start_line + pos.row,
        pos.column + 1
    ));

    match node.kind() {
        "invocation_expression" => {
            if let Some(func) = node.child_by_field_name("function") {
                let func_text = node_text(func, source);
                let leaf_name = rightmost_ident(func_text);
                if leaf_name.starts_with("GetComponent") {
                    issues.push(
                        ValidationIssue::new(
                            validator,
                            loc,
                            format!("`{leaf_name}()` called inside `{method_name}()` causes repeated reflection/component lookup"),
                            false,
                        )
                        .with_rule_id("UNITY_HOTLOOP_GETCOMPONENT")
                        .with_remediation_hint("Cache the component reference inside Awake() or Start()"),
                    );
                } else if FIND_METHODS.contains(&leaf_name) {
                    issues.push(
                        ValidationIssue::new(
                            validator,
                            loc,
                            format!("`{func_text}()` called inside `{method_name}()` scans scene objects every frame"),
                            false,
                        )
                        .with_rule_id("UNITY_HOTLOOP_FIND")
                        .with_remediation_hint("Cache scene references at initialization or inject via SerializeField"),
                    );
                } else if LINQ_METHODS.contains(&leaf_name) {
                    issues.push(
                        ValidationIssue::new(
                            validator,
                            loc,
                            format!("LINQ `{leaf_name}()` inside `{method_name}()` allocates enumerators/closures on GC heap"),
                            false,
                        )
                        .with_rule_id("UNITY_HOTLOOP_LINQ")
                        .with_remediation_hint("Replace LINQ query with a manual zero-allocation loop"),
                    );
                }
            }
        }
        "member_access_expression" => {
            let text = node_text(node, source);
            if text == "Camera.main" {
                issues.push(
                    ValidationIssue::new(
                        validator,
                        loc,
                        format!("`Camera.main` accessed inside `{method_name}()` triggers tag lookup every frame"),
                        false,
                    )
                    .with_rule_id("UNITY_HOTLOOP_CAMERA_MAIN")
                    .with_remediation_hint("Cache `Camera.main` in Awake()/Start()"),
                );
            }
        }
        "object_creation_expression" => {
            if let Some(ty) = node.child_by_field_name("type") {
                let ty_text = node_text(ty, source).trim();
                let base_ty = ty_text
                    .split('<')
                    .next()
                    .unwrap_or(ty_text)
                    .rsplit('.')
                    .next()
                    .unwrap_or(ty_text)
                    .trim();
                if !ALLOWED_VALUE_TYPES.contains(&base_ty) {
                    issues.push(
                        ValidationIssue::new(
                            validator,
                            loc,
                            format!("Heap allocation `new {ty_text}(...)` inside `{method_name}()` risks GC spikes"),
                            false,
                        )
                        .with_rule_id("UNITY_HOTLOOP_ALLOC")
                        .with_remediation_hint("Pre-allocate and reuse collections/objects outside the hot loop"),
                    );
                }
            }
        }
        "array_creation_expression" | "implicit_array_creation_expression" => {
            issues.push(
                ValidationIssue::new(
                    validator,
                    loc,
                    format!("Array heap allocation inside `{method_name}()` risks GC spikes"),
                    false,
                )
                .with_rule_id("UNITY_HOTLOOP_ALLOC")
                .with_remediation_hint(
                    "Pre-allocate buffers as cached fields or use NonAlloc APIs",
                ),
            );
        }
        _ => {}
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        scan_hot_loop(
            validator,
            child,
            method_name,
            source,
            label,
            start_line,
            issues,
        );
    }
}

fn check_unity_field_mutability(
    validator: &str,
    node: Node<'_>,
    source: &str,
    label: &str,
    start_line: usize,
    issues: &mut Vec<ValidationIssue>,
) {
    let text = node_text(node, source);
    let mut is_public = false;
    let mut is_immutable_or_static = false;
    let mut cursor = node.walk();

    for child in node.children(&mut cursor) {
        if child.kind() == "modifier" {
            let m = node_text(child, source);
            if m == "public" {
                is_public = true;
            } else if matches!(m, "const" | "static" | "readonly") {
                is_immutable_or_static = true;
            }
        }
    }

    if is_public && !is_immutable_or_static && !text.contains("[NonSerialized]") {
        let pos = node.start_position();
        issues.push(
            ValidationIssue::new(
                validator,
                Some(format!(
                    "{label}:{}:{}",
                    start_line + pos.row,
                    pos.column + 1
                )),
                "Public mutable field on Unity Behaviour/ScriptableObject breaks encapsulation"
                    .to_string(),
                false,
            )
            .with_rule_id("UNITY_PUBLIC_MUTABLE_FIELD")
            .with_remediation_hint(
                "Use `[SerializeField] private` or a property `{ get; private set; }`",
            ),
        );
    }
}

fn class_inherits_unity_behaviour(class_node: Node<'_>, source: &str) -> bool {
    let mut cursor = class_node.walk();
    for child in class_node.children(&mut cursor) {
        if child.kind() == "base_list" {
            let text = node_text(child, source);
            if UNITY_BEHAVIOUR_BASES.iter().any(|b| text.contains(b)) {
                return true;
            }
        }
    }
    false
}

fn rightmost_ident(expr: &str) -> &str {
    let without_generic = expr.split('<').next().unwrap_or(expr).trim();
    without_generic
        .rsplit('.')
        .next()
        .unwrap_or(without_generic)
        .trim()
}

fn node_text<'a>(node: Node<'_>, source: &'a str) -> &'a str {
    source
        .get(node.start_byte()..node.end_byte())
        .unwrap_or("")
        .trim()
}
