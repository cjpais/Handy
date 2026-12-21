//! Pure text normalization and sentence splitting for spoken TTS output.

use regex::Regex;
use std::sync::LazyLock;

const ABBREVIATIONS: &[&str] = &[
    "e.g.",
    "i.e.",
    "etc.",
    "vs.",
    "mr.",
    "mrs.",
    "ms.",
    "dr.",
    "st.",
    "jr.",
    "sr.",
    "т.д.",
    "т.п.",
    "т.е.",
    "т.к.",
    "и.т.д.",
    "и.т.п.",
    "др.",
    "пр.",
    "см.",
    "стр.",
    "г.",
];

static FENCED_CODE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)```.*?```").expect("valid fenced code regex"));
static MARKDOWN_LINK_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"!?\[([^\]]*)\]\([^)]*\)").expect("valid markdown link regex"));
static BARE_URL_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"https?://\S+").expect("valid url regex"));
static INLINE_CODE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"`([^`]+)`").expect("valid inline code regex"));
static LINE_PREFIX_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m)^\s*(?:#{1,6}\s+|>\s*|[-*+]\s+|\d+[.)]\s+)").expect("valid prefix regex")
});
static EMPHASIS_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[*_~]+").expect("valid emphasis regex"));

/// Strip markdown noise and split text into speakable sentences.
pub fn prepare_spoken_sentences(raw: &str, max_sentences: Option<usize>) -> Vec<String> {
    let stripped = strip_markdown(raw);
    if stripped.is_empty() {
        return Vec::new();
    }

    let mut sentences = Vec::new();
    for line in stripped.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        sentences.extend(sentence_slices(trimmed).into_iter().map(str::to_owned));
    }

    if let Some(limit) = max_sentences {
        sentences.truncate(limit);
    }
    sentences
}

fn strip_markdown(raw: &str) -> String {
    let without_fences = FENCED_CODE_RE.replace_all(raw, "\n");
    let without_links = MARKDOWN_LINK_RE.replace_all(&without_fences, "$1");
    let without_urls = BARE_URL_RE.replace_all(&without_links, "");
    let without_inline = INLINE_CODE_RE.replace_all(&without_urls, "$1");
    let without_prefixes = LINE_PREFIX_RE.replace_all(&without_inline, "");
    let without_emphasis = EMPHASIS_RE.replace_all(&without_prefixes, "");

    let mut lines = Vec::new();
    for line in without_emphasis.lines() {
        // Drop markdown table separator lines like `| --- | --- |`.
        let trimmed = line.trim();
        if trimmed.is_empty()
            || trimmed
                .chars()
                .all(|c| matches!(c, '|' | '-' | ':' | ' ' | '\t'))
        {
            continue;
        }
        let cleaned = trimmed.replace('|', ", ");
        let collapsed: String = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
        if !collapsed.is_empty() {
            lines.push(collapsed);
        }
    }
    lines.join("\n")
}

fn is_sentence_terminator(c: char) -> bool {
    matches!(c, '.' | '!' | '?' | '…' | '。' | '！' | '？')
}

fn ends_with_abbreviation(segment: &str) -> bool {
    let Some(last_word) = segment.split_whitespace().last() else {
        return false;
    };
    let lower = last_word
        .trim_start_matches(|c: char| !c.is_alphanumeric())
        .to_lowercase();
    ABBREVIATIONS.contains(&lower.as_str())
}

pub(crate) fn sentence_slices(line: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let chars: Vec<(usize, char)> = line.char_indices().collect();
    let mut start = 0usize;
    let mut i = 0usize;

    while i < chars.len() {
        let (_, ch) = chars[i];
        if !is_sentence_terminator(ch) {
            i += 1;
            continue;
        }

        // Keep decimal numbers like `1.5` or version strings like `0.10.3` intact.
        if ch == '.' {
            let prev_is_digit = i > 0 && chars[i - 1].1.is_ascii_digit();
            let next_is_digit = i + 1 < chars.len() && chars[i + 1].1.is_ascii_digit();
            if prev_is_digit && next_is_digit {
                i += 1;
                continue;
            }
        }

        // Consume consecutive terminators (`...`, `?!`) and closing quotes/brackets.
        let mut end_idx = i + 1;
        while end_idx < chars.len()
            && (is_sentence_terminator(chars[end_idx].1)
                || matches!(chars[end_idx].1, '"' | '\'' | ')' | ']' | '»' | '”'))
        {
            end_idx += 1;
        }

        let next_is_boundary = end_idx == chars.len() || chars[end_idx].1.is_whitespace();
        let slice_end = if end_idx < chars.len() {
            chars[end_idx].0
        } else {
            line.len()
        };

        if next_is_boundary {
            let candidate = line[start..slice_end].trim();
            if !candidate.is_empty() && !(ch == '.' && ends_with_abbreviation(candidate)) {
                out.push(candidate);
                // Advance past whitespace after the boundary.
                let mut next = end_idx;
                while next < chars.len() && chars[next].1.is_whitespace() {
                    next += 1;
                }
                start = if next < chars.len() {
                    chars[next].0
                } else {
                    line.len()
                };
                i = next;
                continue;
            }
        }

        i = end_idx;
    }

    if start < line.len() {
        let tail = line[start..].trim();
        if !tail.is_empty() {
            out.push(tail);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_markdown_and_splits_russian_and_english_sentences() {
        let input = "\
## План

Мы добавим **Piper TTS** для `Handy` [подробнее](https://example.com).
```rust
fn ignored() {}
```
Задержка — около 1.5 сек! Работает? Да.";

        let sentences = prepare_spoken_sentences(input, None);
        assert_eq!(
            sentences,
            vec![
                "План",
                "Мы добавим Piper TTS для Handy подробнее.",
                "Задержка — около 1.5 сек!",
                "Работает?",
                "Да.",
            ]
        );
    }

    #[test]
    fn respects_max_sentences_and_abbreviations() {
        let input = "Используем т.е. локальный Piper. Вторая фраза! Третья фраза.";
        assert_eq!(
            prepare_spoken_sentences(input, Some(2)),
            vec!["Используем т.е. локальный Piper.", "Вторая фраза!"]
        );
    }

    #[test]
    fn handles_empty_and_code_only_input() {
        assert!(prepare_spoken_sentences("   \n```sh\necho hi\n```\n", None).is_empty());
    }
}
