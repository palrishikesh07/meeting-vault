import { invoke } from "@tauri-apps/api/core";
import type {
  AppSettings,
  AudioDeviceList,
  DiagnosticsInfo,
  RecorderStatusPayload,
  RecordingSessionMeta,
  ScreenSourceInfo,
  TranscriptSegment,
  WhisperModelInfo,
} from "./types";

export const api = {
  getSettings: () => invoke<AppSettings>("get_settings"),
  saveSettings: (settings: AppSettings) =>
    invoke<void>("save_settings", { settings }),
  getDiagnostics: () => invoke<DiagnosticsInfo>("get_system_diagnostics"),
  listAudioDevices: () => invoke<AudioDeviceList>("list_audio_devices"),
  listScreenSources: () => invoke<ScreenSourceInfo[]>("list_screen_sources"),
  listWhisperModels: () => invoke<WhisperModelInfo[]>("list_whisper_models"),
  downloadWhisperModel: (modelId: string) =>
    invoke<void>("download_whisper_model", { modelId }),
  getRecorderStatus: () =>
    invoke<RecorderStatusPayload>("get_recorder_status"),
  startRecording: (title?: string, screenSourceId?: string) =>
    invoke<string>("start_recording", {
      title: title || null,
      screenSourceId: screenSourceId || null,
    }),
  stopRecording: () => invoke<RecordingSessionMeta>("stop_recording"),
  listSessions: () => invoke<RecordingSessionMeta[]>("list_sessions"),
  getSessionTranscript: (sessionId: string) =>
    invoke<TranscriptSegment[]>("get_session_transcript", { sessionId }),
  retranscribeSession: (sessionId: string) =>
    invoke<void>("retranscribe_session", { sessionId }),
  getVideoUrl: (sessionId: string) =>
    invoke<string>("get_video_url", { sessionId }),
  openPath: (path: string) => invoke<void>("open_path", { path }),
  deleteSession: (sessionId: string) =>
    invoke<void>("delete_session", { sessionId }),
};
