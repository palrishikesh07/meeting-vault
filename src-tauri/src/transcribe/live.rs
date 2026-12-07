use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;
use tauri::{AppHandle, Emitter};
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters, WhisperState};

use crate::audio::CAPTURE_SAMPLE_RATE;
use crate::config::AppSettings;
use crate::error::AppResult;
use crate::storage::{save_transcript_segments, TranscriptSegment};
use crate::transcribe::local_whisper::{clean_whisper_text, resolve_model_path};
use crate::transcribe::{format_ts_mmss, write_md_transcript, write_srt_transcript, write_txt_transcript};

const WAV_HEADER_BYTES: u64 = 44;
const MIN_CHUNK_SAMPLES_48K: usize = CAPTURE_SAMPLE_RATE as usize * 6; // 6s chunks
const MAX_CHUNK_SAMPLES_48K: usize = CAPTURE_SAMPLE_RATE as usize * 12; // 12s max
const SILENCE_RMS_THRESHOLD: f32 = 0.0045;

pub struct LiveTranscriber {
    stop_flag: Arc<AtomicBool>,
    handle: Option<JoinHandle<Vec<TranscriptSegment>>>,
}

impl LiveTranscriber {
    pub fn try_start(
        app: AppHandle,
        session_folder: PathBuf,
        title: String,
        mic_wav: Option<PathBuf>,
        system_wav: Option<PathBuf>,
        settings: &AppSettings,
    ) -> Option<Self> {
        if !settings.live_transcribe {
            return None;
        }
        let model_path = resolve_model_path(&settings.whisper_model).ok()?;
        let language = settings.language.clone();
        let my_label = settings.my_speaker_label().to_string();
        let other_label = settings.other_speaker_label().to_string();
        let append_path = settings
            .append_transcript_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);

        let stop_flag = Arc::new(AtomicBool::new(false));
        let flag_clone = stop_flag.clone();

        let txt_path = session_folder.join("transcript.txt");
        let md_path = session_folder.join("transcript.md");

        // Initialize session transcript headers
        let _ = write_txt_header(&txt_path, &title);
        let _ = write_md_header(&md_path, &title);
        if let Some(ref extra) = append_path {
            let _ = append_session_banner(extra, &title);
        }

        let handle = thread::spawn(move || {
            run_live_loop(
                app,
                flag_clone,
                model_path,
                language,
                session_folder,
                title,
                my_label,
                other_label,
                mic_wav,
                system_wav,
                txt_path,
                md_path,
                append_path,
            )
        });

        Some(Self {
            stop_flag,
            handle: Some(handle),
        })
    }

    pub fn stop_and_finalize(
        mut self,
        session_folder: &Path,
        title: &str,
    ) -> AppResult<Vec<TranscriptSegment>> {
        self.stop_flag.store(true, Ordering::SeqCst);
        let mut segments = if let Some(h) = self.handle.take() {
            h.join().unwrap_or_default()
        } else {
            Vec::new()
        };

        segments.sort_by(|a, b| a.start_ms.cmp(&b.start_ms).then(a.end_ms.cmp(&b.end_ms)));

        let txt_path = session_folder.join("transcript.txt");
        let md_path = session_folder.join("transcript.md");
        let srt_path = session_folder.join("transcript.srt");

        write_txt_transcript(&txt_path, title, &segments)?;
        write_md_transcript(&md_path, title, &segments)?;
        write_srt_transcript(&srt_path, &segments)?;
        save_transcript_segments(session_folder, &segments)?;

        Ok(segments)
    }
}

