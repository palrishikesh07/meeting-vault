use serde::Serialize;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;

use crate::error::AppResult;

#[cfg(target_os = "linux")]
mod linux;

#[cfg(not(target_os = "linux"))]
mod cpal_backend;

pub const CAPTURE_SAMPLE_RATE: u32 = 48_000;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum AudioDeviceKind {
    Microphone,
    SystemOutput,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioDeviceInfo {
    pub id: String,
    pub name: String,
    pub is_default: bool,
    pub kind: AudioDeviceKind,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioDeviceList {
    pub microphones: Vec<AudioDeviceInfo>,
    pub system_outputs: Vec<AudioDeviceInfo>,
}

#[derive(Debug, Clone, Default)]
pub struct AudioLevels {
    pub mic_rms_bits: Arc<AtomicU32>,
    pub system_rms_bits: Arc<AtomicU32>,
}

impl AudioLevels {
    pub fn set_mic(&self, rms: f32) {
        self.mic_rms_bits.store(rms.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }

    pub fn set_system(&self, rms: f32) {
        self.system_rms_bits.store(rms.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }

    pub fn get(&self) -> (f32, f32) {
        let mic = f32::from_bits(self.mic_rms_bits.load(Ordering::Relaxed));
        let sys = f32::from_bits(self.system_rms_bits.load(Ordering::Relaxed));
        (mic, sys)
    }
}

pub fn list_audio_devices() -> AppResult<AudioDeviceList> {
    #[cfg(target_os = "linux")]
    {
        linux::list_devices()
    }
    #[cfg(not(target_os = "linux"))]
    {
        cpal_backend::list_devices()
    }
}

pub struct DualAudioCapture {
    stop_flag: Arc<AtomicBool>,
    pub levels: AudioLevels,
    #[cfg(target_os = "linux")]
    inner: linux::LinuxAudioCapture,
    #[cfg(not(target_os = "linux"))]
    inner: cpal_backend::CpalAudioCapture,
}

impl DualAudioCapture {
    pub fn start(
        mic_device: Option<String>,
        system_device: Option<String>,
        mic_wav_path: Option<PathBuf>,
        system_wav_path: Option<PathBuf>,
    ) -> AppResult<Self> {
        let stop_flag = Arc::new(AtomicBool::new(false));
        let levels = AudioLevels::default();

        #[cfg(target_os = "linux")]
        let inner = linux::LinuxAudioCapture::start(
            mic_device,
            system_device,
            mic_wav_path,
            system_wav_path,
            stop_flag.clone(),
            levels.clone(),
        )?;

        #[cfg(not(target_os = "linux"))]
        let inner = cpal_backend::CpalAudioCapture::start(
            mic_device,
            system_device,
            mic_wav_path,
            system_wav_path,
            stop_flag.clone(),
            levels.clone(),
        )?;

        Ok(Self {
            stop_flag,
            levels,
            inner,
        })
    }

    pub fn stop(self) -> AppResult<()> {
        self.stop_flag.store(true, Ordering::SeqCst);
        self.inner.stop()
    }
}

pub fn compute_rms_i16(samples: &[i16]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum_sq: f64 = samples
        .iter()
        .map(|&s| {
            let f = s as f64 / 32768.0;
            f * f
        })
        .sum();
    let rms = (sum_sq / samples.len() as f64).sqrt() as f32;
    // Slight perceptual boost so conversational speech fills 0.2..0.85 nicely
    (rms * 3.2).clamp(0.0, 1.0)
}
