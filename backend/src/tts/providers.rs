//! The provider fallback chain: ElevenLabs, Edge TTS and gTTS, tried in the
//! configured order.
use std::path::{Path, PathBuf};
use std::time::Duration;

use reqwest::{RequestBuilder, Response, StatusCode, Url};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tokio::sync::OnceCell;

use super::models::{ProviderFailure, ProviderKind, ProviderSettings, TtsClip, Voice, Voices};
use super::{repository, TtsService};
use crate::errors::{AppError, DbResult};
use crate::songs::analysis::{analyze_audio, audio_duration_seconds};

const MAX_TEXT_CHARS: usize = 5000;
const MAX_MESSAGE_CHARS: usize = 200;
const MIN_CLIP_SECONDS: f64 = 0.1;
const ATTEMPT_TIMEOUT: Duration = Duration::from_secs(30);
const RETRY_DELAY: Duration = Duration::from_secs(1);
const DEFAULT_ELEVENLABS_MODEL: &str = "eleven_multilingual_v2";

static EDGE_VOICES: OnceCell<Vec<Voice>> = OnceCell::const_new();
static GTTS_VOICES: OnceCell<Vec<Voice>> = OnceCell::const_new();

/// Everything specific to the edge-tts and gTTS packages, so their updates do
/// not involve this crate. Prints MP3 data or a JSON array of voices (id, name,
/// language); a failure is a JSON object instead.
const HELPER: &str = r#"
import json, sys

job = json.load(sys.stdin)

def edge_speak():
    import asyncio, edge_tts
    async def collect():
        stream = edge_tts.Communicate(job["text"], job["voice"]).stream()
        return b"".join([chunk["data"] async for chunk in stream if chunk["type"] == "audio"])
    return asyncio.run(collect())

def edge_voices():
    import asyncio, edge_tts
    voices = asyncio.run(edge_tts.list_voices())
    # The first voice of a locale is its default: news readers, never cartoons.
    def rank(voice):
        categories = voice["VoiceTag"]["ContentCategories"]
        return 0 if "News" in categories else 2 if "Cartoon" in categories else 1
    voices.sort(key=lambda v: (v["Locale"], rank(v), v["ShortName"]))
    return [
        (v["ShortName"], f'{v["ShortName"].split("-")[-1].removesuffix("Neural")} ({v["Gender"]})', v["Locale"])
        for v in voices
    ]

def gtts_speak():
    import io, gtts, gtts.lang
    supported = {code.lower(): code for code in gtts.lang.tts_langs()}
    wanted = job["voice"].lower()
    base = wanted.split("-")[0]
    # Google still uses withdrawn codes for some languages.
    alias = {"he": "iw", "jv": "jw", "nb": "no", "nn": "no", "fil": "tl"}.get(base)
    lang = supported.get(wanted) or supported.get(alias) or supported.get(base)
    if lang is None:
        raise ValueError(f'language {job["voice"]} is not supported')
    audio = io.BytesIO()
    gtts.gTTS(job["text"], lang=lang, lang_check=False, timeout=20).write_to_fp(audio)
    return audio.getvalue()

def gtts_voices():
    import gtts.lang
    return [(code, name, code) for code, name in gtts.lang.tts_langs().items()]

def describe(error):
    kind = type(error).__name__
    response = getattr(error, "rsp", None)
    status = getattr(error, "status", None) or getattr(response, "status_code", None)
    if status:
        transient = status == 429 or status >= 500
    else:
        transient = isinstance(error, OSError) or kind in (
            "TimeoutError", "ServerDisconnectedError", "ConnectionClosedBeforeAudio",
            "IncompleteAudio", "WebSocketError", "gTTSError",
        )
    if status and hasattr(error, "message"):
        message = f"HTTP {status}: {error.message}"
    else:
        message = str(error) or kind
    return {"error": message, "transient": transient}

try:
    result = globals()[job["action"]]()
except Exception as error:
    result = describe(error)
