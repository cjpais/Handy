use crate::settings::VoiceSnippet;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum VoiceCommand {
    Insert(String),
    UndoInsertion,
    DeleteSentence,
    EditSelection(&'static str),
}

const SHORTEN: &str = "Shorten the selected text while preserving its meaning and language.";
const ENGLISH: &str = "Translate the selected text into English.";
const RUSSIAN: &str = "Translate the selected text into Russian.";
const CHECKLIST: &str =
    "Turn the selected text into a checklist using '- [ ] ' for each item. Preserve its language.";

pub(crate) fn recognize(text: &str, snippets: &[VoiceSnippet]) -> Option<VoiceCommand> {
    use VoiceCommand::*;
    let utterance = normalize(text);
    Some(match utterance.as_str() {
        "new line" | "newline" | "новая строка" => Insert("\n".into()),
        "new paragraph" | "новый абзац" => Insert("\n\n".into()),
        "undo last insertion" | "отмени последнюю вставку" => UndoInsertion,
        "delete last sentence" | "удали последнее предложение" => {
            DeleteSentence
        }
        "shorten selection" | "сократи выделенное" => EditSelection(SHORTEN),
        "translate to english" | "переведи на английский" => {
            EditSelection(ENGLISH)
        }
        "translate to russian" | "переведи на русский" => EditSelection(RUSSIAN),
        "make a checklist" | "сделай чек-лист" | "сделай чеклист" => {
            EditSelection(CHECKLIST)
        }
        _ => {
            let trigger = utterance
                .strip_prefix("insert snippet ")
                .or_else(|| utterance.strip_prefix("вставь фрагмент "))?;
            return snippets
                .iter()
                .find(|snippet| {
                    snippet.enabled
                        && !snippet.expansion.is_empty()
                        && normalize(&snippet.trigger) == trigger
                })
                .map(|snippet| Insert(snippet.expansion.clone()));
        }
    })
}

fn normalize(text: &str) -> String {
    text.trim()
        .trim_end_matches(['.', '!', '?', '…', '。', '！', '？'])
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Retain the earlier sentences of one verified insertion, including any
/// separator whitespace. A decimal or a domain name has no sentence break.
pub(crate) fn before_last_sentence(text: &str) -> &str {
    let trimmed = text.trim_end();
    let Some(last) = crate::voice::text::sentence_slices(trimmed).pop() else {
        return "";
    };
    let earlier = trimmed.strip_suffix(last).unwrap_or_default();
    if earlier.trim().is_empty() {
        ""
    } else {
        earlier
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_match_only_whole_utterances() {
        assert_eq!(
            recognize(" NEW  LINE. ", &[]),
            Some(VoiceCommand::Insert("\n".into()))
        );
        assert_eq!(
            recognize("НОВЫЙ АБЗАЦ!", &[]),
            Some(VoiceCommand::Insert("\n\n".into()))
        );
        assert_eq!(
            recognize("Удали последнее предложение.", &[]),
            Some(VoiceCommand::DeleteSentence)
        );
        assert_eq!(
            recognize("Undo last insertion.", &[]),
            Some(VoiceCommand::UndoInsertion)
        );
        assert_eq!(
            recognize("Переведи на английский", &[]),
            Some(VoiceCommand::EditSelection(ENGLISH))
        );
        assert_eq!(recognize("say new line", &[]), None);
        assert_eq!(recognize("new line, please", &[]), None);
        assert_eq!(recognize("new line. Another sentence.", &[]), None);
    }

    #[test]
    fn explicit_snippet_expansion_uses_the_saved_text_verbatim() {
        let mut snippet = VoiceSnippet {
            id: "1".into(),
            trigger: "Work email".into(),
            expansion: "name@example.test".into(),
            command_only: true,
            enabled: true,
        };
        assert_eq!(
            recognize("Insert snippet work email!", std::slice::from_ref(&snippet)),
            Some(VoiceCommand::Insert("name@example.test".into()))
        );
        assert_eq!(
            recognize("work email", std::slice::from_ref(&snippet)),
            None
        );
        snippet.enabled = false;
        assert_eq!(recognize("insert snippet work email", &[snippet]), None);
    }

    #[test]
    fn sentence_deletion_stays_inside_the_insertion() {
        assert_eq!(before_last_sentence("First. Second?!  "), "First. ");
        assert_eq!(before_last_sentence("Один. Два"), "Один. ");
        assert_eq!(
            before_last_sentence("Version 1.2. Next sentence"),
            "Version 1.2. "
        );
        assert_eq!(before_last_sentence("email@example.test "), "");
        assert_eq!(
            before_last_sentence("She said “Yes.” Next."),
            "She said “Yes.” "
        );
        assert_eq!(before_last_sentence("Talk to Dr. Example."), "");
    }
}
