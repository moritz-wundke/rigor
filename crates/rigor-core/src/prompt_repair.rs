use crate::types::{ChatMessage, Role, ValidationIssue};

/// Computes a deterministic 64-bit FNV-1a hex signature over sorted `(validator, path, message)` tuples
/// for stuck-loop detection across attempts.
pub fn error_signature(issues: &[ValidationIssue]) -> String {
    let mut keys: Vec<(&str, &str, &str)> = issues
        .iter()
        .map(|i| {
            (
                i.validator.as_str(),
                i.path.as_deref().unwrap_or(""),
                i.message.as_str(),
            )
        })
        .collect();
    keys.sort_unstable();

    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for (v, p, m) in keys {
        hash = fnv1a_step(hash, v.as_bytes());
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

/// Formats `ValidationIssue` entries into concise single-line bullet strings.
pub fn format_issues(issues: &[ValidationIssue]) -> Vec<String> {
    issues
        .iter()
        .map(|i| match &i.path {
            Some(p) => format!("[{}] ({p}): {}", i.validator, i.message),
            None => format!("[{}]: {}", i.validator, i.message),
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
    }
}
