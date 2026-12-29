//! Incremental RU→EN live translation stabilization for the streaming overlay.
//!
//! Pure state machine: takes rolling ASR Russian snapshots, gates translation
//! requests with debounce / adaptive slow-RTT backoff / circuit breaker, and
//! stabilizes incoming English hypotheses with word-level LocalAgreement-2 plus
//! a trailing holdback buffer for late RU→EN verb/negation reordering.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::watch;

use crate::runtime::Backend as EngineContext;
use log::debug;
use serde::{Deserialize, Serialize};

use crate::audio_toolkit::text::{redact_secret_fields, restore_secrets};
use crate::llm_client;
use crate::settings::AppSettings;

/// Event name listened to by `src/overlay/RecordingOverlay.tsx`.
pub const STREAM_TRANSLATION_EVENT: &str = "stream-translation-event";

/// Timeout for a single live translation preview HTTP request.
const PREVIEW_HTTP_TIMEOUT: Duration = Duration::from_millis(2500);

/// Maximum response body size accepted from the local preview endpoint.
const MAX_PREVIEW_RESPONSE_BYTES: usize = 32 * 1024;

/// Number of trailing words kept tentative so late RU→EN verb/negation
/// reordering does not prematurely commit into `committed_en`.
pub const HOLDBACK_WORDS: usize = 3;

/// Base debounce between translation requests during continuous speech.
pub const BASE_DEBOUNCE: Duration = Duration::from_millis(500);

/// RTT threshold above which a translation response counts as slow.
pub const SLOW_RTT_THRESHOLD: Duration = Duration::from_millis(1200);

/// Maximum adaptive debounce interval under sustained slow responses.
pub const MAX_BACKOFF_DEBOUNCE: Duration = Duration::from_millis(3000);

/// Consecutive request failures required to trip the session circuit breaker.
pub const CIRCUIT_BREAKER_FAILURES: u32 = 3;

/// Stateful stabilizer for a single streaming dictation session's live EN preview.
#[derive(Debug, Clone, Default)]
pub struct LiveTranslationStabilizer {
    /// Stabilized English translation emitted so far.
    pub committed_en: String,
    /// Previous full hypothesis used for word-level agreement.
    pub previous_words: Vec<String>,
    /// Current unconfirmed English tail shown after `committed_en`.
    pub tentative_en: String,
    /// Last Russian suffix dispatched for translation (used to skip duplicates).
    pub last_sent_ru: String,
    /// Monotonic sequence number of the latest dispatched request.
    pub seq: u64,
    /// Most recently observed request round-trip time in milliseconds.
    pub last_rtt_ms: Option<u64>,
    /// Consecutive request errors since the last successful response.
    pub consecutive_failures: u32,
    /// Consecutive slow responses (`rtt >= SLOW_RTT_THRESHOLD`).
    pub consecutive_slow: u32,
    /// When true, no further translation requests will be issued this session.
    pub disabled_for_session: bool,
}

