use std::io::Write;
use std::path::PathBuf;
use std::process::Child;
use std::time::Duration;

use super::{spawn_ffmpeg_encoder_from_pipe, ScreenSourceInfo};
use crate::config::AppSettings;
use crate::error::AppResult;

pub fn list_sources() -> AppResult<Vec<ScreenSourceInfo>> {
    Ok(vec![ScreenSourceInfo {
        id: "desktop".to_string(),
        name: "Primary Desktop (GDI Screen Capture)".to_string(),
        requires_portal_picker: false,
    }])
}

pub struct WindowsScreenCapture {
    ffmpeg_child: Child,
}

impl WindowsScreenCapture {
    pub fn start(
        source_id: Option<String>,
        video_output_path: PathBuf,
        settings: &AppSettings,
    ) -> AppResult<Self> {
        let target = source_id.unwrap_or_else(|| "desktop".to_string());
        let fps = settings.fps.clamp(5, 60).to_string();
        let input_args = vec![
            "-f".to_string(),
            "gdigrab".to_string(),
            "-framerate".to_string(),
            fps,
            "-draw_mouse".to_string(),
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
