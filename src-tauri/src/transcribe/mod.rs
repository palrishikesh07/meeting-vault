use serde::Serialize;
use std::fs;
use std::path::Path;

use crate::config::{AppSettings, TranscriptionProvider};
use crate::error::AppResult;
use crate::storage::{
    load_session_meta, save_session_meta, save_transcript_segments, TranscriptSegment,
};

pub mod cloud_whisper;
pub mod live;
pub mod local_whisper;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptionResult {
    pub segments: Vec<TranscriptSegment>,
    pub txt_path: String,
    pub md_path: String,
    pub srt_path: String,
}

pub async fn transcribe_session<F>(
    session_folder: &Path,
    title: &str,
    settings: &AppSettings,
    mut on_progress: F,
) -> AppResult<TranscriptionResult>
where
    F: FnMut(f32, String) + Send,
{
    let mic_wav = session_folder.join("mic.wav");
    let sys_wav = session_folder.join("system.wav");

    let has_mic = mic_wav.exists() && fs::metadata(&mic_wav).map(|m| m.len() > 1024).unwrap_or(false);
    let has_sys = sys_wav.exists() && fs::metadata(&sys_wav).map(|m| m.len() > 1024).unwrap_or(false);

    let mut all_segments: Vec<TranscriptSegment> = Vec::new();
    let other_label = settings.other_speaker_label().to_string();
    let my_label = settings.my_speaker_label().to_string();

    match settings.transcription_provider {
        TranscriptionProvider::Local => {
            let model_path = local_whisper::resolve_model_path(&settings.whisper_model)?;

            if has_sys {
                on_progress(0.1, format!("Transcribing {other_label} audio..."));
                let segs = local_whisper::transcribe_wav_file(
                    &sys_wav,
                    &other_label,
                    &model_path,
                    &settings.language,
                    |p| on_progress(0.1 + p * 0.4, format!("Transcribing {other_label} audio...")),
                )?;
                all_segments.extend(segs);
            }

            if has_mic {
                on_progress(0.5, format!("Transcribing {my_label} audio..."));
                let segs = local_whisper::transcribe_wav_file(
                    &mic_wav,
                    &my_label,
                    &model_path,
                    &settings.language,
                    |p| on_progress(0.5 + p * 0.45, format!("Transcribing {my_label} audio...")),
                )?;
                all_segments.extend(segs);
            }
        }
        TranscriptionProvider::OpenAi | TranscriptionProvider::Groq => {
            if has_sys {
                on_progress(0.15, format!("Uploading {other_label} audio to Whisper API..."));
                let segs = cloud_whisper::transcribe_via_api(
                    &sys_wav,
                    &other_label,
                    settings,
                )
                .await?;
                all_segments.extend(segs);
            }
            if has_mic {
                on_progress(0.55, format!("Uploading {my_label} audio to Whisper API..."));
                let segs = cloud_whisper::transcribe_via_api(
                    &mic_wav,
                    &my_label,
                    settings,
                )
                .await?;
                all_segments.extend(segs);
            }
        }
    }

    on_progress(0.96, "Generating transcript files...".to_string());

    // Sort chronologically across both speakers
    all_segments.sort_by(|a, b| a.start_ms.cmp(&b.start_ms).then(a.end_ms.cmp(&b.end_ms)));

    let txt_path = session_folder.join("transcript.txt");
    let md_path = session_folder.join("transcript.md");
    let srt_path = session_folder.join("transcript.srt");

    write_txt_transcript(&txt_path, title, &all_segments)?;
    write_md_transcript(&md_path, title, &all_segments)?;
    write_srt_transcript(&srt_path, &all_segments)?;
    save_transcript_segments(session_folder, &all_segments)?;

    if let Some(mut meta) = load_session_meta(session_folder) {
        meta.transcript_txt_path = Some(txt_path.to_string_lossy().into_owned());
        meta.transcript_md_path = Some(md_path.to_string_lossy().into_owned());
        meta.transcript_srt_path = Some(srt_path.to_string_lossy().into_owned());
        meta.transcription_status = "completed".to_string();
        meta.segments_count = all_segments.len();
        save_session_meta(session_folder, &meta)?;
    }

    on_progress(1.0, "Transcript ready".to_string());

    Ok(TranscriptionResult {
        segments: all_segments,
        txt_path: txt_path.to_string_lossy().into_owned(),
        md_path: md_path.to_string_lossy().into_owned(),
        srt_path: srt_path.to_string_lossy().into_owned(),
    })
}

