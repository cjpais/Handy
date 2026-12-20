use super::{
    chunking::ClauseChunker,
    convo::{
        apply_plan_patches_locked, is_local_editor_provider, overlay_payload_locked,
        publish_voice_overlay_and_event, ConversationState, ConvoInner, VoiceConversationManager,
        VOICE_STATE_CHANGED,
    },
    hermes_bridge::HermesBridge,
    plan::extract_plan_updates,
    t3_bridge::T3Bridge,
    tts::{SpeakRequest, TtsManager},
};
use crate::{
    llm_client::{send_chat_completion_stream, ChatTurn},
    settings::get_settings,
};
use log::{debug, warn};
use std::{
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tauri::{AppHandle, Emitter};
use tokio::time::Instant;

const REPLY_SUMMARY_SYSTEM_PROMPT: &str = "\
You summarize an agent's reply for spoken voice output in Handy. \
Reply in the same language as the user's message (Russian or English) in 1 to 3 short, natural spoken sentences. \
Give only the key takeaway, outcome, or any decision or question needed from the user. \
Never read code, file paths, command output, URLs, markdown syntax, or bullet lists aloud.";

impl VoiceConversationManager {
    pub(crate) fn spawn_t3_thread_watcher(
        &self,
        bridge: Arc<T3Bridge>,
        thread_id: String,
        start_epoch: u64,
    ) {
        let app = self.app.clone();
        let tts = Arc::clone(&self.tts);
        let inner = Arc::clone(&self.inner);
        let epoch = Arc::clone(&self.epoch);
        let running = Arc::clone(&self.running);

        tauri::async_runtime::spawn(async move {
            let mut last_seen = bridge
                .read_latest_assistant_message(&thread_id)
                .await
                .ok()
                .flatten();

            loop {
                tokio::time::sleep(Duration::from_secs(5)).await;
                if !running.load(Ordering::Acquire) {
                    break;
                }
                let still_bound = {
                    let st = inner.lock().unwrap_or_else(|e| e.into_inner());
                    st.t3_thread_id.as_deref() == Some(thread_id.as_str())
                        && st.state != ConversationState::Off
                };
                if !still_bound {
                    break;
                }
                let Ok(Some(latest)) = bridge.read_latest_assistant_message(&thread_id).await
                else {
                    continue;
                };
                if last_seen.as_deref() == Some(latest.as_str()) {
                    continue;
                }
                last_seen = Some(latest.clone());

                // Skip announcing if user is paused or another turn is actively thinking/speaking.
                let can_announce = {
                    let st = inner.lock().unwrap_or_else(|e| e.into_inner());
                    st.state == ConversationState::Listening
                };
                if !can_announce {
                    continue;
                }

                let (raw_reply, patches) = extract_plan_updates(&latest);
                if raw_reply.trim().is_empty() {
                    continue;
                }
                let watch_cancel = Arc::new(AtomicBool::new(false));
                let cur_epoch = epoch.load(Ordering::Acquire).max(start_epoch);
                let spoken = if let Some(summary) = summarize_reply_for_speech(
                    &app,
                    &tts,
                    &inner,
                    &epoch,
                    cur_epoch,
                    &watch_cancel,
                    "Summarize the latest update from the T3 Code thread.",
                    &raw_reply,
                )
                .await
                {
                    summary
                } else {
                    let _ = tts.speak(SpeakRequest {
                        text: raw_reply.clone(),
                        interrupt: false,
                        max_sentences: Some(3),
                        length_scale: None,
                        model_path: None,
                    });
                    raw_reply
                };

                let payload = {
                    let mut st = inner.lock().unwrap_or_else(|e| e.into_inner());
                    apply_plan_patches_locked(&mut st, patches);
                    st.history.record_assistant_turn(spoken, false);
                    if st.state == ConversationState::Speaking {
                        st.state = ConversationState::Listening;
                    }
                    overlay_payload_locked(&st, running.load(Ordering::Acquire))
                };
                publish_voice_overlay_and_event(&app, payload, false);
            }
        });
    }

    pub(crate) async fn monitor_hermes_run(
        &self,
        bridge: Arc<HermesBridge>,
        id: String,
        label: String,
        task: String,
    ) {
        let (state, reply) = loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let deadline = {
                let st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                let Some(run) = st.hermes_runs.get(&id) else {
                    return;
                };
                run.stop_deadline
            };
            if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                warn!("Hermes did not confirm that run {id} stopped");
                break ("unknown_outcome".to_owned(), None);
            }
            match bridge.run_status(&id).await {
                Ok(status) => match status["status"].as_str() {
                    Some(
                        state @ ("completed" | "failed" | "cancelled" | "interrupted"
                        | "unknown_outcome"),
                    ) => {
                        let reply = status["output"].as_str().filter(|s| !s.trim().is_empty());
                        break (
                            state.to_owned(),
                            reply.map(|text| text.chars().take(6000).collect::<String>()),
                        );
                    }
                    _ => continue,
                },
                Err(err) => {
                    debug!("Hermes run status unavailable: {err}");
                    continue;
                }
            }
        };

        let (stopping, payload) = {
            let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let Some(run) = st.hermes_runs.remove(&id) else {
                return;
            };
            if let Some(record) = st
                .delegated_tasks
                .iter_mut()
                .find(|task| task.task_id == id)
            {
                record.work_state = state.clone();
                record.summary = reply.clone();
            }
            (
                run.stop_deadline.is_some(),
                overlay_payload_locked(&st, self.running.load(Ordering::Acquire)),
            )
        };
        publish_voice_overlay_and_event(&self.app, payload, false);

        if stopping {
            return;
        }
        let announcement_epoch = loop {
            let current_epoch = {
                let st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                if st.state == ConversationState::Off
                    || !st
                        .hermes_bridge
                        .as_ref()
                        .is_some_and(|current| Arc::ptr_eq(current, &bridge))
                {
                    return;
                }
                (st.state == ConversationState::Listening)
                    .then(|| self.epoch.load(Ordering::Acquire))
            };
            if let Some(epoch) = current_epoch.filter(|_| !self.tts.is_active()) {
                break epoch;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        };
        let raw = if let Some(reply) = reply {
            format!("Hermes task {label} {state}. {reply}")
        } else {
            format!("Hermes task {label} {state}.")
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let spoken = summarize_reply_for_speech(
            &self.app,
            &self.tts,
            &self.inner,
            &self.epoch,
            announcement_epoch,
            &cancel,
            &task,
            &raw,
        )
        .await;
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if self.epoch.load(Ordering::Acquire) != announcement_epoch
            || st.state != ConversationState::Listening
        {
            return;
        }
        if spoken.is_none() {
            let _ = self.tts.speak(SpeakRequest {
                text: raw.chars().take(240).collect(),
                interrupt: false,
                max_sentences: Some(2),
                length_scale: None,
                model_path: None,
            });
        }
        if let Some(record) = st
            .delegated_tasks
            .iter_mut()
            .find(|task| task.task_id == id)
        {
            record.announced = true;
            drop(st);
            let _ = self.app.emit(VOICE_STATE_CHANGED, ());
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn summarize_reply_for_speech(
    app: &AppHandle,
    tts: &Arc<TtsManager>,
    inner: &Arc<Mutex<ConvoInner>>,
    epoch: &Arc<AtomicU64>,
    turn_epoch: u64,
    cancel: &Arc<AtomicBool>,
    user_text: &str,
    raw_reply: &str,
) -> Option<String> {
    let settings = get_settings(app);
    let provider_id = settings
        .voice_llm_provider_id
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&settings.post_process_provider_id);
    let provider = settings
        .post_process_providers
        .iter()
        .find(|p| p.id == provider_id)
        .cloned()?;
    if is_local_editor_provider(&provider) {
        return None;
    }
    let api_key = settings
        .post_process_api_keys
        .get(&provider.id)
        .cloned()
        .unwrap_or_default();
    let model = settings
        .voice_llm_model
        .as_deref()
        .filter(|m| !m.trim().is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| {
            settings
                .post_process_models
                .get(&provider.id)
                .filter(|m| !m.trim().is_empty())
                .cloned()
        })?;

    let clipped_reply: String = raw_reply.chars().take(6000).collect();
    let prompt_turn = ChatTurn {
        role: "user".to_string(),
        content: format!(
            "User asked:\n{user_text}\n\nAgent replied:\n{clipped_reply}\n\nSummarize the reply for spoken voice output in 1 to 3 short sentences."
        ),
    };

    let mut chunker = ClauseChunker::new();
    let mut first_clause = true;
    let result = send_chat_completion_stream(
        &provider,
        api_key,
        &model,
        REPLY_SUMMARY_SYSTEM_PROMPT.to_string(),
        vec![prompt_turn],
        cancel,
        |delta| {
            if epoch.load(Ordering::Acquire) != turn_epoch {
                return false;
            }
            for clause in chunker.push_delta(delta) {
                if epoch.load(Ordering::Acquire) != turn_epoch {
                    return false;
                }
                let interrupt = first_clause;
                first_clause = false;
                if let Err(err) = tts.speak(SpeakRequest {
                    text: clause,
                    interrupt,
                    max_sentences: None,
                    length_scale: None,
                    model_path: None,
                }) {
                    warn!("Voice summary TTS enqueue failed: {err}");
                } else {
                    let payload = {
                        let mut st = inner.lock().unwrap_or_else(|e| e.into_inner());
                        if st.state == ConversationState::Thinking {
                            st.state = ConversationState::Speaking;
                            Some(overlay_payload_locked(&st, true))
                        } else {
                            None
                        }
                    };
                    if let Some(payload) = payload {
                        publish_voice_overlay_and_event(app, payload, false);
                    }
                }
            }
            true
        },
    )
    .await;

    let cancelled = cancel.load(Ordering::Acquire) || epoch.load(Ordering::Acquire) != turn_epoch;
    if !cancelled {
        if let Some(tail) = chunker.finish() {
            let _ = tts.speak(SpeakRequest {
                text: tail,
                interrupt: first_clause,
                max_sentences: None,
                length_scale: None,
                model_path: None,
            });
        }
    }

    match result {
        Ok(text) if !text.trim().is_empty() => Some(text),
        Ok(_) => None,
        Err(err) => {
            warn!("Spoken summary failed, falling back to raw reply: {err}");
            None
        }
    }
}
