use serde::Serialize;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Emitter, Manager, State};

mod audio;
mod config;
mod error;
mod media_server;
mod recorder;
mod screen;
mod storage;
mod transcribe;

use audio::AudioDeviceList;
use config::AppSettings;
use error::{AppError, AppResult};
use media_server::MediaServerInfo;
use recorder::{RecorderManager, RecorderPhase, RecorderStatusPayload};
use screen::ScreenSourceInfo;
use storage::{RecordingSessionMeta, TranscriptSegment};
use transcribe::local_whisper::WhisperModelInfo;
use transcribe::TranscriptionResult;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosticsInfo {
    pub os: String,
    pub display_server: String,
    pub has_ffmpeg: bool,
    pub has_gstreamer_pipewire: bool,
    pub has_parec: bool,
    pub has_vaapi_hw_accel: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ModelDownloadProgress {
    model_id: String,
    progress: f32,
    downloaded_bytes: u64,
    total_bytes: u64,
}

#[tauri::command]
async fn get_settings(mgr: State<'_, Arc<RecorderManager>>) -> AppResult<AppSettings> {
    Ok(mgr.settings.lock().await.clone())
}

#[tauri::command]
async fn save_settings(
    mgr: State<'_, Arc<RecorderManager>>,
    settings: AppSettings,
) -> AppResult<()> {
    settings.save()?;
    *mgr.settings.lock().await = settings;
    Ok(())
}

#[tauri::command]
async fn get_system_diagnostics() -> AppResult<DiagnosticsInfo> {
    let os = std::env::consts::OS.to_string();
    let display_server = if cfg!(target_os = "linux") {
        std::env::var("XDG_SESSION_TYPE").unwrap_or_else(|_| "unknown".to_string())
    } else {
        os.clone()
    };

    let has_ffmpeg = Command::new("ffmpeg")
        .arg("-version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);

    let has_gstreamer_pipewire = if cfg!(target_os = "linux") {
        Command::new("gst-inspect-1.0")
            .arg("pipewiresrc")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    } else {
        false
    };

    let has_parec = if cfg!(target_os = "linux") {
        Command::new("parec")
            .arg("--version")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    } else {
        false
    };

    #[cfg(target_os = "linux")]
    let has_vaapi_hw_accel = screen::probe_vaapi_available();
    #[cfg(not(target_os = "linux"))]
    let has_vaapi_hw_accel = false;

    Ok(DiagnosticsInfo {
        os,
        display_server,
        has_ffmpeg,
        has_gstreamer_pipewire,
        has_parec,
        has_vaapi_hw_accel,
    })
}

#[tauri::command]
async fn list_audio_devices() -> AppResult<AudioDeviceList> {
    tokio::task::spawn_blocking(audio::list_audio_devices)
        .await
        .map_err(|e| AppError::Audio(e.to_string()))?
}

#[tauri::command]
async fn list_screen_sources() -> AppResult<Vec<ScreenSourceInfo>> {
    tokio::task::spawn_blocking(screen::list_screen_sources)
        .await
        .map_err(|e| AppError::Screen(e.to_string()))?
}

#[tauri::command]
async fn list_whisper_models() -> AppResult<Vec<WhisperModelInfo>> {
    Ok(transcribe::local_whisper::available_models())
}

#[tauri::command]
async fn download_whisper_model(app: AppHandle, model_id: String) -> AppResult<()> {
    let mid = model_id.clone();
    transcribe::local_whisper::download_model(&model_id, move |progress, downloaded_bytes, total_bytes| {
        let _ = app.emit(
            "model-download-progress",
            ModelDownloadProgress {
                model_id: mid.clone(),
                progress,
                downloaded_bytes,
                total_bytes,
            },
        );
    })
    .await?;
    Ok(())
}

#[tauri::command]
async fn get_recorder_status(
    mgr: State<'_, Arc<RecorderManager>>,
) -> AppResult<RecorderStatusPayload> {
    Ok(mgr.get_status().await)
}

#[tauri::command]
async fn start_recording(
    app: AppHandle,
    mgr: State<'_, Arc<RecorderManager>>,
    title: Option<String>,
    screen_source_id: Option<String>,
) -> AppResult<String> {
    mgr.start_recording(app, title, screen_source_id).await
}

#[tauri::command]
async fn stop_recording(
    app: AppHandle,
    mgr: State<'_, Arc<RecorderManager>>,
) -> AppResult<RecordingSessionMeta> {
    mgr.stop_recording(app).await
}

#[tauri::command]
async fn list_sessions(
    mgr: State<'_, Arc<RecorderManager>>,
) -> AppResult<Vec<RecordingSessionMeta>> {
    let settings = mgr.settings.lock().await.clone();
    storage::list_sessions(&settings)
}

#[tauri::command]
async fn get_session_transcript(
    mgr: State<'_, Arc<RecorderManager>>,
    session_id: String,
) -> AppResult<Vec<TranscriptSegment>> {
    let settings = mgr.settings.lock().await.clone();
    let folder = PathBuf::from(&settings.output_dir).join(&session_id);
    storage::read_transcript_segments(&folder)
}

#[tauri::command]
async fn retranscribe_session(
    app: AppHandle,
    mgr: State<'_, Arc<RecorderManager>>,
    session_id: String,
) -> AppResult<TranscriptionResult> {
    let settings = mgr.settings.lock().await.clone();
    let folder = PathBuf::from(&settings.output_dir).join(&session_id);
    let meta = storage::load_session_meta(&folder)
        .ok_or_else(|| AppError::InvalidState("Recording session not found".into()))?;

    let sid = session_id.clone();
    let stitle = meta.title.clone();
    let app_tx = app.clone();
    let res = transcribe::transcribe_session(&folder, &meta.title, &settings, |progress, msg| {
        let _ = app_tx.emit(
            "recorder-status",
            RecorderStatusPayload {
                phase: RecorderPhase::Transcribing,
                session_id: Some(sid.clone()),
                title: Some(stitle.clone()),
                elapsed_secs: meta.duration_secs,
                mic_level: 0.0,
                system_level: 0.0,
                progress,
                message: msg,
            },
        );
    })
    .await?;

    let _ = app.emit("recorder-status", RecorderStatusPayload::default());
    if let Some(updated) = storage::load_session_meta(&folder) {
        let _ = app.emit("session-completed", updated);
    }

    Ok(res)
}

#[tauri::command]
async fn open_path(path: String) -> AppResult<()> {
    storage::open_path_in_os(&path)
}

#[tauri::command]
async fn get_video_url(
    media: State<'_, MediaServerInfo>,
    session_id: String,
) -> AppResult<String> {
    let encoded: String = session_id
        .bytes()
        .flat_map(|b| {
            if b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.' {
                vec![b as char]
            } else {
                format!("%{b:02X}").chars().collect()
            }
        })
        .collect();
    Ok(format!(
        "http://127.0.0.1:{}/video/{}?token={}",
        media.port, encoded, media.token
    ))
}

#[tauri::command]
async fn delete_session(
    mgr: State<'_, Arc<RecorderManager>>,
    session_id: String,
) -> AppResult<()> {
    let settings = mgr.settings.lock().await.clone();
    storage::delete_session(&settings, &session_id)
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "meeting_vault=info".into()),
        )
        .init();

    let manager = Arc::new(RecorderManager::new());
    let media_settings = Arc::clone(&manager.settings);
    let media_info = tauri::async_runtime::block_on(media_server::start_media_server(media_settings))
        .expect("failed to start local media server");

    tauri::Builder::default()
        .manage(manager)
        .manage(media_info)
        .setup(|app| {
            let show_i = MenuItem::with_id(app, "show", "Open MeetingVault", true, None::<&str>)?;
            let quit_i = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&show_i, &quit_i])?;

            let mut tray_builder = TrayIconBuilder::new()
                .menu(&menu)
                .tooltip("MeetingVault — Screen & Transcript Recorder")
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "show" => {
                        if let Some(win) = app.get_webview_window("main") {
                            let _ = win.show();
                            let _ = win.set_focus();
                        }
                    }
                    "quit" => {
                        app.exit(0);
                    }
                    _ => {}
                });

            if let Some(icon) = app.default_window_icon().cloned() {
                tray_builder = tray_builder.icon(icon.clone());
                if let Some(win) = app.get_webview_window("main") {
                    let _ = win.set_icon(icon);
                }
            }
            let _ = tray_builder.build(app)?;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_settings,
            save_settings,
            get_system_diagnostics,
            list_audio_devices,
            list_screen_sources,
            list_whisper_models,
            download_whisper_model,
            get_recorder_status,
            start_recording,
            stop_recording,
            list_sessions,
            get_session_transcript,
            retranscribe_session,
            get_video_url,
            open_path,
            delete_session,
        ])
        .run(tauri::generate_context!())
        .expect("error while running MeetingVault");
}
