use async_trait::async_trait;
use regex::Regex;
use rigor_core::{ValidationContext, ValidationIssue, Validator};

/// Detects hardcoded credentials, API keys, private keys, and high-entropy secrets.
pub struct SecretsValidator {
    rules: Vec<SecretPattern>,
    assignment_re: Regex,
}

struct SecretPattern {
    rule_id: &'static str,
    label: &'static str,
    regex: Regex,
}

impl Default for SecretsValidator {
    fn default() -> Self {
        Self::new()
    }
}

impl SecretsValidator {
    /// Creates a [`SecretsValidator`] with built-in credential patterns + Shannon entropy scanning.
    pub fn new() -> Self {
        let rules = vec![
            SecretPattern {
                rule_id: "SEC001_AWS_ACCESS_KEY",
                label: "AWS Access Key ID",
                regex: Regex::new(r"\b(?:AKIA|ASIA)[0-9A-Z]{16}\b").expect("valid regex"),
            },
            SecretPattern {
                rule_id: "SEC002_GITHUB_TOKEN",
                label: "GitHub personal/app token",
                regex: Regex::new(r"\bgh[pousr]_[A-Za-z0-9_]{20,}\b").expect("valid regex"),
            },
            SecretPattern {
                rule_id: "SEC003_PROVIDER_API_KEY",
                label: "OpenAI/Anthropic/Stripe secret key",
                regex: Regex::new(
                    r"\bsk-(?:ant-[A-Za-z0-9\-_]{12,}|proj-[A-Za-z0-9\-_]{16,}|(?:live|test)_[A-Za-z0-9]{16,}|[A-Za-z0-9]{32,})\b",
                )
                .expect("valid regex"),
            },
            SecretPattern {
                rule_id: "SEC004_SLACK_TOKEN",
                label: "Slack token",
                regex: Regex::new(r"\bxox[baprs]-[A-Za-z0-9-]{10,}\b").expect("valid regex"),
            },
            SecretPattern {
                rule_id: "SEC005_PRIVATE_KEY",
                label: "PEM private key header",
                regex: Regex::new(r"-----BEGIN (?:RSA |EC |OPENSSH |DSA |PGP )?PRIVATE KEY-----")
                    .expect("valid regex"),
            },
        ];

        let assignment_re = Regex::new(
            r#"(?i)\b(?:api_key|apikey|secret_key|client_secret|access_token|auth_token|private_key|password)\b\s*[:=]\s*["']([A-Za-z0-9_\-+/=]{20,})["']"#,
        )
        .expect("valid assignment regex");

        Self {
            rules,
            assignment_re,
        }
    }
}

#[async_trait]
impl Validator for SecretsValidator {
    fn name(&self) -> &'static str {
        "secrets-scan"
    }

    async fn validate(&self, ctx: &ValidationContext) -> Result<(), Vec<ValidationIssue>> {
        let label = location_prefix(ctx);
        let mut issues = Vec::new();

        for (idx, line) in ctx.candidate.lines().enumerate() {
            let line_no = idx + 1;
            let mut matched_on_line = false;

            for rule in &self.rules {
                if let Some(m) = rule.regex.find(line) {
                    matched_on_line = true;
                    issues.push(
                        ValidationIssue::new(
                            self.name(),
                            Some(format!("{label}:{line_no}:{}", m.start() + 1)),
                            format!(
                                "Hardcoded {} detected (redacted: {})",
                                rule.label,
                                redact_secret(m.as_str())
                            ),
                            true,
                        )
                        .with_rule_id(rule.rule_id)
                        .with_remediation_hint(
                            "Move credentials into environment variables or BYOK headers",
                        ),
                    );
                }
            }

            if !matched_on_line {
                for cap in self.assignment_re.captures_iter(line) {
                    if let Some(val) = cap.get(1) {
                        let raw = val.as_str();
                        if !is_placeholder(raw) && shannon_entropy(raw) >= 3.8 {
                            issues.push(
                                ValidationIssue::new(
                                    self.name(),
                                    Some(format!("{label}:{line_no}:{}", val.start() + 1)),
                                    format!(
                                        "High-entropy credential assignment detected (redacted: {})",
                                        redact_secret(raw)
                                    ),
                                    true,
                                )
                                .with_rule_id("SEC006_HIGH_ENTROPY_SECRET")
                                .with_remediation_hint("Load secrets dynamically via env vars instead of literals"),
                            );
                        }
                    }
                }
            }
        }

        if issues.is_empty() {
            Ok(())
        } else {
            Err(issues)
        }
    }
}

/// Detects PII/PHI patterns with mathematical checksum validation (Luhn cards, Mod-97 IBAN, SSN).
pub struct PiiValidator {
    card_re: Regex,
    iban_re: Regex,
    ssn_re: Regex,
}

impl Default for PiiValidator {
    fn default() -> Self {
        Self::new()
    }
}

impl PiiValidator {
    /// Creates a [`PiiValidator`].
    pub fn new() -> Self {
        Self {
            card_re: Regex::new(r"\b(?:\d[ -]?){13,19}\b").expect("valid card regex"),
            iban_re: Regex::new(r"\b[A-Z]{2}[0-9]{2}[A-Z0-9]{11,30}\b").expect("valid iban regex"),
            ssn_re: Regex::new(r"\b(?:00[1-9]|0[1-9]\d|[1-5]\d{2}|6(?:[0-57-9]\d|6[0-57-9])|[7-8]\d{2})-(?:0[1-9]|[1-9]\d)-(?:000[1-9]|00[1-9]\d|0[1-9]\d{2}|[1-9]\d{3})\b")
                .expect("valid ssn regex"),
        }
    }
}