sys.stdout.buffer.write(result if isinstance(result, bytes) else json.dumps(result).encode())
"#;

pub struct SynthesisRequest<'a> {
    pub text: &'a str,
    /// BCP-47 tag, e.g. `pl-PL`.
    pub language: &'a str,
    pub voices: &'a Voices,
}

/// Every enabled provider failed, or none could be tried.
#[derive(Debug)]
pub struct SynthesisError {
    pub failures: Vec<ProviderFailure>,
}

impl std::fmt::Display for SynthesisError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.failures.is_empty() {
            return f.write_str("no TTS provider is available");
        }
        for (index, failure) in self.failures.iter().enumerate() {
            if index > 0 {
                f.write_str("; ")?;
            }
            write!(f, "{}: {}", failure.provider.as_str(), failure.message)?;
        }
        Ok(())
    }
}

/// Why one attempt failed and whether another one may succeed.
struct Failure {
    message: String,
    transient: bool,
}

impl Failure {
    fn permanent(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            transient: false,
        }
    }
}

/// Returns a playable clip: a cached one with the same content, or a freshly
/// synthesized file registered in `tts_clips`. `Ok` also carries the failures
/// of providers that were tried before the successful one.
pub async fn synthesize(
    service: &TtsService,
    db: &PgPool,
    request: &SynthesisRequest<'_>,
) -> Result<(TtsClip, Vec<ProviderFailure>), SynthesisError> {
    let mut failures = Vec::new();
    // The cause of a database error is in the log.
    let providers = repository::list_providers(db).await.unwrap_or_default();
    let text = normalize_text(request.text);
    let unusable = match text.chars().count() {
        0 => Some("the text is empty".to_owned()),
        length if length > MAX_TEXT_CHARS => Some(format!("the text has {length} characters, the limit is {MAX_TEXT_CHARS}")),
        _ => None,
    };
    for provider in providers.iter().filter(|provider| provider.enabled) {
        let result = match &unusable {
            Some(message) => Err(message.clone()),
            None => find_or_create_clip(service, db, provider, request, &text).await,
        };
        match result {
            Ok(clip) => return Ok((clip, failures)),
            Err(message) => {
                tracing::warn!(provider = provider.provider.as_str(), %message, "TTS provider failed");
                failures.push(ProviderFailure {
                    provider: provider.provider,
                    message,
                });
            }
        }
    }
    Err(SynthesisError { failures })
}

pub async fn list_voices(service: &TtsService, db: &PgPool, provider: ProviderKind) -> Result<Vec<Voice>, AppError> {
    let voices = match provider {
        ProviderKind::Edge => edge_voices(service, db).await.map(<[Voice]>::to_vec),
        ProviderKind::Gtts => GTTS_VOICES
            .get_or_try_init(|| helper_voices(service, db, "gtts_voices"))
            .await
            .cloned(),
        ProviderKind::Elevenlabs => {
            let settings = repository::list_providers(db).await?;
            let api_key = settings
                .iter()
                .find(|settings| settings.provider == provider)
                .map_or("", |settings| settings.api_key.as_str());
            elevenlabs_voices(service, api_key).await
        }
    };
    voices.map_err(|failure| AppError::conflict(failure.message).with_code("TTS_VOICES_UNAVAILABLE"))
}

/// Trims lines, collapses blanks and drops control characters. Line breaks
/// stay: providers read them as pauses.
fn normalize_text(text: &str) -> String {
    let mut normalized = String::with_capacity(text.len());
    for line in text.lines() {
        let mut words = line
            .split(|c: char| c.is_whitespace() || c.is_control())
            .filter(|word| !word.is_empty());
        let Some(first) = words.next() else { continue };
        if !normalized.is_empty() {
            normalized.push('\n');
        }
        normalized.push_str(first);
        for word in words {
            normalized.push(' ');
            normalized.push_str(word);
        }
    }
    normalized
}

