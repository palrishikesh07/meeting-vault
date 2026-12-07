use ashpd::desktop::screencast::{CursorMode, Screencast, SourceType};
use ashpd::desktop::{PersistMode, Session};
use std::io::Write;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use super::{spawn_ffmpeg_encoder_from_pipe, ScreenSourceInfo};
use crate::config::AppSettings;
use crate::error::{AppError, AppResult};

fn is_wayland() -> bool {
    std::env::var("XDG_SESSION_TYPE")
        .map(|v| v.eq_ignore_ascii_case("wayland"))
        .unwrap_or(false)
        || std::env::var("WAYLAND_DISPLAY").is_ok()
}

pub fn list_sources() -> AppResult<Vec<ScreenSourceInfo>> {
    if is_wayland() {
        return Ok(vec![ScreenSourceInfo {
            id: "portal".to_string(),
            name: "Wayland Screen / Window Picker (asks when recording starts)".to_string(),
            requires_portal_picker: true,
        }]);
    }

    let display = std::env::var("DISPLAY").unwrap_or_else(|_| ":0.0".to_string());
    let mut sources = vec![ScreenSourceInfo {
        id: format!("x11:{display}"),
        name: format!("Full X11 Display ({display})"),
        requires_portal_picker: false,
    }];

    // Also offer portal on X11 if xdg-desktop-portal is available
    sources.push(ScreenSourceInfo {
        id: "portal".to_string(),
        name: "System Screen / Window Picker (Portal)".to_string(),
        requires_portal_picker: true,
    });

    Ok(sources)
}

pub struct LinuxScreenCapture {
    mode: CaptureMode,
}

enum CaptureMode {
    PortalPipewire {
        gst_child: Child,
        ffmpeg_child: Child,
        _pipewire_fd: OwnedFd,
        _portal_session: Session<'static, Screencast<'static>>,
        _portal_proxy: Screencast<'static>,
    },
    X11Grab {
        ffmpeg_child: Child,
    },
}

impl LinuxScreenCapture {
    pub async fn start(
        source_id: Option<String>,
        video_output_path: PathBuf,
        settings: &AppSettings,
    ) -> AppResult<Self> {
        let prefer_portal = match source_id.as_deref() {
            Some(id) if id.starts_with("x11:") => false,
            Some("portal") => true,
            _ => is_wayland(),
        };

        if prefer_portal {
            Self::start_portal_pipewire(video_output_path, settings).await
        } else {
            let display = source_id
                .as_deref()
                .and_then(|s| s.strip_prefix("x11:"))
                .map(ToString::to_string)
                .unwrap_or_else(|| std::env::var("DISPLAY").unwrap_or_else(|_| ":0.0".to_string()));
            Self::start_x11_grab(display, video_output_path, settings)
        }
    }