#[async_trait]
impl Validator for PiiValidator {
    fn name(&self) -> &'static str {
        "pii-guard"
    }

    async fn validate(&self, ctx: &ValidationContext) -> Result<(), Vec<ValidationIssue>> {
        let label = location_prefix(ctx);
        let mut issues = Vec::new();

        for (idx, line) in ctx.candidate.lines().enumerate() {
            let line_no = idx + 1;

            for m in self.card_re.find_iter(line) {
                let digits: String = m.as_str().chars().filter(|c| c.is_ascii_digit()).collect();
                if (13..=19).contains(&digits.len())
                    && !all_same_digit(&digits)
                    && passes_luhn(&digits)
                {
                    issues.push(
                        ValidationIssue::new(
                            self.name(),
                            Some(format!("{label}:{line_no}:{}", m.start() + 1)),
                            format!(
                                "Luhn-valid payment card number detected (redacted: ****{})",
                                &digits[digits.len().saturating_sub(4)..]
                            ),
                            true,
                        )
                        .with_rule_id("PII001_LUHN_CARD")
                        .with_remediation_hint("Mask or tokenize payment card PANs before output"),
                    );
                }
            }

            for m in self.iban_re.find_iter(line) {
                if passes_iban_mod97(m.as_str()) {
                    issues.push(
                        ValidationIssue::new(
                            self.name(),
                            Some(format!("{label}:{line_no}:{}", m.start() + 1)),
                            format!(
                                "Valid IBAN account identifier detected (redacted: {}****)",
                                &m.as_str()[..4]
                            ),
                            true,
                        )
                        .with_rule_id("PII002_IBAN")
                        .with_remediation_hint("Redact IBAN financial identifiers"),
                    );
                }
            }

            for m in self.ssn_re.find_iter(line) {
                issues.push(
                    ValidationIssue::new(
                        self.name(),
                        Some(format!("{label}:{line_no}:{}", m.start() + 1)),
                        "US Social Security Number pattern detected (redacted: ***-**-****)"
                            .to_string(),
                        true,
                    )
                    .with_rule_id("PII003_SSN")
                    .with_remediation_hint("Remove or mask government identification numbers"),
                );
            }
        }

        if issues.is_empty() {
            Ok(())
        } else {
            Err(issues)
        }
    }
}

/// Composite validator executing both [`SecretsValidator`] and [`PiiValidator`].
#[derive(Default)]
pub struct SecurityCombinedValidator {
    secrets: SecretsValidator,
    pii: PiiValidator,
}

#[async_trait]
impl Validator for SecurityCombinedValidator {
    fn name(&self) -> &'static str {
        "security-all"
    }

    async fn validate(&self, ctx: &ValidationContext) -> Result<(), Vec<ValidationIssue>> {
        let mut combined = Vec::new();
        if let Err(mut s) = self.secrets.validate(ctx).await {
            combined.append(&mut s);
        }
        if let Err(mut p) = self.pii.validate(ctx).await {
            combined.append(&mut p);
        }
        if combined.is_empty() {
            Ok(())
        } else {
            Err(combined)
        }
    }
}

fn location_prefix(ctx: &ValidationContext) -> String {
    ctx.file_path
        .as_deref()
        .and_then(|p| p.to_str())
        .unwrap_or("candidate")
        .to_string()
}

fn redact_secret(raw: &str) -> String {
    let prefix: String = raw.chars().take(6).collect();
    format!("{prefix}****")
}

fn is_placeholder(s: &str) -> bool {
    let upper = s.to_ascii_uppercase();
    upper.contains("EXAMPLE")
        || upper.contains("PLACEHOLDER")
        || upper.contains("DUMMY")
        || upper.contains("CHANGEME")
        || upper.contains("YOUR_")
        || s.chars().all(|c| c == 'x' || c == 'X' || c == '0')
}

fn shannon_entropy(s: &str) -> f64 {
    if s.is_empty() {
        return 0.0;
    }
    let mut counts = [0usize; 256];
    let bytes = s.as_bytes();
    for &b in bytes {
        counts[b as usize] += 1;
    }
    let len = bytes.len() as f64;
    counts
        .iter()
        .filter(|&&c| c > 0)
        .map(|&c| {
            let p = c as f64 / len;
            -p * p.log2()
        })
        .sum()
}

fn all_same_digit(digits: &str) -> bool {
    let mut chars = digits.chars();
    let Some(first) = chars.next() else {
        return true;
    };
    chars.all(|c| c == first)
}

/// Validates payment card digit string using standard Luhn mod-10 checksum.
pub fn passes_luhn(digits: &str) -> bool {
    let mut sum = 0u32;
    let mut double = false;
    for ch in digits.chars().rev() {
        let Some(mut d) = ch.to_digit(10) else {
            return false;
        };
        if double {
            d *= 2;
            if d > 9 {
                d -= 9;
            }
        }
        sum += d;
        double = !double;
    }
    sum % 10 == 0
}

/// Validates an IBAN string using ISO 7064 Mod-97-10.
pub fn passes_iban_mod97(iban: &str) -> bool {
    if iban.len() < 15 || iban.len() > 34 {
        return false;
    }
    let rearranged = format!("{}{}", &iban[4..], &iban[..4]);
    let mut remainder: u32 = 0;
    for ch in rearranged.chars() {
        if let Some(d) = ch.to_digit(10) {
            remainder = (remainder * 10 + d) % 97;
        } else if ch.is_ascii_uppercase() {
            let val = (ch as u32) - ('A' as u32) + 10;
            remainder = (remainder * 100 + val) % 97;
        } else {
            return false;
        }
    }
    remainder == 1
}