impl LiveTranslationStabilizer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Decides whether to dispatch a translation request for `ru_suffix`.
    ///
    /// - Blocks if `disabled_for_session` or `consecutive_failures >= CIRCUIT_BREAKER_FAILURES`.
    /// - Skips empty suffixes and exact duplicates of `last_sent_ru`.
    /// - Applies adaptive debounce backoff when recent RTTs were slow.
    /// - Allows immediate dispatch on `is_pause` or terminal sentence punctuation
    ///   when the backend is healthy (not in slow backoff).
    pub fn should_request(
        &self,
        ru_suffix: &str,
        elapsed_since_last: Duration,
        is_pause: bool,
    ) -> bool {
        if self.disabled_for_session || self.consecutive_failures >= CIRCUIT_BREAKER_FAILURES {
            return false;
        }

        let trimmed = ru_suffix.trim();
        if trimmed.is_empty() || trimmed == self.last_sent_ru {
            return false;
        }

        let min_interval = self.effective_debounce();
        if elapsed_since_last >= min_interval {
            return true;
        }

        if self.consecutive_slow == 0 && (is_pause || ends_with_sentence_punct(trimmed)) {
            return true;
        }

        false
    }

    /// Computes the current debounce interval, scaling up on slow RTTs.
    fn effective_debounce(&self) -> Duration {
        let base_ms = BASE_DEBOUNCE.as_millis() as u64;
        let max_ms = MAX_BACKOFF_DEBOUNCE.as_millis() as u64;

        let mut interval_ms = if self.consecutive_slow == 0 {
            base_ms
        } else {
            let shift = self.consecutive_slow.min(4);
            base_ms.saturating_mul(1u64 << shift)
        };

        if let Some(rtt_ms) = self.last_rtt_ms {
            if rtt_ms >= SLOW_RTT_THRESHOLD.as_millis() as u64 {
                interval_ms = interval_ms.max(rtt_ms);
            }
        }

        Duration::from_millis(interval_ms.min(max_ms))
    }

    /// Advances the request sequence counter and records `ru_suffix` as sent.
    pub fn next_request_seq(&mut self, ru_suffix: &str) -> u64 {
        self.seq = self.seq.saturating_add(1);
        self.last_sent_ru = ru_suffix.trim().to_string();
        self.seq
    }

    /// Recompute agreement over full snapshots. Even a previously stable
    /// prefix may change when a late Russian negation changes the meaning.
    pub fn apply_response(&mut self, seq: u64, translation: &str) -> Option<(String, String)> {
        if seq < self.seq {
            return None;
        }

        self.consecutive_failures = 0;

        let raw_tokens: Vec<String> = translation.split_whitespace().map(str::to_string).collect();
        if raw_tokens.is_empty() {
            return None;
        }

        let agreed = longest_agreed_prefix(&self.previous_words, &raw_tokens);
        let stable = agreed.min(raw_tokens.len().saturating_sub(HOLDBACK_WORDS));
        let committed = raw_tokens[..stable].join(" ");
        let tentative = raw_tokens[stable..].join(" ");
        self.previous_words = raw_tokens;
        let changed = committed != self.committed_en || tentative != self.tentative_en;
        self.committed_en = committed;
        self.tentative_en = tentative;
        if changed {
            Some((self.committed_en.clone(), self.tentative_en.clone()))
        } else {
            None
        }
    }

    /// Records a failed translation request and trips the circuit breaker after
    /// `CIRCUIT_BREAKER_FAILURES` consecutive failures.
    pub fn record_error(&mut self) {
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        if self.consecutive_failures >= CIRCUIT_BREAKER_FAILURES {
            self.disabled_for_session = true;
        }
    }

    /// Records the round-trip latency of a completed translation request.
    pub fn record_rtt(&mut self, rtt: Duration) {
        let rtt_ms = rtt.as_millis().min(u64::MAX as u128) as u64;
        self.last_rtt_ms = Some(rtt_ms);
        if rtt >= SLOW_RTT_THRESHOLD {
            self.consecutive_slow = self.consecutive_slow.saturating_add(1);
        } else {
            self.consecutive_slow = 0;
        }
    }

    /// Disables live translation for the remainder of the current session.
    #[cfg(test)]
    pub fn disable_for_session(&mut self) {
        self.disabled_for_session = true;
    }

    /// Resets all stabilizer state for a new recording session.
    #[cfg(test)]
    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

#[derive(Clone, Debug, Serialize)]
struct StreamTranslationPayload {
    committed: String,
    tentative: String,
}

#[derive(Debug, Serialize)]
struct PreviewRequest<'a> {
    text: &'a str,
}

#[derive(Debug, Deserialize)]
struct PreviewResponse {
    translation: String,
}

/// A single worker finishes each translation while the newest ASR snapshot
/// replaces any waiting one. Fast ASR cannot starve a slower translator.
pub(super) struct LiveTranslator {
    snapshots: watch::Sender<(String, String)>,
    cancelled: Arc<AtomicBool>,
    worker: tokio::task::JoinHandle<()>,
}

