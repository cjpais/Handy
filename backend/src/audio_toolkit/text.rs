use natural::phonetics::soundex;
use once_cell::sync::Lazy;
use regex::{Regex, RegexBuilder};
use strsim::levenshtein;

use crate::settings::ReplacementRule;

pub(crate) use handy_secrets::{hide_secrets, redact_secret_fields, restore_secrets};

/// Generous raw window used before secret redaction and final snippet clipping.
pub(crate) const MAX_CONTEXT_SOURCE_CHARS: usize = 4096;

fn utf16_char_offset(value: &str, offset_utf16: usize) -> Option<usize> {
    let mut units = 0;
    for (index, ch) in value.chars().enumerate() {
        if units == offset_utf16 {
            return Some(index);
        }
        if units > offset_utf16 {
            return None;
        }
        units += ch.len_utf16();
    }
    (units == offset_utf16).then(|| value.chars().count())
}

fn char_byte_offset(value: &str, char_index: usize) -> usize {
    value
        .char_indices()
        .nth(char_index)
        .map_or(value.len(), |(index, _)| index)
}

/// Extract a bounded context snippet from raw focused text or clipboard text.
///
/// Secrets are hidden over the whole (4096-char-bounded) source window before
/// clipping to `max_chars`, and partial words at clip/window boundaries are
/// dropped so a clipped credential fragment cannot leak.
pub(crate) fn context_snippet(
    value: &str,
    caret_utf16: Option<usize>,
    max_chars: usize,
    redact_secrets: bool,
) -> Option<String> {
    if max_chars == 0 || value.is_empty() {
        return None;
    }
    let total_chars = value.chars().count();
    let source_len = total_chars.min(MAX_CONTEXT_SOURCE_CHARS);
    let caret_char = caret_utf16
        .and_then(|offset| utf16_char_offset(value, offset))
        .unwrap_or(0)
        .min(total_chars);
    let source_start = if caret_utf16.is_some() {
        let half = source_len / 2;
        caret_char
            .saturating_sub(half)
            .min(total_chars.saturating_sub(source_len))
    } else {
        0
    };
    let source_end = source_start + source_len;
    let raw_start = char_byte_offset(value, source_start);
    let raw_end = char_byte_offset(value, source_end);
    let raw_window = &value[raw_start..raw_end];
    let sanitized = if redact_secrets {
        hide_secrets(raw_window)
    } else {
        raw_window.to_owned()
    };
    let chars: Vec<char> = sanitized.chars().collect();
    if chars.is_empty() {
        return None;
    }
    let caret_in_window = if caret_utf16.is_some() {
        let caret = caret_char.clamp(source_start, source_end);
        let prefix_end = char_byte_offset(value, caret);
        let raw_prefix = &value[raw_start..prefix_end];
        let prefix = if redact_secrets {
            hide_secrets(raw_prefix)
        } else {
            raw_prefix.to_owned()
        };
        prefix.chars().count().min(chars.len())
    } else {
        0
    };
    let (start, end) = if chars.len() > max_chars {
        let half = max_chars / 2;
        let start = if caret_utf16.is_some() {
            caret_in_window
                .saturating_sub(half)
                .min(chars.len() - max_chars)
        } else {
            0
        };
        (start, start + max_chars)
    } else {
        (0, chars.len())
    };
    let is_word = |ch: char| !ch.is_whitespace();
    let mut cut_start = start > 0 && is_word(chars[start - 1]) && is_word(chars[start]);
    let mut cut_end = end < chars.len() && is_word(chars[end - 1]) && is_word(chars[end]);
    if start == 0 && source_start > 0 {
        let previous_is_word = value.chars().nth(source_start - 1).is_some_and(is_word);
        cut_start |= previous_is_word && is_word(chars[0]);
    }
    if end == chars.len() && source_end < total_chars {
        let next_is_word = value.chars().nth(source_end).is_some_and(is_word);
        cut_end |= next_is_word && is_word(chars[chars.len() - 1]);
    }
    let snippet: String = chars[start..end].iter().collect();
    let mut trimmed = snippet.as_str();
    if cut_start {
        let whitespace = trimmed.find(char::is_whitespace)?;
        trimmed = &trimmed[whitespace..];
    }
    if cut_end {
        let whitespace = trimmed.rfind(char::is_whitespace)?;
        trimmed = &trimmed[..whitespace];
    }
    let trimmed = trimmed.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

#[cfg(test)]
mod secret_tests {
    use super::*;

    #[test]
    fn detects_all_supported_formats_and_restores_reordered_tokens() {
        let secrets = [
            "sk-example01234567890ABCDE_-",
            "ghp_example01234567890ABCDE",
            "gho_example01234567890ABCDE",
            "github_pat_example_01234567890ABCDE",
            "AKIA0123456789ABCDEF",
            "Bearer abcdefghijklmnop.12345-",
            "bearer\tAbcdefghijklmnop+/.12345-==",
            "eyJexample.eyJanother.signature",
        ];
        let original = secrets.join(", ");
        let ([redacted], placeholders) = redact_secret_fields([&original]);
        assert_eq!(placeholders.len(), secrets.len());
        assert!(secrets.iter().all(|secret| !redacted.contains(secret)));
        assert_eq!(restore_secrets(&redacted, &placeholders), Some(original));
        let reversed = placeholders
            .iter()
            .rev()
            .map(|pair| pair.0.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            restore_secrets(&reversed.join(" "), &placeholders),
            Some(secrets.into_iter().rev().collect::<Vec<_>>().join(" "))
        );
    }

    #[test]
    fn keeps_short_tokens_and_placeholder_like_input() {
        let plain = "sk-short and __SECRET_0__";
        assert_eq!(redact_secret_fields([plain]), ([plain.to_owned()], vec![]));
        let text = format!("{plain}, AKIA0123456789ABCDEF");
        let ([redacted], placeholders) = redact_secret_fields([&text]);
        assert!(redacted.starts_with(plain));
        assert_eq!(restore_secrets(&redacted, &placeholders), Some(text));
    }
}

static PROTECTED_TEXT: Lazy<Regex> = Lazy::new(|| {
    // Consume protected spans as units so a URL inside code, for example,
    // cannot split the code into separate matches.
    Regex::new(
        r#"(?is:`{3}.*?(?:`{3}|\z))|``(?:[^`\r\n]|`[^`\r\n])*``|`[^`\r\n]*`|(?i:https?://)[^\s<>`"'\[\]]+|(?:^|[\s("'=:\[{])((?:[A-Za-z]:[\\/]|\.{1,2}/|/)[^/\s`"'<>|\[\]{}(),;]+(?:/[^\s`"'<>|\[\]{}(),;]*)?)"#,
    )
    .expect("valid protected text pattern")
});

fn find_protected_spans(text: &str) -> impl Iterator<Item = regex::Match<'_>> {
    PROTECTED_TEXT
        .captures_iter(text)
        .map(|capture| capture.get(1).unwrap_or_else(|| capture.get(0).unwrap()))
}

