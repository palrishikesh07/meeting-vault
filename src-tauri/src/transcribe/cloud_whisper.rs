use reqwest::multipart::{Form, Part};
use serde::Deserialize;
use std::path::Path;

use crate::config::{AppSettings, TranscriptionProvider};
use crate::error::{AppError, AppResult};
use crate::storage::TranscriptSegment;

#[derive(Debug, Deserialize)]
struct WhisperApiSegment {
    start: f64,
    end: f64,
    text: String,
}

#[derive(Debug, Deserialize)]
struct WhisperApiResponse {
    text: Option<String>,
    segments: Option<Vec<WhisperApiSegment>>,
}

pub async fn transcribe_via_api(
    wav_path: &Path,
    speaker_label: &str,
    settings: &AppSettings,
) -> AppResult<Vec<TranscriptSegment>> {
    let api_key = settings
        .api_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::Transcription("Cloud API key is required for OpenAI/Groq transcription.".into()))?;

    let (endpoint, model_name) = match settings.transcription_provider {
        TranscriptionProvider::Groq => (
            "https://api.groq.com/openai/v1/audio/transcriptions",
            "whisper-large-v3-turbo",
        ),
        _ => (
            "https://api.openai.com/v1/audio/transcriptions",
            "whisper-1",
        ),
    };

    // Compress WAV -> 16kHz mono MP3 if > 18MB so we stay safely under Whisper API's 25MB limit
    let mut tmp_upload: Option<std::path::PathBuf> = None;
    let raw_meta = tokio::fs::metadata(wav_path).await?;
    let upload_path = if raw_meta.len() > 18_000_000 {
        let compressed = wav_path.with_extension("upload.mp3");
        let status = std::process::Command::new("ffmpeg")
            .args(["-y", "-hide_banner", "-loglevel", "error", "-i"])
            .arg(wav_path)
            .args(["-ar", "16000", "-ac", "1", "-b:a", "32k"])
            .arg(&compressed)
            .status()?;
        if status.success() {
            tmp_upload = Some(compressed.clone());
            compressed
        } else {
            wav_path.to_path_buf()
        }
    } else {
        wav_path.to_path_buf()
    };

    let bytes = tokio::fs::read(&upload_path).await?;
    let filename = upload_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("audio.wav")
        .to_string();
    let mime = if filename.ends_with(".mp3") {
        "audio/mpeg"
    } else {
        "audio/wav"
    };

    let part = Part::bytes(bytes)
        .file_name(filename)
        .mime_str(mime)
        .map_err(|e| AppError::Transcription(e.to_string()))?;

    if let Some(tmp) = tmp_upload {
        let _ = tokio::fs::remove_file(tmp).await;
    }

    let mut form = Form::new()
        .part("file", part)
        .text("model", model_name.to_string())
        .text("response_format", "verbose_json".to_string());

    if !settings.language.is_empty() && settings.language != "auto" {
        form = form.text("language", settings.language.clone());
    }

    let client = reqwest::Client::new();
    let resp = client
        .post(endpoint)
        .bearer_auth(api_key)
        .multipart(form)
        .send()
        .await?;

    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        return Err(AppError::Transcription(format!(
            "Whisper API error ({status}): {body}"
        )));
    }

    let parsed: WhisperApiResponse = resp.json().await?;
    let mut out = Vec::new();
    if let Some(segs) = parsed.segments {
        for seg in segs {
            let text = seg.text.trim().to_string();
            if text.is_empty() {
                continue;
            }
            out.push(TranscriptSegment {
                speaker: speaker_label.to_string(),
                start_ms: (seg.start.max(0.0) * 1000.0) as u64,
                end_ms: (seg.end.max(0.0) * 1000.0) as u64,
                text,
            });
        }
    } else if let Some(text) = parsed.text {
        let clean = text.trim().to_string();
        if !clean.is_empty() {
            out.push(TranscriptSegment {
                speaker: speaker_label.to_string(),
                start_ms: 0,
                end_ms: 1000,
                text: clean,
            });
        }
    }

    Ok(out)
}
