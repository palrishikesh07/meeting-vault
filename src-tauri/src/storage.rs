use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::config::AppSettings;
use crate::error::{AppError, AppResult};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptSegment {
    pub speaker: String,
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordingSessionMeta {
    pub id: String,
    pub title: String,
    pub created_at: DateTime<Utc>,
    pub duration_secs: u64,
    pub folder_path: String,
    pub video_path: Option<String>,
    pub transcript_txt_path: Option<String>,
    pub transcript_md_path: Option<String>,
    pub transcript_srt_path: Option<String>,
    pub has_mic_audio: bool,
    pub has_system_audio: bool,
    pub transcription_status: String,
    pub file_size_bytes: u64,
    pub segments_count: usize,
}

pub fn create_session_dir(settings: &AppSettings, title: Option<&str>) -> AppResult<(String, String, PathBuf)> {
    let base = PathBuf::from(&settings.output_dir);
    fs::create_dir_all(&base)?;

    let now = chrono::Local::now();
    let timestamp = now.format("%Y-%m-%d_%H-%M-%S").to_string();
    let clean_title = title
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Interview");

    let safe_slug: String = clean_title
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' })
        .collect();
    let safe_slug = safe_slug.trim_matches('-');
    let id = if safe_slug.is_empty() {
        format!("{timestamp}_Interview")
    } else {
        format!("{timestamp}_{safe_slug}")
    };

    let folder = base.join(&id);
    fs::create_dir_all(&folder)?;
    Ok((id, clean_title.to_string(), folder))
}

pub fn save_session_meta(folder: &Path, meta: &RecordingSessionMeta) -> AppResult<()> {
    let meta_path = folder.join("session.json");
    let json = serde_json::to_string_pretty(meta)?;
    fs::write(meta_path, json)?;
    Ok(())
}

pub fn load_session_meta(folder: &Path) -> Option<RecordingSessionMeta> {
    let meta_path = folder.join("session.json");
    let raw = fs::read_to_string(meta_path).ok()?;
    serde_json::from_str::<RecordingSessionMeta>(&raw).ok()
}

pub fn list_sessions(settings: &AppSettings) -> AppResult<Vec<RecordingSessionMeta>> {
    let base = PathBuf::from(&settings.output_dir);
    if !base.exists() {
        return Ok(Vec::new());
    }

    let mut sessions = Vec::new();
    for entry in fs::read_dir(&base)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            if let Some(meta) = load_session_meta(&path) {
                sessions.push(meta);
            }
        }
    }

    sessions.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    Ok(sessions)
}

pub fn read_transcript_segments(folder: &Path) -> AppResult<Vec<TranscriptSegment>> {
    let json_path = folder.join("transcript.json");
    if !json_path.exists() {
        return Ok(Vec::new());
    }
    let raw = fs::read_to_string(json_path)?;
    let segments = serde_json::from_str(&raw)?;
    Ok(segments)
}

pub fn save_transcript_segments(folder: &Path, segments: &[TranscriptSegment]) -> AppResult<()> {
    let json_path = folder.join("transcript.json");
    let json = serde_json::to_string_pretty(segments)?;
    fs::write(json_path, json)?;
    Ok(())
}

pub fn open_path_in_os(path: &str) -> AppResult<()> {
    let p = Path::new(path);
    if !p.exists() {
        return Err(AppError::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("Path does not exist: {path}"),
        )));
    }

    #[cfg(target_os = "linux")]
    {
        let launched = Command::new("gio")
            .args(["open", path])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
        if launched.is_ok() {
            return Ok(());
        }
        Command::new("xdg-open")
            .arg(path)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|e| AppError::Io(std::io::Error::new(std::io::ErrorKind::Other, e)))?;
        return Ok(());
    }

    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = Command::new("open");
        c.arg(path);
        c
    };

    #[cfg(target_os = "windows")]
    let mut cmd = {
        let mut c = Command::new("cmd");
        c.args(["/C", "start", "", path]);
        c
    };

    #[cfg(not(target_os = "linux"))]
    {
        cmd.stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|e| AppError::Io(std::io::Error::new(std::io::ErrorKind::Other, e)))?;
        Ok(())
    }
}

pub fn delete_session(settings: &AppSettings, session_id: &str) -> AppResult<()> {
    let target = PathBuf::from(&settings.output_dir).join(session_id);
    // Ensure target stays directly inside output_dir
    if session_id.contains("..") || session_id.contains('/') || session_id.contains('\\') {
        return Err(AppError::InvalidState("Invalid session ID".into()));
    }
    if target.exists() && target.is_dir() {
        fs::remove_dir_all(target)?;
    }
    Ok(())
}