/// Expands spoken triggers once, preferring the longest inline match at each position.
pub fn apply_voice_snippets(
    text: &str,
    snippets: &[crate::settings::VoiceSnippet],
) -> (String, bool) {
    let utterance = text.trim();
    let without_punctuation = utterance
        .trim_end_matches(['.', '!', '?', '…', '。', '！', '？'])
        .trim_end();
    let protected: Vec<_> = find_protected_spans(text).collect();
    let mut matches = Vec::new();
    let mut whole_match = None;

    for snippet in snippets
        .iter()
        .filter(|snippet| snippet.enabled && !snippet.command_only)
    {
        let trigger = snippet.trigger.trim();
        if trigger.is_empty() {
            continue;
        }
        let pattern = format!(r"\b{{start-half}}{}\b{{end-half}}", regex::escape(trigger));
        let Ok(matcher) = RegexBuilder::new(&pattern).case_insensitive(true).build() else {
            continue;
        };
        let matches_whole = |input: &str| {
            matcher
                .find(input)
                .is_some_and(|found| found.start() == 0 && found.end() == input.len())
        };
        if matches_whole(utterance) {
            return (snippet.expansion.clone(), true);
        }
        if whole_match.is_none() && matches_whole(without_punctuation) {
            whole_match = Some(&snippet.expansion);
        }
        matches.extend(
            matcher
                .find_iter(text)
                .filter(|found| {
                    let next = protected.partition_point(|span| span.end() <= found.start());
                    protected
                        .get(next)
                        .is_none_or(|span| found.end() <= span.start())
                })
                .map(|found| (found, &snippet.expansion)),
        );
    }
    if let Some(expansion) = whole_match {
        return (expansion.clone(), true);
    }

    matches.sort_by_key(|(found, _)| (found.start(), std::cmp::Reverse(found.end())));
    let mut output = String::with_capacity(text.len());
    let mut cursor = 0;
    for (found, expansion) in matches {
        if found.start() < cursor {
            continue;
        }
        output.push_str(&text[cursor..found.start()]);
        output.push_str(expansion);
        cursor = found.end();
    }
    output.push_str(&text[cursor..]);
    (output, false)
}

/// Applies enabled rules in order, skipping matches that intersect protected spans.
pub fn apply_replacement_rules(text: &str, rules: &[ReplacementRule]) -> String {
    if text.is_empty() {
        return String::new();
    }
    let mut text = text.to_owned();
    for rule in rules
        .iter()
        .filter(|rule| rule.enabled && !rule.pattern.is_empty())
    {
        let pattern = if rule.is_regex {
            rule.pattern.clone()
        } else {
            let start = if rule.pattern.starts_with(char::is_alphanumeric) {
                r"\b"
            } else {
                ""
            };
            let end = if rule.pattern.ends_with(char::is_alphanumeric) {
                r"\b"
            } else {
                ""
            };
            format!("{start}{}{end}", regex::escape(&rule.pattern))
        };

        let matcher = match RegexBuilder::new(&pattern)
            .case_insensitive(!rule.case_sensitive)
            .build()
        {
            Ok(matcher) => matcher,
            Err(_) => {
                log::warn!("Ignoring invalid replacement regex for rule '{}'", rule.id);
                continue;
            }
        };

        let mut protected = find_protected_spans(&text).peekable();
        let mut output = String::with_capacity(text.len());
        let mut cursor = 0;
        for capture in matcher.captures_iter(&text) {
            let matched = capture.get(0).expect("every capture has a full match");
            while protected
                .peek()
                .is_some_and(|span| span.end() <= matched.start())
            {
                protected.next();
            }
            if protected
                .peek()
                .is_some_and(|span| matched.end() > span.start() || matched.start() == span.start())
            {
                continue;
            }
            output.push_str(&text[cursor..matched.start()]);
            if rule.is_regex {
                capture.expand(&rule.replacement, &mut output);
            } else {
                output.push_str(&rule.replacement);
            }
            cursor = matched.end();
        }
        output.push_str(&text[cursor..]);
        drop(protected);
        text = output;
    }
    text
}

/// Collapse runs of at least three identical punctuated phrases.
pub fn collapse_repeated_sentences(text: &str) -> String {
    const ASCII_END: &[char] = &['.', '!', '?', ',', ';'];
    const CJK_END: &[char] = &['。', '！', '？', '，', '；'];

    let is_end = |ch| ASCII_END.contains(&ch) || CJK_END.contains(&ch);
    let ends = text.char_indices().filter_map(|(i, ch)| {
        let end = i + ch.len_utf8();
        let next = text[end..].chars().next();
        (CJK_END.contains(&ch) || (ASCII_END.contains(&ch) && next.is_none_or(char::is_whitespace)))
            .then_some(end)
    });

    let mut cleaned = String::with_capacity(text.len());
    let mut previous = "";
    let mut first = "";
    let mut run = "";
    let mut count = 0;
    let mut start = 0;
    let flush = |output: &mut String, first: &str, run: &str, count| {
        if count >= 3 {
            // Preserve the run's initial spacing and final punctuation.
            output.push_str(&first[..first.len() - first.trim_start().len()]);
            output.push_str(run.trim_start());
        } else {
            output.push_str(first);
            if count == 2 {
                output.push_str(run);
            }
        }
    };
    for end in ends.chain(std::iter::once(text.len())) {
        let phrase = &text[start..end];
        start = end;
        let key = phrase.trim().trim_end_matches(is_end);
        let previous_end = run.trim().chars().next_back();
        let current_end = phrase.trim().chars().next_back();
        let compatible_end = previous_end == current_end
            || previous_end.is_some_and(|ch| [',', ';', '，', '；'].contains(&ch))
            || current_end.is_some_and(|ch| !is_end(ch));
        if key == previous && compatible_end && key.chars().any(char::is_alphanumeric) {
            count += 1;
        } else {
            flush(&mut cleaned, first, run, count);
            first = phrase;
            previous = key;
            count = 1;
        }
        run = phrase;
    }
    flush(&mut cleaned, first, run, count);
    cleaned
}

#[cfg(test)]
mod repeated_sentence_tests {
    use super::collapse_repeated_sentences;

