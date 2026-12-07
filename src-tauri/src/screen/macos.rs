use std::io::Write;
use std::path::PathBuf;
use std::process::{Child, Command};
use std::time::Duration;

use super::{spawn_ffmpeg_encoder_from_pipe, ScreenSourceInfo};
use crate::config::AppSettings;
use crate::error::AppResult;

pub fn list_sources() -> AppResult<Vec<ScreenSourceInfo>> {
    // Parse avfoundation screen capture devices via ffmpeg
    let out = Command::new("ffmpeg")
        .args(["-f", "avfoundation", "-list_devices", "true", "-i", ""])
        .output();

    let mut sources = Vec::new();
    if let Ok(output) = out {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let mut in_video = false;
        for line in stderr.lines() {
            if line.contains("AVFoundation video devices:") {
                in_video = true;
                continue;
            }
            if line.contains("AVFoundation audio devices:") {
                break;
            }
            if in_video && line.contains("Capture screen") {
                if let Some(start) = line.rfind('[') {
                    if let Some(end) = line[start..].find(']') {
                        let idx = &line[start + 1..start + end];
                        let name = line[start + end + 1..].trim().to_string();
                        sources.push(ScreenSourceInfo {
                            id: format!("{idx}:none"),
                            name,
                            requires_portal_picker: false,
                        });
                    }
                }
            }
        }
    }

    if sources.is_empty() {
        sources.push(ScreenSourceInfo {
            id: "1:none".to_string(),
            name: "Main Display (AVFoundation)".to_string(),
            requires_portal_picker: false,
        });
    }

    Ok(sources)
}

pub struct MacosScreenCapture {
    ffmpeg_child: Child,
}

impl MacosScreenCapture {
    pub fn start(
        source_id: Option<String>,
        video_output_path: PathBuf,
        settings: &AppSettings,
    ) -> AppResult<Self> {
        let target = source_id.unwrap_or_else(|| "1:none".to_string());
        let fps = settings.fps.clamp(5, 60).to_string();
        let input_args = vec![
            "-f".to_string(),
            "avfoundation".to_string(),
            "-framerate".to_string(),
            fps,
            "-capture_cursor".to_string(),
            "1".to_string(),
            "-i".to_string(),
            target,
        ];
        let ffmpeg_child =
            spawn_ffmpeg_encoder_from_pipe(&input_args, &video_output_path, settings, None)?;
        Ok(Self { ffmpeg_child })
    }

    pub fn stop(mut self) -> AppResult<()> {
        if let Some(mut stdin) = self.ffmpeg_child.stdin.take() {
            let _ = stdin.write_all(b"q\n");
            let _ = stdin.flush();
        }
        let start = std::time::Instant::now();
        loop {
            if let Ok(Some(_)) = self.ffmpeg_child.try_wait() {
                break;
            }
            if start.elapsed() > Duration::from_secs(5) {
                let _ = self.ffmpeg_child.kill();
                let _ = self.ffmpeg_child.wait();
                break;
            }
            std::thread::sleep(Duration::from_millis(40));
        }
        Ok(())
    }
}
