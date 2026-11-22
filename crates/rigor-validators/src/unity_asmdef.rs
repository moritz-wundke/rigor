use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use rigor_core::{ValidationContext, ValidationIssue, Validator};
use serde::Deserialize;

const SKIP_DIRS: &[&str] = &[
    "Library",
    "Temp",
    "Logs",
    "obj",
    "target",
    ".git",
    "node_modules",
];

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AsmdefManifest {
    name: String,
    #[serde(default)]
    references: Vec<String>,
    #[serde(default)]
    include_platforms: Vec<String>,
}

#[derive(Debug, Clone)]
struct AsmNode {
    name: String,
    path: PathBuf,
    references: Vec<String>,
    is_editor: bool,
    is_test: bool,
    layer: Option<(u8, &'static str)>,
}

/// Deterministic Unity Assembly Definition (`.asmdef`) graph validator:
/// - 3-color DFS dependency cycle detection
/// - Unidirectional architecture layer checks (`Core <- Domain/Simulation <- Gameplay <- UI`)
/// - Runtime-to-Editor and Production-to-Test isolation
pub struct UnityAsmdefGate;

impl Default for UnityAsmdefGate {
    fn default() -> Self {
        Self
    }
}

#[async_trait]
impl Validator for UnityAsmdefGate {
    fn name(&self) -> &'static str {
        "unity-asmdef"
    }

    async fn validate(&self, ctx: &ValidationContext) -> Result<(), Vec<ValidationIssue>> {
        let mut nodes: BTreeMap<String, AsmNode> = BTreeMap::new();

        if let Some(root) = &ctx.workspace_root {
            collect_workspace_asmdefs(root, root, &mut nodes);
        }

        let is_candidate_asmdef = ctx
            .file_path
            .as_deref()
            .and_then(|p| p.extension())
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("asmdef"));

        if is_candidate_asmdef {
            let rel_path = ctx
                .file_path
                .clone()
                .unwrap_or_else(|| PathBuf::from("candidate.asmdef"));
            match serde_json::from_str::<AsmdefManifest>(&ctx.candidate) {
                Ok(manifest) => {
                    let node = build_asm_node(manifest, rel_path);
                    nodes.insert(node.name.clone(), node);
                }
                Err(err) => {
                    return Err(vec![ValidationIssue::new(
                        self.name(),
                        Some(rel_path.display().to_string()),
                        format!("Invalid Unity .asmdef JSON: {err}"),
                        true,
                    )
                    .with_rule_id("UNITY_ASMDEF_JSON")]);
                }
            }
        }

        if nodes.is_empty() {
            return Ok(());
        }

        let mut issues = Vec::new();
        detect_cycles(self.name(), &nodes, &mut issues);
        check_edges(self.name(), &nodes, &mut issues);

        if issues.is_empty() {
            Ok(())
        } else {
            Err(issues)
        }
    }
}

fn collect_workspace_asmdefs(root: &Path, dir: &Path, out: &mut BTreeMap<String, AsmNode>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if SKIP_DIRS.contains(&name) {
                continue;
            }
            collect_workspace_asmdefs(root, &path, out);
            continue;
        }
        if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("asmdef"))
        {
            if let Ok(raw) = fs::read_to_string(&path) {
                if let Ok(manifest) = serde_json::from_str::<AsmdefManifest>(&raw) {
                    let rel = path.strip_prefix(root).unwrap_or(&path).to_path_buf();
                    let node = build_asm_node(manifest, rel);
                    out.insert(node.name.clone(), node);
                }
            }
        }
    }
}

fn build_asm_node(manifest: AsmdefManifest, path: PathBuf) -> AsmNode {
    let norm_path = path
        .to_string_lossy()
        .replace('\\', "/")
        .to_ascii_lowercase();
    let lower_name = manifest.name.to_ascii_lowercase();

    let is_editor = manifest
        .include_platforms
        .iter()
        .any(|p| p.eq_ignore_ascii_case("Editor"))
        || lower_name.contains(".editor")
        || lower_name.ends_with("editor")
        || norm_path.contains("/editor/");

    let is_test = lower_name.ends_with(".tests")
        || lower_name.ends_with(".test")
        || lower_name.contains(".tests.")
        || norm_path.contains("/tests/");

    let layer = classify_layer(&lower_name, &norm_path);

    AsmNode {
        name: manifest.name,
        path,
        references: manifest.references,
        is_editor,
        is_test,
        layer,
    }
}

