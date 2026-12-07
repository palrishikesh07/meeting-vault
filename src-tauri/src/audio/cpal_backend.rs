use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Device, SampleFormat as CpalSampleFormat, Stream, StreamConfig};
use hound::{SampleFormat, WavSpec, WavWriter};
use std::fs::File;
use std::io::BufWriter;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use super::{compute_rms_i16, AudioDeviceInfo, AudioDeviceKind, AudioDeviceList, AudioLevels, CAPTURE_SAMPLE_RATE};
use crate::error::{AppError, AppResult};

pub fn list_devices() -> AppResult<AudioDeviceList> {
    let host = cpal::default_host();
    let default_in_name = host
        .default_input_device()
        .and_then(|d| d.name().ok())
        .unwrap_or_default();
    let default_out_name = host
        .default_output_device()
        .and_then(|d| d.name().ok())
        .unwrap_or_default();

    let mut microphones = Vec::new();
    if let Ok(inputs) = host.input_devices() {
        for dev in inputs {
            if let Ok(name) = dev.name() {
                microphones.push(AudioDeviceInfo {
                    id: name.clone(),
                    is_default: name == default_in_name,
                    name,
                    kind: AudioDeviceKind::Microphone,
                });
            }
        }
    }

    let mut system_outputs = Vec::new();
    if cfg!(target_os = "macos") {
        // On macOS, CoreAudio has no direct output loopback; users route system audio
        // through virtual loopback input devices (e.g. BlackHole 2ch, Loopback, Soundflower).
        for mic in &microphones {
            let lower = mic.name.to_ascii_lowercase();
            let is_virtual = lower.contains("blackhole")
                || lower.contains("loopback")
                || lower.contains("soundflower")
                || lower.contains("background music")
                || lower.contains("aggregate");
            system_outputs.push(AudioDeviceInfo {
                id: mic.id.clone(),
                name: if is_virtual {
                    format!("{} (Loopback)", mic.name)
                } else {
                    mic.name.clone()
                },
                is_default: is_virtual,
                kind: AudioDeviceKind::SystemOutput,
            });
        }
    } else if let Ok(outputs) = host.output_devices() {
        for dev in outputs {
            if let Ok(name) = dev.name() {
                system_outputs.push(AudioDeviceInfo {
                    id: name.clone(),
                    is_default: name == default_out_name,
                    name,
                    kind: AudioDeviceKind::SystemOutput,
                });
            }
        }
    }

    microphones.sort_by(|a, b| b.is_default.cmp(&a.is_default).then(a.name.cmp(&b.name)));
    system_outputs.sort_by(|a, b| b.is_default.cmp(&a.is_default).then(a.name.cmp(&b.name)));

    Ok(AudioDeviceList {
        microphones,
        system_outputs,
    })
}

pub struct CpalAudioCapture {
    streams: Vec<Stream>,
    writers: Vec<Arc<Mutex<Option<WavWriter<BufWriter<File>>>>>>,
    levels: AudioLevels,
}

// Stream contains raw pointers on some platforms, only dropped on owner thread
unsafe impl Send for CpalAudioCapture {}

impl CpalAudioCapture {
    pub fn start(
        mic_device: Option<String>,
        system_device: Option<String>,
        mic_wav_path: Option<PathBuf>,
        system_wav_path: Option<PathBuf>,
        stop_flag: Arc<AtomicBool>,
        levels: AudioLevels,
    ) -> AppResult<Self> {
        let host = cpal::default_host();
        let mut streams = Vec::new();
        let mut writers = Vec::new();
        let start_instant = Instant::now();

        if let Some(path) = mic_wav_path {
            let device = find_input_device(&host, mic_device.as_deref())?;
            let (stream, writer) = start_device_capture(
                device,
                path,
                start_instant,
                stop_flag.clone(),
                levels.clone(),
                true,
            )?;
            streams.push(stream);
            writers.push(writer);
        }

        if let Some(path) = system_wav_path {
            // On Windows WASAPI, output devices can be opened as loopback input streams directly.
            // On macOS, a virtual loopback device (e.g. BlackHole) appears as an input device.
            let device = find_loopback_or_input_device(&host, system_device.as_deref())?;
            let (stream, writer) = start_device_capture(
                device,
                path,
                start_instant,
                stop_flag,
                levels.clone(),
                false,
            )?;
            streams.push(stream);
            writers.push(writer);
        }

        Ok(Self { streams, writers, levels })
    }

    pub fn stop(self) -> AppResult<()> {
        drop(self.streams);
        self.levels.set_mic(0.0);
        self.levels.set_system(0.0);
        for w in self.writers {
            if let Ok(mut guard) = w.lock() {
                if let Some(writer) = guard.take() {
                    writer
                        .finalize()
                        .map_err(|e| AppError::Audio(format!("WAV finalize failed: {e}")))?;
                }
            }
        }
        Ok(())
    }
}

fn find_input_device(host: &cpal::Host, requested: Option<&str>) -> AppResult<Device> {
    if let Some(name) = requested.filter(|s| !s.is_empty()) {
        if let Ok(mut devs) = host.input_devices() {
            if let Some(d) = devs.find(|d| d.name().ok().as_deref() == Some(name)) {
                return Ok(d);
            }
        }
    }
    host.default_input_device()
        .ok_or_else(|| AppError::Audio("No default microphone device found".into()))
}

