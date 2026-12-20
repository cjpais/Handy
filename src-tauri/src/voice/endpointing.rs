//! Two-stage acoustic + semantic RU/EN turn endpointing and fast VAD barge-in detection.

use std::collections::VecDeque;

const SAMPLE_RATE: usize = 16_000;

#[derive(Clone, Copy, Debug)]
pub struct EndpointConfig {
    /// Consecutive voiced frames required to trigger barge-in while TTS is speaking.
    /// 3 frames * 32 ms = 96 ms (target: <150 ms).
    pub barge_in_onset_frames: usize,
    /// Consecutive voiced frames required to start a user utterance while listening.
    pub speech_onset_frames: usize,
    /// Minimum voiced speech duration before an utterance can commit.
    pub min_speech_ms: u64,
    /// Stage 1 silence threshold for quick turn-end check (target: 400-800 ms).
    pub fast_silence_ms: u64,
    /// Stage 2 silence deadline when the decoded text looks syntactically incomplete
    /// (e.g. «Я думаю, что…» followed by a thinking pause).
    pub incomplete_silence_ms: u64,
    /// Pre-roll audio kept before onset so leading syllables are never clipped.
    pub pre_roll_ms: u64,
    /// Maximum single utterance duration before forced commit.
    pub max_utterance_ms: u64,
}

