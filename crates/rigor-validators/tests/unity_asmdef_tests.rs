use rigor_core::{ValidationContext, Validator};
use rigor_validators::UnityAsmdefGate;
use tempfile::TempDir;

fn write_asmdef(root: &std::path::Path, rel: &str, json: &str) {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, json).unwrap();
}

#[tokio::test]
async fn passes_valid_ui_to_gameplay_to_core_hierarchy() {
    let dir = TempDir::new().unwrap();
    write_asmdef(
        dir.path(),
        "Assets/Core/Game.Core.asmdef",
        r#"{"name":"Game.Core","references":[]}"#,
    );
    write_asmdef(
        dir.path(),
        "Assets/Domain/Game.Domain.asmdef",
        r#"{"name":"Game.Domain","references":["Game.Core"]}"#,
    );
    write_asmdef(
        dir.path(),
        "Assets/Gameplay/Game.Gameplay.asmdef",
        r#"{"name":"Game.Gameplay","references":["Game.Domain","Game.Core"]}"#,
    );
    write_asmdef(
        dir.path(),
        "Assets/UI/Game.UI.asmdef",
        r#"{"name":"Game.UI","references":["Game.Gameplay","Game.Core"]}"#,
    );
    write_asmdef(
        dir.path(),
        "Assets/Editor/Game.Editor.asmdef",
        r#"{"name":"Game.Editor","references":["Game.Gameplay"],"includePlatforms":["Editor"]}"#,
    );

    let ctx = ValidationContext {
        workspace_root: Some(dir.path().to_path_buf()),
        ..Default::default()
    };
    assert!(UnityAsmdefGate.validate(&ctx).await.is_ok());
}

#[tokio::test]
async fn detects_2_and_3_node_cycles() {
    let dir = TempDir::new().unwrap();
    write_asmdef(
        dir.path(),
        "Assets/Core/Game.Core.asmdef",
        r#"{"name":"Game.Core","references":["Game.Domain"]}"#,
    );
    write_asmdef(
        dir.path(),
        "Assets/Domain/Game.Domain.asmdef",
        r#"{"name":"Game.Domain","references":["Game.Gameplay"]}"#,
    );
    write_asmdef(
        dir.path(),
        "Assets/Gameplay/Game.Gameplay.asmdef",
        r#"{"name":"Game.Gameplay","references":["Game.Core"]}"#,
    );

    let ctx = ValidationContext {
        workspace_root: Some(dir.path().to_path_buf()),
        ..Default::default()
    };
    let issues = UnityAsmdefGate.validate(&ctx).await.unwrap_err();
    assert!(
        issues
            .iter()
            .any(|i| i.rule_id.as_deref() == Some("UNITY_ASMDEF_CYCLE")),
        "expected cycle issue, got: {issues:?}"
    );
}

#[tokio::test]
async fn blocks_layer_inversions_and_editor_or_test_leaks() {
    let dir = TempDir::new().unwrap();
    write_asmdef(
        dir.path(),
        "Assets/Core/Game.Core.asmdef",
        r#"{"name":"Game.Core","references":["Game.Gameplay"]}"#,
    );
    write_asmdef(
        dir.path(),
        "Assets/Gameplay/Game.Gameplay.asmdef",
        r#"{"name":"Game.Gameplay","references":["Game.Editor","Game.Tests"]}"#,
    );
    write_asmdef(
        dir.path(),
        "Assets/Editor/Game.Editor.asmdef",
        r#"{"name":"Game.Editor","references":[],"includePlatforms":["Editor"]}"#,
    );
    write_asmdef(
        dir.path(),
        "Assets/Tests/Game.Tests.asmdef",
        r#"{"name":"Game.Tests","references":["Game.Gameplay"]}"#,
    );

    let ctx = ValidationContext {
        workspace_root: Some(dir.path().to_path_buf()),
        ..Default::default()
    };
    let issues = UnityAsmdefGate.validate(&ctx).await.unwrap_err();
    assert!(issues
        .iter()
        .any(|i| i.rule_id.as_deref() == Some("UNITY_ASMDEF_LAYER_INVERSION")));
    assert!(issues
        .iter()
        .any(|i| i.rule_id.as_deref() == Some("UNITY_ASMDEF_EDITOR_LEAK")));
    assert!(issues
        .iter()
        .any(|i| i.rule_id.as_deref() == Some("UNITY_ASMDEF_TEST_LEAK")));
}