    #[test]
    fn collapses_three_or_more_consecutive_copies() {
        for (input, expected) in [
            (
                "Thanks for watching. Thanks for watching. Thanks for watching.",
                "Thanks for watching.",
            ),
            ("Go now, go now, go now.", "Go now, go now, go now."),
            ("go now, go now, go now.", "go now."),
            (
                "Before. Wait! Wait! Wait! Wait! After.",
                "Before. Wait! After.",
            ),
            ("謝謝。謝謝。謝謝。下一句。", "謝謝。下一句。"),
            ("  Done.\nDone.\tDone.  ", "  Done.  "),
            ("Again? Again? Again? Yes! Yes! Yes!", "Again? Yes!"),
        ] {
            assert_eq!(collapse_repeated_sentences(input), expected);
        }
    }

    #[test]
    fn preserves_short_runs_and_unrelated_text() {
        for input in [
            "",
            " \n",
            "No. No.",
            "No. Yes. No.",
            "No? No! No.",
            "go go go",
            "?! ?! ?!",
            "The value was 3.14. See example.org.",
            "  Words.\nOther words!  ",
        ] {
            assert_eq!(collapse_repeated_sentences(input), input);
        }
    }
}

/// Builds an n-gram string by cleaning and concatenating words
///
/// Strips punctuation from each word, lowercases, and joins without spaces.
/// This allows matching "Charge B" against "ChargeBee".
fn build_ngram(words: &[&str]) -> String {
    words
        .iter()
        .map(|w| build_match_key(w))
        .collect::<Vec<_>>()
        .concat()
}

fn build_match_key(word: &str) -> String {
    word.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

struct CustomWordMatchKey {
    word_index: usize,
    key: String,
}

fn build_custom_word_match_keys(word: &str, word_index: usize) -> Vec<CustomWordMatchKey> {
    let primary_key = build_match_key(word);
    let mut keys = Vec::with_capacity(2);

    // The fallback matcher is intentionally limited to ASCII terms. Its
    // whitespace tokenization and Soundex scoring are not suitable for CJK
    // scripts. Unicode custom words remain available to models that accept
    // them as native decode prompts; they are simply skipped by this fallback.
    if is_supported_fuzzy_key(&primary_key) {
        keys.push(CustomWordMatchKey {
            word_index,
            key: primary_key.clone(),
        });
    }

    if word.contains('&') {
        let expanded_key = build_match_key(&word.replace('&', " and "));
        if is_supported_fuzzy_key(&expanded_key) && expanded_key != primary_key {
            keys.push(CustomWordMatchKey {
                word_index,
                key: expanded_key,
            });
        }
    }

    keys
}

fn is_supported_fuzzy_key(key: &str) -> bool {
    !key.is_empty() && key.chars().all(|c| c.is_ascii_alphanumeric())
}

fn supports_soundex(key: &str) -> bool {
    !key.is_empty() && key.chars().all(|c| c.is_ascii_alphabetic())
}

/// Finds the best matching custom word for a candidate string
///
/// Uses Levenshtein distance and Soundex phonetic matching to find
/// the best match above the given threshold.
///
/// # Arguments
/// * `candidate` - The cleaned/lowercased candidate string to match
/// * `custom_words` - Original custom words (for returning the replacement)
/// * `custom_word_match_keys` - Normalized custom-word keys for comparison
/// * `threshold` - Maximum similarity score to accept
///
/// # Returns
/// The best matching custom word and its score, if any match was found
fn find_best_match<'a>(
    candidate: &str,
    custom_words: &'a [String],
    custom_word_match_keys: &[CustomWordMatchKey],
    threshold: f64,
) -> Option<(&'a String, f64)> {
    if !is_supported_fuzzy_key(candidate) || candidate.chars().count() > 50 {
        return None;
    }

    let mut best_match: Option<&String> = None;
    let mut best_score = f64::MAX;

    for custom_word_key in custom_word_match_keys {
        // Skip if lengths are too different (optimization + prevents over-matching)
        // Use percentage-based check: max 25% length difference (prevents n-grams from
        // matching significantly shorter custom words, e.g., "openaigpt" vs "openai")
        let candidate_len = candidate.chars().count();
        let custom_word_len = custom_word_key.key.chars().count();
        let len_diff = candidate_len.abs_diff(custom_word_len) as f64;
        let max_len = candidate_len.max(custom_word_len) as f64;
        let max_allowed_diff = (max_len * 0.25).max(2.0); // At least 2 chars difference allowed
        if len_diff > max_allowed_diff {
            continue;
        }

        // Calculate Levenshtein distance (normalized by length)
        let levenshtein_dist = levenshtein(candidate, &custom_word_key.key);
        let levenshtein_score = if max_len > 0.0 {
            levenshtein_dist as f64 / max_len
        } else {
            1.0
        };

        // Soundex is an English/ASCII phonetic algorithm. Numeric terms can
        // still use edit distance, but must not receive a phonetic boost.
        let phonetic_match = supports_soundex(candidate)
            && supports_soundex(&custom_word_key.key)
            && soundex(candidate, &custom_word_key.key);

        // Combine scores: favor phonetic matches, but also consider string similarity
        let combined_score = if phonetic_match {
            levenshtein_score * 0.3 // Give significant boost to phonetic matches
        } else {
            levenshtein_score
        };

        // Accept if the score is good enough (configurable threshold)
        if combined_score < threshold && combined_score < best_score {
            best_match = Some(&custom_words[custom_word_key.word_index]);
            best_score = combined_score;
        }
    }

    best_match.map(|m| (m, best_score))
}

