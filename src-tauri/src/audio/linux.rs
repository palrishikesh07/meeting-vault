use hound::{SampleFormat, WavSpec, WavWriter};
use std::io::{BufWriter, Read};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Instant;

use super::{compute_rms_i16, AudioDeviceInfo, AudioDeviceKind, AudioDeviceList, AudioLevels, CAPTURE_SAMPLE_RATE};
use crate::error::{AppError, AppResult};

pub fn list_devices() -> AppResult<AudioDeviceList> {
    let default_source = run_pactl(&["get-default-source"])
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let default_sink = run_pactl(&["get-default-sink"])
        .map(|s| format!("{}.monitor", s.trim()))
        .unwrap_or_default();

    let raw = run_pactl(&["list", "sources"])?;
    let mut microphones = Vec::new();
    let mut system_outputs = Vec::new();

    let mut cur_name: Option<String> = None;
    let mut cur_desc: Option<String> = None;
    let mut cur_monitor_of: Option<String> = None;

    let flush_entry = |name: Option<String>,
                       desc: Option<String>,
                       monitor_of: Option<String>,
                       mics: &mut Vec<AudioDeviceInfo>,
                       sys: &mut Vec<AudioDeviceInfo>| {
        let Some(id) = name else { return };
        let label = desc.unwrap_or_else(|| id.clone());
        let is_monitor = monitor_of
            .as_deref()
            .map(|m| m != "n/a" && !m.is_empty())
            .unwrap_or_else(|| id.ends_with(".monitor"));

        if is_monitor {
            sys.push(AudioDeviceInfo {
                is_default: id == default_sink,
                id,
                name: label,
                kind: AudioDeviceKind::SystemOutput,
            });
        } else {
            mics.push(AudioDeviceInfo {
                is_default: id == default_source,
                id,
                name: label,
                kind: AudioDeviceKind::Microphone,
            });
        }
    };

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("Source #") {
            flush_entry(
                cur_name.take(),
                cur_desc.take(),
                cur_monitor_of.take(),
                &mut microphones,
                &mut system_outputs,
            );
        } else if let Some(val) = trimmed.strip_prefix("Name:") {
            cur_name = Some(val.trim().to_string());
        } else if let Some(val) = trimmed.strip_prefix("Description:") {
            cur_desc = Some(val.trim().to_string());
        } else if let Some(val) = trimmed.strip_prefix("Monitor of Sink:") {
            cur_monitor_of = Some(val.trim().to_string());
        }
    }
    flush_entry(
        cur_name,
        cur_desc,
        cur_monitor_of,
        &mut microphones,
        &mut system_outputs,
    );

    // Put defaults first for convenience
    microphones.sort_by(|a, b| b.is_default.cmp(&a.is_default).then(a.name.cmp(&b.name)));
    system_outputs.sort_by(|a, b| b.is_default.cmp(&a.is_default).then(a.name.cmp(&b.name)));

    Ok(AudioDeviceList {
        microphones,
        system_outputs,
    })
}

