use rigor_core::{ValidationContext, Validator};
use rigor_validators::{PiiValidator, SecretsValidator};

#[tokio::test]
async fn secrets_validator_catches_api_keys_private_keys_and_high_entropy_with_redaction() {
    let validator = SecretsValidator::new();

    let bad = ValidationContext {
        candidate: concat!(
            "const AWS = \"AKIAIOSFODNN7EXAMPLE\";\n",
            "const GH = \"ghp_1234567890abcdef1234567890abcdef\";\n",
            "const KEY = \"-----BEGIN PRIVATE KEY-----\";\n",
            "let api_key = \"a9F4kL2mP8qR1sT7vW3xZ9yB5cN6dH0\";\n"
        )
        .to_string(),
        ..Default::default()
    };

    let issues = validator.validate(&bad).await.unwrap_err();
    assert!(issues.len() >= 4, "issues: {issues:?}");
    for issue in &issues {
        assert_eq!(issue.validator, "secrets-scan");
        assert!(issue.fatal);
        assert!(!issue.message.contains("AKIAIOSFODNN7EXAMPLE"));
        assert!(!issue.message.contains("a9F4kL2mP8qR1sT7vW3xZ9yB5cN6dH0"));
    }

    let ok = ValidationContext {
        candidate: "const api_key = \"YOUR_API_KEY_EXAMPLE_HERE\";\n".to_string(),
        ..Default::default()
    };
    assert!(validator.validate(&ok).await.is_ok());
}

#[tokio::test]
async fn pii_validator_enforces_luhn_and_iban_checksums_and_ignores_dummies() {
    let validator = PiiValidator::new();

    // Non-Luhn dummy card numbers & invalid IBAN checksum MUST pass cleanly
    let clean = ValidationContext {
        candidate:
            "Order ref: 4111-1111-1111-1112 and 0000000000000000 and ref DE00370400440532013000"
                .to_string(),
        ..Default::default()
    };
    assert!(validator.validate(&clean).await.is_ok());

    // Luhn-valid test PAN + Mod-97 valid German IBAN + valid SSN
    let bad = ValidationContext {
        candidate: "card=4111-1111-1111-1111 iban=DE89370400440532013000 ssn=123-45-6789"
            .to_string(),
        ..Default::default()
    };
    let issues = validator.validate(&bad).await.unwrap_err();
    assert_eq!(issues.len(), 3, "issues: {issues:?}");
    assert!(issues
        .iter()
        .any(|i| i.rule_id.as_deref() == Some("PII001_LUHN_CARD")));
    assert!(issues
        .iter()
        .any(|i| i.rule_id.as_deref() == Some("PII002_IBAN")));
    assert!(issues
        .iter()
        .any(|i| i.rule_id.as_deref() == Some("PII003_SSN")));
}