impl LiveTranslator {
    /// Builds a live translator if post-processing is enabled and points at a
    /// loopback endpoint (e.g. LocalEditor). Never sends live partials to
    /// remote hosts.
    pub(super) fn from_settings(app_handle: EngineContext, settings: &AppSettings) -> Option<Self> {
        if !settings.post_process_enabled {
            return None;
        }
        let provider = settings.active_post_process_provider()?;
        let use_native = settings.native_editor_enabled && provider.is_editor_target();
        if !use_native && !llm_client::is_loopback(&provider.base_url) {
            return None;
        }
        let endpoint_url = if use_native {
            String::new()
        } else {
            preview_endpoint_url(&provider.base_url)?
        };
        let api_key = settings
            .post_process_api_keys
            .get(&provider.id)
            .cloned()
            .unwrap_or_default();
        if !use_native && api_key.trim().is_empty() {
            return None;
        }
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(PREVIEW_HTTP_TIMEOUT)
            .build()
            .ok()?;

        let (snapshots, mut rx) = watch::channel((String::new(), String::new()));
        let cancelled = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&cancelled);
        let redact_secrets = settings.redact_secrets_before_llm;
        let privacy_ram_only = settings.privacy_mode_ram_only;
        let worker = crate::runtime::spawn(async move {
            let cancelled = stopped;
            let mut stabilizer = LiveTranslationStabilizer::new();
            let mut last_sent = None;
            let use_native = use_native;
            while let Some(ru_suffix) = next_snapshot(&mut rx, &stabilizer, last_sent).await {
                if cancelled.load(Ordering::Acquire) {
                    break;
                }
                last_sent = Some(Instant::now());
                let seq = stabilizer.next_request_seq(&ru_suffix);
                let (sent_ru, placeholders) = if redact_secrets {
                    let ([redacted], ph) = redact_secret_fields([ru_suffix.as_str()]);
                    (redacted, ph)
                } else {
                    (ru_suffix, Vec::new())
                };
                let started = Instant::now();
                if use_native {
                    let Some(runtime) = crate::editor::runtime::runtime_from_app(&app_handle)
                    else {
                        continue;
                    };
                    match runtime.live_preview(&sent_ru).await {
                        crate::editor::PreviewOutcome::Empty204 => break,
                        crate::editor::PreviewOutcome::Busy409 => {
                            // Native editor model lock busy; skip silently without tripping breaker.
                        }
                        crate::editor::PreviewOutcome::Json(value) => {
                            if cancelled.load(Ordering::Acquire) {
                                continue;
                            }
                            let Some(translation) =
                                value.get("translation").and_then(|item| item.as_str())
                            else {
                                stabilizer.record_error();
                                continue;
                            };
                            let translated = if placeholders.is_empty() {
                                translation.to_string()
                            } else {
                                let Some(restored) = restore_secrets(translation, &placeholders)
                                else {
                                    continue;
                                };
                                restored
                            };
                            apply_preview_update(
                                &app_handle,
                                &cancelled,
                                &mut stabilizer,
                                seq,
                                started,
                                &translated,
                            );
                        }
                    }
                    continue;
                }

                let req = client
                    .post(&endpoint_url)
                    .bearer_auth(&api_key)
                    .json(&PreviewRequest { text: &sent_ru });

                let resp = match req.send().await {
                    Ok(resp) => resp,
                    Err(err) => {
                        if !cancelled.load(Ordering::Acquire) {
                            if !privacy_ram_only && !redact_secrets {
                                debug!("Live translate preview request failed: {err}");
                            }
                            stabilizer.record_error();
                        }
                        continue;
                    }
                };

                if cancelled.load(Ordering::Acquire) {
                    continue;
                }

                match resp.status().as_u16() {
                    204 => {
                        break;
                    }
                    409 => {
                        // LocalEditor MLX lock busy; skip silently without tripping breaker.
                    }
                    200 => {
                        if resp
                            .content_length()
                            .is_some_and(|len| len > MAX_PREVIEW_RESPONSE_BYTES as u64)
                        {
                            continue;
                        }
                        let bytes = match resp.bytes().await {
                            Ok(b) if b.len() <= MAX_PREVIEW_RESPONSE_BYTES => b,
                            _ => continue,
                        };
                        if cancelled.load(Ordering::Acquire) {
                            continue;
                        }
                        let Ok(parsed) = serde_json::from_slice::<PreviewResponse>(&bytes) else {
                            stabilizer.record_error();
                            continue;
                        };
                        let translated = if placeholders.is_empty() {
                            parsed.translation
                        } else {
                            let Some(restored) =
                                restore_secrets(&parsed.translation, &placeholders)
                            else {
                                continue;
                            };
                            restored
                        };
                        apply_preview_update(
                            &app_handle,
                            &cancelled,
                            &mut stabilizer,
                            seq,
                            started,
                            &translated,
                        );
                    }
                    _ => {
                        stabilizer.record_error();
                    }
                }
            }
        });
        Some(Self {
            snapshots,
            cancelled,
            worker,
        })
    }

    pub(super) fn update(&self, committed: &str, tentative: &str) {
        if !self.cancelled.load(Ordering::Acquire) {
            let _ = self
                .snapshots
                .send((committed.to_owned(), tentative.to_owned()));
        }
    }

    pub(super) fn stop(&self) {
        self.cancelled.store(true, Ordering::Release);
        self.worker.abort();
    }
}

