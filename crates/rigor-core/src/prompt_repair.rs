use crate::types::{ChatMessage, Role, ValidationIssue};

/// Computes a deterministic 64-bit FNV-1a hex signature over sorted
/// `(validator, rule_id, path, message)` tuples for stuck-loop detection across attempts.
pub fn error_signature(issues: &[ValidationIssue]) -> String {
    let mut keys: Vec<(&str, &str, &str, &str)> = issues
        .iter()
        .map(|i| {
            (
                i.validator.as_str(),
                i.rule_id.as_deref().map(str::trim).unwrap_or(""),
                i.path.as_deref().unwrap_or(""),
                i.message.as_str(),
            )
        })
        .collect();
    keys.sort_unstable();

    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for (v, r, p, m) in keys {
        hash = fnv1a_step(hash, v.as_bytes());
        hash = fnv1a_step(hash, b"\x00");
        hash = fnv1a_step(hash, r.as_bytes());
        hash = fnv1a_step(hash, b"\x00");
        hash = fnv1a_step(hash, p.as_bytes());
        hash = fnv1a_step(hash, b"\x00");
        hash = fnv1a_step(hash, m.as_bytes());
        hash = fnv1a_step(hash, b"\xff");
    }
    format!("{hash:016x}")
}

fn fnv1a_step(mut hash: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

/// Formats `ValidationIssue` entries into concise single-line bullet strings,
/// preserving optional `rule_id` and `remediation_hint` for surgical self-healing.
pub fn format_issues(issues: &[ValidationIssue]) -> Vec<String> {
    issues
        .iter()
        .map(|i| {
            let label = match i
                .rule_id
                .as_deref()
                .map(str::trim)
                .filter(|r| !r.is_empty())
            {
                Some(rule_id) => format!("[{}/{rule_id}]", i.validator),
                None => format!("[{}]", i.validator),
            };
            let base = match &i.path {
                Some(p) => format!("{label} ({p}): {}", i.message),
                None => format!("{label}: {}", i.message),
            };
            let hint = i
                .remediation_hint
                .as_deref()
                .map(|h| h.split_whitespace().collect::<Vec<_>>().join(" "))
                .filter(|h| !h.is_empty());
            match hint {
                Some(hint) => format!("{base} — Hint: {hint}"),
                None => base,
            }
        })
        .collect()
}

/// Builds a concise repair feedback message listing the validation issues and optional decision hints.
pub fn build_repair_message(
    issues: &[ValidationIssue],
    repair_hint: Option<&str>,
    escalation_reason: Option<&str>,
) -> ChatMessage {
    let mut lines = Vec::with_capacity(issues.len() + 4);
    lines.push("Your previous output failed deterministic validation:".to_string());
    for formatted in format_issues(issues) {
        lines.push(format!("- {formatted}"));
    }
    if let Some(reason) = escalation_reason.filter(|r| !r.trim().is_empty()) {
        lines.push(format!("Escalation context: {}", reason.trim()));
    }
    if let Some(hint) = repair_hint.filter(|h| !h.trim().is_empty()) {
        lines.push(format!("Repair hint: {}", hint.trim()));
    }
    lines.push(
        "Return a corrected output that satisfies every requirement above without extra commentary."
            .to_string(),
    );

    ChatMessage::new(Role::User, lines.join("\n"))
}

/// Extracts the latest user prompt text for decision-model context.
pub fn extract_original_prompt(messages: &[ChatMessage]) -> String {
    messages
        .iter()
        .rev()
        .find(|m| m.role == Role::User)
        .map(|m| m.content.clone())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_signature_is_order_independent_and_sensitive_to_changes() {
        let a = ValidationIssue::new("schema", Some("/a".into()), "missing", false);
        let b = ValidationIssue::new("rhai", None, "too low", false);

        assert_eq!(
            error_signature(&[a.clone(), b.clone()]),
            error_signature(&[b, a.clone()])
        );
        let c = ValidationIssue::new("schema", Some("/b".into()), "missing", false);
        assert_ne!(error_signature(&[a]), error_signature(&[c]));

        let r1 = ValidationIssue::new("arch_ast", Some("src/lib.rs:3:5".into()), "denied", false)
            .with_rule_id("RUST_NO_UNWRAP");
        let r2 = ValidationIssue::new("arch_ast", Some("src/lib.rs:3:5".into()), "denied", false)
            .with_rule_id("RUST_NO_UNSAFE");
        assert_ne!(error_signature(&[r1]), error_signature(&[r2]));
    }

    #[test]
    fn format_issues_and_repair_message_include_rule_id_and_remediation_hint() {
        let issue = ValidationIssue::new(
            "unity-csharp",
            Some("Player.cs:10:5".into()),
            "GetComponent called inside Update()",
            false,
        )
        .with_rule_id("UNITY_HOT_LOOP")
        .with_remediation_hint("Cache GetComponent<T>() in Awake()");

        let formatted = format_issues(std::slice::from_ref(&issue));
        assert_eq!(
            formatted[0],
            "[unity-csharp/UNITY_HOT_LOOP] (Player.cs:10:5): GetComponent called inside Update() — Hint: Cache GetComponent<T>() in Awake()"
        );

        let msg = build_repair_message(&[issue], Some("Use serialized field"), None);
        assert!(msg.content.contains("UNITY_HOT_LOOP"));
        assert!(msg.content.contains("Cache GetComponent<T>() in Awake()"));
        assert!(msg.content.contains("Repair hint: Use serialized field"));
    }

    #[test]
    fn normalizes_whitespace_and_multiline_rule_id_and_hints() {
        let none_id = ValidationIssue::new("ast", None, "bad", false);
        let empty_id = ValidationIssue::new("ast", None, "bad", false).with_rule_id("");
        let blank_id = ValidationIssue::new("ast", None, "bad", false)
            .with_rule_id("   ")
            .with_remediation_hint(" \n\t ");
        assert_eq!(
            error_signature(std::slice::from_ref(&none_id)),
            error_signature(std::slice::from_ref(&empty_id))
        );
        assert_eq!(
            error_signature(&[none_id]),
            error_signature(std::slice::from_ref(&blank_id))
        );
        assert_eq!(format_issues(&[blank_id])[0], "[ast]: bad");

        let padded = ValidationIssue::new("sec", None, "leak", false)
            .with_rule_id("  SEC001  ")
            .with_remediation_hint("Rotate key\n  and load from env");
        let clean = ValidationIssue::new("sec", None, "leak", false).with_rule_id("SEC001");
        assert_eq!(
            error_signature(std::slice::from_ref(&padded)),
            error_signature(&[clean])
        );
        let bullet = &format_issues(&[padded])[0];
        assert!(!bullet.contains('\n'));
        assert_eq!(
            bullet,
            "[sec/SEC001]: leak — Hint: Rotate key and load from env"
        );
    }
}