fn classify_layer(lower_name: &str, norm_path: &str) -> Option<(u8, &'static str)> {
    if lower_name.contains(".core") || lower_name.ends_with("core") || norm_path.contains("/core/")
    {
        Some((0, "Core"))
    } else if lower_name.contains(".domain")
        || lower_name.contains(".simulation")
        || norm_path.contains("/domain/")
        || norm_path.contains("/simulation/")
    {
        Some((1, "Domain/Simulation"))
    } else if lower_name.contains(".gameplay")
        || lower_name.contains(".features")
        || norm_path.contains("/gameplay/")
    {
        Some((2, "Gameplay"))
    } else if lower_name.contains(".ui")
        || lower_name.ends_with("ui")
        || lower_name.contains(".presentation")
        || norm_path.contains("/ui/")
    {
        Some((3, "UI"))
    } else {
        None
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Color {
    White,
    Gray,
    Black,
}

fn detect_cycles(
    validator: &str,
    nodes: &BTreeMap<String, AsmNode>,
    issues: &mut Vec<ValidationIssue>,
) {
    let mut color: BTreeMap<&str, Color> =
        nodes.keys().map(|k| (k.as_str(), Color::White)).collect();
    let mut stack: Vec<String> = Vec::new();
    let mut reported_cycles: Vec<String> = Vec::new();

    for name in nodes.keys() {
        if color.get(name.as_str()) == Some(&Color::White) {
            dfs_cycle(
                validator,
                name,
                nodes,
                &mut color,
                &mut stack,
                &mut reported_cycles,
                issues,
            );
        }
    }
}

fn dfs_cycle<'a>(
    validator: &str,
    current: &'a str,
    nodes: &'a BTreeMap<String, AsmNode>,
    color: &mut BTreeMap<&'a str, Color>,
    stack: &mut Vec<String>,
    reported: &mut Vec<String>,
    issues: &mut Vec<ValidationIssue>,
) {
    color.insert(current, Color::Gray);
    stack.push(current.to_string());

    if let Some(node) = nodes.get(current) {
        for dep in &node.references {
            match color.get(dep.as_str()).copied() {
                Some(Color::Gray) => {
                    if let Some(pos) = stack.iter().position(|s| s == dep) {
                        let mut cycle_nodes = stack[pos..].to_vec();
                        cycle_nodes.push(dep.clone());
                        let cycle_str = cycle_nodes.join(" -> ");
                        let canonical_key = {
                            let mut sorted = stack[pos..].to_vec();
                            sorted.sort();
                            sorted.join("|")
                        };
                        if !reported.contains(&canonical_key) {
                            reported.push(canonical_key);
                            issues.push(
                                ValidationIssue::new(
                                    validator,
                                    Some(node.path.display().to_string()),
                                    format!("Circular assembly dependency detected: {cycle_str}"),
                                    true,
                                )
                                .with_rule_id("UNITY_ASMDEF_CYCLE")
                                .with_remediation_hint(
                                    "Break the dependency cycle by extracting shared interfaces into a lower Core assembly",
                                ),
                            );
                        }
                    }
                }
                Some(Color::White) => {
                    dfs_cycle(validator, dep, nodes, color, stack, reported, issues);
                }
                _ => {}
            }
        }
    }

    stack.pop();
    color.insert(current, Color::Black);
}

fn check_edges(
    validator: &str,
    nodes: &BTreeMap<String, AsmNode>,
    issues: &mut Vec<ValidationIssue>,
) {
    for node in nodes.values() {
        for dep_name in &node.references {
            let dep_lower = dep_name.to_ascii_lowercase();
            let dep_node = nodes.get(dep_name);

            let dep_is_editor = dep_node
                .map(|n| n.is_editor)
                .unwrap_or_else(|| dep_lower.contains(".editor") || dep_lower == "unityeditor");
            if !node.is_editor && dep_is_editor {
                issues.push(
                    ValidationIssue::new(
                        validator,
                        Some(node.path.display().to_string()),
                        format!(
                            "Runtime assembly `{}` must not reference Editor assembly `{dep_name}`",
                            node.name
                        ),
                        true,
                    )
                    .with_rule_id("UNITY_ASMDEF_EDITOR_LEAK")
                    .with_remediation_hint(
                        "Move Editor-only code into an Editor assembly or remove the reference",
                    ),
                );
            }

            let dep_is_test = dep_node
                .map(|n| n.is_test)
                .unwrap_or_else(|| dep_lower.ends_with(".tests") || dep_lower.ends_with(".test"));
            if !node.is_test && dep_is_test {
                issues.push(
                    ValidationIssue::new(
                        validator,
                        Some(node.path.display().to_string()),
                        format!(
                            "Production assembly `{}` must not reference Test assembly `{dep_name}`",
                            node.name
                        ),
                        true,
                    )
                    .with_rule_id("UNITY_ASMDEF_TEST_LEAK")
                    .with_remediation_hint("Remove test assembly reference from production .asmdef"),
                );
            }

            if !node.is_editor && !node.is_test {
                if let (Some((src_tier, src_label)), Some((dst_tier, dst_label))) =
                    (node.layer, dep_node.and_then(|d| d.layer))
                {
                    if src_tier < dst_tier {
                        issues.push(
                            ValidationIssue::new(
                                validator,
                                Some(node.path.display().to_string()),
                                format!(
                                    "Architectural layer inversion: `{}` ({src_label}) cannot depend on `{dep_name}` ({dst_label})",
                                    node.name
                                ),
                                true,
                            )
                            .with_rule_id("UNITY_ASMDEF_LAYER_INVERSION")
                            .with_remediation_hint("Enforce Core <- Domain <- Gameplay <- UI dependency direction"),
                        );
                    }
                }
            }
        }
    }
}
