use chrono::Utc;
use serde::Serialize;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};
use tokio::sync::Mutex;

use crate::audio::{AudioLevels, DualAudioCapture};
use crate::config::AppSettings;
use crate::error::{AppError, AppResult};
use crate::screen::{mux_av_files, ScreenCaptureHandle};
use crate::storage::{
    create_session_dir, load_session_meta, save_session_meta, RecordingSessionMeta,
};
use crate::transcribe;
use crate::transcribe::live::LiveTranscriber;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum RecorderPhase {
    Idle,
    Starting,
    Recording,
    Finalizing,
    Transcribing,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecorderStatusPayload {
    pub phase: RecorderPhase,
    pub session_id: Option<String>,
    pub title: Option<String>,
    pub elapsed_secs: u64,
    pub mic_level: f32,
    pub system_level: f32,
    pub progress: f32,
    pub message: String,
}

impl Default for RecorderStatusPayload {
    fn default() -> Self {
        Self {
            phase: RecorderPhase::Idle,
            session_id: None,
            title: None,
            elapsed_secs: 0,
            mic_level: 0.0,
            system_level: 0.0,
            progress: 0.0,
            message: "Ready to record".to_string(),
        }
    }
}

struct ActiveRecording {
    session_id: String,
    title: String,
    session_folder: PathBuf,
    video_raw_path: PathBuf,
    mic_wav_path: Option<PathBuf>,
    system_wav_path: Option<PathBuf>,
    started_at: Instant,
    created_at_utc: chrono::DateTime<Utc>,
    audio: Option<DualAudioCapture>,
    screen: Option<ScreenCaptureHandle>,
    live_tx: Option<LiveTranscriber>,
    meter_stop: Arc<AtomicBool>,
}

pub struct RecorderManager {
    phase: Mutex<RecorderPhase>,
    active: Mutex<Option<ActiveRecording>>,
    status: Mutex<RecorderStatusPayload>,
    pub settings: Arc<Mutex<AppSettings>>,
}

impl RecorderManager {
    pub fn new() -> Self {
        Self {
            phase: Mutex::new(RecorderPhase::Idle),
            active: Mutex::new(None),
            status: Mutex::new(RecorderStatusPayload::default()),
            settings: Arc::new(Mutex::new(AppSettings::load())),
        }
    }

    pub async fn get_status(&self) -> RecorderStatusPayload {
        let mut s = self.status.lock().await.clone();
        if s.phase == RecorderPhase::Recording {
            if let Some(ref rec) = *self.active.lock().await {
                s.elapsed_secs = rec.started_at.elapsed().as_secs();
                if let Some(ref a) = rec.audio {
                    let (mic, sys) = a.levels.get();
                    s.mic_level = mic;
                    s.system_level = sys;
                }
            }
        }
        s
    }

    async fn emit_status(&self, app: &AppHandle, payload: RecorderStatusPayload) {
        *self.status.lock().await = payload.clone();
        let _ = app.emit("recorder-status", payload);
    }

    pub async fn start_recording(
        self: &Arc<Self>,
        app: AppHandle,
        title: Option<String>,
        screen_source_id: Option<String>,
    ) -> AppResult<String> {
        {
            let mut phase = self.phase.lock().await;
            if *phase != RecorderPhase::Idle {
                return Err(AppError::InvalidState(
                    "A recording or transcription is already in progress.".into(),
                ));
            }
            *phase = RecorderPhase::Starting;
        }

        let settings = self.settings.lock().await.clone();
        let (session_id, clean_title, session_folder) =
            match create_session_dir(&settings, title.as_deref()) {
                Ok(v) => v,
                Err(e) => {
                    *self.phase.lock().await = RecorderPhase::Idle;
                    return Err(e);
                }
            };

        self.emit_status(
            &app,
            RecorderStatusPayload {
                phase: RecorderPhase::Starting,
                session_id: Some(session_id.clone()),
                title: Some(clean_title.clone()),
                elapsed_secs: 0,
                mic_level: 0.0,
                system_level: 0.0,
                progress: 0.0,
                message: "Select screen/window to start recording...".to_string(),
            },
        )
        .await;

        let video_raw_path = session_folder.join("video_raw.mp4");
        let mic_wav_path = settings
            .record_mic
            .then(|| session_folder.join("mic.wav"));
        let system_wav_path = settings
            .record_system_audio
            .then(|| session_folder.join("system.wav"));

        // Start screen capture first (on Wayland this opens the OS picker dialog;
        // if user cancels, we haven't started audio files yet and clean up cleanly).
        let screen = match ScreenCaptureHandle::start(
            screen_source_id,
            video_raw_path.clone(),
            &settings,
        )
        .await
        {
            Ok(s) => s,
            Err(e) => {
                let _ = fs::remove_dir_all(&session_folder);
                *self.phase.lock().await = RecorderPhase::Idle;
                self.emit_status(&app, RecorderStatusPayload::default()).await;
                return Err(e);
            }
        };

        let audio = match DualAudioCapture::start(
            settings.mic_device_id.clone(),
            settings.system_device_id.clone(),
            mic_wav_path.clone(),
            system_wav_path.clone(),
        ) {
            Ok(a) => a,
            Err(e) => {
                let _ = screen.stop();
                let _ = fs::remove_dir_all(&session_folder);
                *self.phase.lock().await = RecorderPhase::Idle;
                self.emit_status(&app, RecorderStatusPayload::default()).await;
                return Err(e);
            }
        };

        let levels: AudioLevels = audio.levels.clone();
        let meter_stop = Arc::new(AtomicBool::new(false));
        let started_at = Instant::now();
        let created_at_utc = Utc::now();

        let live_tx = LiveTranscriber::try_start(
            app.clone(),
            session_folder.clone(),
            clean_title.clone(),
            mic_wav_path.clone(),
            system_wav_path.clone(),
            &settings,
        );

        let rec = ActiveRecording {
            session_id: session_id.clone(),
            title: clean_title.clone(),
            session_folder,
            video_raw_path,
            mic_wav_path,
            system_wav_path,
            started_at,
            created_at_utc,
            audio: Some(audio),
            screen: Some(screen),
            live_tx,
            meter_stop: meter_stop.clone(),
        };

        *self.active.lock().await = Some(rec);
        *self.phase.lock().await = RecorderPhase::Recording;

        let initial_payload = RecorderStatusPayload {
            phase: RecorderPhase::Recording,
            session_id: Some(session_id.clone()),
            title: Some(clean_title.clone()),
            elapsed_secs: 0,
            mic_level: 0.0,
            system_level: 0.0,
            progress: 0.0,
            message: "Recording interview...".to_string(),
        };
        self.emit_status(&app, initial_payload).await;

        // Spawn lightweight UI meter emitter (every 100ms)
        let manager_clone = Arc::clone(self);
        let app_clone = app.clone();
        let sid = session_id.clone();
        let stitle = clean_title.clone();
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_millis(100));
            while !meter_stop.load(Ordering::Relaxed) {
                ticker.tick().await;
                if meter_stop.load(Ordering::Relaxed) {
                    break;
                }
                let (mic, sys) = levels.get();
                let payload = RecorderStatusPayload {
                    phase: RecorderPhase::Recording,
                    session_id: Some(sid.clone()),
                    title: Some(stitle.clone()),
                    elapsed_secs: started_at.elapsed().as_secs(),
                    mic_level: mic,
                    system_level: sys,
                    progress: 0.0,
                    message: "Recording interview...".to_string(),
                };
                manager_clone.emit_status(&app_clone, payload).await;
            }
        });

        Ok(session_id)
    }

    pub async fn stop_recording(
        self: &Arc<Self>,
        app: AppHandle,
    ) -> AppResult<RecordingSessionMeta> {
        {
            let mut phase = self.phase.lock().await;
            if *phase != RecorderPhase::Recording {
                return Err(AppError::InvalidState(
                    "No active recording to stop.".into(),
                ));
            }
            *phase = RecorderPhase::Finalizing;
        }

        let mut active = self
            .active
            .lock()
            .await
            .take()
            .ok_or_else(|| AppError::InvalidState("Active recording state missing".into()))?;

        active.meter_stop.store(true, Ordering::SeqCst);
        let duration_secs = active.started_at.elapsed().as_secs();

        self.emit_status(
            &app,
            RecorderStatusPayload {
                phase: RecorderPhase::Finalizing,
                session_id: Some(active.session_id.clone()),
                title: Some(active.title.clone()),
                elapsed_secs: duration_secs,
                mic_level: 0.0,
                system_level: 0.0,
                progress: 0.25,
                message: "Finalizing video and audio tracks...".to_string(),
            },
        )
        .await;

        let audio = active.audio.take();
        let screen = active.screen.take();

        // Stop audio and screen in blocking pool so UI stays instant
        tokio::task::spawn_blocking(move || {
            if let Some(a) = audio {
                if let Err(e) = a.stop() {
                    tracing::warn!("Audio stop warning: {e}");
                }
            }
            if let Some(s) = screen {
                if let Err(e) = s.stop() {
                    tracing::warn!("Screen stop warning: {e}");
                }
            }
        })
        .await
        .map_err(|e| AppError::InvalidState(format!("Stop join error: {e}")))?;

        let settings = self.settings.lock().await.clone();
        let final_mp4 = if settings.mux_audio_into_video {
            active.session_folder.join("recording.mp4")
        } else {
            active.session_folder.join("video.mp4")
        };
        let raw_video = active.video_raw_path.clone();
        let mic_wav = active.mic_wav_path.clone();
        let sys_wav = active.system_wav_path.clone();
        let mp4_out = final_mp4.clone();

        if raw_video.exists() {
            if settings.mux_audio_into_video {
                tokio::task::spawn_blocking(move || {
                    mux_av_files(
                        &raw_video,
                        mic_wav.as_ref(),
                        sys_wav.as_ref(),
                        &mp4_out,
                    )
                })
                .await
                .map_err(|e| AppError::Screen(format!("Mux task panic: {e}")))??;

                if active.video_raw_path.exists() && final_mp4.exists() {
                    let _ = fs::remove_file(&active.video_raw_path);
                }
            } else {
                fs::rename(&raw_video, &final_mp4)?;
            }
        }

        let file_size_bytes = fs::metadata(&final_mp4).map(|m| m.len()).unwrap_or(0);
        let has_mic = active
            .mic_wav_path
            .as_ref()
            .map(|p| p.exists())
            .unwrap_or(false);
        let has_sys = active
            .system_wav_path
            .as_ref()
            .map(|p| p.exists())
            .unwrap_or(false);

        let mut meta = RecordingSessionMeta {
            id: active.session_id.clone(),
            title: active.title.clone(),
            created_at: active.created_at_utc,
            duration_secs,
            folder_path: active.session_folder.to_string_lossy().into_owned(),
            video_path: final_mp4
                .exists()
                .then(|| final_mp4.to_string_lossy().into_owned()),
            transcript_txt_path: None,
            transcript_md_path: None,
            transcript_srt_path: None,
            has_mic_audio: has_mic,
            has_system_audio: has_sys,
            transcription_status: if active.live_tx.is_some() || settings.auto_transcribe {
                "pending".to_string()
            } else {
                "skipped".to_string()
            },
            file_size_bytes,
            segments_count: 0,
        };
        save_session_meta(&active.session_folder, &meta)?;

        if let Some(live_tx) = active.live_tx.take() {
            *self.phase.lock().await = RecorderPhase::Transcribing;
            self.emit_status(
                &app,
                RecorderStatusPayload {
                    phase: RecorderPhase::Transcribing,
                    session_id: Some(active.session_id.clone()),
                    title: Some(active.title.clone()),
                    elapsed_secs: duration_secs,
                    mic_level: 0.0,
                    system_level: 0.0,
                    progress: 0.8,
                    message: "Flushing final live transcript lines...".to_string(),
                },
            )
            .await;

            let folder_c = active.session_folder.clone();
            let title_c = active.title.clone();
            let live_res = tokio::task::spawn_blocking(move || {
                live_tx.stop_and_finalize(&folder_c, &title_c)
            })
            .await
            .map_err(|e| AppError::Transcription(e.to_string()))?;

            if let Ok(segs) = live_res {
                meta.transcript_txt_path = Some(
                    active.session_folder.join("transcript.txt").to_string_lossy().into_owned(),
                );
                meta.transcript_md_path = Some(
                    active.session_folder.join("transcript.md").to_string_lossy().into_owned(),
                );
                meta.transcript_srt_path = Some(
                    active.session_folder.join("transcript.srt").to_string_lossy().into_owned(),
                );
                meta.transcription_status = "completed".to_string();
                meta.segments_count = segs.len();
                let _ = save_session_meta(&active.session_folder, &meta);
            }
        } else if settings.auto_transcribe && (has_mic || has_sys) {
            *self.phase.lock().await = RecorderPhase::Transcribing;
            self.emit_status(
                &app,
                RecorderStatusPayload {
                    phase: RecorderPhase::Transcribing,
                    session_id: Some(active.session_id.clone()),
                    title: Some(active.title.clone()),
                    elapsed_secs: duration_secs,
                    mic_level: 0.0,
                    system_level: 0.0,
                    progress: 0.05,
                    message: "Starting AI transcription...".to_string(),
                },
            )
            .await;

            let app_tx = app.clone();
            let sid = active.session_id.clone();
            let stitle = active.title.clone();
            let res = transcribe::transcribe_session(
                &active.session_folder,
                &active.title,
                &settings,
                |progress, msg| {
                    let _ = app_tx.emit(
                        "recorder-status",
                        RecorderStatusPayload {
                            phase: RecorderPhase::Transcribing,
                            session_id: Some(sid.clone()),
                            title: Some(stitle.clone()),
                            elapsed_secs: duration_secs,
                            mic_level: 0.0,
                            system_level: 0.0,
                            progress,
                            message: msg,
                        },
                    );
                },
            )
            .await;

            match res {
                Ok(_) => {
                    if let Some(updated) = load_session_meta(&active.session_folder) {
                        meta = updated;
                    }
                }
                Err(e) => {
                    meta.transcription_status = format!("failed: {e}");
                    let _ = save_session_meta(&active.session_folder, &meta);
                    tracing::warn!("Auto-transcription failed: {e}");
                }
            }
        }

        *self.phase.lock().await = RecorderPhase::Idle;
        self.emit_status(&app, RecorderStatusPayload::default()).await;
        let _ = app.emit("session-completed", meta.clone());

        Ok(meta)
    }
}