fn find_loopback_or_input_device(host: &cpal::Host, requested: Option<&str>) -> AppResult<Device> {
    if let Some(name) = requested.filter(|s| !s.is_empty()) {
        if !cfg!(target_os = "macos") {
            if let Ok(mut devs) = host.output_devices() {
                if let Some(d) = devs.find(|d| d.name().ok().as_deref() == Some(name)) {
                    return Ok(d);
                }
            }
        }
        if let Ok(mut devs) = host.input_devices() {
            if let Some(d) = devs.find(|d| d.name().ok().as_deref() == Some(name)) {
                return Ok(d);
            }
        }
    }
    if cfg!(target_os = "macos") {
        if let Ok(mut devs) = host.input_devices() {
            if let Some(d) = devs.find(|d| {
                d.name()
                    .map(|n| {
                        let l = n.to_ascii_lowercase();
                        l.contains("blackhole") || l.contains("loopback") || l.contains("soundflower")
                    })
                    .unwrap_or(false)
            }) {
                return Ok(d);
            }
        }
        return host
            .default_input_device()
            .ok_or_else(|| AppError::Audio("No macOS loopback device (e.g. BlackHole 2ch) or input device found".into()));
    }
    host.default_output_device()
        .ok_or_else(|| AppError::Audio("No default output device found for system audio".into()))
}

fn start_device_capture(
    device: Device,
    wav_path: PathBuf,
    start_instant: Instant,
    stop_flag: Arc<AtomicBool>,
    levels: AudioLevels,
    is_mic: bool,
) -> AppResult<(Stream, Arc<Mutex<Option<WavWriter<BufWriter<File>>>>>)> {
    let default_cfg = device
        .default_input_config()
        .or_else(|_| device.default_output_config())
        .map_err(|e| AppError::Audio(format!("Unsupported audio device config: {e}")))?;

    let channels = default_cfg.channels() as usize;
    let src_rate = default_cfg.sample_rate().0;
    let sample_format = default_cfg.sample_format();
    let config: StreamConfig = default_cfg.into();

    let spec = WavSpec {
        channels: 1,
        sample_rate: CAPTURE_SAMPLE_RATE,
        bits_per_sample: 16,
        sample_format: SampleFormat::Int,
    };
    let writer = WavWriter::create(&wav_path, spec)
        .map_err(|e| AppError::Audio(format!("Failed to create WAV {}: {e}", wav_path.display())))?;
    let writer_arc = Arc::new(Mutex::new(Some(writer)));
    let writer_cb = writer_arc.clone();

    let err_fn = |err| {
        tracing::warn!("Audio stream error: {err}");
    };

    let ratio = src_rate as f64 / CAPTURE_SAMPLE_RATE as f64;
    let mut phase: f64 = 0.0;
    let mut samples_written: u64 = 0;
    let tolerance_samples: u64 = CAPTURE_SAMPLE_RATE as u64 / 10; // 100ms drift guard

    let write_mono_samples = move |mono: &[f32]| {
        if stop_flag.load(Ordering::Relaxed) {
            return;
        }
        let mut out_i16 = Vec::with_capacity(mono.len());
        while (phase as usize) < mono.len() {
            let idx = phase as usize;
            let s = (mono[idx].clamp(-1.0, 1.0) * 32767.0) as i16;
            out_i16.push(s);
            phase += ratio;
        }
        phase -= mono.len() as f64;

        let rms = compute_rms_i16(&out_i16);
        if is_mic {
            levels.set_mic(rms);
        } else {
            levels.set_system(rms);
        }

        if let Ok(mut guard) = writer_cb.lock() {
            if let Some(ref mut w) = *guard {
                let sample_count = out_i16.len() as u64;
                let elapsed_samples =
                    (start_instant.elapsed().as_secs_f64() * CAPTURE_SAMPLE_RATE as f64) as u64;
                if samples_written + sample_count + tolerance_samples < elapsed_samples {
                    let pad = elapsed_samples - sample_count - samples_written;
                    for _ in 0..pad {
                        let _ = w.write_sample(0i16);
                    }
                    samples_written += pad;
                }
                for s in out_i16 {
                    let _ = w.write_sample(s);
                }
                samples_written += sample_count;
            }
        }
    };

    let stream = match sample_format {
        CpalSampleFormat::F32 => {
            let mut cb = write_mono_samples;
            device.build_input_stream(
                &config,
                move |data: &[f32], _| {
                    let mono: Vec<f32> = data
                        .chunks(channels)
                        .map(|frame| frame.iter().sum::<f32>() / channels as f32)
                        .collect();
                    cb(&mono);
                },
                err_fn,
                None,
            )
        }
        CpalSampleFormat::I16 => {
            let mut cb = write_mono_samples;
            device.build_input_stream(
                &config,
                move |data: &[i16], _| {
                    let mono: Vec<f32> = data
                        .chunks(channels)
                        .map(|frame| {
                            frame.iter().map(|&x| x as f32 / 32768.0).sum::<f32>() / channels as f32
                        })
                        .collect();
                    cb(&mono);
                },
                err_fn,
                None,
            )
        }
        CpalSampleFormat::U16 => {
            let mut cb = write_mono_samples;
            device.build_input_stream(
                &config,
                move |data: &[u16], _| {
                    let mono: Vec<f32> = data
                        .chunks(channels)
                        .map(|frame| {
                            frame
                                .iter()
                                .map(|&x| (x as f32 - 32768.0) / 32768.0)
                                .sum::<f32>()
                                / channels as f32
                        })
                        .collect();
                    cb(&mono);
                },
                err_fn,
                None,
            )
        }
        other => {
            return Err(AppError::Audio(format!(
                "Unsupported sample format: {other:?}"
            )));
        }
    }
    .map_err(|e| AppError::Audio(format!("Failed to build audio stream: {e}")))?;

    stream
        .play()
        .map_err(|e| AppError::Audio(format!("Failed to start audio stream: {e}")))?;

    Ok((stream, writer_arc))
}
