use futures_util::StreamExt;
use hound::WavReader;
use serde::Serialize;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

use crate::config::AppSettings;
use crate::error::{AppError, AppResult};
use crate::storage::TranscriptSegment;

const WHISPER_SAMPLE_RATE: usize = 16_000;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WhisperModelInfo {
    pub id: String,
    pub label: String,
    pub size_mb: u32,
    pub filename: String,
    pub url: String,
    pub downloaded: bool,
    pub description: String,
}

pub fn available_models() -> Vec<WhisperModelInfo> {
    let dir = AppSettings::models_dir();
    let specs = [
        (
            "tiny.en",
            "Tiny English (~75 MB)",
            75,
            "ggml-tiny.en.bin",
            "Fastest on CPU, great for quick interview notes.",
        ),
        (
            "base.en",
            "Base English (~142 MB) [Recommended]",
            142,
            "ggml-base.en.bin",
            "Best speed/accuracy balance for technical English interviews.",
        ),
        (
            "small.en",
            "Small English (~466 MB)",
            466,
            "ggml-small.en.bin",
            "Higher accuracy for heavy accents or technical jargon.",
        ),
        (
            "base",
            "Base Multilingual (~142 MB)",
            142,
            "ggml-base.bin",
            "Supports multiple languages with good speed.",
        ),
    ];

    specs
        .into_iter()
        .map(|(id, label, size_mb, filename, desc)| {
            let downloaded = dir.join(filename).exists();
            WhisperModelInfo {
                id: id.to_string(),
                label: label.to_string(),
                size_mb,
                filename: filename.to_string(),
                url: format!("https://huggingface.co/ggerganov/whisper.cpp/resolve/main/{filename}"),
                downloaded,
                description: desc.to_string(),
            }
        })
        .collect()
}

pub fn resolve_model_path(model_id: &str) -> AppResult<PathBuf> {
    let models = available_models();
    let info = models
        .into_iter()
        .find(|m| m.id == model_id)
        .ok_or_else(|| AppError::Transcription(format!("Unknown Whisper model: {model_id}")))?;

    let path = AppSettings::models_dir().join(&info.filename);
    if !path.exists() {
        return Err(AppError::Transcription(format!(
            "Whisper model '{}' is not downloaded yet. Click 'Download Model' in Settings or Model Setup.",
            info.label
        )));
    }
    Ok(path)
}

pub async fn download_model<F>(model_id: &str, mut on_progress: F) -> AppResult<PathBuf>
where
    F: FnMut(f32, u64, u64) + Send,
{
    let models = available_models();
    let info = models
        .into_iter()
        .find(|m| m.id == model_id)
        .ok_or_else(|| AppError::Transcription(format!("Unknown Whisper model: {model_id}")))?;

    let dir = AppSettings::models_dir();
    fs::create_dir_all(&dir)?;
    let final_path = dir.join(&info.filename);
    let tmp_path = dir.join(format!("{}.part", info.filename));

    let client = reqwest::Client::builder()
        .user_agent("MeetingVault/0.1")
        .build()?;

    let resp = client.get(&info.url).send().await?.error_for_status()?;
    let total_bytes = resp
        .content_length()
        .unwrap_or((info.size_mb as u64) * 1_048_576);

    let mut file = File::create(&tmp_path)?;
    let mut downloaded: u64 = 0;
    let mut stream = resp.bytes_stream();

    while let Some(chunk) = stream.next().await {
        let bytes = chunk?;
        file.write_all(&bytes)?;
        downloaded += bytes.len() as u64;
        let pct = if total_bytes > 0 {
            (downloaded as f32 / total_bytes as f32).clamp(0.0, 0.99)
        } else {
            0.5
        };
        on_progress(pct, downloaded, total_bytes);
    }

    file.flush()?;
    drop(file);
    fs::rename(&tmp_path, &final_path)?;
    on_progress(1.0, downloaded, total_bytes);
    Ok(final_path)
}