    async fn start_portal_pipewire(
        video_output_path: PathBuf,
        settings: &AppSettings,
    ) -> AppResult<Self> {
        let proxy = Screencast::new().await.map_err(|e| {
            AppError::Screen(format!("Failed to connect to xdg-desktop-portal Screencast: {e}"))
        })?;

        let session = proxy
            .create_session()
            .await
            .map_err(|e| AppError::Screen(format!("Failed to create ScreenCast session: {e}")))?;

        proxy
            .select_sources(
                &session,
                CursorMode::Embedded,
                SourceType::Monitor | SourceType::Window,
                false,
                None,
                PersistMode::DoNot,
            )
            .await
            .map_err(|e| AppError::Screen(format!("Failed to select ScreenCast sources: {e}")))?;

        let response = proxy
            .start(&session, None)
            .await
            .map_err(|e| AppError::Screen(format!("Failed to start ScreenCast portal: {e}")))?
            .response()
            .map_err(|e| AppError::Screen(format!("Screen selection cancelled or failed: {e}")))?;

        let stream = response
            .streams()
            .first()
            .ok_or_else(|| AppError::Screen("No screen or window was selected".into()))?;
        let node_id = stream.pipe_wire_node_id();

        let pw_fd = proxy
            .open_pipe_wire_remote(&session)
            .await
            .map_err(|e| AppError::Screen(format!("Failed to open PipeWire remote fd: {e}")))?;

        let raw_pw_fd = pw_fd.as_raw_fd();
        let fps = settings.fps.clamp(5, 60);
        // Drop excess frames with videorate BEFORE videoconvert (saves ~75% color-conversion CPU on 60Hz screens),
        // and use packed YUY2 instead of planar I420 to prevent GStreamer matroskamux stride shear on 1366x768.
        let fps_caps = format!("video/x-raw,framerate={fps}/1");
        let yuy2_caps = "video/x-raw,format=YUY2";

        let mut gst_cmd = Command::new("gst-launch-1.0");
        gst_cmd.args([
            "-q",
            "-e",
            "pipewiresrc",
            "fd=3",
            &format!("path={node_id}"),
            "do-timestamp=true",
            "always-copy=true",
            "keepalive-time=1000",
            "!",
            "videorate",
            "skip-to-first=true",
            "!",
            &fps_caps,
            "!",
            "videoconvert",
            "!",
            yuy2_caps,
            "!",
            "matroskamux",
            "streamable=true",
            "!",
            "fdsink",
            "fd=1",
        ]);
        gst_cmd.stdin(Stdio::null());
        gst_cmd.stdout(Stdio::piped());
        gst_cmd.stderr(Stdio::piped());

        unsafe {
            gst_cmd.pre_exec(move || {
                if raw_pw_fd != 3 && libc::dup2(raw_pw_fd, 3) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                if libc::fcntl(3, libc::F_SETFD, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }

        let mut gst_child = gst_cmd.spawn().map_err(|e| {
            AppError::MissingDependency(format!(
                "Failed to spawn gst-launch-1.0 (install gstreamer1.0-tools & gstreamer1.0-pipewire): {e}"
            ))
        })?;

        let gst_stdout = gst_child
            .stdout
            .take()
            .ok_or_else(|| AppError::Screen("Failed to attach stdout pipe from GStreamer".into()))?;

        let input_args = vec![
            "-f".to_string(),
            "matroska".to_string(),
            "-i".to_string(),
            "-".to_string(),
        ];

        let ffmpeg_child =
            spawn_ffmpeg_encoder_from_pipe(&input_args, &video_output_path, settings, Some(Stdio::from(gst_stdout)))?;

        Ok(Self {
            mode: CaptureMode::PortalPipewire {
                gst_child,
                ffmpeg_child,
                _pipewire_fd: pw_fd,
                _portal_session: session,
                _portal_proxy: proxy,
            },
        })
    }

    fn start_x11_grab(
        display: String,
        video_output_path: PathBuf,
        settings: &AppSettings,
    ) -> AppResult<Self> {
        let fps = settings.fps.clamp(5, 60).to_string();
        let input_args = vec![
            "-f".to_string(),
            "x11grab".to_string(),
            "-framerate".to_string(),
            fps,
            "-draw_mouse".to_string(),
            "1".to_string(),
            "-i".to_string(),
            display,
        ];

        let ffmpeg_child =
            spawn_ffmpeg_encoder_from_pipe(&input_args, &video_output_path, settings, None)?;

        Ok(Self {
            mode: CaptureMode::X11Grab { ffmpeg_child },
        })
    }

    pub fn stop(self) -> AppResult<()> {
        match self.mode {
            CaptureMode::PortalPipewire {
                mut gst_child,
                mut ffmpeg_child,
                _pipewire_fd,
                _portal_session,
                _portal_proxy,
            } => {
                // Send SIGINT to gst-launch-1.0 (-e) so it sends EOS downstream and closes pipe cleanly
                unsafe {
                    libc::kill(gst_child.id() as libc::pid_t, libc::SIGINT);
                }
                let start = std::time::Instant::now();
                loop {
                    if let Ok(Some(_)) = gst_child.try_wait() {
                        break;
                    }
                    if start.elapsed() > Duration::from_secs(3) {
                        let _ = gst_child.kill();
                        let _ = gst_child.wait();
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(40));
                }

                // FFmpeg sees EOF on stdin and finalizes MP4 MOOV atom
                let wait_ffmpeg = std::time::Instant::now();
                loop {
                    if let Ok(Some(status)) = ffmpeg_child.try_wait() {
                        if !status.success() {
                            if let Some(mut err) = ffmpeg_child.stderr.take() {
                                let mut s = String::new();
                                let _ = std::io::Read::read_to_string(&mut err, &mut s);
                                if !s.is_empty() {
                                    tracing::warn!("ffmpeg stderr on stop: {s}");
                                }
                            }
                        }
                        break;
                    }
                    if wait_ffmpeg.elapsed() > Duration::from_secs(5) {
                        let _ = ffmpeg_child.kill();
                        let _ = ffmpeg_child.wait();
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(40));
                }
                Ok(())
            }
            CaptureMode::X11Grab { mut ffmpeg_child } => {
                if let Some(mut stdin) = ffmpeg_child.stdin.take() {
                    let _ = stdin.write_all(b"q\n");
                    let _ = stdin.flush();
                }
                let start = std::time::Instant::now();
                loop {
                    if let Ok(Some(_)) = ffmpeg_child.try_wait() {
                        break;
                    }
                    if start.elapsed() > Duration::from_secs(4) {
                        let _ = ffmpeg_child.kill();
                        let _ = ffmpeg_child.wait();
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(40));
                }
                Ok(())
            }
        }
    }
}