/// Applies custom word corrections to transcribed text using fuzzy matching
///
/// This function corrects words in the input text by finding the best matches
/// from a list of custom words using a combination of:
/// - Levenshtein distance for string similarity
/// - Soundex phonetic matching for pronunciation similarity
/// - N-gram matching for multi-word speech artifacts (e.g., "Charge B" -> "ChargeBee")
///
/// # Arguments
/// * `text` - The input text to correct
/// * `custom_words` - List of custom words to match against
/// * `threshold` - Maximum similarity score to accept (0.0 = exact match, 1.0 = any match)
///
/// # Returns
/// The corrected text with custom words applied
pub fn apply_custom_words(text: &str, custom_words: &[String], threshold: f64) -> String {
    if custom_words.is_empty() {
        return text.to_string();
    }

    // Pre-compute normalized comparison keys to avoid repeated allocations.
    let custom_word_match_keys: Vec<CustomWordMatchKey> = custom_words
        .iter()
        .enumerate()
        .flat_map(|(index, word)| build_custom_word_match_keys(word, index))
        .collect();

    let words: Vec<&str> = text.split_whitespace().collect();
    let mut result = Vec::new();
    let mut i = 0;

    while i < words.len() {
        let mut best_match: Option<(usize, &String, f64)> = None;

        // Consider n-grams up to three words and choose the closest match. A
        // longest-first match can consume a following ordinary word when both
        // candidates happen to share a Soundex code (for example,
        // "Charge B, che" matching "ChargeBee").
        for n in (1..=3).rev() {
            if i + n > words.len() {
                continue;
            }

            let ngram_words = &words[i..i + n];
            // Do not consume across a punctuation boundary. In
            // "Charge B, che", the comma closes the candidate at "B,".
            if ngram_words[..n.saturating_sub(1)]
                .iter()
                .any(|word| !extract_punctuation(word).1.is_empty())
            {
                continue;
            }
            let ngram = build_ngram(ngram_words);

            if let Some((replacement, score)) =
                find_best_match(&ngram, custom_words, &custom_word_match_keys, threshold)
            {
                let is_better = best_match
                    .as_ref()
                    .is_none_or(|(_, _, best_score)| score < *best_score);
                if is_better {
                    best_match = Some((n, replacement, score));
                }
            }
        }

        if let Some((n, replacement, _)) = best_match {
            let ngram_words = &words[i..i + n];
            // Extract punctuation from first and last words of the n-gram.
            let (prefix, _) = extract_punctuation(ngram_words[0]);
            let (_, suffix) = extract_punctuation(ngram_words[n - 1]);

            // Preserve case from first word.
            let corrected = preserve_case_pattern(ngram_words[0], replacement);

            result.push(format!("{}{}{}", prefix, corrected, suffix));
            i += n;
        } else {
            result.push(words[i].to_string());
            i += 1;
        }
    }

    result.join(" ")
}

/// Preserves the case pattern of the original word when applying a replacement
fn preserve_case_pattern(original: &str, replacement: &str) -> String {
    if original.chars().all(|c| c.is_uppercase()) {
        replacement.to_uppercase()
    } else if original.chars().next().is_some_and(|c| c.is_uppercase()) {
        let mut chars: Vec<char> = replacement.chars().collect();
        if let Some(first_char) = chars.get_mut(0) {
            *first_char = first_char.to_uppercase().next().unwrap_or(*first_char);
        }
        chars.into_iter().collect()
    } else {
        replacement.to_string()
    }
}

/// Extracts punctuation prefix and suffix from a word
fn extract_punctuation(word: &str) -> (&str, &str) {
    // String slices use byte offsets. Derive both boundaries from char_indices
    // so multibyte punctuation such as `。` and `「」` can never be split.
    let prefix_end = word
        .char_indices()
        .find(|(_, c)| c.is_alphanumeric())
        .map(|(index, _)| index)
        .unwrap_or(word.len());
    let suffix_start = word
        .char_indices()
        .rev()
        .find(|(_, c)| c.is_alphanumeric())
        .map(|(index, c)| index + c.len_utf8())
        .unwrap_or(0);

    let prefix = if prefix_end > 0 {
        &word[..prefix_end]
    } else {
        ""
    };

    let suffix = if suffix_start < word.len() {
        &word[suffix_start..]
    } else {
        ""
    };

    (prefix, suffix)
}

/// Evidence for the language of the text being cleaned.
///
/// This intentionally describes the transcription output, not Handy's UI
/// language. Unknown output languages fail closed: built-in filler removal is
/// skipped rather than applying a language profile speculatively.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OutputLanguageEvidence {
    UserSelected(String),
    ModelConstrained(String),
    /// The transcription model itself identified the language (audio-based
    /// LID, e.g. Whisper in auto mode).
    ModelDetected(String),
    /// Handy's spoken-language detector picked it, and the model ran with it.
    Detected(String),
    /// Detected from the transcribed text with high confidence, constrained to
    /// the model's supported languages. Weakest accepted evidence.
    TextDetected(String),
    TranslatedToEnglish,
    Unknown,
}

impl OutputLanguageEvidence {
    pub(crate) fn language(&self) -> Option<&str> {
        match self {
            Self::UserSelected(language)
            | Self::ModelConstrained(language)
            | Self::ModelDetected(language)
            | Self::Detected(language)
            | Self::TextDetected(language) => Some(language),
            Self::TranslatedToEnglish => Some("en"),
            Self::Unknown => None,
        }
    }
}

/// Filler tokens that are not lexical words in any language Handy's models can
/// output, so removing them cannot corrupt text regardless of the (possibly
/// unknown) output language. Kept deliberately conservative: anything that is a
/// real word somewhere ("um" pt/de, "ha" es, "ah"/"eh" interjections, "mm"
/// millimetres) belongs in the language-gated lists instead.
const UNIVERSAL_FILLER_WORDS: &[&str] = &[
    "uh", "uhm", "umm", "uhh", "uhhh", "ehh", "ehm", "ahm", "hmm", "hm", "mmm", "хм", "ммм",
];

/// Filler words that are only safe to remove with evidence for the output
/// language, because the same token is a real word elsewhere (e.g. Portuguese
/// "um" = "a/an", German "um" = "at/around", Spanish "ha" = "has").
fn gated_filler_patterns_for_language(lang: &str) -> &'static [Regex] {
    static ENGLISH: Lazy<Vec<Regex>> = Lazy::new(|| compile_builtin_fillers(&["um", "ah", "eh"]));
    static GERMAN: Lazy<Vec<Regex>> = Lazy::new(|| compile_builtin_fillers(&["äh", "ähm"]));
    static FRENCH: Lazy<Vec<Regex>> = Lazy::new(|| compile_builtin_fillers(&["euh"]));
    static RUSSIAN: Lazy<Vec<Regex>> =
        Lazy::new(|| compile_builtin_fillers(&["ээ", "эээ", "эмм", "ааа"]));

    match lang.split(['-', '_']).next().unwrap_or(lang) {
        "en" => &ENGLISH,
        "de" => &GERMAN,
        "fr" => &FRENCH,
        "ru" => &RUSSIAN,
        _ => &[],
    }
}

fn filler_pattern(word: &str) -> Result<Regex, regex::Error> {
    Regex::new(&format!(r"(?i)\b{}\b[,.]?", regex::escape(word)))
}

fn compile_builtin_fillers(words: &[&str]) -> Vec<Regex> {
    words
        .iter()
        .map(|word| filler_pattern(word).expect("valid built-in filler pattern"))
        .collect()
}

static UNIVERSAL_FILLER_PATTERNS: Lazy<Vec<Regex>> =
    Lazy::new(|| compile_builtin_fillers(UNIVERSAL_FILLER_WORDS));

static MULTI_SPACE_PATTERN: Lazy<Regex> = Lazy::new(|| Regex::new(r"\s{2,}").unwrap());