fn apply_preview_update(
    app_handle: &EngineContext,
    cancelled: &AtomicBool,
    stabilizer: &mut LiveTranslationStabilizer,
    seq: u64,
    started: Instant,
    translated: &str,
) {
    let rtt = started.elapsed();
    let update = {
        stabilizer.record_rtt(rtt);
        stabilizer.apply_response(seq, translated)
    };
    if let Some((committed, tentative)) = update {
        if !cancelled.load(Ordering::Acquire) {
            let _ = app_handle.emit(
                STREAM_TRANSLATION_EVENT,
                StreamTranslationPayload {
                    committed: committed.clone(),
                    tentative: tentative.clone(),
                },
            );
            let mut translated_text = committed;
            translated_text.push_str(&tentative);
            crate::events::publish_partial_translation(app_handle, translated_text);
        }
    }
}

async fn next_snapshot(
    rx: &mut watch::Receiver<(String, String)>,
    stabilizer: &LiveTranslationStabilizer,
    last_sent: Option<Instant>,
) -> Option<String> {
    if stabilizer.disabled_for_session {
        return None;
    }
    rx.changed().await.ok()?;
    loop {
        let suffix = {
            let (committed, tentative) = &*rx.borrow_and_update();
            format!("{} {}", committed.trim(), tentative.trim())
                .trim()
                .to_owned()
        };
        let elapsed = last_sent.map_or(BASE_DEBOUNCE, |t| t.elapsed());
        if stabilizer.should_request(&suffix, elapsed, false) {
            return Some(suffix);
        }
        let delay = stabilizer.effective_debounce().saturating_sub(elapsed);
        if delay.is_zero() {
            rx.changed().await.ok()?;
        } else if let Ok(result) = tokio::time::timeout(delay, rx.changed()).await {
            result.ok()?;
        }
    }
}

