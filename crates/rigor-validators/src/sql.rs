use async_trait::async_trait;
use rigor_core::{AstConfig, ValidationContext, ValidationIssue, Validator};
use sqlparser::ast::Statement;
use sqlparser::dialect::GenericDialect;
use sqlparser::parser::Parser;

use crate::extract::extract_blocks_for_context;

/// SQL syntax and destructive-statement safety validator backed by `sqlparser`.
pub struct SqlValidator {
    allow_destructive: bool,
}

impl SqlValidator {
    /// Builds a `SqlValidator` from `AstConfig`.
    pub fn from_config(cfg: &AstConfig) -> Self {
        Self {
            allow_destructive: cfg.sql_allow_destructive,
        }
    }

    /// Creates a `SqlValidator` with an explicit destructive-statement policy.
    pub fn new(allow_destructive: bool) -> Self {
        Self { allow_destructive }
    }
}

#[async_trait]
impl Validator for SqlValidator {
    fn name(&self) -> &'static str {
        "sql"
    }

    async fn validate(&self, ctx: &ValidationContext) -> Result<(), Vec<ValidationIssue>> {
        let blocks = extract_blocks_for_context(ctx);

        let mut issues = Vec::new();
        for block in blocks {
            if block.lang != "sql" {
                continue;
            }
            let dialect = GenericDialect {};
            let statements = match Parser::parse_sql(&dialect, &block.content) {
                Ok(stmts) => stmts,
                Err(err) => {
                    issues.push(ValidationIssue::new(
                        self.name(),
                        Some(format!("sql:{}:1", block.start_line)),
                        format!("SQL syntax error: {err}"),
                        true,
                    ));
                    continue;
                }
            };

            if !self.allow_destructive {
                for (idx, stmt) in statements.iter().enumerate() {
                    if let Some(reason) = destructive_reason(stmt) {
                        issues.push(ValidationIssue::new(
                            self.name(),
                            Some(format!("sql:statement:{}", idx + 1)),
                            reason,
                            true,
                        ));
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

fn destructive_reason(stmt: &Statement) -> Option<String> {
    match stmt {
        Statement::Drop { .. } => {
            Some("destructive SQL statement `DROP` is disallowed by policy".to_string())
        }
        Statement::Truncate { .. } => {
            Some("destructive SQL statement `TRUNCATE` is disallowed by policy".to_string())
        }
        Statement::Delete(del) if del.selection.is_none() => Some(
            "destructive `DELETE` without a `WHERE` clause is disallowed by policy".to_string(),
        ),
        Statement::Update {
            selection: None, ..
        } => Some(
            "destructive `UPDATE` without a `WHERE` clause is disallowed by policy".to_string(),
        ),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn validates_sql_syntax_and_blocks_destructive_statements() {
        let v = SqlValidator::new(false);

        let valid = ValidationContext {
            candidate: "SELECT id, name FROM users WHERE active = true;".to_string(),
            language: Some("sql".to_string()),
            ..Default::default()
        };
        assert!(v.validate(&valid).await.is_ok());

        let syntax_err = ValidationContext {
            candidate: "SELEC FROMM ???".to_string(),
            language: Some("sql".to_string()),
            ..Default::default()
        };
        let issues = v.validate(&syntax_err).await.unwrap_err();
        assert!(issues[0].message.contains("SQL syntax error"));

        for destructive in [
            "DROP TABLE users;",
            "TRUNCATE TABLE sessions;",
            "DELETE FROM users;",
            "UPDATE users SET role = 'admin';",
        ] {
            let ctx = ValidationContext {
                candidate: destructive.to_string(),
                language: Some("sql".to_string()),
                ..Default::default()
            };
            let issues = v.validate(&ctx).await.unwrap_err();
            assert_eq!(issues[0].validator, "sql");
            assert!(issues[0].message.contains("disallowed by policy"));
        }

        // DELETE with WHERE is permitted
        let safe_delete = ValidationContext {
            candidate: "DELETE FROM users WHERE id = 42;".to_string(),
            language: Some("sql".to_string()),
            ..Default::default()
        };
        assert!(v.validate(&safe_delete).await.is_ok());
    }
}