pub fn transcribe_wav_file<F>(
    wav_path: &Path,
    speaker_label: &str,
    model_path: &Path,
    language: &str,
    mut on_progress: F,
) -> AppResult<Vec<TranscriptSegment>>
where
    F: FnMut(f32),
{
    let samples_16k = load_wav_as_16k_mono_f32(wav_path)?;
    if samples_16k.len() < WHISPER_SAMPLE_RATE / 4 {
        return Ok(Vec::new());
    }

    let chunks = extract_speech_chunks(&samples_16k);
    if chunks.is_empty() {
        return Ok(Vec::new());
    }

    let ctx = WhisperContext::new_with_params(
        model_path.to_string_lossy().as_ref(),
        WhisperContextParameters::default(),
    )
    .map_err(|e| AppError::Transcription(format!("Failed to load Whisper model: {e}")))?;

    let mut state = ctx
        .create_state()
        .map_err(|e| AppError::Transcription(format!("Failed to create Whisper state: {e}")))?;

    let n_threads = std::thread::available_parallelism()
        .map(|n| (n.get().saturating_sub(1)).clamp(1, 6) as i32)
        .unwrap_or(4);

    let mut segments = Vec::new();
    let total_chunks = chunks.len();

    for (idx, chunk) in chunks.into_iter().enumerate() {
        let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
        params.set_n_threads(n_threads);
        if !language.is_empty() && language != "auto" {
            params.set_language(Some(language));
        }
        params.set_translate(false);
        params.set_print_special(false);
        params.set_print_progress(false);
        params.set_print_realtime(false);
        params.set_print_timestamps(false);

        state
            .full(params, &chunk.samples)
            .map_err(|e| AppError::Transcription(format!("Whisper inference failed: {e}")))?;

        let n_seg = state
            .full_n_segments()
            .map_err(|e| AppError::Transcription(format!("Whisper segments error: {e}")))?;

        for s_idx in 0..n_seg {
            let raw_text = state
                .full_get_segment_text(s_idx)
                .map_err(|e| AppError::Transcription(e.to_string()))?;
            let clean = clean_whisper_text(&raw_text);
            if clean.is_empty() {
                continue;
            }
            let t0_cs = state.full_get_segment_t0(s_idx).unwrap_or(0).max(0) as u64;
            let t1_cs = state.full_get_segment_t1(s_idx).unwrap_or(0).max(0) as u64;

            segments.push(TranscriptSegment {
                speaker: speaker_label.to_string(),
                start_ms: chunk.start_ms + t0_cs * 10,
                end_ms: chunk.start_ms + t1_cs * 10,
                text: clean,
            });
        }

        on_progress((idx + 1) as f32 / total_chunks as f32);
    }

    Ok(segments)
}

fn load_wav_as_16k_mono_f32(wav_path: &Path) -> AppResult<Vec<f32>> {
    let mut reader = WavReader::open(wav_path)
        .map_err(|e| AppError::Transcription(format!("Failed to open WAV {}: {e}", wav_path.display())))?;
    let spec = reader.spec();
    let channels = spec.channels.max(1) as usize;

    let mono: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Int => {
            let max_val = (1i64 << (spec.bits_per_sample - 1)) as f32;
            let all: Vec<f32> = reader
                .samples::<i32>()
                .filter_map(Result::ok)
                .map(|s| s as f32 / max_val)
                .collect();
            if channels == 1 {
                all
            } else {
                all.chunks(channels)
                    .map(|c| c.iter().sum::<f32>() / c.len() as f32)
                    .collect()
            }
        }
        hound::SampleFormat::Float => {
            let all: Vec<f32> = reader.samples::<f32>().filter_map(Result::ok).collect();
            if channels == 1 {
                all
            } else {
                all.chunks(channels)
                    .map(|c| c.iter().sum::<f32>() / c.len() as f32)
                    .collect()
            }
        }
    };

    let src_rate = spec.sample_rate as usize;
    if src_rate == WHISPER_SAMPLE_RATE {
        return Ok(mono);
    }
    if src_rate == 48_000 {
        // Exact 3:1 anti-aliased average
        return Ok(mono
            .chunks_exact(3)
            .map(|c| (c[0] + c[1] + c[2]) / 3.0)
            .collect());
    }

    // Linear resampling fallback
    let ratio = src_rate as f64 / WHISPER_SAMPLE_RATE as f64;
    let out_len = ((mono.len() as f64) / ratio) as usize;
    let mut resampled = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let pos = i as f64 * ratio;
        let idx = pos.floor() as usize;
        let frac = (pos - idx as f64) as f32;
        let s0 = mono.get(idx).copied().unwrap_or(0.0);
        let s1 = mono.get(idx + 1).copied().unwrap_or(s0);
        resampled.push(s0 + (s1 - s0) * frac);
    }
    Ok(resampled)
}

struct SpeechChunk {
    start_ms: u64,
    samples: Vec<f32>,
}