/// A single line, short enough for the panel.
fn short_message(message: &str) -> String {
    let line = message.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(MAX_MESSAGE_CHARS) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line,
    }
}

fn language_code(language: &str) -> &str {
    language.split('-').next().unwrap_or_default()
}

fn cache_key(provider: ProviderKind, model: &str, voice: &str, language: &str, text: &str) -> String {
    // Normalized text and the settings contain no NUL, so it separates.
    hex::encode(Sha256::digest([provider.as_str(), model, voice, language, text].join("\0")))
}

async fn find_or_create_clip(
    service: &TtsService,
    db: &PgPool,
    provider: &ProviderSettings,
    request: &SynthesisRequest<'_>,
    text: &str,
) -> Result<TtsClip, String> {
    let kind = provider.provider;
    let model = match kind {
        ProviderKind::Elevenlabs if provider.model.trim().is_empty() => DEFAULT_ELEVENLABS_MODEL,
        ProviderKind::Elevenlabs => provider.model.trim(),
        ProviderKind::Edge | ProviderKind::Gtts => "",
    };
    let configured = [request.voices.get(&kind), Some(&provider.voice)]
        .into_iter()
        .flatten()
        .map(|voice| voice.trim())
        .find(|voice| !voice.is_empty());
    let voice = match (configured, kind) {
        (Some(voice), _) => voice,
        (None, ProviderKind::Elevenlabs) => return Err("no voice is selected".to_owned()),
        (None, ProviderKind::Edge) => {
            let voices = edge_voices(service, db).await.map_err(|failure| failure.message)?;
            &default_voice(voices, request.language)
                .ok_or_else(|| format!("no voice for the language {}", request.language))?
                .id
        }
        (None, ProviderKind::Gtts) => request.language,
    };

    let key = cache_key(kind, model, voice, request.language, text);
    if let Some(clip) = cached_clip(db, &key).await? {
        measure_cached(service, db, &clip).await;
        return Ok(clip);
    }

    let speak = || async {
        match kind {
            ProviderKind::Elevenlabs => elevenlabs_speech(service, &provider.api_key, model, voice, request.language, text).await,
            ProviderKind::Edge => helper(service, db, &json!({ "action": "edge_speak", "voice": voice, "text": text })).await,
            ProviderKind::Gtts => helper(service, db, &json!({ "action": "gtts_speak", "voice": voice, "text": text })).await,
        }
    };
    let audio = match speak().await {
        Err(failure) if failure.transient => {
            tokio::time::sleep(RETRY_DELAY).await;
            speak().await
        }
        result => result,
    }
    .map_err(|failure| failure.message)?;

    let (path, duration_ms) = store_audio(&service.clips_dir(), &key, &audio).await?;
    let measured = analyze_audio(&path.to_string_lossy()).await;
    sqlx::query_as::<_, TtsClip>(
        "INSERT INTO tts_clips (cache_key, provider, voice, text, file_path, duration_ms, loudness, true_peak_db)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
         ON CONFLICT (cache_key) DO UPDATE
         SET file_path = EXCLUDED.file_path, duration_ms = EXCLUDED.duration_ms, loudness = EXCLUDED.loudness,
             true_peak_db = EXCLUDED.true_peak_db, last_used_at = NOW()
         RETURNING *",
    )
    .bind(&key)
    .bind(kind)
    .bind(voice)
    .bind(text)
    .bind(path.to_string_lossy())
    .bind(duration_ms)
    .bind(measured.loudness)
    .bind(measured.true_peak_db)
    .fetch_one(db)
    .await
    .db_error("Failed to store TTS clip")
    .map_err(|_| "the clip could not be saved in the database".to_owned())
}

