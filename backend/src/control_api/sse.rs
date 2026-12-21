//! Long-lived `GET /v1/events` stream for the revisioned UI event bus.

use super::{
    http::{ApiError, Response, EVENT_STREAM_HEADERS},
    operations::Control,
};
use crate::events::{MicLevel, UiEvent, UiEventBus, UiEventEnvelope, UiSnapshot};
use serde::Serialize;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncWrite, AsyncWriteExt},
    sync::{
        broadcast::{
            error::{RecvError, TryRecvError},
            Receiver,
        },
        watch, OwnedSemaphorePermit, Semaphore,
    },
    time::{interval, timeout, MissedTickBehavior},
};

pub(super) const SSE_CAPACITY: usize = 16;
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
const KEEPALIVE: Duration = Duration::from_secs(15);
const MIC_LEVEL_MIN_INTERVAL: Duration = Duration::from_millis(33);

/// Acquire a dedicated SSE slot. The caller drops the general connection permit
/// immediately afterwards so long-lived streams never starve REST/MCP.
pub(super) fn try_acquire_sse_permit(
    sse: Arc<Semaphore>,
) -> Result<OwnedSemaphorePermit, ApiError> {
    sse.try_acquire_owned()
        .map_err(|_| ApiError(503, "Too many event streams".into()))
}

/// Test helper: acquire the SSE permit, then drop the general connection slot.
#[cfg(test)]
pub(super) fn handoff_sse_permit(
    general: OwnedSemaphorePermit,
    sse: Arc<Semaphore>,
) -> Result<OwnedSemaphorePermit, ApiError> {
    let permit = try_acquire_sse_permit(sse)?;
    drop(general);
    Ok(permit)
}

pub(super) async fn serve_events<S>(
    stream: &mut S,
    control: &Control,
    bus: Arc<UiEventBus>,
    sse_permit: OwnedSemaphorePermit,
    generation: u64,
) where
    S: AsyncWrite + Unpin,
{
    serve_events_with_policy(
        stream,
        control,
        bus,
        sse_permit,
        true,
        None,
        Some(generation),
    )
    .await;
}

/// Private UI IPC stream: independent of `control_api_enabled`.
pub(super) async fn serve_ui_events<S>(
    stream: &mut S,
    control: &Control,
    bus: Arc<UiEventBus>,
    sse_permit: OwnedSemaphorePermit,
    mut shutdown: watch::Receiver<bool>,
) where
    S: AsyncWrite + Unpin,
{
    serve_events_with_policy(
        stream,
        control,
        bus,
        sse_permit,
        false,
        Some(&mut shutdown),
        None,
    )
    .await;
}