impl Drop for LiveTranslator {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Pause duration after the last ASR update before dispatching a speculative
/// final rewrite to the native editor.
pub const SPECULATIVE_PAUSE_DELAY: Duration = Duration::from_millis(200);

/// Context needed to format a speculative final rewrite so its input matches
/// `post_process_transcription` on release.
#[derive(Clone)]
pub struct SpeculativeContext {
    pub context_aware: bool,
    pub redact_secrets: bool,
    pub window_context: Option<watch::Receiver<crate::app_context::ActiveAppContext>>,
}

/// Dispatches speculative final rewrites to the in-process native editor after
/// a ~400 ms mid-recording pause so the result is cached by the time the user
/// releases the shortcut.
pub(super) struct SpeculativeRewriter {
    snapshots: watch::Sender<String>,
    stopped: Arc<AtomicBool>,
    cancelled: Arc<AtomicBool>,
    app_handle: EngineContext,
    worker: tokio::task::JoinHandle<()>,
}

impl SpeculativeRewriter {
    pub(super) fn start(
        app_handle: EngineContext,
        mut context: SpeculativeContext,
        normalize: Arc<dyn Fn(String) -> String + Send + Sync>,
    ) -> Self {
        let (snapshots, mut rx) = watch::channel(String::new());
        let stopped = Arc::new(AtomicBool::new(false));
        let cancelled = Arc::new(AtomicBool::new(false));
        let worker_stopped = Arc::clone(&stopped);
        let worker_cancelled = Arc::clone(&cancelled);
        let worker_app = app_handle.clone();
        let worker = crate::runtime::spawn(async move {
            let mut last_sent = String::new();
            let mut pending: Option<String> = None;
            let mut context_waited = false;
            loop {
                if worker_cancelled.load(Ordering::Acquire) {
                    break;
                }
                let flushed_on_stop = worker_stopped.load(Ordering::Acquire);
                let next = if flushed_on_stop {
                    let latest = rx.borrow().clone();
                    let trimmed = latest.trim().to_string();
                    if trimmed.is_empty() || normalize(trimmed.clone()).trim() == last_sent {
                        break;
                    }
                    Some(trimmed)
                } else {
                    next_paused_transcript(
                        &mut rx,
                        &worker_stopped,
                        &last_sent,
                        pending.take(),
                        SPECULATIVE_PAUSE_DELAY,
                    )
                    .await
                };
                let Some(trimmed) = next else {
                    break;
                };
                if !context_waited && context.context_aware {
                    context_waited = true;
                    if let Some(ctx_rx) = context.window_context.as_mut() {
                        if ctx_rx.borrow().window_title.is_none() {
                            let _ =
                                tokio::time::timeout(Duration::from_millis(50), ctx_rx.changed())
                                    .await;
                        }
                    }
                }
                let normalized = normalize(trimmed.clone());
                let normalized = normalized.trim().to_string();
                if normalized.is_empty() || normalized == last_sent {
                    if worker_stopped.load(Ordering::Acquire) {
                        break;
                    }
                    continue;
                }
                last_sent = normalized.clone();
                let user_message = build_speculative_message(&normalized, &context);
                let Some(runtime) = crate::editor::runtime::runtime_from_app(&worker_app) else {
                    if worker_stopped.load(Ordering::Acquire) {
                        break;
                    }
                    continue;
                };
                let rewrite_fut = runtime.speculative_rewrite(&user_message);
                tokio::pin!(rewrite_fut);
                loop {
                    tokio::select! {
                        _ = &mut rewrite_fut => break,
                        changed = rx.changed() => {
                            match changed {
                                Ok(()) => {
                                    let next_text = rx.borrow_and_update().clone();
                                    let next_norm = normalize(next_text.clone()).trim().to_string();
                                    if next_norm != last_sent && !next_norm.is_empty() {
                                        runtime.cancel_speculative().await;
                                        // The cancelled draft never produced a
                                        // result; allow it to be dispatched again
                                        // if the transcript returns to it.
                                        last_sent.clear();
                                        pending = Some(next_text);
                                        break;
                                    }
                                    if worker_stopped.load(Ordering::Acquire) {
                                        rewrite_fut.await;
                                        return;
                                    }
                                }
                                Err(_) => {
                                    if worker_stopped.load(Ordering::Acquire) {
                                        rewrite_fut.await;
                                    }
                                    return;
                                }
                            }
                        }
                    }
                }
            }
        });
        Self {
            snapshots,
            stopped,
            cancelled,
            app_handle,
            worker,
        }
    }

    pub(super) fn update(&self, committed: &str, tentative: &str) {
        if !self.stopped.load(Ordering::Acquire) {
            let full = format!("{} {}", committed.trim(), tentative.trim())
                .trim()
                .to_owned();
            let _ = self.snapshots.send(full);
        }
    }

    /// Stop scheduling new speculative rewrites on normal release, while
    /// allowing an already-in-flight rewrite to finish so `edit()` can coalesce.
    /// A cancelled recording must never trigger the release flush.
    pub(super) fn stop_scheduling(&self) {
        if self.cancelled.load(Ordering::Acquire) {
            return;
        }
        self.stopped.store(true, Ordering::Release);
        let _ = self.snapshots.send_modify(|_| {});
    }

    /// Abort the worker and cancel any in-flight speculative rewrite (used on cancel/drop).
    pub(super) fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        self.stopped.store(true, Ordering::Release);
        self.worker.abort();
        let app_handle = self.app_handle.clone();
        crate::runtime::spawn(async move {
            if let Some(runtime) = crate::editor::runtime::runtime_from_app(&app_handle) {
                runtime.cancel_speculative().await;
            }
        });
    }
}

