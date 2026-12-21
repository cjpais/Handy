//! Opt-in, OpenAI-compatible batch transcription. Never include the URL,
//! headers, response body or raw transport errors in notices or logs.
use crate::audio_toolkit::audio::write_wav;
use crate::llm_client::{read_bounded_response, require_secure_api_key_transport};
use crate::settings::AppSettings;
use anyhow::{anyhow, bail, Context, Result};
use futures_util::stream;
use reqwest::{multipart, Url};
use std::io::Cursor;
use std::time::Duration;
use tokio::sync::watch;
use transcribe_cpp::Transcript;

const SETTINGS_CHANGED: &str =
    "HTTP transcription settings changed. Retry to use the current settings.";
const JOB_CANCELLED: &str = "HTTP transcription cancelled";

pub(crate) struct Client {
    http: reqwest::Client,
    url: Url,
}

fn endpoint(value: &str) -> Result<Url> {
    let mut url = Url::parse(value.trim()).map_err(|_| anyhow!("Invalid HTTP STT endpoint URL"))?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        bail!("HTTP STT requires an HTTP(S) URL without credentials or a fragment");
    }
    // Accept a server root, a versioned API base, or an exact custom route.
    let path = url.path().trim_end_matches('/');
    if path.is_empty() {
        url.set_path("/v1/audio/transcriptions");
    } else if path.ends_with("/v1") {
        url.set_path(&format!("{path}/audio/transcriptions"));
    }
    Ok(url)
}

impl Client {
    pub(crate) fn new(value: &str) -> Result<Self> {
        let url = endpoint(value)?;
        let mut builder = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(60))
            .redirect(reqwest::redirect::Policy::none());
        if crate::llm_client::is_loopback(url.as_str()) {
            builder = builder.no_proxy();
        }
        let http = builder
            .build()
            .map_err(|_| anyhow!("Failed to initialize HTTP STT client"))?;
        Ok(Self { http, url })
    }

    /// Called on a blocking transcription worker, once per clip or file chunk.
    pub(crate) fn transcribe(
        &self,
        app: &crate::runtime::Backend,
        samples: &[f32],
        settings: &AppSettings,
        language: Option<&str>,
        mut job_cancel: Option<watch::Receiver<bool>>,
    ) -> Result<Transcript> {
        if job_cancelled(&job_cancel) {
            bail!(JOB_CANCELLED);
        }
        let key = settings.stt_http_api_key.trim();
        require_secure_api_key_transport(&self.url, key).map_err(anyhow::Error::msg)?;
        let mut settings_changes = crate::settings::http_stt_changes(app, settings)
            .ok_or_else(|| anyhow!(SETTINGS_CHANGED))?;
        let mut wav = Cursor::new(Vec::with_capacity(44 + samples.len() * 2));
        write_wav(&mut wav, samples).context("Could not encode HTTP STT audio")?;
        let wav = wav.into_inner();
        let len = wav.len() as u64;
        let upload_settings = settings_changes.clone();
        let upload_job = job_cancel.clone();
        // The connection can poll the audio body independently of the send future.
        let audio = stream::once(async move {
            if upload_settings.has_changed().unwrap_or(true) {
                return Err(std::io::Error::other(SETTINGS_CHANGED));
            }
            if job_cancelled(&upload_job) {
                return Err(std::io::Error::other(JOB_CANCELLED));
            }
            Ok(wav)
        });
        let file = multipart::Part::stream_with_length(reqwest::Body::wrap_stream(audio), len)
            .file_name("audio.wav")
            .mime_str("audio/wav")?;
        let mut form = multipart::Form::new()
            .part("file", file)
            .text("response_format", "json");
        let model = settings.stt_http_model.trim();
        if !model.is_empty() {
            form = form.text("model", model.to_owned());
        }
        if let Some(language) = language {
            form = form.text("language", language.to_owned());
        }

        let mut request = self.http.post(self.url.clone()).multipart(form);
        if !key.is_empty() {
            request = request.bearer_auth(key);
        }
        crate::runtime::block_on(async {
            tokio::select! {
                biased;
                _ = settings_changes.changed() => Err(anyhow!(SETTINGS_CHANGED)),
                _ = wait_for_job_cancellation(&mut job_cancel) => Err(anyhow!(JOB_CANCELLED)),
                transcript = send_transcription(request) => transcript,
            }
        })
    }
}