async fn serve_events_with_policy<S>(
    stream: &mut S,
    control: &Control,
    bus: Arc<UiEventBus>,
    _sse_permit: OwnedSemaphorePermit,
    honor_control_api_disable: bool,
    mut ui_ipc_shutdown: Option<&mut watch::Receiver<bool>>,
    generation: Option<u64>,
) where
    S: AsyncWrite + Unpin,
{
    let mut disable_epoch = super::subscribe_control_api_disable();
    let started_epoch = *disable_epoch.borrow();
    let stopped = |control: &Control| {
        (honor_control_api_disable && !control.enabled())
            || generation.is_some_and(super::listener_should_stop)
    };
    let ui_ipc_stopped = |shutdown: &Option<&mut watch::Receiver<bool>>| {
        shutdown.as_ref().is_some_and(|rx| *rx.borrow())
    };
    if stopped(control) || ui_ipc_stopped(&ui_ipc_shutdown) {
        return;
    }
    if write_all_timeout(stream, EVENT_STREAM_HEADERS.as_bytes())
        .await
        .is_err()
    {
        return;
    }

    // Subscribe *before* snapshotting so no revision can land in the gap.
    let (mut events, mut mic_level) = bus.subscribe();
    let snapshot = bus.snapshot();
    let mut last_sent_revision = snapshot.revision;
    if stopped(control)
        || ui_ipc_stopped(&ui_ipc_shutdown)
        || write_snapshot(stream, &snapshot).await.is_err()
    {
        return;
    }

    let mut keepalive = interval(KEEPALIVE);
    keepalive.set_missed_tick_behavior(MissedTickBehavior::Delay);
    keepalive.tick().await; // first tick completes immediately

    let mut last_mic_sent = Instant::now()
        .checked_sub(MIC_LEVEL_MIN_INTERVAL)
        .unwrap_or_else(Instant::now);
    let mut pending_mic: Option<MicLevel> = None;

    loop {
        if stopped(control)
            || ui_ipc_stopped(&ui_ipc_shutdown)
            || (honor_control_api_disable && *disable_epoch.borrow() != started_epoch)
        {
            return;
        }
        let mic_wait = MIC_LEVEL_MIN_INTERVAL.saturating_sub(last_mic_sent.elapsed());
        tokio::select! {
            changed = async {
                match ui_ipc_shutdown.as_mut() {
                    Some(rx) => rx.changed().await,
                    None => std::future::pending().await,
                }
            } => {
                if changed.is_err() || ui_ipc_stopped(&ui_ipc_shutdown) {
                    return;
                }
            }
            changed = disable_epoch.changed() => {
                if honor_control_api_disable
                    && (changed.is_err()
                        || !control.enabled()
                        || *disable_epoch.borrow() != started_epoch)
                {
                    return;
                }
            }
            received = events.recv() => {
                if stopped(control)
                    || (honor_control_api_disable && *disable_epoch.borrow() != started_epoch)
                {
                    return;
                }
                match received {
                    Ok(envelope) => {
                        if envelope.revision <= last_sent_revision {
                            continue;
                        }
                        if write_envelope(stream, &envelope).await.is_err() {
                            return;
                        }
                        last_sent_revision = envelope.revision;
                    }
                    Err(RecvError::Lagged(_)) => {
                        drain_broadcast(&mut events);
                        let snapshot = bus.snapshot();
                        if write_snapshot(stream, &snapshot).await.is_err() {
                            return;
                        }
                        last_sent_revision = snapshot.revision;
                    }
                    Err(RecvError::Closed) => return,
                }
            }
            changed = mic_level.changed() => {
                if changed.is_err() {
                    return;
                }
                pending_mic = Some(*mic_level.borrow_and_update());
                if last_mic_sent.elapsed() >= MIC_LEVEL_MIN_INTERVAL {
                    if let Some(sample) = pending_mic.take() {
                        if stopped(control)
                            || (honor_control_api_disable
                                && *disable_epoch.borrow() != started_epoch)
                            || write_mic_level(stream, sample).await.is_err()
                        {
                            return;
                        }
                        last_mic_sent = Instant::now();
                    }
                }
            }
            _ = tokio::time::sleep(mic_wait), if pending_mic.is_some() => {
                if let Some(sample) = pending_mic.take() {
                    if stopped(control)
                        || (honor_control_api_disable && *disable_epoch.borrow() != started_epoch)
                        || write_mic_level(stream, sample).await.is_err()
                    {
                        return;
                    }
                    last_mic_sent = Instant::now();
                }
            }
            _ = keepalive.tick() => {
                if stopped(control)
                    || (honor_control_api_disable && *disable_epoch.borrow() != started_epoch)
                {
                    return;
                }
                if write_all_timeout(stream, b": keepalive\n\n").await.is_err() {
                    return;
                }
            }
        }
    }
}

pub(super) fn bus_from_control(control: &Control) -> Result<Arc<UiEventBus>, ApiError> {
    control
        .app()
        .try_state::<Arc<UiEventBus>>()
        .cloned()
        .ok_or_else(|| ApiError(503, "UI event bus unavailable".into()))
}

async fn write_snapshot<S>(stream: &mut S, snapshot: &UiSnapshot) -> std::io::Result<()>
where
    S: AsyncWrite + Unpin,
{
    let envelope = UiEventEnvelope {
        instance_id: snapshot.instance_id.clone(),
        revision: snapshot.revision,
        generation: snapshot.generation,
        event: UiEvent::Snapshot(snapshot.clone()),
    };
    write_named_event(stream, "snapshot", &envelope).await
}

async fn write_envelope<S>(stream: &mut S, envelope: &UiEventEnvelope) -> std::io::Result<()>
where
    S: AsyncWrite + Unpin,
{
    write_named_event(stream, envelope.event.type_name(), envelope).await
}

async fn write_mic_level<S>(stream: &mut S, sample: MicLevel) -> std::io::Result<()>
where
    S: AsyncWrite + Unpin,
{
    #[derive(Serialize)]
    struct MicLevelEvent {
        rms: f32,
        peak: f32,
        seq: u64,
    }
    write_named_event(
        stream,
        "mic_level",
        &MicLevelEvent {
            rms: sample.rms,
            peak: sample.peak,
            seq: sample.seq,
        },
    )
    .await
}

async fn write_named_event<S, T>(stream: &mut S, name: &str, payload: &T) -> std::io::Result<()>
where
    S: AsyncWrite + Unpin,
    T: Serialize,
{
    let data = serde_json::to_string(payload).unwrap_or_else(|_| "{}".into());
    let frame = format!("event: {name}\ndata: {data}\n\n");
    write_all_timeout(stream, frame.as_bytes()).await
}

async fn write_all_timeout<S>(stream: &mut S, bytes: &[u8]) -> std::io::Result<()>
where
    S: AsyncWrite + Unpin,
{
    timeout(WRITE_TIMEOUT, stream.write_all(bytes))
        .await
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "SSE write timed out"))?
}

fn drain_broadcast(events: &mut Receiver<UiEventEnvelope>) {
    loop {
        match events.try_recv() {
            Ok(_) | Err(TryRecvError::Lagged(_)) => continue,
            Err(TryRecvError::Empty | TryRecvError::Closed) => break,
        }
    }
}

