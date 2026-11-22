use std::borrow::Cow;
use std::path::Path;

use rigor_core::ValidationContext;

/// A code block extracted from a candidate payload (or the raw payload itself when typed by context).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeBlock {
    pub lang: String,
    pub content: String,
    /// 1-based starting line in the candidate payload.
    pub start_line: usize,
}

/// Normalizes language tags and file extensions into canonical lowercase identifiers.
pub fn normalize_language(tag: &str) -> String {
    match tag.trim().to_ascii_lowercase().as_str() {
        "rs" | "rust" => "rust".to_string(),
        "py" | "python" => "python".to_string(),
        "ts" | "typescript" => "typescript".to_string(),
        "tsx" => "tsx".to_string(),
        "json" | "jsonc" => "json".to_string(),
        "cs" | "csharp" | "c#" | "c_sharp" => "c_sharp".to_string(),
        "sql" | "postgres" | "postgresql" | "sqlite" | "mysql" => "sql".to_string(),
        other => other.to_string(),
    }
}

/// Infers a canonical language from `ValidationContext::language` or `ValidationContext::file_path`.
pub fn language_from_context(ctx: &ValidationContext) -> Option<String> {
    if let Some(lang) = &ctx.language {
        let norm = normalize_language(lang);
        if !norm.is_empty() {
            return Some(norm);
        }
    }
    ctx.file_path
        .as_deref()
        .and_then(Path::extension)
        .and_then(|ext| ext.to_str())
        .map(normalize_language)
        .filter(|s| !s.is_empty())
}

/// Extracts the JSON candidate string from raw model output.
///
/// - If trimmed input starts with `{` or `[` (and ends with `}` or `]`), returns it as-is.
/// - Otherwise extracts the first `json`-tagged fenced code block, or the first untagged
///   fenced block whose content looks like JSON (`{...}` or `[...]`), or falls back to raw.
pub fn extract_json_candidate(raw: &str) -> Cow<'_, str> {
    let trimmed = raw.trim();
    if (trimmed.starts_with('{') && trimmed.ends_with('}'))
        || (trimmed.starts_with('[') && trimmed.ends_with(']'))
    {
        return Cow::Borrowed(trimmed);
    }

    let blocks = extract_code_blocks(raw, None);
    if let Some(json_block) = blocks.iter().find(|b| b.lang == "json") {
        return Cow::Owned(json_block.content.trim().to_string());
    }
    if let Some(untagged_json) = blocks.iter().find(|b| {
        if !b.lang.is_empty() {
            return false;
        }
        let t = b.content.trim();
        (t.starts_with('{') && t.ends_with('}')) || (t.starts_with('[') && t.ends_with(']'))
    }) {
        return Cow::Owned(untagged_json.content.trim().to_string());
    }

    Cow::Borrowed(trimmed)
}

/// Extracts fenced markdown code blocks from `raw`.
///
/// When no fenced blocks exist and `default_lang` is provided, treats the entire
/// payload as a single `CodeBlock` with that language.
pub fn extract_code_blocks(raw: &str, default_lang: Option<&str>) -> Vec<CodeBlock> {
    let mut blocks = Vec::new();
    let mut active_fence: Option<(char, usize, String, usize, Vec<String>)> = None;

    for (idx, raw_line) in raw.lines().enumerate() {
        let line_no = idx + 1;

        if let Some((fence_char, fence_len, lang, start_line, mut lines)) = active_fence.take() {
            if is_closing_fence(raw_line, fence_char, fence_len) {
                let resolved_lang = if lang.is_empty() {
                    default_lang.map(normalize_language).unwrap_or_default()
                } else {
                    normalize_language(&lang)
                };
                blocks.push(CodeBlock {
                    lang: resolved_lang,
                    content: lines.join("\n"),
                    start_line,
                });
            } else {
                lines.push(raw_line.to_string());
                active_fence = Some((fence_char, fence_len, lang, start_line, lines));
            }
            continue;
        }

        if let Some((fence_char, fence_len, info)) = parse_opening_fence(raw_line) {
            let tag = info.split_whitespace().next().unwrap_or("").to_string();
            active_fence = Some((fence_char, fence_len, tag, line_no + 1, Vec::new()));
        }
    }

    if blocks.is_empty() {
        if let Some(lang) = default_lang {
            let norm = normalize_language(lang);
            if !norm.is_empty() {
                blocks.push(CodeBlock {
                    lang: norm,
                    content: raw.to_string(),
                    start_line: 1,
                });
            }
        }
    }

    blocks
}

/// Resolves code blocks for a `ValidationContext`: when `file_path` is set and its
/// language is known, validates the whole file directly rather than scanning for fences.
pub fn extract_blocks_for_context(ctx: &ValidationContext) -> Vec<CodeBlock> {
    let default_lang = language_from_context(ctx);
    if ctx.file_path.is_some() {
        if let Some(lang) = default_lang {
            return vec![CodeBlock {
                lang,
                content: ctx.candidate.clone(),
                start_line: 1,
            }];
        }
    }
    extract_code_blocks(&ctx.candidate, default_lang.as_deref())
}

fn parse_opening_fence(line: &str) -> Option<(char, usize, &str)> {
    let trimmed = line.trim_start();
    let first = trimmed.chars().next()?;
    if first != '`' && first != '~' {
        return None;
    }
    let len = trimmed.bytes().take_while(|&b| b == first as u8).count();
    if len < 3 {
        return None;
    }
    let info = trimmed[len..].trim();
    if first == '`' && info.contains('`') {
        return None;
    }
    Some((first, len, info))
}

fn is_closing_fence(line: &str, fence_char: char, min_len: usize) -> bool {
    let trimmed = line.trim_start();
    let len = trimmed
        .bytes()
        .take_while(|&b| b == fence_char as u8)
        .count();
    len >= min_len && trimmed[len..].trim().is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_json_from_fences_and_raw() {
        assert_eq!(
            extract_json_candidate(r#"  {"ok": true}  "#),
            r#"{"ok": true}"#
        );
        let fenced = "Here is the output:\n```json\n{\"price\": 42}\n```\nDone.";
        assert_eq!(extract_json_candidate(fenced), r#"{"price": 42}"#);
    }

    #[test]
    fn extracts_code_blocks_with_line_offsets() {
        let md = "Intro\n```rs\nfn main() {}\n```\n\n```sql\nSELECT 1;\n```";
        let blocks = extract_code_blocks(md, None);
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0].lang, "rust");
        assert_eq!(blocks[0].start_line, 3);
        assert_eq!(blocks[1].lang, "sql");
        assert_eq!(blocks[1].start_line, 7);
    }
}