fn run_pactl(args: &[&str]) -> AppResult<String> {
    let out = Command::new("pactl").args(args).output().map_err(|e| {
        AppError::MissingDependency(format!("pactl not found (install pulseaudio-utils / pipewire-pulse): {e}"))
    })?;
    if !out.status.success() {
        return Err(AppError::Audio(
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

struct StreamHandle {
    child: Child,
    thread: JoinHandle<AppResult<()>>,
}

pub struct LinuxAudioCapture {
    mic: Option<StreamHandle>,
    system: Option<StreamHandle>,
}

impl LinuxAudioCapture {
    pub fn start(
        mic_device: Option<String>,
        system_device: Option<String>,
        mic_wav_path: Option<PathBuf>,
        system_wav_path: Option<PathBuf>,
        stop_flag: Arc<AtomicBool>,
        levels: AudioLevels,
    ) -> AppResult<Self> {
        let start_instant = Instant::now();

        let mic = if let Some(path) = mic_wav_path {
            let dev = match mic_device {
                Some(d) if !d.is_empty() => d,
                _ => run_pactl(&["get-default-source"])
                    .map(|s| s.trim().to_string())
                    .unwrap_or_else(|_| "@DEFAULT_SOURCE@".to_string()),
            };
            Some(spawn_parec_stream(
                dev,
                path,
                start_instant,
                stop_flag.clone(),
                levels.clone(),
                true,
            )?)
        } else {
            None
        };

        let system = if let Some(path) = system_wav_path {
            let dev = match system_device {
                Some(d) if !d.is_empty() => d,
                _ => run_pactl(&["get-default-sink"])
                    .map(|s| format!("{}.monitor", s.trim()))
                    .unwrap_or_else(|_| "@DEFAULT_MONITOR@".to_string()),
            };
            Some(spawn_parec_stream(
                dev,
                path,
                start_instant,
                stop_flag,
                levels,
                false,
            )?)
        } else {
            None
        };

        Ok(Self { mic, system })
    }

    pub fn stop(self) -> AppResult<()> {
        let mut first_err: Option<AppError> = None;

        for handle in [self.mic, self.system].into_iter().flatten() {
            let mut child = handle.child;
            let _ = child.kill();
            let _ = child.wait();
            if let Ok(Err(e)) = handle.thread.join() {
                if first_err.is_none() {
                    first_err = Some(e);
                }
            }
        }

        if let Some(err) = first_err {
            return Err(err);
        }
        Ok(())
    }
}

fn spawn_parec_stream(
    device: String,
    wav_path: PathBuf,
    start_instant: Instant,
    stop_flag: Arc<AtomicBool>,
    levels: AudioLevels,
    is_mic: bool,
) -> AppResult<StreamHandle> {
    let mut child = Command::new("parec")
        .args([
            "--format=s16le",
            &format!("--rate={CAPTURE_SAMPLE_RATE}"),
            "--channels=1",
            "--raw",
            "--latency-msec=20",
            "-d",
            &device,
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| AppError::MissingDependency(format!("Failed to launch parec: {e}")))?;

    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| AppError::Audio("Failed to capture parec stdout".into()))?;

    let spec = WavSpec {
        channels: 1,
        sample_rate: CAPTURE_SAMPLE_RATE,
        bits_per_sample: 16,
        sample_format: SampleFormat::Int,
    };

    let mut writer = WavWriter::create(&wav_path, spec)
        .map_err(|e| AppError::Audio(format!("Failed to create WAV {}: {e}", wav_path.display())))?;

    let thread = thread::spawn(move || -> AppResult<()> {
        // 20ms chunks at 48kHz mono s16le = 960 samples = 1920 bytes
        let mut buf = [0u8; 1920];
        let mut samples_written: u64 = 0;
        let tolerance_samples: u64 = CAPTURE_SAMPLE_RATE as u64 / 10; // 100ms drift guard

        loop {
            if stop_flag.load(Ordering::Relaxed) {
                break;
            }
            match stdout.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    let valid_bytes = n - (n % 2);
                    if valid_bytes == 0 {
                        continue;
                    }
                    let sample_count = (valid_bytes / 2) as u64;

                    // Keep timeline synchronized to wall-clock if PipeWire paused during silence
                    let elapsed_samples =
                        (start_instant.elapsed().as_secs_f64() * CAPTURE_SAMPLE_RATE as f64) as u64;
                    if samples_written + sample_count + tolerance_samples < elapsed_samples {
                        let pad = elapsed_samples - sample_count - samples_written;
                        for _ in 0..pad {
                            writer.write_sample(0i16).map_err(|e| AppError::Audio(e.to_string()))?;
                        }
                        samples_written += pad;
                    }

                    let mut chunk_samples = Vec::with_capacity(sample_count as usize);
                    for pair in buf[..valid_bytes].chunks_exact(2) {
                        let sample = i16::from_le_bytes([pair[0], pair[1]]);
                        chunk_samples.push(sample);
                        writer
                            .write_sample(sample)
                            .map_err(|e| AppError::Audio(e.to_string()))?;
                    }
                    samples_written += sample_count;

                    let rms = compute_rms_i16(&chunk_samples);
                    if is_mic {
                        levels.set_mic(rms);
                    } else {
                        levels.set_system(rms);
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }

        // Pad trailing silence if stream stopped early before final wall clock
        let final_target =
            (start_instant.elapsed().as_secs_f64() * CAPTURE_SAMPLE_RATE as f64) as u64;
        if samples_written < final_target {
            let pad = (final_target - samples_written).min(CAPTURE_SAMPLE_RATE as u64 * 2);
            for _ in 0..pad {
                let _ = writer.write_sample(0i16);
            }
        }

        if is_mic {
            levels.set_mic(0.0);
        } else {
            levels.set_system(0.0);
        }

        writer
            .finalize()
            .map_err(|e| AppError::Audio(format!("Failed to finalize WAV: {e}")))?;
        Ok(())
    });

    Ok(StreamHandle { child, thread })
}

// Unused import guard for BufWriter if not needed directly
#[allow(dead_code)]
fn _keep_types(_: Option<BufWriter<std::fs::File>>) {}
