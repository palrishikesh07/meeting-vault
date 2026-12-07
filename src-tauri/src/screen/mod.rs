use serde::Serialize;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::OnceLock;

use crate::config::AppSettings;
use crate::error::{AppError, AppResult};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenSourceInfo {
    pub id: String,
    pub name: String,
    pub requires_portal_picker: bool,
}

pub fn list_screen_sources() -> AppResult<Vec<ScreenSourceInfo>> {
    #[cfg(target_os = "linux")]
    {
        linux::list_sources()
    }
    #[cfg(target_os = "windows")]
    {
        windows::list_sources()
    }
    #[cfg(target_os = "macos")]
    {
        macos::list_sources()
    }
}

pub struct ScreenCaptureHandle {
    #[cfg(target_os = "linux")]
    inner: linux::LinuxScreenCapture,
    #[cfg(target_os = "windows")]
    inner: windows::WindowsScreenCapture,
    #[cfg(target_os = "macos")]
    inner: macos::MacosScreenCapture,
}

impl ScreenCaptureHandle {
    pub async fn start(
        source_id: Option<String>,
        video_output_path: PathBuf,
        settings: &AppSettings,
    ) -> AppResult<Self> {
        ensure_ffmpeg_available()?;

        #[cfg(target_os = "linux")]
        {
            let inner = linux::LinuxScreenCapture::start(source_id, video_output_path, settings).await?;
            Ok(Self { inner })
        }
        #[cfg(target_os = "windows")]
        {
            let inner = windows::WindowsScreenCapture::start(source_id, video_output_path, settings)?;
            Ok(Self { inner })
        }
        #[cfg(target_os = "macos")]
        {
            let inner = macos::MacosScreenCapture::start(source_id, video_output_path, settings)?;
            Ok(Self { inner })
        }
    }

    pub fn stop(self) -> AppResult<()> {
        self.inner.stop()
    }
}

pub fn ensure_ffmpeg_available() -> AppResult<()> {
    let ok = Command::new("ffmpeg")
        .arg("-version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if !ok {
        return Err(AppError::MissingDependency(
            "ffmpeg is required on PATH. On Ubuntu: sudo apt install ffmpeg".into(),
        ));
    }
    Ok(())
}

pub fn scale_filter(max_height: Option<u32>) -> String {
    match max_height {
        Some(h) if h >= 360 => format!("scale=-2:'trunc(min({h},ih)/2)*2'"),
        _ => "scale=trunc(iw/2)*2:trunc(ih/2)*2".to_string(),
    }
}

#[cfg(target_os = "linux")]
pub fn probe_vaapi_available() -> bool {
    static VAAPI_OK: OnceLock<bool> = OnceLock::new();
    *VAAPI_OK.get_or_init(|| {
        if !std::path::Path::new("/dev/dri/renderD128").exists() {
            return false;
        }
        Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=black:s=64x64:d=0.1",
                "-vaapi_device",
                "/dev/dri/renderD128",
                "-vf",
                "format=nv12,hwupload",
                "-c:v",
                "h264_vaapi",
                "-f",
                "null",
                "-",
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    })
}

pub fn spawn_ffmpeg_encoder_from_pipe(
    input_args: &[String],
    video_output_path: &PathBuf,
    settings: &AppSettings,
    stdin: Option<Stdio>,
) -> AppResult<Child> {
    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-y", "-hide_banner", "-loglevel", "warning"]);
    cmd.args(input_args);

    let scale = scale_filter(settings.max_height);
    let crf = settings.crf_value();

    #[cfg(target_os = "linux")]
    let used_hw = if probe_vaapi_available() {
        cmd.args([
            "-vaapi_device",
            "/dev/dri/renderD128",
            "-vf",
            &format!("{scale},format=nv12,hwupload"),
            "-c:v",
            "h264_vaapi",
            "-profile:v",
            "main",
            "-qp",
            &crf.to_string(),
        ]);
        true
    } else {
        false
    };

    #[cfg(not(target_os = "linux"))]
    let used_hw = false;

    if !used_hw {
        cmd.args([
            "-vf",
            &format!("{scale},format=yuv420p"),
            "-c:v",
            "libx264",
            "-profile:v",
            "main",
            "-preset",
            "veryfast",
            "-tune",
            "zerolatency",
            "-threads",
            "2",
            "-crf",
            &crf.to_string(),
        ]);
    }

    cmd.args(["-movflags", "+faststart"]);
    cmd.arg(video_output_path);

    if let Some(in_stdio) = stdin {
        cmd.stdin(in_stdio);
    } else {
        cmd.stdin(Stdio::piped());
    }
    cmd.stdout(Stdio::null());
    cmd.stderr(Stdio::piped());

    cmd.spawn()
        .map_err(|e| AppError::Screen(format!("Failed to start ffmpeg encoder: {e}")))
}

/// Muxes video_raw.mp4 + mic.wav + system.wav into final balanced recording.mp4
/// Uses `-c:v copy` so video is not re-encoded (completes in < 1 second).
pub fn mux_av_files(
    video_raw: &PathBuf,
    mic_wav: Option<&PathBuf>,
    system_wav: Option<&PathBuf>,
    final_mp4: &PathBuf,
) -> AppResult<()> {
    let has_mic = mic_wav.map(|p| p.exists()).unwrap_or(false);
    let has_sys = system_wav.map(|p| p.exists()).unwrap_or(false);

    if !has_mic && !has_sys {
        std::fs::rename(video_raw, final_mp4)?;
        return Ok(());
    }

    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-y", "-hide_banner", "-loglevel", "error", "-i"]);
    cmd.arg(video_raw);

    if let (Some(mic), Some(sys)) = (mic_wav.filter(|_| has_mic), system_wav.filter(|_| has_sys)) {
        cmd.arg("-i").arg(mic);
        cmd.arg("-i").arg(sys);
        cmd.args([
            "-filter_complex",
            "[1:a]aresample=async=1:first_pts=0,volume=1.15[a1];[2:a]aresample=async=1:first_pts=0,volume=1.0[a2];[a1][a2]amix=inputs=2:duration=longest:dropout_transition=0:normalize=0[aout]",
            "-map",
            "0:v:0",
            "-map",
            "[aout]",
        ]);
    } else if let Some(single) = mic_wav.filter(|_| has_mic).or_else(|| system_wav.filter(|_| has_sys)) {
        cmd.arg("-i").arg(single);
        cmd.args(["-map", "0:v:0", "-map", "1:a:0"]);
    }

    cmd.args([
        "-c:v",
        "copy",
        "-c:a",
        "aac",
        "-b:a",
        "128k",
        "-movflags",
        "+faststart",
    ]);
    cmd.arg(final_mp4);

    let out = cmd.output()?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(AppError::Screen(format!("Audio/video muxing failed: {stderr}")));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scale_filter_guarantees_even_dimensions() {
        assert_eq!(scale_filter(Some(1080)), "scale=-2:'trunc(min(1080,ih)/2)*2'");
        assert_eq!(scale_filter(Some(720)), "scale=-2:'trunc(min(720,ih)/2)*2'");
        assert_eq!(scale_filter(None), "scale=trunc(iw/2)*2:trunc(ih/2)*2");
    }
}