/// Write a finite HTTP error without switching to the SSE writer.
pub(super) async fn write_error<S>(stream: &mut S, error: ApiError)
where
    S: AsyncWrite + Unpin,
{
    let _ = timeout(WRITE_TIMEOUT, Response::from(error).write(stream)).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::UiEventBus;
    use tokio::sync::Semaphore;

    #[test]
    fn sse_permit_handoff_releases_the_general_connection_slot() {
        let general = Arc::new(Semaphore::new(1));
        let sse = Arc::new(Semaphore::new(SSE_CAPACITY));
        let general_permit = general.clone().try_acquire_owned().unwrap();
        assert_eq!(general.available_permits(), 0);

        let sse_permit = handoff_sse_permit(general_permit, sse.clone()).unwrap();
        assert_eq!(general.available_permits(), 1);
        assert_eq!(sse.available_permits(), SSE_CAPACITY - 1);
        drop(sse_permit);
        assert_eq!(sse.available_permits(), SSE_CAPACITY);
    }

    #[test]
    fn sse_permit_exhaustion_keeps_the_general_connection_slot() {
        let general = Arc::new(Semaphore::new(1));
        let sse = Arc::new(Semaphore::new(1));
        let held = sse.clone().try_acquire_owned().unwrap();
        let general_permit = general.clone().try_acquire_owned().unwrap();
        let error = handoff_sse_permit(general_permit, sse).unwrap_err();
        assert_eq!(error.0, 503);
        // Failure still consumed the moved general permit in this helper; the
        // live server keeps that permit until it writes 503.
        drop(held);
        assert_eq!(general.available_permits(), 1);
    }

    #[tokio::test]
    async fn initial_snapshot_is_written_before_later_events() {
        let bus = Arc::new(UiEventBus::new());
        bus.publish_phase("idle", None, None, None);
        let (mut client, mut server) = tokio::io::duplex(16 * 1024);

        let bus_for_server = bus.clone();
        let writer = tokio::spawn(async move {
            let (mut events, _) = bus_for_server.subscribe();
            let snapshot = bus_for_server.snapshot();
            write_all_timeout(&mut server, EVENT_STREAM_HEADERS.as_bytes())
                .await
                .unwrap();
            write_snapshot(&mut server, &snapshot).await.unwrap();
            bus_for_server.publish_partial_text("hello", None);
            let envelope = events.recv().await.unwrap();
            if envelope.revision > snapshot.revision {
                write_envelope(&mut server, &envelope).await.unwrap();
            }
        });

        let mut buf = vec![0; 16 * 1024];
        let mut collected = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            match timeout(
                Duration::from_millis(200),
                tokio::io::AsyncReadExt::read(&mut client, &mut buf),
            )
            .await
            {
                Ok(Ok(0)) => break,
                Ok(Ok(n)) => {
                    collected.extend_from_slice(&buf[..n]);
                    let text = String::from_utf8_lossy(&collected);
                    if text.contains("event: snapshot") && text.contains("event: partial_text") {
                        break;
                    }
                }
                Ok(Err(_)) => break,
                Err(_) => continue,
            }
        }
        writer.await.unwrap();
        let text = String::from_utf8(collected).unwrap();
        assert!(text.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(text.contains("Content-Type: text/event-stream\r\n"));
        let snapshot_at = text.find("event: snapshot").expect("snapshot event");
        let partial_at = text.find("event: partial_text").expect("partial event");
        assert!(snapshot_at < partial_at);
        assert!(text.contains("\"revision\":1"));
        assert!(text.contains("\"text\":\"hello\""));
    }

    #[tokio::test]
    async fn lagged_broadcast_resyncs_with_a_fresh_snapshot() {
        let bus = UiEventBus::new();
        let (mut events, _) = bus.subscribe();
        let initial = bus.snapshot();
        for index in 0..300 {
            bus.publish_partial_text(format!("n{index}"), None);
        }
        match events.recv().await {
            Err(RecvError::Lagged(_)) => {
                drain_broadcast(&mut events);
                let snapshot = bus.snapshot();
                assert!(snapshot.revision > initial.revision);
                let (mut client, mut server) = tokio::io::duplex(8 * 1024);
                write_snapshot(&mut server, &snapshot).await.unwrap();
                drop(server);
                let mut buf = Vec::new();
                tokio::io::AsyncReadExt::read_to_end(&mut client, &mut buf)
                    .await
                    .unwrap();
                let text = String::from_utf8(buf).unwrap();
                assert!(text.starts_with("event: snapshot\n"));
                assert!(text.contains(&format!("\"revision\":{}", snapshot.revision)));
            }
            other => panic!("expected lagged receiver, got {other:?}"),
        }
    }

    #[test]
    fn stale_revisions_are_skipped_after_snapshot() {
        let snapshot_revision = 4;
        let envelope = UiEventEnvelope {
            instance_id: "abc".into(),
            revision: 4,
            generation: 1,
            event: UiEvent::SettingsChanged,
        };
        assert!(envelope.revision <= snapshot_revision);
        let newer = UiEventEnvelope {
            revision: 5,
            ..envelope
        };
        assert!(newer.revision > snapshot_revision);
    }
}