#[allow(clippy::too_many_arguments)]
fn run_live_loop(
    app: AppHandle,
    stop_flag: Arc<AtomicBool>,
    model_path: PathBuf,
    language: String,
    _session_folder: PathBuf,
    _title: String,
    my_label: String,
    other_label: String,
    mic_wav: Option<PathBuf>,
    system_wav: Option<PathBuf>,
    txt_path: PathBuf,
    md_path: PathBuf,
    append_path: Option<PathBuf>,
) -> Vec<TranscriptSegment> {
    let Ok(ctx) = WhisperContext::new_with_params(
        model_path.to_string_lossy().as_ref(),
        WhisperContextParameters::default(),
    ) else {
        tracing::warn!("LiveTranscriber failed to load Whisper model");
        return Vec::new();
    };
    let Ok(mut state) = ctx.create_state() else {
        return Vec::new();
    };

    let n_threads = std::thread::available_parallelism()
        .map(|n| (n.get() / 4).clamp(1, 2) as i32)
        .unwrap_or(2);

    let mut sys_samples_read: u64 = 0;
    let mut mic_samples_read: u64 = 0;
    let mut all_segments: Vec<TranscriptSegment> = Vec::new();

    loop {
        let stopping = stop_flag.load(Ordering::Relaxed);
        if !stopping {
            thread::sleep(Duration::from_millis(1500));
        }

        let mut newly_emitted: Vec<TranscriptSegment> = Vec::new();

        if let Some(ref sys_path) = system_wav {
            if let Some((samples, next_pos)) =
                read_new_wav_samples_48k(sys_path, sys_samples_read, stopping)
            {
                sys_samples_read = next_pos;
                let offset_ms = (next_pos.saturating_sub(samples.len() as u64) * 1000)
                    / CAPTURE_SAMPLE_RATE as u64;
                let segs = transcribe_live_chunk(
                    &mut state,
                    &samples,
                    &other_label,
                    offset_ms,
                    &language,
                    n_threads,
                );
                newly_emitted.extend(segs);
            }
        }

        if let Some(ref mic_path) = mic_wav {
            if let Some((samples, next_pos)) =
                read_new_wav_samples_48k(mic_path, mic_samples_read, stopping)
            {
                mic_samples_read = next_pos;
                let offset_ms = (next_pos.saturating_sub(samples.len() as u64) * 1000)
                    / CAPTURE_SAMPLE_RATE as u64;
                let segs = transcribe_live_chunk(
                    &mut state,
                    &samples,
                    &my_label,
                    offset_ms,
                    &language,
                    n_threads,
                );
                newly_emitted.extend(segs);
            }
        }

        if !newly_emitted.is_empty() {
            newly_emitted.sort_by_key(|s| s.start_ms);
            for seg in &newly_emitted {
                let _ = append_segment_line(&txt_path, &md_path, append_path.as_deref(), seg);
                let _ = app.emit("live-transcript-segment", seg.clone());
            }
            all_segments.extend(newly_emitted);
        }

        if stopping {
            break;
        }
    }

    all_segments
}

fn read_new_wav_samples_48k(
    path: &Path,
    samples_already_read: u64,
    flush: bool,
) -> Option<(Vec<i16>, u64)> {
    let mut file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    if len <= WAV_HEADER_BYTES {
        return None;
    }

    let available_bytes = len - WAV_HEADER_BYTES;
    let available_samples = available_bytes / 2;
    if available_samples <= samples_already_read {
        return None;
    }

    let pending = (available_samples - samples_already_read) as usize;
    if !flush && pending < MIN_CHUNK_SAMPLES_48K {
        return None;
    }

    // Cap single live chunk so inference completes quickly; on flush process all remaining
    let to_read_samples = if flush {
        pending
    } else {
        pending.min(MAX_CHUNK_SAMPLES_48K)
    };

    if to_read_samples < CAPTURE_SAMPLE_RATE as usize / 2 && !flush {
        return None;
    }

    let byte_offset = WAV_HEADER_BYTES + samples_already_read * 2;
    file.seek(SeekFrom::Start(byte_offset)).ok()?;
    let mut raw = vec![0u8; to_read_samples * 2];
    file.read_exact(&mut raw).ok()?;

    let samples: Vec<i16> = raw
        .chunks_exact(2)
        .map(|b| i16::from_le_bytes([b[0], b[1]]))
        .collect();

    Some((samples, samples_already_read + to_read_samples as u64))
}