/// Marks the clip as used before looking at the file, so the cleanup does
/// not remove it in between.
async fn cached_clip(db: &PgPool, key: &str) -> Result<Option<TtsClip>, String> {
    let clip = sqlx::query_as::<_, TtsClip>("UPDATE tts_clips SET last_used_at = NOW() WHERE cache_key = $1 RETURNING *")
        .bind(key)
        .fetch_optional(db)
        .await
        .db_error("Failed to look up TTS clip")
        .map_err(|_| "the clip could not be looked up in the database".to_owned())?;
    match clip {
        Some(clip) if tokio::fs::try_exists(&clip.file_path).await.unwrap_or(false) => Ok(Some(clip)),
        _ => Ok(None),
    }
}

/// Clips from older versions have no loudness. Without one the clip is
/// played as it is, so a failure is no reason to do without it.
async fn measure_cached(service: &TtsService, db: &PgPool, clip: &TtsClip) {
    let failed = || service.unmeasurable.lock().unwrap_or_else(|error| error.into_inner());
    if clip.loudness.is_some() || failed().contains(&clip.id) {
        return;
    }
    let measured = analyze_audio(&clip.file_path).await;
    if measured.loudness.is_none() {
        failed().insert(clip.id);
        return;
    }
    // An error is in the log, and the next use tries again.
    let _ = sqlx::query("UPDATE tts_clips SET loudness = $1, true_peak_db = $2 WHERE id = $3")
        .bind(measured.loudness)
        .bind(measured.true_peak_db)
        .bind(clip.id)
        .execute(db)
        .await
        .db_error("Failed to store the loudness of a TTS clip");
}

struct TempFile(PathBuf);

impl Drop for TempFile {
    fn drop(&mut self) {
        // Already renamed after a success.
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Validates the audio and moves it into place in one step: a clip that is
/// being played or written by a concurrent request stays intact.
async fn store_audio(clips_dir: &Path, key: &str, audio: &[u8]) -> Result<(PathBuf, i32), String> {
    let io_error = |error: std::io::Error| format!("the clip could not be written: {error}");
    tokio::fs::create_dir_all(clips_dir).await.map_err(io_error)?;
    let temp = TempFile(clips_dir.join(format!("{key}.{}.tmp", uuid::Uuid::new_v4())));
    tokio::fs::write(&temp.0, audio).await.map_err(io_error)?;

    let probed = temp.0.clone();
    let seconds = tokio::task::spawn_blocking(move || audio_duration_seconds(&probed))
        .await
        .ok()
        .flatten()
        .ok_or("the provider returned something that is not audio")?;
    if seconds <= MIN_CLIP_SECONDS {
        return Err("the provider returned an empty recording".to_owned());
    }

    let path = clips_dir.join(format!("{key}.mp3"));
    tokio::fs::rename(&temp.0, &path).await.map_err(io_error)?;
    Ok((path, (seconds * 1000.0).round() as i32))
}

/// Runs an action of [`HELPER`].
async fn helper(service: &TtsService, db: &PgPool, job: &serde_json::Value) -> Result<Vec<u8>, Failure> {
    #[derive(Deserialize)]
    struct Reported {
        error: String,
        transient: bool,
    }

    service
        .python
        .ensure(db)
        .await
        .map_err(|error| Failure::permanent(short_message(&error.0)))?;
    // The helper reports provider errors in its output, so an error here is a
    // timeout or a crash.
    let output = service
        .python
        .run_helper(HELPER, job, ATTEMPT_TIMEOUT)
        .await
        .map_err(|error| Failure {
            message: short_message(&error.0),
            transient: true,
        })?;
    if output.first() == Some(&b'{') {
        let reported: Reported =
            serde_json::from_slice(&output).map_err(|_| Failure::permanent("the Python helper returned an unreadable answer"))?;
        return Err(Failure {
            message: short_message(&reported.error),
            transient: reported.transient,
        });
    }
    Ok(output)
}

async fn helper_voices(service: &TtsService, db: &PgPool, action: &str) -> Result<Vec<Voice>, Failure> {
    let output = helper(service, db, &json!({ "action": action })).await?;
    let voices: Vec<(String, String, String)> =
        serde_json::from_slice(&output).map_err(|_| Failure::permanent("the voice list is unreadable"))?;
    Ok(voices
        .into_iter()
        .map(|(id, name, language)| Voice { id, name, language })
        .collect())
}

async fn edge_voices(service: &TtsService, db: &PgPool) -> Result<&'static [Voice], Failure> {
    EDGE_VOICES
        .get_or_try_init(|| helper_voices(service, db, "edge_voices"))
        .await
        .map(Vec::as_slice)
}

/// The first voice of the exact locale, of the language's main country, or
/// of any country.
fn default_voice<'a>(voices: &'a [Voice], language: &str) -> Option<&'a Voice> {
    let base = language_code(language);
    let main = match base {
        "en" => "en-US".to_owned(),
        _ => format!("{base}-{base}"),
    };
    let of_locale = |locale: &str| voices.iter().find(|voice| voice.language.eq_ignore_ascii_case(locale));
    of_locale(language).or_else(|| of_locale(&main)).or_else(|| {
        voices
            .iter()
            .find(|voice| language_code(&voice.language).eq_ignore_ascii_case(base))
    })
}

