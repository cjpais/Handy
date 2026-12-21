//! Deterministic local voice command classification (no LLM round-trip).

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum VoiceCommand {
    /// Stop active TTS playback and return to listening («Стоп», «Хватит»).
    StopSpeaking,
    /// Pause the conversation and keep TTS playback cursor («Подожди», «Пауза»).
    PauseConversation,
    /// Resume paused playback from where it stopped («Продолжай»).
    ResumeConversation,
    /// Request cancellation of the running coding agent independently of speech («Останови выполнение»).
    CancelExecution,
    /// Discard remaining spoken answer and incorporate user correction («Нет, я имел в виду…»).
    Correction { text: String },
    /// Ordinary conversational turn.
    Utterance { text: String },
}

const STOP_EXACT: &[&str] = &[
    "стоп",
    "хватит",
    "замолчи",
    "тихо",
    "достаточно",
    "перестань",
    "не говори",
    "stop",
    "stop speaking",
    "be quiet",
    "shut up",
];

const PAUSE_EXACT: &[&str] = &[
    "подожди",
    "погоди",
    "пауза",
    "минутку",
    "секунду",
    "секундочку",
    "постой",
    "wait",
    "hold on",
    "pause",
    "one second",
];

const RESUME_EXACT: &[&str] = &[
    "продолжай",
    "продолжим",
    "дальше",
    "говори дальше",
    "давай дальше",
    "continue",
    "resume",
    "go on",
    "keep going",
];

const CANCEL_EXECUTION_PHRASES: &[&str] = &[
    "останови выполнение",
    "остановить выполнение",
    "отмени выполнение",
    "отмени задачу",
    "останови задачу",
    "останови агента",
    "прерви выполнение",
    "стоп выполнение",
    "stop execution",
    "cancel execution",
    "cancel the task",
    "cancel task",
    "stop the agent",
    "abort task",
];

const CORRECTION_PREFIXES: &[&str] = &[
    "нет я имел в виду",
    "нет я имела в виду",
    "я имел в виду",
    "я имела в виду",
    "нет подожди",
    "подожди нет",
    "нет на самом деле",
    "нет давай лучше",
    "нет не так",
    "не так я имел в виду",
    "стоп нет",
    "no i meant",
    "wait no",
    "actually no",
    "no actually",
    "i meant",
];

fn normalize_for_match(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_space = true;
    for ch in raw.chars() {
        if ch.is_alphanumeric() {
            for lower in ch.to_lowercase() {
                // Fold Russian `ё` -> `е` so ASR variations match reliably.
                out.push(if lower == 'ё' { 'е' } else { lower });
            }
            prev_space = false;
        } else if !prev_space {
            out.push(' ');
            prev_space = true;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Classify a transcribed utterance into a local control command or conversational turn.
pub fn classify_utterance(raw: &str) -> VoiceCommand {
    let trimmed = raw.trim();
    let norm = normalize_for_match(trimmed);
    if norm.is_empty() {
        return VoiceCommand::Utterance {
            text: String::new(),
        };
    }

    if CANCEL_EXECUTION_PHRASES
        .iter()
        .any(|phrase| norm == *phrase || norm.starts_with(&format!("{phrase} ")))
    {
        return VoiceCommand::CancelExecution;
    }

    if STOP_EXACT.contains(&norm.as_str()) {
        return VoiceCommand::StopSpeaking;
    }

    if PAUSE_EXACT.contains(&norm.as_str()) {
        return VoiceCommand::PauseConversation;
    }

    if RESUME_EXACT.contains(&norm.as_str()) {
        return VoiceCommand::ResumeConversation;
    }

    if CORRECTION_PREFIXES
        .iter()
        .any(|prefix| norm == *prefix || norm.starts_with(&format!("{prefix} ")))
    {
        return VoiceCommand::Correction {
            text: trimmed.to_string(),
        };
    }

    VoiceCommand::Utterance {
        text: trimmed.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_russian_and_english_control_commands() {
        assert_eq!(classify_utterance("Стоп!"), VoiceCommand::StopSpeaking);
        assert_eq!(classify_utterance("  хватит. "), VoiceCommand::StopSpeaking);
        assert_eq!(
            classify_utterance("Подожди…"),
            VoiceCommand::PauseConversation
        );
        assert_eq!(classify_utterance("Пауза"), VoiceCommand::PauseConversation);
        assert_eq!(
            classify_utterance("Продолжай."),
            VoiceCommand::ResumeConversation
        );
        assert_eq!(
            classify_utterance("Останови выполнение!"),
            VoiceCommand::CancelExecution
        );
        assert_eq!(
            classify_utterance("Cancel the task"),
            VoiceCommand::CancelExecution
        );
    }

    #[test]
    fn matches_correction_prefixes_without_dropping_content() {
        assert_eq!(
            classify_utterance("Нет, я имел в виду тарифы по локациям."),
            VoiceCommand::Correction {
                text: "Нет, я имел в виду тарифы по локациям.".to_string(),
            }
        );
        assert_eq!(
            classify_utterance("Wait, no, actually let's base it on locations."),
            VoiceCommand::Correction {
                text: "Wait, no, actually let's base it on locations.".to_string(),
            }
        );
    }

    #[test]
    fn does_not_misclassify_normal_sentences_starting_with_stop_words() {
        assert_eq!(
            classify_utterance("Подожди, давай посмотрим архитектуру биллинга."),
            VoiceCommand::Utterance {
                text: "Подожди, давай посмотрим архитектуру биллинга.".to_string(),
            }
        );
        assert_eq!(
            classify_utterance("Остановим этот шаг позже, когда проверим тесты."),
            VoiceCommand::Utterance {
                text: "Остановим этот шаг позже, когда проверим тесты.".to_string(),
            }
        );
    }
}