fn job_cancelled(job_cancel: &Option<watch::Receiver<bool>>) -> bool {
    job_cancel.as_ref().is_some_and(|cancel| *cancel.borrow())
}

async fn wait_for_job_cancellation(job_cancel: &mut Option<watch::Receiver<bool>>) {
    if let Some(cancel) = job_cancel {
        if cancel.wait_for(|cancelled| *cancelled).await.is_ok() {
            return;
        }
    }
    std::future::pending().await
}

async fn send_transcription(request: reqwest::RequestBuilder) -> Result<Transcript> {
    let response = request.send().await.map_err(transport_error)?;
    if !response.status().is_success() {
        bail!("HTTP STT returned {}", response.status());
    }
    #[derive(serde::Deserialize)]
    struct Response {
        text: String,
        language: Option<String>,
    }
    let body = read_bounded_response(response, transport_error, || {
        anyhow!("HTTP STT response exceeds the 2 MiB limit")
    })
    .await?;
    let result: Response = serde_json::from_slice(&body)
        .map_err(|_| anyhow!("HTTP STT expected a JSON object with a text string"))?;
    Ok(Transcript {
        text: result.text.trim().to_owned(),
        language: result.language,
        ..Default::default()
    })
}

fn transport_error(error: reqwest::Error) -> anyhow::Error {
    if error.is_timeout() {
        anyhow!("HTTP STT request timed out")
    } else if error.is_connect() {
        anyhow!("Could not connect to HTTP STT endpoint")
    } else if error.is_builder() {
        anyhow!("Invalid HTTP STT request configuration")
    } else {
        anyhow!("HTTP STT request failed")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::Backend;
    use crate::settings::{backend_with_settings, backend_with_settings_path, persist_settings};
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::thread;
    use tokio::io::AsyncReadExt;

    #[test]
    fn accepts_roots_versioned_bases_and_exact_routes() {
        for (value, expected) in [
            (
                " http://localhost:8000 ",
                "http://localhost:8000/v1/audio/transcriptions",
            ),
            (
                "https://host/api/v1/",
                "https://host/api/v1/audio/transcriptions",
            ),
            (
                "https://host/v1/audio/transcriptions",
                "https://host/v1/audio/transcriptions",
            ),
            (
                "http://host/inference?version=2",
                "http://host/inference?version=2",
            ),
        ] {
            assert_eq!(endpoint(value).unwrap().as_str(), expected);
        }
        for value in [
            "relative",
            "file:///tmp/test",
            "ftp://host",
            "https://name:key@host",
            "https://host/#fragment",
        ] {
            assert!(endpoint(value).is_err());
        }
    }

    fn serve(status: &'static str, body: &'static str) -> (Client, thread::JoinHandle<Vec<u8>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = Client::new(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
        let worker = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut reader = BufReader::new(&mut stream);
            let mut request = Vec::new();
            let mut length = 0usize;
            loop {
                let mut line = String::new();
                assert!(reader.read_line(&mut line).unwrap() > 0);
                request.extend_from_slice(line.as_bytes());
                if line == "\r\n" {
                    break;
                }
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
            }
            reader
                .take(length as u64)
                .read_to_end(&mut request)
                .unwrap();
            write!(stream, "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            request
        });
        (client, worker)
    }

    fn configured(client: &Client) -> AppSettings {
        AppSettings {
            stt_http_enabled: true,
            stt_http_endpoint: client.url.to_string(),
            ..Default::default()
        }
    }

    #[test]
    fn rejects_stale_uploads_before_connecting() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let client = Client::new(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
        let original = configured(&client);
        for change in [
            |s: &mut AppSettings| s.stt_http_enabled = false,
            |s: &mut AppSettings| s.stt_http_endpoint.push_str("/new"),
            |s: &mut AppSettings| s.stt_http_api_key = "new-key".into(),
            |s: &mut AppSettings| s.stt_http_model = "other".into(),
            |s: &mut AppSettings| s.privacy_mode_ram_only = true,
        ] {
            let mut current = original.clone();
            change(&mut current);
            let app = backend_with_settings(current);
            let error = client
                .transcribe(&app, &[0.1], &original, None, None)
                .unwrap_err();
            assert!(error.to_string().contains("settings changed"));
            assert_eq!(
                listener.accept().unwrap_err().kind(),
                std::io::ErrorKind::WouldBlock
            );
        }
    }

    fn cancel_during_tls_handshake(
        job_cancel: Option<watch::Receiver<bool>>,
        cancel: impl FnOnce(&Backend, &AppSettings),
    ) -> anyhow::Error {
        let directory = tempfile::tempdir().unwrap();
        let deadline = Duration::from_secs(3);
        crate::runtime::block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let client =
                Client::new(&format!("https://{}", listener.local_addr().unwrap())).unwrap();
            let settings = configured(&client);
            let app =
                backend_with_settings_path(settings.clone(), &directory.path().join("settings"));
            let (worker_app, worker_settings) = (app.clone(), settings.clone());
            let worker = crate::runtime::spawn_blocking(move || {
                client.transcribe(&worker_app, &[0.1], &worker_settings, None, job_cancel)
            });
            let (mut socket, _) = tokio::time::timeout(deadline, listener.accept())
                .await
                .unwrap()
                .unwrap();
            let mut record_type = [0];
            tokio::time::timeout(deadline, socket.read_exact(&mut record_type))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(record_type, [22]); // TLS handshake
            cancel(&app, &settings);
            tokio::time::timeout(deadline, worker)
                .await
                .expect("transcription still waits for the TLS handshake")
                .unwrap()
                .unwrap_err()
        })
    }

    #[test]
    fn settings_changes_cancel_stalled_connections_even_if_restored() {
        for change in [
            |s: &mut AppSettings| s.stt_http_enabled = false,
            |s: &mut AppSettings| s.stt_http_endpoint.push_str("/new"),
            |s: &mut AppSettings| s.stt_http_api_key = "new-key".into(),
            |s: &mut AppSettings| s.stt_http_model = "other".into(),
            |s: &mut AppSettings| s.privacy_mode_ram_only = true,
        ] {
            let error = cancel_during_tls_handshake(None, |app, settings| {
                let mut updated = settings.clone();
                updated.audio_feedback = !updated.audio_feedback;
                persist_settings(app, &updated).unwrap();
                change(&mut updated);
                persist_settings(app, &updated).unwrap();
                persist_settings(app, settings).unwrap();
            });
            assert_eq!(error.to_string(), SETTINGS_CHANGED);
        }
    }

    #[test]
    fn job_cancellation_stops_a_stalled_connection() {
        let (cancel, receiver) = watch::channel(false);
        let error = cancel_during_tls_handshake(Some(receiver), |_, _| {
            cancel.send_replace(true);
        });
        assert_eq!(error.to_string(), JOB_CANCELLED);
    }

    #[test]
    fn initially_cancelled_job_does_not_connect() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let client = Client::new(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
        let settings = configured(&client);
        let app = backend_with_settings(settings.clone());
        let (_, cancel) = watch::channel(true);
        let error = client
            .transcribe(&app, &[0.1], &settings, None, Some(cancel))
            .unwrap_err();
        assert_eq!(error.to_string(), JOB_CANCELLED);
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }

    #[test]
    fn rejects_cleartext_api_key_to_remote_endpoint() {
        let client = Client::new("http://example.test").unwrap();
        let settings = AppSettings {
            stt_http_api_key: "test-key".into(),
            ..Default::default()
        };
        let app = backend_with_settings(configured(&client));
        let error = client
            .transcribe(&app, &[], &settings, None, None)
            .unwrap_err();
        assert!(error.to_string().contains("cleartext HTTP"));
    }

    #[test]
    fn posts_authenticated_multipart_with_pcm_wav() {
        let (client, worker) = serve("200 OK", r#"{"text":" hello ","language":"en"}"#);
        let settings = AppSettings {
            stt_http_api_key: "test-key".into(),
            stt_http_model: "whisper-1".into(),
            ..configured(&client)
        };
        let app = backend_with_settings(settings.clone());
        let result = client
            .transcribe(&app, &[-1.0, 0.0, 0.5, 1.0], &settings, Some("en"), None)
            .unwrap();
        assert_eq!(result.text, "hello");
        assert_eq!(result.language.as_deref(), Some("en"));
        let request = worker.join().unwrap();
        let wire = String::from_utf8_lossy(&request);
        assert!(wire.starts_with("POST /v1/audio/transcriptions HTTP/1.1"));
        assert!(wire.contains("multipart/form-data; boundary="));
        assert!(wire.contains("authorization: Bearer test-key\r\n"));
        assert!(wire.contains("name=\"file\"; filename=\"audio.wav\""));
        assert!(wire.contains("audio/wav"));
        for (field, value) in [
            ("model", "whisper-1"),
            ("language", "en"),
            ("response_format", "json"),
        ] {
            assert!(wire.contains(&format!("name=\"{field}\"\r\n\r\n{value}\r\n")));
        }
        let offset = request.windows(4).position(|part| part == b"RIFF").unwrap();
        let wav = hound::WavReader::new(&request[offset..]).unwrap();
        assert_eq!(wav.spec().channels, 1);
        assert_eq!(wav.spec().sample_rate, 16000);
        assert_eq!(wav.spec().bits_per_sample, 16);
        assert_eq!(
            wav.into_samples::<i16>()
                .collect::<Result<Vec<_>, _>>()
                .unwrap(),
            [-32767, 0, 16383, 32767]
        );
    }

    #[test]
    fn accepts_empty_speech_and_omits_unconfigured_fields() {
        let (client, worker) = serve("200 OK", r#"{"text":"  "}"#);
        let mut settings = configured(&client);
        let app = backend_with_settings(settings.clone());
        settings.privacy_mode_ram_only = true; // A profile can make the recording RAM-only.
        let result = client
            .transcribe(&app, &[0.1], &settings, None, None)
            .unwrap();
        assert!(result.text.is_empty());
        let request = worker.join().unwrap();
        let wire = String::from_utf8_lossy(&request);
        for field in ["authorization:", "name=\"model\"", "name=\"language\""] {
            assert!(!wire.contains(field));
        }
    }

    #[test]
    fn reports_timeout_without_exposing_the_url() {
        // The socket accepts a connection but never responds.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = Client {
            http: reqwest::Client::builder()
                .no_proxy()
                .timeout(Duration::from_millis(100))
                .build()
                .unwrap(),
            url: endpoint(&format!(
                "http://{}/private",
                listener.local_addr().unwrap()
            ))
            .unwrap(),
        };
        let settings = configured(&client);
        let app = backend_with_settings(settings.clone());
        let error = client
            .transcribe(&app, &[0.1], &settings, None, None)
            .unwrap_err();
        assert_eq!(format!("{error:?}"), "HTTP STT request timed out");
    }

    #[test]
    fn rejects_redirects_http_errors_and_bad_json_without_echoing_secrets() {
        for (status, body, expected) in [
            ("307 Temporary Redirect", "private-key", "307"),
            ("401 Unauthorized", "private-key", "401"),
            ("200 OK", "private-key", "JSON"),
            ("200 OK", r#"{"error":"private-key"}"#, "JSON"),
        ] {
            let (client, worker) = serve(status, body);
            let settings = AppSettings {
                stt_http_api_key: "private-key".into(),
                ..configured(&client)
            };
            let app = backend_with_settings(settings.clone());
            let error = client
                .transcribe(&app, &[0.1], &settings, None, None)
                .unwrap_err();
            worker.join().unwrap();
            assert!(error.to_string().contains(expected));
            assert!(!format!("{error:?}").contains("private-key"));
        }
    }
}