fn transcribe_live_chunk(
    state: &mut WhisperState,
    samples_48k: &[i16],
    speaker: &str,
    offset_ms: u64,
    language: &str,
    n_threads: i32,
) -> Vec<TranscriptSegment> {
    if samples_48k.len() < CAPTURE_SAMPLE_RATE as usize / 3 {
        return Vec::new();
    }

    let audio_16k: Vec<f32> = samples_48k
        .chunks_exact(3)
        .map(|c| (c[0] as f32 + c[1] as f32 + c[2] as f32) / (3.0 * 32768.0))
        .collect();

    // Quick energy check to skip silent chunks with 0% Whisper CPU
    let peak_rms = audio_16k
        .chunks(1600)
        .map(|w| {
            let sq: f32 = w.iter().map(|&x| x * x).sum();
            (sq / w.len() as f32).sqrt()
        })
        .fold(0.0_f32, f32::max);

    if peak_rms < SILENCE_RMS_THRESHOLD {
        return Vec::new();
    }

    let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
    params.set_n_threads(n_threads);
    params.set_no_context(true);
    if !language.is_empty() && language != "auto" {
        params.set_language(Some(language));
    }
    params.set_translate(false);
    params.set_print_special(false);
    params.set_print_progress(false);
    params.set_print_realtime(false);
    params.set_print_timestamps(false);

    if state.full(params, &audio_16k).is_err() {
        return Vec::new();
    }

    let n_seg = state.full_n_segments().unwrap_or(0);
    let mut out = Vec::new();
    for i in 0..n_seg {
        if let Ok(raw) = state.full_get_segment_text(i) {
            let clean = clean_whisper_text(&raw);
            if clean.is_empty() {
                continue;
            }
            let t0 = state.full_get_segment_t0(i).unwrap_or(0).max(0) as u64 * 10;
            let t1 = state.full_get_segment_t1(i).unwrap_or(0).max(0) as u64 * 10;
            out.push(TranscriptSegment {
                speaker: speaker.to_string(),
                start_ms: offset_ms + t0,
                end_ms: offset_ms + t1,
                text: clean,
            });
        }
    }
    out
}

fn write_txt_header(path: &Path, title: &str) -> std::io::Result<()> {
    let mut f = File::create(path)?;
    writeln!(f, "Interview Transcript (Live): {title}")?;
    writeln!(f, "Started: {}", chrono::Local::now().format("%Y-%m-%d %H:%M:%S"))?;
    writeln!(f, "============================================================\n")?;
    Ok(())
}

fn write_md_header(path: &Path, title: &str) -> std::io::Result<()> {
    let mut f = File::create(path)?;
    writeln!(f, "# {title}\n")?;
    writeln!(f, "- **Started:** {}", chrono::Local::now().format("%Y-%m-%d %H:%M"))?;
    writeln!(f, "\n## Live Conversation Transcript\n")?;
    Ok(())
}

fn append_session_banner(path: &Path, title: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut f = OpenOptions::new().create(true).append(true).open(path)?;
    writeln!(
        f,
        "\n--- Session: {title} ({}) ---",
        chrono::Local::now().format("%Y-%m-%d %H:%M:%S")
    )?;
    Ok(())
}

fn append_segment_line(
    txt_path: &Path,
    md_path: &Path,
    extra_append_path: Option<&Path>,
    seg: &TranscriptSegment,
) -> std::io::Result<()> {
    let ts = format_ts_mmss(seg.start_ms);
    let line = format!("[{ts}] {}: {}", seg.speaker, seg.text);

    {
        let mut f = OpenOptions::new().create(true).append(true).open(txt_path)?;
        writeln!(f, "{line}")?;
    }

    {
        let badge = format!("**{}**", seg.speaker);
        let mut f = OpenOptions::new().create(true).append(true).open(md_path)?;
        writeln!(f, "- `{ts}` {badge} — {}", seg.text)?;
    }

    if let Some(extra) = extra_append_path {
        let mut f = OpenOptions::new().create(true).append(true).open(extra)?;
        writeln!(f, "{line}")?;
    }

    Ok(())
}