/// Lightweight energy VAD that skips silence to make dual-track transcription
/// ~3-10x faster and eliminate Whisper silence hallucinations.
fn extract_speech_chunks(samples_16k: &[f32]) -> Vec<SpeechChunk> {
    let frame_len = 1600; // 100ms frames
    let silence_rms_thresh = 0.0045_f32;
    let pad_frames = 4; // 400ms padding
    let merge_gap_frames = 12; // merge pauses < 1.2s
    let max_chunk_frames = 280; // ~28 seconds per chunk

    let n_frames = (samples_16k.len() + frame_len - 1) / frame_len;
    if n_frames == 0 {
        return Vec::new();
    }

    let mut active = vec![false; n_frames];
    for (i, frame) in samples_16k.chunks(frame_len).enumerate() {
        let sum_sq: f32 = frame.iter().map(|&x| x * x).sum();
        let rms = (sum_sq / frame.len() as f32).sqrt();
        if rms >= silence_rms_thresh {
            active[i] = true;
        }
    }

    // Expand padding around active frames
    let mut padded = active.clone();
    for (i, &is_act) in active.iter().enumerate() {
        if is_act {
            let start = i.saturating_sub(pad_frames);
            let end = (i + pad_frames + 1).min(n_frames);
            for slot in &mut padded[start..end] {
                *slot = true;
            }
        }
    }

    // Collect contiguous ranges, merging short gaps and capping max chunk length
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    let mut cur_start: Option<usize> = None;

    for (i, &val) in padded.iter().enumerate() {
        match (cur_start, val) {
            (None, true) => cur_start = Some(i),
            (Some(s), false) => {
                ranges.push((s, i));
                cur_start = None;
            }
            _ => {}
        }
    }
    if let Some(s) = cur_start {
        ranges.push((s, n_frames));
    }

    if ranges.is_empty() {
        return Vec::new();
    }

    let mut merged: Vec<(usize, usize)> = Vec::new();
    for (s, e) in ranges {
        if let Some(last) = merged.last_mut() {
            if s.saturating_sub(last.1) <= merge_gap_frames && (e - last.0) <= max_chunk_frames {
                last.1 = e;
                continue;
            }
        }
        // Split overly long ranges cleanly into <= max_chunk_frames
        let mut cs = s;
        while cs < e {
            let ce = (cs + max_chunk_frames).min(e);
            merged.push((cs, ce));
            cs = ce;
        }
    }

    merged
        .into_iter()
        .filter_map(|(sf, ef)| {
            let start_sample = sf * frame_len;
            let end_sample = (ef * frame_len).min(samples_16k.len());
            if end_sample.saturating_sub(start_sample) < 4000 {
                return None;
            }
            Some(SpeechChunk {
                start_ms: (start_sample as u64 * 1000) / WHISPER_SAMPLE_RATE as u64,
                samples: samples_16k[start_sample..end_sample].to_vec(),
            })
        })
        .collect()
}

pub fn clean_whisper_text(raw: &str) -> String {
    let t = raw.trim();
    if t.is_empty() {
        return String::new();
    }
    let lower = t.to_ascii_lowercase();
    if lower == "[blank_audio]"
        || lower == "(silence)"
        || lower == "[silence]"
        || lower == "[music]"
        || lower == "(music)"
        || lower == "thank you."
        || lower == "thanks for watching."
    {
        return String::new();
    }
    t.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use hound::{SampleFormat, WavSpec, WavWriter};

    #[test]
    fn vad_skips_pure_silence_and_keeps_speech_timestamps() {
        // 2s silence + 1s tone (440Hz @ 0.25 amp) + 2s silence at 16kHz
        let mut samples = vec![0.0_f32; 16_000 * 5];
        for i in 0..16_000 {
            let t = i as f32 / 16_000.0;
            samples[16_000 * 2 + i] = 0.25 * (2.0 * std::f32::consts::PI * 440.0 * t).sin();
        }
        let chunks = extract_speech_chunks(&samples);
        assert_eq!(chunks.len(), 1);
        // Should start around 1.6s (2.0s - 400ms pad)
        assert!(chunks[0].start_ms >= 1500 && chunks[0].start_ms <= 2000);
        assert!(chunks[0].samples.len() >= 16_000);
    }

    #[test]
    fn resample_48k_wav_to_16k_mono() {
        let dir = std::env::temp_dir().join("iv_test_wav");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("test_48k.wav");

        let spec = WavSpec {
            channels: 1,
            sample_rate: 48_000,
            bits_per_sample: 16,
            sample_format: SampleFormat::Int,
        };
        {
            let mut w = WavWriter::create(&path, spec).unwrap();
            for _ in 0..48_000 {
                w.write_sample(16384i16).unwrap();
            }
            w.finalize().unwrap();
        }

        let res = load_wav_as_16k_mono_f32(&path).unwrap();
        assert_eq!(res.len(), 16_000);
        assert!((res[0] - 0.5).abs() < 0.01);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