/// Collapses repeated words (3+ repetitions) to a single instance.
/// E.g., "wh wh wh wh" -> "wh", "I I I I" -> "I"
fn collapse_stutters(text: &str) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    if words.is_empty() {
        return text.to_string();
    }

    let mut result: Vec<&str> = Vec::new();
    let mut i = 0;

    while i < words.len() {
        let word = words[i];
        let word_lower = word.to_lowercase();

        if word_lower.chars().all(|c| c.is_alphabetic()) {
            // Count consecutive repetitions (case-insensitive)
            let mut count = 1;
            while i + count < words.len() && words[i + count].to_lowercase() == word_lower {
                count += 1;
            }

            // If 3+ repetitions, collapse to single instance
            if count >= 3 {
                result.push(word);
                i += count;
            } else {
                result.push(word);
                i += 1;
            }
        } else {
            result.push(word);
            i += 1;
        }
    }

    result.join(" ")
}

/// Whether a word appended to `kept` would open a sentence: nothing but
/// whitespace so far, or the last visible character ends a sentence.
fn opens_sentence(kept: &str) -> bool {
    kept.trim_end()
        .chars()
        .next_back()
        .is_none_or(|c| matches!(c, '.' | '!' | '?' | '…'))
}

/// Appends `segment` to `kept`. While `capital_owed` is set, the first
/// alphanumeric character of `segment` is uppercased and the debt is settled.
fn push_restoring_capital(kept: &mut String, segment: &str, capital_owed: &mut bool) {
    if *capital_owed {
        if let Some((index, first)) = segment.char_indices().find(|(_, c)| c.is_alphanumeric()) {
            *capital_owed = false;
            kept.push_str(&segment[..index]);
            kept.extend(first.to_uppercase());
            kept.push_str(&segment[index + first.len_utf8()..]);
            return;
        }
    }
    kept.push_str(segment);
}

/// Deletes every match of one filler pattern. A capitalized filler that opened
/// a sentence hands its capital to the word that takes its place, so
/// "Um, so I think" becomes "So I think" rather than "so I think".
fn remove_filler_matches(text: &str, pattern: &Regex) -> String {
    let mut kept = String::with_capacity(text.len());
    let mut resume = 0;
    let mut capital_owed = false;

    for filler in pattern.find_iter(text) {
        push_restoring_capital(&mut kept, &text[resume..filler.start()], &mut capital_owed);
        let capitalized = filler.as_str().starts_with(char::is_uppercase);
        capital_owed |= capitalized && opens_sentence(&kept);
        resume = filler.end();
    }
    push_restoring_capital(&mut kept, &text[resume..], &mut capital_owed);

    kept
}

/// Removes filler words from transcription output when enabled.
///
/// Built-in removal is two-tiered: [`UNIVERSAL_FILLER_WORDS`] apply regardless
/// of language evidence, while [`gated_filler_patterns_for_language`] tokens are
/// only removed when the output language is known. A custom list is an
/// explicit user override and replaces both tiers without requiring language
/// evidence. `Some(empty vec)` disables removal, preserving the legacy
/// power-user setting. The master toggle takes precedence over both built-in
/// and custom lists.
///
/// # Arguments
/// * `text` - The raw transcription text to filter
/// * `language` - Evidence for the language of the transcription output
/// * `custom_filler_words` - Optional user-provided filler word list. `Some(vec)` overrides
///   language defaults; `Some(empty vec)` disables filtering; `None` uses language defaults.
/// * `enabled` - Whether filler-word removal is enabled
///
/// # Returns
/// The text with configured filler words removed
pub fn remove_filler_words(
    text: &str,
    language: &OutputLanguageEvidence,
    custom_filler_words: &Option<Vec<String>>,
    enabled: bool,
) -> String {
    if !enabled {
        return text.to_string();
    }

    let initial = text.to_owned();
    if let Some(words) = custom_filler_words {
        return words
            .iter()
            .filter_map(|word| filler_pattern(word).ok())
            .fold(initial, |text, pattern| {
                remove_filler_matches(&text, &pattern)
            });
    }
    let gated = language
        .language()
        .map(gated_filler_patterns_for_language)
        .unwrap_or_default();
    UNIVERSAL_FILLER_PATTERNS
        .iter()
        .chain(gated)
        .fold(initial, |text, pattern| {
            remove_filler_matches(&text, pattern)
        })
}