impl Default for EndpointConfig {
    fn default() -> Self {
        Self {
            barge_in_onset_frames: 3,
            speech_onset_frames: 2,
            min_speech_ms: 250,
            fast_silence_ms: 550,
            incomplete_silence_ms: 2100,
            pre_roll_ms: 320,
            max_utterance_ms: 45_000,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum EndpointEvent {
    /// Sustained user speech began while TTS was speaking; pause TTS immediately.
    BargeIn,
    /// User started speaking while listening.
    SpeechStart,
    /// Stage 1 silence reached; caller should decode `audio` and pass text to
    /// `is_likely_incomplete()` (or commit immediately if complete).
    CheckTurnEnd { audio: Vec<f32> },
    /// Hard timeout or Stage 2 silence elapsed; commit `audio` unconditionally.
    CommitTurn { audio: Vec<f32> },
    /// Very short noise burst ended without meeting `min_speech_ms`.
    FalseAlarm,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TrackerPhase {
    Idle,
    Speaking,
    ExtendedWait,
}

/// Pure stateful frame-by-frame turn endpoint tracker.
pub struct TurnEndpointTracker {
    config: EndpointConfig,
    phase: TrackerPhase,
    pre_roll: VecDeque<Vec<f32>>,
    pre_roll_samples: usize,
    utterance: Vec<f32>,
    consecutive_voiced: usize,
    voiced_samples: usize,
    silence_samples: usize,
    barge_in_emitted: bool,
}

impl TurnEndpointTracker {
    pub fn new(config: EndpointConfig) -> Self {
        Self {
            config,
            phase: TrackerPhase::Idle,
            pre_roll: VecDeque::new(),
            pre_roll_samples: 0,
            utterance: Vec::new(),
            consecutive_voiced: 0,
            voiced_samples: 0,
            silence_samples: 0,
            barge_in_emitted: false,
        }
    }

    pub fn is_in_speech(&self) -> bool {
        self.phase != TrackerPhase::Idle
    }

    pub fn reset(&mut self) {
        self.phase = TrackerPhase::Idle;
        self.pre_roll.clear();
        self.pre_roll_samples = 0;
        self.utterance.clear();
        self.consecutive_voiced = 0;
        self.voiced_samples = 0;
        self.silence_samples = 0;
        self.barge_in_emitted = false;
    }

    /// Call when Stage 1 (`CheckTurnEnd`) decoded an incomplete clause and wants
    /// to give the user a natural thinking pause up to `incomplete_silence_ms`.
    pub fn extend_for_natural_pause(&mut self) {
        if self.phase == TrackerPhase::Speaking {
            self.phase = TrackerPhase::ExtendedWait;
        }
    }

    /// Call when Stage 1 (`CheckTurnEnd`) was accepted and committed by the caller.
    pub fn mark_committed(&mut self) {
        self.reset();
    }

    /// Feed one 16 kHz mono frame along with its Silero VAD decision and whether TTS is speaking.
    pub fn observe(
        &mut self,
        frame: &[f32],
        voiced: bool,
        tts_speaking: bool,
    ) -> Vec<EndpointEvent> {
        let mut events = Vec::new();
        let pre_roll_cap = ms_to_samples(self.config.pre_roll_ms);
        let min_speech_samples = ms_to_samples(self.config.min_speech_ms);
        let fast_silence_samples = ms_to_samples(self.config.fast_silence_ms);
        let incomplete_silence_samples = ms_to_samples(self.config.incomplete_silence_ms);
        let max_utterance_samples = ms_to_samples(self.config.max_utterance_ms);

        match self.phase {
            TrackerPhase::Idle => {
                self.push_pre_roll(frame, pre_roll_cap);
                if voiced {
                    self.consecutive_voiced += 1;
                    let onset_needed = if tts_speaking {
                        self.config.barge_in_onset_frames
                    } else {
                        self.config.speech_onset_frames
                    };
                    if self.consecutive_voiced >= onset_needed {
                        self.phase = TrackerPhase::Speaking;
                        self.utterance.clear();
                        for buffered in self.pre_roll.drain(..) {
                            self.utterance.extend_from_slice(&buffered);
                        }
                        self.pre_roll_samples = 0;
                        self.voiced_samples = self.consecutive_voiced * frame.len();
                        self.silence_samples = 0;
                        if tts_speaking {
                            self.barge_in_emitted = true;
                            events.push(EndpointEvent::BargeIn);
                        } else {
                            events.push(EndpointEvent::SpeechStart);
                        }
                    }
                } else {
                    self.consecutive_voiced = 0;
                }
            }
            TrackerPhase::Speaking | TrackerPhase::ExtendedWait => {
                self.utterance.extend_from_slice(frame);
                if voiced {
                    self.voiced_samples += frame.len();
                    self.silence_samples = 0;
                    self.consecutive_voiced += 1;
                    // User resumed speaking after a natural pause -> return to Speaking.
                    self.phase = TrackerPhase::Speaking;
                    if tts_speaking
                        && !self.barge_in_emitted
                        && self.consecutive_voiced >= self.config.barge_in_onset_frames
                    {
                        self.barge_in_emitted = true;
                        events.push(EndpointEvent::BargeIn);
                    }
                } else {
                    self.consecutive_voiced = 0;
                    self.silence_samples += frame.len();
                }

                if self.utterance.len() >= max_utterance_samples {
                    let audio = std::mem::take(&mut self.utterance);
                    self.reset();
                    events.push(EndpointEvent::CommitTurn { audio });
                    return events;
                }

                match self.phase {
                    TrackerPhase::Speaking if self.silence_samples >= fast_silence_samples => {
                        if self.voiced_samples < min_speech_samples {
                            self.reset();
                            events.push(EndpointEvent::FalseAlarm);
                        } else {
                            // Keep `self.utterance` intact in case the caller extends for a pause!
                            events.push(EndpointEvent::CheckTurnEnd {
                                audio: self.utterance.clone(),
                            });
                        }
                    }
                    TrackerPhase::ExtendedWait
                        if self.silence_samples >= incomplete_silence_samples =>
                    {
                        let audio = std::mem::take(&mut self.utterance);
                        self.reset();
                        events.push(EndpointEvent::CommitTurn { audio });
                    }
                    _ => {}
                }
            }
        }

        events
    }

    fn push_pre_roll(&mut self, frame: &[f32], max_samples: usize) {
        self.pre_roll.push_back(frame.to_vec());
        self.pre_roll_samples += frame.len();
        while self.pre_roll_samples > max_samples {
            if let Some(dropped) = self.pre_roll.pop_front() {
                self.pre_roll_samples = self.pre_roll_samples.saturating_sub(dropped.len());
            } else {
                break;
            }
        }
    }
}

fn ms_to_samples(ms: u64) -> usize {
    (ms as usize) * SAMPLE_RATE / 1000
}

const TRAILING_INCOMPLETE_WORDS: &[&str] = &[
    // Russian conjunctions, prepositions, fillers, hanging clauses
    "что",
    "чтобы",
    "и",
    "а",
    "но",
    "или",
    "если",
    "потому",
    "значит",
    "как",
    "когда",
    "где",
    "который",
    "которая",
    "которое",
    "которые",
    "ну",
    "ээ",
    "эээ",
    "эм",
    "мм",
    "короче",
    "типа",
    "допустим",
    "например",
    "для",
    "про",
    "на",
    "в",
    "к",
    "с",
    "по",
    "о",
    "об",
    "от",
    "до",
    "из",
    "без",
    "между",
    "через",
    // English conjunctions, prepositions, fillers
    "and",
    "but",
    "or",
    "so",
    "because",
    "if",
    "that",
    "which",
    "when",
    "where",
    "while",
    "with",
    "for",
    "to",
    "of",
    "in",
    "on",
    "at",
    "um",
    "uh",
    "erm",
    "well",
    "like",
    "actually",
    "maybe",
];

const TRAILING_INCOMPLETE_BIGRAMS: &[&str] = &[
    "я думаю",
    "мне кажется",
    "как бы",
    "то есть",
    "так как",
    "потому что",
    "для того",
    "в том",
    "на самом",
    "i think",
    "i mean",
    "kind of",
    "sort of",
    "going to",
];

/// Heuristic semantic completeness check for RU/EN utterances.
/// Returns `true` when the user likely paused mid-thought (e.g. «Я думаю, что…»).
pub fn is_likely_incomplete(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.ends_with('…')
        || trimmed.ends_with("...")
        || trimmed.ends_with(',')
        || trimmed.ends_with(':')
        || trimmed.ends_with('—')
        || trimmed.ends_with('-')
    {
        return true;
    }

    let words: Vec<String> = trimmed
        .split_whitespace()
        .map(|w| {
            w.trim_matches(|c: char| !c.is_alphanumeric())
                .to_lowercase()
                .replace('ё', "е")
        })
        .filter(|w| !w.is_empty())
        .collect();

    let Some(last) = words.last() else {
        return false;
    };

    if TRAILING_INCOMPLETE_WORDS.contains(&last.as_str()) {
        return true;
    }

    if words.len() >= 2 {
        let bigram = format!("{} {}", words[words.len() - 2], last);
        if TRAILING_INCOMPLETE_BIGRAMS.contains(&bigram.as_str()) {
            return true;
        }
    }

    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame32() -> Vec<f32> {
        vec![0.1; 512] // 32 ms at 16 kHz
    }

    #[test]
    fn barge_in_triggers_within_96ms_of_voiced_speech() {
        let mut tracker = TurnEndpointTracker::new(EndpointConfig::default());
        let f = frame32();
        assert!(tracker.observe(&f, true, true).is_empty()); // 32 ms
        assert!(tracker.observe(&f, true, true).is_empty()); // 64 ms
        let events = tracker.observe(&f, true, true); // 96 ms
        assert_eq!(events, vec![EndpointEvent::BargeIn]);
    }

    #[test]
    fn natural_pause_extends_and_merges_resumed_speech() {
        let mut tracker = TurnEndpointTracker::new(EndpointConfig::default());
        let f = frame32();

        // 10 voiced frames (~320 ms)
        for _ in 0..10 {
            let _ = tracker.observe(&f, true, false);
        }

        // 18 silent frames (~576 ms) -> triggers Stage 1 CheckTurnEnd
        let mut got_check = false;
        for _ in 0..18 {
            for ev in tracker.observe(&f, false, false) {
                if matches!(ev, EndpointEvent::CheckTurnEnd { .. }) {
                    got_check = true;
                }
            }
        }
        assert!(got_check);
        assert!(is_likely_incomplete("Я думаю, что…"));
        tracker.extend_for_natural_pause();

        // 40 more silent frames (~1280 ms, total silence ~1856 ms < 2100 ms) -> still waiting!
        for _ in 0..40 {
            assert!(tracker.observe(&f, false, false).is_empty());
        }

        // User resumes speaking for 10 frames, then pauses 18 frames -> CheckTurnEnd with FULL merged audio!
        for _ in 0..10 {
            assert!(tracker.observe(&f, true, false).is_empty());
        }
        let mut final_audio_len = 0;
        for _ in 0..18 {
            for ev in tracker.observe(&f, false, false) {
                if let EndpointEvent::CheckTurnEnd { audio } = ev {
                    final_audio_len = audio.len();
                }
            }
        }
        assert!(
            final_audio_len >= (10 + 18 + 40 + 10) * 512,
            "expected merged utterance across natural pause, got {final_audio_len} samples"
        );
    }

    #[test]
    fn short_noise_blip_emits_false_alarm() {
        let mut tracker = TurnEndpointTracker::new(EndpointConfig::default());
        let f = frame32();
        // 3 voiced frames (96 ms < 250 ms min_speech_ms)
        for _ in 0..3 {
            let _ = tracker.observe(&f, true, true);
        }
        let mut false_alarm = false;
        for _ in 0..20 {
            if tracker
                .observe(&f, false, false)
                .contains(&EndpointEvent::FalseAlarm)
            {
                false_alarm = true;
            }
        }
        assert!(false_alarm);
        assert!(!tracker.is_in_speech());
    }

    #[test]
    fn detects_russian_and_english_incomplete_clauses() {
        assert!(is_likely_incomplete("Я думаю, что"));
        assert!(is_likely_incomplete("Я думаю, что…"));
        assert!(is_likely_incomplete("Давай сделаем три тарифа, и"));
        assert!(is_likely_incomplete("I think we should base it on"));
        assert!(!is_likely_incomplete("Давай сделаем по локациям."));
        assert!(!is_likely_incomplete("Yes, let's check billing."));
    }
}
