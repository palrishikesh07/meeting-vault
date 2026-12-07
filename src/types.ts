export type QualityPreset = "lightweight" | "balanced" | "high";
export type TranscriptionProvider = "local" | "openAi" | "groq";
export type RecorderPhase =
  | "idle"
  | "starting"
  | "recording"
  | "finalizing"
  | "transcribing";

export interface AppSettings {
  outputDir: string;
  fps: number;
  quality: QualityPreset;
  maxHeight: number | null;
  recordMic: boolean;
  recordSystemAudio: boolean;
  micDeviceId: string | null;
  systemDeviceId: string | null;
  autoTranscribe: boolean;
  liveTranscribe: boolean;
  muxAudioIntoVideo: boolean;
  appendTranscriptPath: string | null;
  myName: string | null;
  otherName: string | null;
  whisperModel: string;
  transcriptionProvider: TranscriptionProvider;
  apiKey: string | null;
  language: string;
}

export interface DiagnosticsInfo {
  os: string;
  displayServer: string;
  hasFfmpeg: boolean;
  hasGstreamerPipewire: boolean;
  hasParec: boolean;
  hasVaapiHwAccel: boolean;
}

export interface AudioDeviceInfo {
  id: string;
  name: string;
  isDefault: boolean;
  kind: "microphone" | "systemOutput";
}

export interface AudioDeviceList {
  microphones: AudioDeviceInfo[];
  systemOutputs: AudioDeviceInfo[];
}

export interface ScreenSourceInfo {
  id: string;
  name: string;
  requiresPortalPicker: boolean;
}

export interface WhisperModelInfo {
  id: string;
  label: string;
  sizeMb: number;
  filename: string;
  url: string;
  downloaded: boolean;
  description: string;
}

export interface RecorderStatusPayload {
  phase: RecorderPhase;
  sessionId: string | null;
  title: string | null;
  elapsedSecs: number;
  micLevel: number;
  systemLevel: number;
  progress: number;
  message: string;
}

export interface TranscriptSegment {
  speaker: string;
  startMs: number;
  endMs: number;
  text: string;
}

export interface RecordingSessionMeta {
  id: string;
  title: string;
  createdAt: string;
  durationSecs: number;
  folderPath: string;
  videoPath: string | null;
  transcriptTxtPath: string | null;
  transcriptMdPath: string | null;
  transcriptSrtPath: string | null;
  hasMicAudio: boolean;
  hasSystemAudio: boolean;
  transcriptionStatus: string;
  fileSizeBytes: number;
  segmentsCount: number;
}

export interface ModelDownloadProgress {
  modelId: string;
  progress: number;
  downloadedBytes: number;
  totalBytes: number;
}