/// Applies non-filler transcription cleanup.
///
/// Kept separate from [`remove_filler_words`] so disabling filler deletion
/// does not also disable the existing repeated-word and whitespace cleanup.
pub fn normalize_transcription_output(text: &str) -> String {
    let mut normalized = collapse_stutters(text);

    // Clean up multiple spaces to single space
    normalized = MULTI_SPACE_PATTERN
        .replace_all(&normalized, " ")
        .to_string();

    // Trim leading/trailing whitespace
    normalized.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Exercise the complete cleanup sequence with an explicitly selected
    /// language. Individual tests below predate the split between filler
    /// removal and non-filler normalization.
    fn filter_transcription_output(
        text: &str,
        language: &str,
        custom_filler_words: &Option<Vec<String>>,
    ) -> String {
        let language = OutputLanguageEvidence::UserSelected(language.to_string());
        let filtered = remove_filler_words(text, &language, custom_filler_words, true);
        normalize_transcription_output(&filtered)
    }

    #[test]
    fn test_apply_custom_words_exact_match() {
        let text = "hello world";
        let custom_words = vec!["Hello".to_string(), "World".to_string()];
        let result = apply_custom_words(text, &custom_words, 0.5);
        assert_eq!(result, "Hello World");
    }

    #[test]
    fn test_apply_custom_words_fuzzy_match() {
        let text = "helo wrold";
        let custom_words = vec!["hello".to_string(), "world".to_string()];
        let result = apply_custom_words(text, &custom_words, 0.5);
        assert_eq!(result, "hello world");
    }

    #[test]
    fn test_preserve_case_pattern() {
        assert_eq!(preserve_case_pattern("HELLO", "world"), "WORLD");
        assert_eq!(preserve_case_pattern("Hello", "world"), "World");
        assert_eq!(preserve_case_pattern("hello", "WORLD"), "WORLD");
    }

    #[test]
    fn test_extract_punctuation() {
        assert_eq!(extract_punctuation("hello"), ("", ""));
        assert_eq!(extract_punctuation("!hello?"), ("!", "?"));
        assert_eq!(extract_punctuation("...hello..."), ("...", "..."));
    }

    #[test]
    fn test_extract_punctuation_uses_unicode_boundaries() {
        assert_eq!(extract_punctuation("你好。"), ("", "。"));
        assert_eq!(extract_punctuation("「你好」"), ("「", "」"));
        assert_eq!(extract_punctuation("你好！"), ("", "！"));
    }

    #[test]
    fn test_empty_custom_words() {
        let text = "hello world";
        let custom_words = vec![];
        let result = apply_custom_words(text, &custom_words, 0.5);
        assert_eq!(result, "hello world");
    }

    #[test]
    fn language_variants_reuse_cached_filler_patterns() {
        let english = gated_filler_patterns_for_language("en");
        assert!(!english.is_empty());
        assert!(std::ptr::eq(
            english,
            gated_filler_patterns_for_language("en-US")
        ));
        assert!(std::ptr::eq(
            english,
            gated_filler_patterns_for_language("en_GB")
        ));
        assert!(gated_filler_patterns_for_language("pt").is_empty());
    }

    #[test]
    fn test_filter_filler_words() {
        let text = "So uhm I was thinking uh about this";
        let result = filter_transcription_output(text, "en", &None);
        assert_eq!(result, "So I was thinking about this");
    }

    #[test]
    fn test_filter_filler_words_case_insensitive() {
        let text = "UHM this is UH a test";
        let result = filter_transcription_output(text, "en", &None);
        assert_eq!(result, "This is a test");
    }

    #[test]
    fn test_filter_filler_words_with_punctuation() {
        let text = "Well, uhm, I think, uh. that's right";
        let result = filter_transcription_output(text, "en", &None);
        assert_eq!(result, "Well, I think, that's right");
    }

    #[test]
    fn test_filter_cleans_whitespace() {
        let text = "Hello    world   test";
        let result = filter_transcription_output(text, "en", &None);
        assert_eq!(result, "Hello world test");
    }

    #[test]
    fn test_filter_trims() {
        let text = "  Hello world  ";
        let result = filter_transcription_output(text, "en", &None);
        assert_eq!(result, "Hello world");
    }

    #[test]
    fn test_filter_combined() {
        let text = "  Uhm, so I was, uh, thinking about this  ";
        let result = filter_transcription_output(text, "en", &None);
        assert_eq!(result, "So I was, thinking about this");
    }

    #[test]
    fn test_filter_leading_filler_keeps_sentence_capital() {
        let result = filter_transcription_output("Um, so I think we should ship it.", "en", &None);
        assert_eq!(result, "So I think we should ship it.");

        let result = filter_transcription_output("That works. Um, let me check.", "en", &None);
        assert_eq!(result, "That works. Let me check.");

        // Mid-sentence there is no capital to hand over.
        let result = filter_transcription_output("He said, Um, not today.", "en", &None);
        assert_eq!(result, "He said, not today.");
    }

    #[test]
    fn test_filter_preserves_valid_text() {
        let text = "This is a completely normal sentence.";
        let result = filter_transcription_output(text, "en", &None);
        assert_eq!(result, "This is a completely normal sentence.");
    }

    #[test]
    fn test_filter_stutter_collapse() {
        let text = "w wh wh wh wh wh wh wh wh wh why";
        let result = filter_transcription_output(text, "en", &None);
        assert_eq!(result, "w wh why");
    }

    #[test]
    fn test_filter_stutter_short_words() {
        let text = "I I I I think so so so so";
        let result = filter_transcription_output(text, "en", &None);
        assert_eq!(result, "I think so");
    }

    #[test]
    fn test_filter_stutter_longer_words() {
        let text = "Check data doc doc doc doc documentation.";
        let result = filter_transcription_output(text, "en", &None);
        assert_eq!(result, "Check data doc documentation.");
    }

    #[test]
    fn test_filter_stutter_mixed_case() {
        let text = "No NO no NO no";
        let result = filter_transcription_output(text, "en", &None);
        assert_eq!(result, "No");
    }

    #[test]
    fn test_filter_stutter_preserves_two_repetitions() {
        let text = "no no is fine";
        let result = filter_transcription_output(text, "en", &None);
        assert_eq!(result, "no no is fine");
    }

    #[test]
    fn test_filter_english_removes_um() {
        let text = "um I think um this is good";
        let result = filter_transcription_output(text, "en", &None);
        assert_eq!(result, "I think this is good");
    }

    #[test]
    fn test_filter_portuguese_preserves_um() {
        // "um" means "a/an" in Portuguese
        let text = "um gato bonito";
        let result = filter_transcription_output(text, "pt", &None);
        assert_eq!(result, "um gato bonito");
    }

    #[test]
    fn test_filter_spanish_preserves_ha() {
        // "ha" means "has" in Spanish
        let text = "ha sido un buen día";
        let result = filter_transcription_output(text, "es", &None);
        assert_eq!(result, "ha sido un buen día");
    }

    #[test]
    fn test_filter_language_code_with_region() {
        // "pt-BR" should normalize to "pt"
        let text = "um gato bonito";
        let result = filter_transcription_output(text, "pt-BR", &None);
        assert_eq!(result, "um gato bonito");
    }

    #[test]
    fn test_filter_custom_filler_words_override() {
        let custom = Some(vec!["okay".to_string(), "right".to_string()]);
        let text = "okay so I think right this works";
        let result = filter_transcription_output(text, "en", &custom);
        assert_eq!(result, "so I think this works");
    }

    #[test]
    fn test_filter_custom_filler_words_empty_disables() {
        let custom = Some(vec![]);
        let text = "So uhm I was thinking uh about this";
        let result = filter_transcription_output(text, "en", &custom);
        // No filler words removed since custom list is empty
        assert_eq!(result, "So uhm I was thinking uh about this");
    }

    #[test]
    fn test_filter_unknown_language_still_removes_universal_fillers() {
        let text = "uh I think uhm this works";
        let result = filter_transcription_output(text, "xx", &None);
        assert_eq!(result, "I think this works");
    }

    #[test]
    fn test_filter_unknown_language_does_not_remove_um() {
        let text = "um I think this works";
        let result = filter_transcription_output(text, "xx", &None);
        assert_eq!(result, "um I think this works");
    }

    #[test]
    fn test_filter_unknown_evidence_removes_universal_keeps_gated() {
        let filtered = remove_filler_words(
            "uhh bueno hmm creo que um ha llegado",
            &OutputLanguageEvidence::Unknown,
            &None,
            true,
        );
        assert_eq!(
            normalize_transcription_output(&filtered),
            "bueno creo que um ha llegado"
        );

        let cyrillic = remove_filler_words(
            "хм я думаю ммм это работает",
            &OutputLanguageEvidence::Unknown,
            &None,
            true,
        );
        assert_eq!(
            normalize_transcription_output(&cyrillic),
            "я думаю это работает"
        );
    }

    #[test]
    fn test_filter_german_gated_fillers_require_evidence() {
        let text = "äh ich glaube ähm das passt";

        let unknown = remove_filler_words(text, &OutputLanguageEvidence::Unknown, &None, true);
        assert_eq!(normalize_transcription_output(&unknown), text);

        let result = filter_transcription_output(text, "de", &None);
        assert_eq!(result, "ich glaube das passt");
    }

    #[test]
    fn test_filter_russian_gated_fillers_require_evidence() {
        let text = "ээ я думаю эмм это 5 мм";

        let unknown = remove_filler_words(text, &OutputLanguageEvidence::Unknown, &None, true);
        assert_eq!(normalize_transcription_output(&unknown), text);

        let result = filter_transcription_output(text, "ru", &None);
        assert_eq!(result, "я думаю это 5 мм");
        assert_eq!(
            filter_transcription_output("Напиши букву эм", "ru", &None),
            "Напиши букву эм"
        );
    }

    #[test]
    fn test_filter_preserves_millimetre_unit() {
        // "mm" was removed from the filler lists because it eats units.
        let text = "the screw is 5 mm long";
        let result = filter_transcription_output(text, "en", &None);
        assert_eq!(result, "the screw is 5 mm long");
    }

    #[test]
    fn test_filter_detected_evidence_unlocks_gated_fillers() {
        let model = remove_filler_words(
            "um I think this works",
            &OutputLanguageEvidence::ModelDetected("en".to_string()),
            &None,
            true,
        );
        assert_eq!(normalize_transcription_output(&model), "I think this works");

        let text = remove_filler_words(
            "euh je pense que ça marche",
            &OutputLanguageEvidence::TextDetected("fr".to_string()),
            &None,
            true,
        );
        assert_eq!(
            normalize_transcription_output(&text),
            "je pense que ça marche"
        );
    }

    #[test]
    fn test_filter_master_toggle_disables_custom_and_builtin_removal() {
        let text = "um customword I think";
        let language = OutputLanguageEvidence::UserSelected("en".to_string());
        let custom = Some(vec!["customword".to_string()]);

        let result = remove_filler_words(text, &language, &custom, false);

        assert_eq!(result, text);
    }

    #[test]
    fn test_filter_custom_words_apply_without_language_evidence() {
        let custom = Some(vec!["customword".to_string()]);
        let text = "customword should be removed but um should remain";

        let filtered = remove_filler_words(text, &OutputLanguageEvidence::Unknown, &custom, true);
        let result = normalize_transcription_output(&filtered);

        assert_eq!(result, "should be removed but um should remain");
    }

    #[test]
    fn test_apply_custom_words_ngram_two_words() {
        let text = "il cui nome è Charge B, che permette";
        let custom_words = vec!["ChargeBee".to_string()];
        let result = apply_custom_words(text, &custom_words, 0.5);
        assert!(result.contains("ChargeBee,"), "unexpected result: {result}");
        assert!(!result.contains("Charge B"));
    }

    #[test]
    fn test_apply_custom_words_ngram_three_words() {
        let text = "use Chat G P T for this";
        let custom_words = vec!["ChatGPT".to_string()];
        let result = apply_custom_words(text, &custom_words, 0.5);
        assert!(result.contains("ChatGPT"));
    }

    #[test]
    fn test_apply_custom_words_prefers_longer_ngram() {
        let text = "Open AI GPT model";
        let custom_words = vec!["OpenAI".to_string(), "GPT".to_string()];
        let result = apply_custom_words(text, &custom_words, 0.5);
        assert_eq!(result, "OpenAI GPT model");
    }

    #[test]
    fn test_apply_custom_words_ngram_preserves_case() {
        let text = "CHARGE B is great";
        let custom_words = vec!["ChargeBee".to_string()];
        let result = apply_custom_words(text, &custom_words, 0.5);
        assert!(result.contains("CHARGEBEE"));
    }

    #[test]
    fn test_apply_custom_words_ngram_with_spaces_in_custom() {
        // Custom word with space should also match against split words
        let text = "using Mac Book Pro";
        let custom_words = vec!["MacBook Pro".to_string()];
        let result = apply_custom_words(text, &custom_words, 0.5);
        assert_eq!(result, "using MacBook Pro");
    }

    #[test]
    fn test_apply_custom_words_trailing_number_not_doubled() {
        // Verify that trailing non-alpha chars (like numbers) aren't double-counted
        // between build_ngram stripping them and extract_punctuation capturing them
        let text = "use GPT4 for this";
        let custom_words = vec!["GPT-4".to_string()];
        let result = apply_custom_words(text, &custom_words, 0.5);
        // Should NOT produce "GPT-44" (double-counting the trailing 4)
        assert!(
            !result.contains("GPT-44"),
            "got double-counted result: {}",
            result
        );
    }

    #[test]
    fn test_apply_custom_words_matches_ampersand_word() {
        let text = "send it to RD for review";
        let custom_words = vec!["R&D".to_string()];
        let result = apply_custom_words(text, &custom_words, 0.18);
        assert_eq!(result, "send it to R&D for review");
    }

    #[test]
    fn test_apply_custom_words_matches_spoken_ampersand_word() {
        let text = "send it to R and D for review";
        let custom_words = vec!["R&D".to_string()];
        let result = apply_custom_words(text, &custom_words, 0.18);
        assert_eq!(result, "send it to R&D for review");
    }

    #[test]
    fn test_apply_custom_words_preserves_ampersand_word() {
        let text = "send it to R&D for review";
        let custom_words = vec!["R&D".to_string()];
        let result = apply_custom_words(text, &custom_words, 0.18);
        assert_eq!(result, "send it to R&D for review");
    }

    #[test]
    fn test_apply_custom_words_handles_unicode_punctuation() {
        let text = "「Handee。」";
        let custom_words = vec!["Handy".to_string()];
        let result = apply_custom_words(text, &custom_words, 0.5);
        assert_eq!(result, "「Handy。」");
    }

    #[test]
    fn test_apply_custom_words_skips_cjk_fuzzy_matching() {
        let text = "你好。";
        let custom_words = vec!["你号".to_string()];
        let result = apply_custom_words(text, &custom_words, 1.0);
        assert_eq!(result, text);
    }
}

