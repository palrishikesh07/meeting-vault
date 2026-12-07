use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

use crate::error::AppResult;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum QualityPreset {
    Lightweight,
    Balanced,
    High,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TranscriptionProvider {
    Local,
    OpenAi,
    Groq,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppSettings {
    pub output_dir: String,
    pub fps: u32,
    pub quality: QualityPreset,
    pub max_height: Option<u32>,
    pub record_mic: bool,
    pub record_system_audio: bool,
    pub mic_device_id: Option<String>,
    pub system_device_id: Option<String>,
    pub auto_transcribe: bool,
    #[serde(default = "default_true")]
    pub live_transcribe: bool,
    #[serde(default = "default_true")]
    pub mux_audio_into_video: bool,
    #[serde(default)]
    pub append_transcript_path: Option<String>,
    #[serde(default)]
    pub my_name: Option<String>,
    #[serde(default)]
    pub other_name: Option<String>,
    pub whisper_model: String,
    pub transcription_provider: TranscriptionProvider,
    pub api_key: Option<String>,
    pub language: String,
}

fn default_true() -> bool {
    true
}

impl Default for AppSettings {
    fn default() -> Self {
        let base_videos = dirs::video_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| PathBuf::from("."));
        let meeting_dir = base_videos.join("MeetingVault");
        let legacy_dir = base_videos.join("InterviewVault");
        let output_dir = if !meeting_dir.exists() && legacy_dir.exists() {
            legacy_dir
        } else {
            meeting_dir
        };

        Self {
            output_dir: output_dir.to_string_lossy().into_owned(),
            fps: 15,
            quality: QualityPreset::Balanced,
            max_height: Some(1080),
            record_mic: true,
            record_system_audio: true,
            mic_device_id: None,
            system_device_id: None,
            auto_transcribe: true,
            live_transcribe: true,
            mux_audio_into_video: true,
            append_transcript_path: None,
            my_name: None,
            other_name: None,
            whisper_model: "base.en".to_string(),
            transcription_provider: TranscriptionProvider::Local,
            api_key: None,
            language: "en".to_string(),
        }
    }
}

impl AppSettings {
    pub fn config_path() -> PathBuf {
        dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("meeting-vault")
            .join("settings.json")
    }

    pub fn models_dir() -> PathBuf {
        let base = dirs::data_local_dir().unwrap_or_else(|| PathBuf::from("."));
        let preferred = base.join("meeting-vault").join("models");
        let legacy = base.join("interview-vault").join("models");
        if !preferred.exists() && legacy.exists() {
            legacy
        } else {
            preferred
        }
    }

    pub fn load() -> Self {
        let path = Self::config_path();
        if let Ok(raw) = fs::read_to_string(&path) {
            if let Ok(parsed) = serde_json::from_str::<AppSettings>(&raw) {
                return parsed;
            }
        }
        let legacy_path = dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("interview-vault")
            .join("settings.json");
        if let Ok(raw) = fs::read_to_string(&legacy_path) {
            if let Ok(parsed) = serde_json::from_str::<AppSettings>(&raw) {
                return parsed;
            }
        }
        Self::default()
    }

    pub fn save(&self) -> AppResult<()> {
        let path = Self::config_path();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(self)?;
        fs::write(path, json)?;
        Ok(())
    }

    pub fn crf_value(&self) -> u8 {
        match self.quality {
            QualityPreset::Lightweight => 28,
            QualityPreset::Balanced => 23,
            QualityPreset::High => 18,
        }
    }

    pub fn my_speaker_label(&self) -> &str {
        self.my_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("You")
    }

    pub fn other_speaker_label(&self) -> &str {
        self.other_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Other")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speaker_labels_use_custom_names_or_default_to_you_and_other() {
        let mut s = AppSettings::default();
        assert_eq!(s.my_speaker_label(), "You");
        assert_eq!(s.other_speaker_label(), "Other");

        s.my_name = Some("  ".into());
        s.other_name = Some("Alex".into());
        assert_eq!(s.my_speaker_label(), "You");
        assert_eq!(s.other_speaker_label(), "Alex");

        s.my_name = Some("Rahul".into());
        assert_eq!(s.my_speaker_label(), "Rahul");
    }
}