fn build_speculative_message(text: &str, context: &SpeculativeContext) -> String {
    let redacted = if context.redact_secrets {
        let ([redacted], _) = redact_secret_fields([text]);
        redacted
    } else {
        text.to_owned()
    };
    if !context.context_aware {
        return redacted;
    }
    let app_ctx = context
        .window_context
        .as_ref()
        .map(|rx| rx.borrow().clone());
    crate::actions::build_contextual_message(
        &redacted,
        app_ctx.as_ref(),
        &[],
        context.redact_secrets,
    )
}

async fn next_paused_transcript(
    rx: &mut watch::Receiver<String>,
    stopped: &AtomicBool,
    last_sent: &str,
    mut initial: Option<String>,
    pause_delay: Duration,
) -> Option<String> {
    loop {
        // Release flushes the latest snapshot immediately instead of waiting
        // for the pause window, so the speculative request overlaps finalize.
        if stopped.load(Ordering::Acquire) {
            let latest = rx.borrow().clone();
            let trimmed = latest.trim();
            return (!trimmed.is_empty()).then(|| trimmed.to_string());
        }
        let mut latest = match initial.take() {
            Some(text) => text,
            None => {
                rx.changed().await.ok()?;
                rx.borrow_and_update().clone()
            }
        };
        loop {
            match tokio::time::timeout(pause_delay, rx.changed()).await {
                Ok(Ok(())) => {
                    latest = rx.borrow_and_update().clone();
                    if stopped.load(Ordering::Acquire) {
                        break;
                    }
                }
                Ok(Err(_)) => return None,
                Err(_) => break,
            }
        }
        let trimmed = latest.trim().to_string();
        if stopped.load(Ordering::Acquire) {
            return (!trimmed.is_empty()).then_some(trimmed);
        }
        if !trimmed.is_empty() && trimmed != last_sent {
            return Some(trimmed);
        }
    }
}

/// Derives `.../v1/live/translate-preview` from a loopback provider `base_url`.
pub fn preview_endpoint_url(base_url: &str) -> Option<String> {
    let trimmed = base_url.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    let root = trimmed.strip_suffix("/v1").unwrap_or(trimmed);
    let url = format!("{root}/v1/live/translate-preview");
    reqwest::Url::parse(&url).ok().map(|u| u.to_string())
}

fn ends_with_sentence_punct(text: &str) -> bool {
    text.chars()
        .last()
        .is_some_and(|ch| matches!(ch, '.' | '!' | '?' | '…'))
}

fn normalize_word(word: &str) -> String {
    word.trim_end_matches([',', ';', ':']).to_lowercase()
}