#[cfg(test)]
mod replacement_tests {
    use super::*;

    fn rule(pattern: &str, replacement: &str) -> ReplacementRule {
        ReplacementRule {
            id: pattern.into(),
            pattern: pattern.into(),
            replacement: replacement.into(),
            is_regex: false,
            case_sensitive: false,
            enabled: true,
        }
    }

    #[test]
    fn literal_replacements_respect_each_word_boundary_and_case() {
        assert_eq!(
            apply_replacement_rules("Cat cat cats bobcat cat_cat CAT", &[rule("cat", "$1")]),
            "$1 $1 cats bobcat cat_cat $1"
        );
        let mut literal = rule("#Cat", "dog");
        literal.case_sensitive = true;
        assert_eq!(
            apply_replacement_rules("a#Cat #cat #Cats", &[literal]),
            "adog #cat #Cats"
        );
    }

    #[test]
    fn regex_captures_rules_in_order_and_ignores_invalid_or_disabled_rules() {
        let mut invalid = rule("(", "broken");
        invalid.is_regex = true;
        let mut number = rule(r"ticket (\d+)", "#$1");
        number.is_regex = true;
        let mut disabled = rule("issue", "unused");
        disabled.enabled = false;
        assert_eq!(
            apply_replacement_rules(
                "Ticket 42",
                &[invalid, number, rule("#42", "issue"), disabled]
            ),
            "issue"
        );
    }

