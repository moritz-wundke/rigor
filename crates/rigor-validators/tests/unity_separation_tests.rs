use std::path::PathBuf;

use rigor_core::{ValidationContext, Validator};
use rigor_validators::UnitySeparationGate;

#[tokio::test]
async fn allows_guarded_editor_and_blocks_unguarded_after_endif_or_in_else() {
    let valid_guarded = r#"
using UnityEngine;
#if UNITY_EDITOR
using UnityEditor;
#endif

public class GuardedComponent : MonoBehaviour {
    void OnDrawGizmos() {
#if UNITY_EDITOR
        UnityEditor.Handles.Label(transform.position, "Gizmo");
#endif
    }
}
"#;
    let ok_ctx = ValidationContext {
        candidate: valid_guarded.to_string(),
        file_path: Some(PathBuf::from("Assets/Gameplay/GuardedComponent.cs")),
        ..Default::default()
    };
    assert!(UnitySeparationGate.validate(&ok_ctx).await.is_ok());

    // Unguarded inside /Editor/ folder -> allowed
    let editor_ctx = ValidationContext {
        candidate: "using UnityEditor;\npublic class MyWindow : EditorWindow {}".to_string(),
        file_path: Some(PathBuf::from("Assets/Editor/MyWindow.cs")),
        ..Default::default()
    };
    assert!(UnitySeparationGate.validate(&editor_ctx).await.is_ok());

    // Leak in #else and after #endif -> blocked
    let leaky = r#"
#if UNITY_EDITOR
using UnityEditor;
#else
using UnityEditor;
#endif

public class Leaky : UnityEngine.MonoBehaviour {
    void Test() {
        UnityEditor.EditorApplication.Beep();
    }
}
"#;
    let bad_ctx = ValidationContext {
        candidate: leaky.to_string(),
        file_path: Some(PathBuf::from("Assets/Gameplay/Leaky.cs")),
        ..Default::default()
    };
    let issues = UnitySeparationGate.validate(&bad_ctx).await.unwrap_err();
    assert_eq!(issues.len(), 2, "issues: {issues:?}");
    assert!(issues
        .iter()
        .all(|i| i.rule_id.as_deref() == Some("UNITY_EDITOR_LEAK")));
}

#[tokio::test]
async fn enforces_domain_and_simulation_purity() {
    let impure_domain = r#"
using UnityEngine;

namespace Game.Domain {
    public class DamageRule : UnityEngine.ScriptableObject {
        public int BaseDamage => 10;
    }
}
"#;
    let ctx = ValidationContext {
        candidate: impure_domain.to_string(),
        file_path: Some(PathBuf::from("Assets/Domain/DamageRule.cs")),
        ..Default::default()
    };
    let issues = UnitySeparationGate.validate(&ctx).await.unwrap_err();
    assert!(issues
        .iter()
        .any(|i| i.rule_id.as_deref() == Some("UNITY_DOMAIN_PURITY")));
    assert!(issues
        .iter()
        .any(|i| i.rule_id.as_deref() == Some("UNITY_DOMAIN_INHERITANCE")));

    let pure_sim = r#"
namespace Game.Simulation {
    public sealed class TickClock {
        public int Tick { get; private set; }
        public void Step() => Tick++;
    }
}
"#;
    let ok_ctx = ValidationContext {
        candidate: pure_sim.to_string(),
        file_path: Some(PathBuf::from("Assets/Simulation/TickClock.cs")),
        ..Default::default()
    };
    assert!(UnitySeparationGate.validate(&ok_ctx).await.is_ok());
}
