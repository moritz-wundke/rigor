use std::path::PathBuf;

use rigor_core::{ValidationContext, Validator};
use rigor_validators::UnityCSharpGate;

#[tokio::test]
async fn passes_cached_awake_refs_value_structs_and_plain_pocos() {
    let good_cs = r#"
using UnityEngine;

public class PlayerStats {
    public int Health;
}

public class PlayerMover : MonoBehaviour {
    public const float Gravity = -9.81f;
    public static int InstanceCount;
    [SerializeField] private float speed = 5f;
    private Rigidbody rb;
    private Camera cam;

    void Awake() {
        rb = GetComponent<Rigidbody>();
        cam = Camera.main;
    }

    void Update() {
        Vector3 delta = new Vector3(0f, 1f, 0f);
        Quaternion rot = new Quaternion(0f, 0f, 0f, 1f);
        transform.position += delta * speed * Time.deltaTime;
        transform.rotation = rot;
    }
}
"#;
    let ctx = ValidationContext {
        candidate: good_cs.to_string(),
        file_path: Some(PathBuf::from("Assets/Gameplay/PlayerMover.cs")),
        ..Default::default()
    };
    assert!(UnityCSharpGate.validate(&ctx).await.is_ok());
}

#[tokio::test]
async fn catches_hot_loop_anti_patterns_and_public_mutable_fields() {
    let bad_cs = r#"
using System.Collections.Generic;
using System.Linq;
using UnityEngine;

public class BadEnemy : MonoBehaviour {
    public float MoveSpeed;

    void Update() {
        if (enabled) {
            var rb = GetComponent<Rigidbody>();
            var cam = Camera.main;
            var obj = GameObject.Find("Player");
            var list = new List<int>();
            var filtered = list.Where(x => x > 0).ToList();
        }
    }
}
"#;
    let ctx = ValidationContext {
        candidate: bad_cs.to_string(),
        file_path: Some(PathBuf::from("Assets/Gameplay/BadEnemy.cs")),
        ..Default::default()
    };
    let issues = UnityCSharpGate.validate(&ctx).await.unwrap_err();
    let rule_ids: Vec<&str> = issues.iter().filter_map(|i| i.rule_id.as_deref()).collect();

    assert!(
        rule_ids.contains(&"UNITY_PUBLIC_MUTABLE_FIELD"),
        "{issues:?}"
    );
    assert!(
        rule_ids.contains(&"UNITY_HOTLOOP_GETCOMPONENT"),
        "{issues:?}"
    );
    assert!(
        rule_ids.contains(&"UNITY_HOTLOOP_CAMERA_MAIN"),
        "{issues:?}"
    );
    assert!(rule_ids.contains(&"UNITY_HOTLOOP_FIND"), "{issues:?}");
    assert!(rule_ids.contains(&"UNITY_HOTLOOP_ALLOC"), "{issues:?}");
    assert!(rule_ids.contains(&"UNITY_HOTLOOP_LINQ"), "{issues:?}");
}