/// The other models reject the parameter or, like multilingual v2, detect the
/// language from the text.
fn accepts_language_code(model: &str) -> bool {
    model.ends_with("_v2_5") || model.starts_with("eleven_v3") || model.starts_with("eleven_v4")
}

fn elevenlabs_url(service: &TtsService, path: &str) -> Result<Url, Failure> {
    Url::parse(&format!("{}{path}", service.elevenlabs_url)).map_err(|_| Failure::permanent("the API address is invalid"))
}

async fn elevenlabs_request(request: RequestBuilder, api_key: &str) -> Result<Response, Failure> {
    let api_key = api_key.trim();
    if api_key.is_empty() {
        return Err(Failure::permanent("no API key is set"));
    }
    let response = request
        .header("xi-api-key", api_key)
        .timeout(ATTEMPT_TIMEOUT)
        .send()
        .await
        .map_err(http_failure)?;
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let detail = response.json::<serde_json::Value>().await.ok().and_then(|body| {
        let detail = &body["detail"];
        [&detail["message"], &detail[0]["msg"], detail]
            .into_iter()
            .find_map(serde_json::Value::as_str)
            .map(|message| short_message(&message.replace(api_key, "***")))
    });
    Err(Failure {
        message: match detail {
            Some(detail) => format!("HTTP {}: {detail}", status.as_u16()),
            None => format!("HTTP {status}"),
        },
        transient: status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error(),
    })
}

fn http_failure(error: reqwest::Error) -> Failure {
    if error.is_builder() {
        return Failure::permanent("the API key contains invalid characters");
    }
    Failure {
        message: if error.is_timeout() {
            format!("no answer within {} s", ATTEMPT_TIMEOUT.as_secs())
        } else if error.is_connect() {
            "could not connect to the API".to_owned()
        } else {
            short_message(&error.without_url().to_string())
        },
        transient: true,
    }
}

async fn elevenlabs_speech(
    service: &TtsService,
    api_key: &str,
    model: &str,
    voice: &str,
    language: &str,
    text: &str,
) -> Result<Vec<u8>, Failure> {
    let mut url = elevenlabs_url(service, "/v1/text-to-speech?output_format=mp3_44100_128")?;
    if let Ok(mut path) = url.path_segments_mut() {
        path.push(voice);
    }
    let mut body = json!({ "text": text, "model_id": model });
    let language = language_code(language);
    // The parameter takes ISO 639-1 codes only.
    if accepts_language_code(model) && language.len() == 2 {
        body["language_code"] = json!(language);
    }
    let response = elevenlabs_request(service.http.post(url).json(&body), api_key).await?;
    Ok(response.bytes().await.map_err(http_failure)?.into())
}