fn longest_agreed_prefix(prev: &[String], curr: &[String]) -> usize {
    prev.iter()
        .zip(curr.iter())
        .take_while(|(a, b)| normalize_word(a) == normalize_word(b))
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn paused_transcript_waits_for_quiet_period_and_skips_duplicates() {
        let (tx, mut rx) = watch::channel(String::new());
        let stopped = AtomicBool::new(false);
        let delay = Duration::from_millis(40);

        let sender = tokio::spawn(async move {
            tx.send("открой".into()).unwrap();
            tokio::time::sleep(Duration::from_millis(15)).await;
            tx.send("открой настройки".into()).unwrap();
            tokio::time::sleep(Duration::from_millis(100)).await;
            tx.send("открой настройки".into()).unwrap();
            tokio::time::sleep(Duration::from_millis(60)).await;
            tx.send("открой настройки проекта".into()).unwrap();
            tokio::time::sleep(Duration::from_millis(100)).await;
        });

        let first = next_paused_transcript(&mut rx, &stopped, "", None, delay)
            .await
            .unwrap();
        assert_eq!(first, "открой настройки");

        let second = next_paused_transcript(&mut rx, &stopped, &first, None, delay)
            .await
            .unwrap();
        assert_eq!(second, "открой настройки проекта");

        // Resuming speech passes a pending snapshot directly without needing another rx.changed().
        let resumed = next_paused_transcript(
            &mut rx,
            &stopped,
            &second,
            Some("открой настройки проекта сейчас".into()),
            delay,
        )
        .await
        .unwrap();
        assert_eq!(resumed, "открой настройки проекта сейчас");

        sender.await.unwrap();
    }

    #[tokio::test]
    async fn slow_translation_keeps_only_the_latest_pending_snapshot() {
        let (tx, mut rx) = watch::channel((String::new(), String::new()));
        let mut s = LiveTranslationStabilizer::new();
        tx.send(("один".into(), String::new())).unwrap();
        let first = next_snapshot(&mut rx, &s, None).await.unwrap();
        let seq = s.next_request_seq(&first);
        tx.send(("один два".into(), String::new())).unwrap();
        tx.send(("один два".into(), "три".into())).unwrap();
        assert!(s.apply_response(seq, "one").is_some());
        assert_eq!(
            next_snapshot(&mut rx, &s, Some(Instant::now() - BASE_DEBOUNCE))
                .await
                .as_deref(),
            Some("один два три")
        );
        drop(tx);
        assert!(next_snapshot(&mut rx, &s, None).await.is_none());
    }

    #[test]
    fn initial_hypothesis_stays_tentative() {
        let mut s = LiveTranslationStabilizer::new();
        let seq = s.next_request_seq("привет мир как дела сегодня");
        let out = s.apply_response(seq, "Hello world how are you today");

        assert_eq!(
            out,
            Some((String::new(), "Hello world how are you today".to_string()))
        );
        assert_eq!(s.committed_en, "");
        assert_eq!(s.tentative_en, "Hello world how are you today");
    }

    #[test]
    fn local_agreement_2_commits_prefix_with_normalization_and_holdback() {
        let mut s = LiveTranslationStabilizer::new();

        let seq1 = s.next_request_seq("я думаю что мы должны пойти туда");
        s.apply_response(seq1, "I think, that; we: should go there");

        // Second hypothesis has 8 words and agrees on the first 7 (case + trailing ,;: normalized);
        // HOLDBACK_WORDS = 3 keeps the last 3 words tentative -> commits 5 words.
        let seq2 = s.next_request_seq("я думаю что мы должны пойти туда завтра");
        let out = s.apply_response(seq2, "i think that we should go there tomorrow");

        assert_eq!(
            out,
            Some((
                "i think that we should".to_string(),
                "go there tomorrow".to_string()
            ))
        );
        assert_eq!(s.committed_en, "i think that we should");
        assert_eq!(s.tentative_en, "go there tomorrow");
    }

    #[test]
    fn tail_holdback_absorbs_ru_en_late_verb_negation_flip() {
        let mut s = LiveTranslationStabilizer::new();

        // Speaker says "Я сегодня на встречу..." -> model guesses positive verb.
        let seq1 = s.next_request_seq("Я сегодня на встречу");
        s.apply_response(seq1, "Today I will attend the meeting");

        // Second hypothesis confirms "Today I will attend the meeting" (6 words);
        // holdback=3 commits only "Today I will" and keeps "attend the meeting" tentative.
        let seq2 = s.next_request_seq("Я сегодня на встречу точно");
        let out2 = s.apply_response(seq2, "Today I will attend the meeting");
        assert_eq!(
            out2,
            Some(("Today I will".to_string(), "attend the meeting".to_string()))
        );

        // Speaker finishes with negation "...не пойду" -> tail flips without corrupting committed.
        let seq3 = s.next_request_seq("Я сегодня на встречу точно не пойду");
        let out3 = s.apply_response(seq3, "Today I will not attend the meeting");
        assert_eq!(
            out3,
            Some((
                "Today I will".to_string(),
                "not attend the meeting".to_string()
            ))
        );
    }

    #[test]
    fn full_snapshots_never_repeat_a_long_prefix() {
        let mut s = LiveTranslationStabilizer::new();
        let text = "one two three four five six seven eight nine ten eleven";
        for i in 1..=4 {
            let seq = s.next_request_seq(&i.to_string());
            s.apply_response(seq, text);
            assert_eq!(
                format!("{} {}", s.committed_en, s.tentative_en).trim(),
                text
            );
        }
        let seq = s.next_request_seq("исправление");
        s.apply_response(seq, "new meaning");
        assert_eq!(s.committed_en, "");
        assert_eq!(s.tentative_en, "new meaning");
    }

    #[test]
    fn stale_seq_is_dropped() {
        let mut s = LiveTranslationStabilizer::new();

        let seq1 = s.next_request_seq("первое предложение");
        let seq2 = s.next_request_seq("первое предложение второе");
        assert!(seq2 > seq1);

        // Newer response arrives first.
        let out2 = s.apply_response(seq2, "First sentence second");
        assert_eq!(
            out2,
            Some((String::new(), "First sentence second".to_string()))
        );

        // Older response arrives late and must be ignored.
        let out1 = s.apply_response(seq1, "Stale translation");
        assert_eq!(out1, None);
        assert_eq!(s.tentative_en, "First sentence second");
    }

    #[test]
    fn should_request_debounce_backoff_duplicate_and_circuit_breaker() {
        let mut s = LiveTranslationStabilizer::new();

        // Empty text never triggers a request.
        assert!(!s.should_request("   ", Duration::from_secs(2), true));

        // Under debounce without pause/punct -> false.
        assert!(!s.should_request("привет", Duration::from_millis(200), false));
        // Pause or terminal punctuation bypasses base debounce when healthy.
        assert!(s.should_request("привет", Duration::from_millis(200), true));
        assert!(s.should_request("привет.", Duration::from_millis(200), false));
        // Elapsed >= 500ms -> true.
        assert!(s.should_request("привет", Duration::from_millis(500), false));

        // Duplicate last_sent_ru is skipped even after long elapsed time.
        let _ = s.next_request_seq("привет");
        assert!(!s.should_request("привет", Duration::from_secs(5), true));

        // Slow RTT increases debounce and disables pause bypass until RTT recovers.
        s.record_rtt(Duration::from_millis(1500));
        assert_eq!(s.consecutive_slow, 1);
        assert!(!s.should_request("привет мир", Duration::from_millis(1000), true));
        assert!(s.should_request("привет мир", Duration::from_millis(1500), false));

        // Fast RTT resets slow backoff.
        s.record_rtt(Duration::from_millis(300));
        assert_eq!(s.consecutive_slow, 0);
        assert!(s.should_request("привет мир", Duration::from_millis(500), false));

        // Circuit breaker trips after CIRCUIT_BREAKER_FAILURES consecutive errors.
        s.record_error();
        s.record_error();
        assert!(!s.disabled_for_session);
        assert!(s.should_request("привет мир", Duration::from_secs(1), false));

        s.record_error();
        assert!(s.disabled_for_session);
        assert!(!s.should_request("привет мир", Duration::from_secs(10), true));

        // Explicit disable_for_session also blocks requests.
        s.reset();
        s.disable_for_session();
        assert!(!s.should_request("привет", Duration::from_secs(10), true));
    }

    #[test]
    fn reset_clears_all_session_state() {
        let mut s = LiveTranslationStabilizer::new();
        s.committed_en = "Hello world".to_string();

        s.previous_words = vec!["tail".to_string()];
        s.tentative_en = "tail".to_string();
        s.last_sent_ru = "привет".to_string();
        s.seq = 7;
        s.last_rtt_ms = Some(1600);
        s.consecutive_failures = 3;
        s.consecutive_slow = 2;
        s.disabled_for_session = true;

        s.reset();

        assert!(s.committed_en.is_empty());

        assert!(s.previous_words.is_empty());
        assert!(s.tentative_en.is_empty());
        assert!(s.last_sent_ru.is_empty());
        assert_eq!(s.seq, 0);
        assert_eq!(s.last_rtt_ms, None);
        assert_eq!(s.consecutive_failures, 0);
        assert_eq!(s.consecutive_slow, 0);
        assert!(!s.disabled_for_session);
    }

    #[test]
    fn preview_endpoint_url_normalizes_v1_suffix() {
        assert_eq!(
            preview_endpoint_url("http://127.0.0.1:61966/v1/"),
            Some("http://127.0.0.1:61966/v1/live/translate-preview".to_string())
        );
        assert_eq!(
            preview_endpoint_url("http://127.0.0.1:61966"),
            Some("http://127.0.0.1:61966/v1/live/translate-preview".to_string())
        );
        assert_eq!(preview_endpoint_url("   "), None);
    }
}