    #[test]
    fn protects_fenced_and_inline_code_urls_and_paths() {
        let fence = "```rs\ncat(/cat/cat);\n```";
        let protected = format!("https://host/cat?q=cat HTTP://cat.test /cat/cat `cat` {fence}");
        let input = format!("cat {protected} cat");
        assert_eq!(
            apply_replacement_rules(&input, &[rule("cat", "dog")]),
            format!("dog {protected} dog")
        );
        assert_eq!(
            apply_replacement_rules("cat ```\ncat", &[rule("cat", "dog")]),
            "dog ```\ncat"
        );
    }

    #[test]
    fn replacement_rules_protect_double_backticks_and_additional_paths() {
        let rules = [rule("cat", "dog")];
        let protected = r#"``cat `cat` name`` C:\cat\cat D:/cat/cat ./cat ../cat/cat"#;
        assert_eq!(
            apply_replacement_rules(&format!("cat {protected} cat"), &rules),
            format!("dog {protected} dog"),
        );
    }

    #[test]
    fn regex_cannot_span_protected_text_or_match_anchors_after_it() {
        let mut crosses = rule(r"foo.*bar", "deleted");
        crosses.is_regex = true;
        let mut anchored = rule("^ bar", "incorrect");
        anchored.is_regex = true;
        assert_eq!(
            apply_replacement_rules("foo `x` bar", &[crosses, anchored]),
            "foo `x` bar"
        );
    }
}

#[cfg(test)]
mod voice_snippet_tests {
    use super::apply_voice_snippets;
    use crate::settings::VoiceSnippet;

    #[test]
    fn inline_snippets_preserve_protected_spans() {
        let protected = "https://example.com/docs ./docs/readme `docs` ```\n docs\n```";
        assert_eq!(
            apply_voice_snippets(
                &format!("docs {protected} docs"),
                &[snippet("docs", "expanded")]
            ),
            (format!("expanded {protected} expanded"), false),
        );
    }

    fn snippet(trigger: &str, expansion: &str) -> VoiceSnippet {
        VoiceSnippet {
            id: trigger.into(),
            trigger: trigger.into(),
            expansion: expansion.into(),
            command_only: false,
            enabled: true,
        }
    }

    #[test]
    fn whole_utterance_ignores_case_and_trailing_punctuation_and_preserves_expansion() {
        let expansion = " https://example.com/$1\n\n";
        let snippets = [snippet("моя ссылка", expansion)];
        assert_eq!(
            apply_voice_snippets(" Моя ССЫЛКА!? ", &snippets),
            (expansion.into(), true)
        );
    }

    #[test]
    fn command_snippets_never_expand_in_ordinary_text() {
        let mut email = snippet("my email", "hello@example.test");
        email.command_only = true;
        assert_eq!(
            apply_voice_snippets("my email.", &[email]),
            ("my email.".into(), false)
        );
    }

    #[test]
    fn inline_expansion_uses_word_boundaries_and_preserves_sentence_punctuation() {
        let snippets = [
            snippet("docs", "text"),
            snippet("docs link", "https://example.com/$1"),
        ];
        assert_eq!(
            apply_voice_snippets("Open (DOCS LINK), docs_links, and mydocs link.", &snippets),
            (
                "Open (https://example.com/$1), docs_links, and mydocs link.".into(),
                false
            )
        );
    }

    #[test]
    fn disabled_or_empty_triggers_do_not_expand_and_expansions_do_not_chain() {
        let mut disabled = snippet("secret", "changed");
        disabled.enabled = false;
        let snippets = [
            disabled,
            snippet("", "changed"),
            snippet("say docs", "secret"),
        ];
        assert_eq!(
            apply_voice_snippets("say docs and secret", &snippets),
            ("secret and secret".into(), false)
        );
        assert_eq!(
            apply_voice_snippets("secret!", &snippets),
            ("secret!".into(), false)
        );
    }
}

#[cfg(test)]
mod context_snippet_tests {
    use super::*;

    #[test]
    fn hides_secrets_before_clipping_raw_context() {
        let filler = "word ".repeat(30);
        let raw = format!("bearer\tAbcdefghijklmnop+/.12345-== {filler}");
        let snippet = context_snippet(&raw, None, 80, true).expect("snippet");
        assert!(snippet.contains("[redacted]"));
        assert!(!snippet.contains("bearer"));
        assert!(!snippet.contains("Abcdefghijklmnop"));
        assert!(snippet.chars().count() <= 80);
    }

    #[test]
    fn trims_partial_words_at_clip_boundaries() {
        assert_eq!(
            context_snippet("aaaa bbbb cccc dddd", None, 11, false).as_deref(),
            Some("aaaa bbbb")
        );
        let text = "alpha beta gamma delta epsilon";
        assert_eq!(
            context_snippet(text, Some(16), 10, false).as_deref(),
            Some("gamma")
        );
        assert_eq!(
            context_snippet("alpha beta gamma", None, 10, false).as_deref(),
            Some("alpha beta")
        );
    }

    #[test]
    fn large_secret_inside_generous_raw_window_is_fully_redacted() {
        let prefix = "x ".repeat(2000);
        let secret = "ghp_0123456789abcdefghij0123456789";
        let raw = format!("{prefix}{secret} suffix");
        let snippet = context_snippet(&raw, Some(4000), 500, true).expect("snippet");
        assert!(snippet.contains("[redacted]"));
        assert!(!snippet.contains("ghp_0123"));
        assert!(!snippet.contains("23456789"));
    }

    #[test]
    fn empty_and_invalid_inputs_return_none() {
        assert_eq!(context_snippet("", None, 10, true), None);
        assert_eq!(context_snippet("hello", None, 0, true), None);
        assert_eq!(context_snippet("   ", None, 10, true), None);
    }
}