/// Uses v2 of the endpoint: v1 fails in workspaces with over 500 voices.
async fn elevenlabs_voices(service: &TtsService, api_key: &str) -> Result<Vec<Voice>, Failure> {
    #[derive(Deserialize)]
    struct Page {
        voices: Vec<Item>,
        has_more: bool,
        next_page_token: Option<String>,
    }
    #[derive(Deserialize)]
    struct Item {
        voice_id: String,
        #[serde(default)]
        name: String,
        #[serde(default)]
        labels: Option<Labels>,
    }
    #[derive(Deserialize)]
    struct Labels {
        language: Option<String>,
    }

    let mut voices = Vec::new();
    let mut token: Option<String> = None;
    loop {
        let mut url = elevenlabs_url(service, "/v2/voices?page_size=100&include_total_count=false")?;
        if let Some(token) = &token {
            url.query_pairs_mut().append_pair("next_page_token", token);
        }
        let page: Page = elevenlabs_request(service.http.get(url), api_key)
            .await?
            .json()
            .await
            .map_err(|_| Failure::permanent("the voice list is unreadable"))?;
        voices.extend(page.voices.into_iter().map(|item| Voice {
            id: item.voice_id,
            name: item.name,
            language: item.labels.and_then(|labels| labels.language).unwrap_or_default(),
        }));
        token = page.next_page_token.filter(|_| page.has_more);
        if token.is_none() {
            return Ok(voices);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use axum::extract::{Path as UrlPath, Query, State};
    use axum::http::{HeaderMap, StatusCode};
    use axum::response::{IntoResponse, Response};
    use axum::routing::{get, post};
    use axum::{Json, Router};
    use serde_json::Value;

    use super::*;
    use crate::tts::python::fake_environment;

    fn wav(seconds: u32) -> Vec<u8> {
        let data = 8_000 * 2 * seconds;
        let mut wav = Vec::with_capacity(44 + data as usize);
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
        wav.extend_from_slice(&8_000u32.to_le_bytes());
        wav.extend_from_slice(&16_000u32.to_le_bytes());
        wav.extend_from_slice(b"\x02\0\x10\0data");
        wav.extend_from_slice(&data.to_le_bytes());
        for frame in 0..8_000 * seconds {
            // 500 Hz.
            let sample: i16 = if frame % 16 < 8 { 3_000 } else { -3_000 };
            wav.extend_from_slice(&sample.to_le_bytes());
        }
        wav
    }

    #[derive(Clone, Default)]
    struct Stub {
        calls: Arc<AtomicUsize>,
    }

    /// The voice id selects the behaviour of the fake API.
    async fn speak(State(stub): State<Stub>, UrlPath(voice): UrlPath<String>, headers: HeaderMap, Json(body): Json<Value>) -> Response {
        stub.calls.fetch_add(1, Ordering::SeqCst);
        assert_eq!(headers["xi-api-key"], "secret-key");
        assert!(body.get("language_code").is_none(), "multilingual v2 does not take it");
        match voice.as_str() {
            "broken" => (StatusCode::INTERNAL_SERVER_ERROR, "<html>oops</html>").into_response(),
            "denied" => (
                StatusCode::UNAUTHORIZED,
                Json(json!({ "detail": { "status": "invalid_api_key", "message": "Invalid API key secret-key" } })),
            )
                .into_response(),
            "html" => "<html>maintenance</html>".into_response(),
            _ => wav(2).into_response(),
        }
    }

    async fn voices(Query(query): Query<std::collections::HashMap<String, String>>) -> Json<Value> {
        Json(match query.get("next_page_token") {
            None => {
                json!({ "voices": [{ "voice_id": "a", "name": "Anna", "labels": { "language": "pl" } }], "has_more": true, "next_page_token": "p 2" })
            }
            Some(token) => {
                assert_eq!(token, "p 2");
                json!({ "voices": [{ "voice_id": "b", "name": "Bob", "labels": {} }], "has_more": false, "next_page_token": null })
            }
        })
    }

    /// A service whose ElevenLabs is a local stub and whose Edge speaks a
    /// fixed one-second clip.
    async fn service(dir: &Path) -> (Arc<TtsService>, Stub) {
        let stub = Stub::default();
        let app = Router::new()
            .route("/v1/text-to-speech/{voice}", post(speak))
            .route("/v2/voices", get(voices))
            .with_state(stub.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let clip = dir.join("edge.wav");
        std::fs::write(&clip, wav(1)).unwrap();
        let edge = format!(
            "class Communicate:\n    def __init__(self, text, voice):\n        assert (text, voice) == ('Dzień dobry', 'edge-voice')\n    \
             async def stream(self):\n        yield {{'type': 'audio', 'data': open({clip:?}, 'rb').read()}}\n"
        );
        fake_environment(&dir.join("python"), &[("edge_tts", &edge)]);
        (TtsService::with_elevenlabs_url(dir, &url), stub)
    }

    async fn enable_elevenlabs(db: &PgPool, api_key: &str) {
        sqlx::query("UPDATE tts_providers SET enabled = true, api_key = $1 WHERE provider = 'elevenlabs'")
            .bind(api_key)
            .execute(db)
            .await
            .unwrap();
    }

    fn voices_with(elevenlabs: &str) -> Voices {
        Voices::from([
            (ProviderKind::Elevenlabs, elevenlabs.to_owned()),
            (ProviderKind::Edge, "edge-voice".to_owned()),
        ])
    }

    fn request(voices: &Voices) -> SynthesisRequest<'_> {
        SynthesisRequest {
            text: "  Dzień \t dobry\n\n",
            language: "pl-PL",
            voices,
        }
    }

    #[tokio::test]
    async fn failing_provider_falls_back_to_the_next_one() {
        crate::test_db::run_with_test_db(async |db| {
            let dir = tempfile::tempdir().unwrap();
            let (service, stub) = service(dir.path()).await;
            enable_elevenlabs(&db.pool, "secret-key").await;

            for (voice, calls, message) in [
                ("broken", 2, "HTTP 500 Internal Server Error"),
                ("denied", 1, "HTTP 401: Invalid API key ***"),
                ("html", 1, "the provider returned something that is not audio"),
                ("", 0, "no voice is selected"),
            ] {
                stub.calls.store(0, Ordering::SeqCst);
                let (clip, failures) = synthesize(&service, &db.pool, &request(&voices_with(voice))).await.unwrap();
                assert_eq!(stub.calls.load(Ordering::SeqCst), calls, "{voice}");
                assert_eq!(clip.provider, ProviderKind::Edge);
                assert_eq!(clip.duration_ms, 1000);
                assert_eq!(failures.len(), 1);
                assert_eq!(failures[0].provider, ProviderKind::Elevenlabs);
                assert_eq!(failures[0].message, message);
            }

            enable_elevenlabs(&db.pool, "").await;
            let (_, failures) = synthesize(&service, &db.pool, &request(&voices_with("anna"))).await.unwrap();
            assert_eq!(failures[0].message, "no API key is set");
        })
        .await;
    }

    #[tokio::test]
    async fn clip_is_reused_until_its_file_disappears() {
        crate::test_db::run_with_test_db(async |db| {
            let dir = tempfile::tempdir().unwrap();
            let (service, stub) = service(dir.path()).await;
            enable_elevenlabs(&db.pool, "secret-key").await;
            let voices = voices_with("anna");
            let request = request(&voices);

            let (first, second) = tokio::join!(synthesize(&service, &db.pool, &request), synthesize(&service, &db.pool, &request));
            let (clip, failures) = first.unwrap();
            assert!(failures.is_empty());
            assert_eq!(second.unwrap().0.id, clip.id);
            assert_eq!((clip.provider, clip.duration_ms), (ProviderKind::Elevenlabs, 2000));
            assert_eq!(clip.text, "Dzień dobry");
            let (loudness, true_peak_db): (f32, f32) = sqlx::query_as("SELECT loudness, true_peak_db FROM tts_clips WHERE id = $1")
                .bind(clip.id)
                .fetch_one(&db.pool)
                .await
                .unwrap();
            assert!((-26.0..-14.0).contains(&loudness), "{loudness} LUFS");
            assert!((-21.0..-14.0).contains(&true_peak_db), "{true_peak_db} dBTP");

            // As stored by a version that did not measure.
            let forget = || sqlx::query("UPDATE tts_clips SET loudness = NULL, true_peak_db = NULL").execute(&db.pool);
            let stored = || sqlx::query_scalar::<_, Option<f32>>("SELECT loudness FROM tts_clips").fetch_one(&db.pool);
            forget().await.unwrap();
            synthesize(&service, &db.pool, &request).await.unwrap();
            assert_eq!(stored().await.unwrap(), Some(loudness));
            // A file that cannot be measured is still used, but tried once.
            forget().await.unwrap();
            let audio = std::fs::read(&clip.file_path).unwrap();
            std::fs::write(&clip.file_path, "damaged").unwrap();
            assert_eq!(synthesize(&service, &db.pool, &request).await.unwrap().0.id, clip.id);
            std::fs::write(&clip.file_path, audio).unwrap();
            synthesize(&service, &db.pool, &request).await.unwrap();
            assert_eq!(stored().await.unwrap(), None);

            let calls = stub.calls.load(Ordering::SeqCst);
            let (cached, _) = synthesize(&service, &db.pool, &request).await.unwrap();
            assert_eq!(cached.id, clip.id);
            assert_eq!(stub.calls.load(Ordering::SeqCst), calls);

            std::fs::remove_file(&clip.file_path).unwrap();
            let (restored, _) = synthesize(&service, &db.pool, &request).await.unwrap();
            assert!(Path::new(&restored.file_path).exists());
            assert_eq!(stub.calls.load(Ordering::SeqCst), calls + 1);
            assert_eq!(
                std::fs::read_dir(service.clips_dir()).unwrap().count(),
                1,
                "no temporary files stay"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn elevenlabs_voices_are_read_from_all_pages() {
        crate::test_db::run_with_test_db(async |db| {
            let dir = tempfile::tempdir().unwrap();
            let (service, _) = service(dir.path()).await;
            let error = list_voices(&service, &db.pool, ProviderKind::Elevenlabs).await.unwrap_err();
            assert_eq!(error.code(), "TTS_VOICES_UNAVAILABLE");

            enable_elevenlabs(&db.pool, "secret-key").await;
            let voices = list_voices(&service, &db.pool, ProviderKind::Elevenlabs).await.unwrap();
            let voices: Vec<_> = voices.iter().map(|voice| (voice.id.as_str(), voice.language.as_str())).collect();
            assert_eq!(voices, [("a", "pl"), ("b", "")]);
        })
        .await;
    }

    #[test]
    fn default_voice_prefers_the_locale_then_the_main_country() {
        let voices: Vec<Voice> = ["de-AT", "de-DE", "en-AU", "en-US", "uk-UA"]
            .map(|locale| Voice {
                id: locale.to_owned(),
                name: String::new(),
                language: locale.to_owned(),
            })
            .into();
        for (language, expected) in [
            ("de-AT", Some("de-AT")),
            ("de-CH", Some("de-DE")),
            ("de", Some("de-DE")),
            ("en", Some("en-US")),
            ("uk", Some("uk-UA")),
            ("tlh", None),
        ] {
            assert_eq!(
                default_voice(&voices, language).map(|voice| voice.id.as_str()),
                expected,
                "{language}"
            );
        }
    }

    #[test]
    fn text_keeps_line_breaks_but_no_blank_runs_or_control_characters() {
        assert_eq!(normalize_text(" a \t b\u{0}c\r\n\n \nd\u{a0}e "), "a b c\nd e");
        assert_eq!(normalize_text(" \n\t\u{7}"), "");
    }
}