pub fn format_ts_mmss(ms: u64) -> String {
    let total_secs = ms / 1000;
    let hours = total_secs / 3600;
    let mins = (total_secs % 3600) / 60;
    let secs = total_secs % 60;
    if hours > 0 {
        format!("{hours:02}:{mins:02}:{secs:02}")
    } else {
        format!("{mins:02}:{secs:02}")
    }
}

fn format_srt_ts(ms: u64) -> String {
    let hours = ms / 3_600_000;
    let mins = (ms % 3_600_000) / 60_000;
    let secs = (ms % 60_000) / 1000;
    let millis = ms % 1000;
    format!("{hours:02}:{mins:02}:{secs:02},{millis:03}")
}

pub fn write_txt_transcript(path: &Path, title: &str, segments: &[TranscriptSegment]) -> AppResult<()> {
    let mut out = String::new();
    out.push_str(&format!("Interview Transcript: {title}\n"));
    out.push_str(&format!(
        "Generated: {}\n",
        chrono::Local::now().format("%Y-%m-%d %H:%M:%S")
    ));
    out.push_str("============================================================\n\n");

    if segments.is_empty() {
        out.push_str("(No speech detected in the recording.)\n");
    } else {
        for seg in segments {
            out.push_str(&format!(
                "[{}] {}: {}\n",
                format_ts_mmss(seg.start_ms),
                seg.speaker,
                seg.text
            ));
        }
    }

    fs::write(path, out)?;
    Ok(())
}

pub fn write_md_transcript(path: &Path, title: &str, segments: &[TranscriptSegment]) -> AppResult<()> {
    let mut out = String::new();
    out.push_str(&format!("# {title}\n\n"));
    out.push_str(&format!(
        "- **Recorded:** {}\n",
        chrono::Local::now().format("%Y-%m-%d %H:%M")
    ));
    out.push_str(&format!("- **Utterances:** {}\n\n", segments.len()));
    out.push_str("## Conversation Transcript\n\n");

    if segments.is_empty() {
        out.push_str("_No speech detected in the recording._\n");
    } else {
        for seg in segments {
            let badge = format!("**{}**", seg.speaker);
            out.push_str(&format!(
                "- `{}` {} — {}\n",
                format_ts_mmss(seg.start_ms),
                badge,
                seg.text
            ));
        }
    }

    fs::write(path, out)?;
    Ok(())
}

pub fn write_srt_transcript(path: &Path, segments: &[TranscriptSegment]) -> AppResult<()> {
    let mut out = String::new();
    for (idx, seg) in segments.iter().enumerate() {
        let end = seg.end_ms.max(seg.start_ms + 500);
        out.push_str(&format!(
            "{}\n{} --> {}\n[{}] {}\n\n",
            idx + 1,
            format_srt_ts(seg.start_ms),
            format_srt_ts(end),
            seg.speaker,
            seg.text
        ));
    }
    fs::write(path, out)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_timestamps_cleanly() {
        assert_eq!(format_ts_mmss(0), "00:00");
        assert_eq!(format_ts_mmss(65_000), "01:05");
        assert_eq!(format_ts_mmss(3_661_000), "01:01:01");
        assert_eq!(format_srt_ts(65_432), "00:01:05,432");
    }

    #[test]
    fn writes_speaker_attributed_transcripts() {
        let dir = std::env::temp_dir().join("iv_test_tx");
        let _ = std::fs::create_dir_all(&dir);
        let segs = vec![
            TranscriptSegment {
                speaker: "Other".into(),
                start_ms: 1000,
                end_ms: 4000,
                text: "Tell me about ownership in Rust.".into(),
            },
            TranscriptSegment {
                speaker: "You".into(),
                start_ms: 5000,
                end_ms: 9500,
                text: "Each value has a single owner at a time.".into(),
            },
        ];

        let txt = dir.join("t.txt");
        let md = dir.join("t.md");
        let srt = dir.join("t.srt");
        write_txt_transcript(&txt, "Rust Round 1", &segs).unwrap();
        write_md_transcript(&md, "Rust Round 1", &segs).unwrap();
        write_srt_transcript(&srt, &segs).unwrap();

        let txt_body = fs::read_to_string(&txt).unwrap();
        assert!(txt_body.contains("[00:01] Other: Tell me about ownership in Rust."));
        assert!(txt_body.contains("[00:05] You: Each value has a single owner at a time."));

        let md_body = fs::read_to_string(&md).unwrap();
        assert!(md_body.contains("**Other**"));
        assert!(md_body.contains("**You**"));

        let srt_body = fs::read_to_string(&srt).unwrap();
        assert!(srt_body.contains("00:00:01,000 --> 00:00:04,000"));
        let _ = fs::remove_dir_all(&dir);
    }
}
