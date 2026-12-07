import { listen } from "@tauri-apps/api/event";
import "./styles.css";
import { api } from "./api";
import type {
  AppSettings,
  AudioDeviceList,
  DiagnosticsInfo,
  ModelDownloadProgress,
  QualityPreset,
  RecorderStatusPayload,
  RecordingSessionMeta,
  ScreenSourceInfo,
  TranscriptSegment,
  TranscriptionProvider,
  WhisperModelInfo,
} from "./types";

type Tab = "record" | "history" | "settings";

interface AppState {
  tab: Tab;
  settings: AppSettings | null;
  diagnostics: DiagnosticsInfo | null;
  audioDevices: AudioDeviceList;
  screenSources: ScreenSourceInfo[];
  models: WhisperModelInfo[];
  status: RecorderStatusPayload;
  sessions: RecordingSessionMeta[];
  selectedSessionId: string | null;
  selectedVideoUrl: string | null;
  selectedTranscript: TranscriptSegment[];
  transcriptFilter: string;
  interviewTitle: string;
  selectedScreenId: string;
  liveSegments: TranscriptSegment[];
  downloadingModel: Record<string, number>;
  error: string | null;
}

const state: AppState = {
  tab: "record",
  settings: null,
  diagnostics: null,
  audioDevices: { microphones: [], systemOutputs: [] },
  screenSources: [],
  models: [],
  status: {
    phase: "idle",
    sessionId: null,
    title: null,
    elapsedSecs: 0,
    micLevel: 0,
    systemLevel: 0,
    progress: 0,
    message: "Ready to record",
  },
  sessions: [],
  selectedSessionId: null,
  selectedVideoUrl: null,
  selectedTranscript: [],
  transcriptFilter: "",
  interviewTitle: "",
  selectedScreenId: "",
  liveSegments: [],
  downloadingModel: {},
  error: null,
};

function esc(str: string): string {
  return str
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");
}

function fmtDuration(secs: number): string {
  const h = Math.floor(secs / 3600);
  const m = Math.floor((secs % 3600) / 60);
  const s = secs % 60;
  return [h, m, s].map((v) => String(v).padStart(2, "0")).join(":");
}

function fmtMs(ms: number): string {
  const total = Math.floor(ms / 1000);
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const s = total % 60;
  if (h > 0) {
    return `${String(h).padStart(2, "0")}:${String(m).padStart(2, "0")}:${String(s).padStart(2, "0")}`;
  }
  return `${String(m).padStart(2, "0")}:${String(s).padStart(2, "0")}`;
}

function fmtBytes(bytes: number): string {
  if (!bytes) return "0 MB";
  const mb = bytes / (1024 * 1024);
  if (mb >= 1024) return `${(mb / 1024).toFixed(2)} GB`;
  return `${mb.toFixed(1)} MB`;
}

function mySpeakerLabel(): string {
  const custom = state.settings?.myName?.trim();
  return custom ? custom : "You";
}

function otherSpeakerLabel(): string {
  const custom = state.settings?.otherName?.trim();
  return custom ? custom : "Other";
}

function speakerClass(speaker: string): string {
  if (speaker === "You" || speaker === mySpeakerLabel()) {
    return "you";
  }
  return "interviewer";
}

function activeModelReady(): boolean {
  if (!state.settings) return false;
  if (state.settings.transcriptionProvider !== "local") return true;
  const m = state.models.find((x) => x.id === state.settings!.whisperModel);
  return Boolean(m?.downloaded);
}

/** Fast live update of timer, meters, and status progress without re-rendering inputs */
function updateLiveTelemetryDOM(): void {
  const timerEl = document.getElementById("live-timer");
  if (timerEl) {
    timerEl.textContent = fmtDuration(state.status.elapsedSecs);
    timerEl.classList.toggle("recording", state.status.phase === "recording");
  }
  const micBar = document.getElementById("mic-meter-fill");
  if (micBar) {
    micBar.style.width = `${Math.round(state.status.micLevel * 100)}%`;
  }
  const sysBar = document.getElementById("sys-meter-fill");
  if (sysBar) {
    sysBar.style.width = `${Math.round(state.status.systemLevel * 100)}%`;
  }
  const msgEl = document.getElementById("phase-message");
  if (msgEl) {
    msgEl.textContent = state.status.message;
  }
  const progEl = document.getElementById("phase-progress-fill");
  if (progEl) {
    progEl.style.width = `${Math.round(state.status.progress * 100)}%`;
  }
}

async function refreshAll(): Promise<void> {
  try {
    const [settings, diagnostics, audioDevices, screenSources, models, status, sessions] =
      await Promise.all([
        api.getSettings(),
        api.getDiagnostics(),
        api.listAudioDevices(),
        api.listScreenSources(),
        api.listWhisperModels(),
        api.getRecorderStatus(),
        api.listSessions(),
      ]);

    state.settings = settings;
    state.diagnostics = diagnostics;
    state.audioDevices = audioDevices;
    state.screenSources = screenSources;
    state.models = models;
    state.status = status;
    state.sessions = sessions;

    if (!state.selectedScreenId && screenSources.length > 0) {
      state.selectedScreenId = screenSources[0].id;
    }
    if (sessions.length > 0 && !state.selectedSessionId) {
      await selectSession(sessions[0].id);
    }
  } catch (err) {
    state.error = String(err);
  }
  render();
}

async function selectSession(sessionId: string): Promise<void> {
  state.selectedSessionId = sessionId;
  try {
    const [transcript, videoUrl] = await Promise.all([
      api.getSessionTranscript(sessionId),
      api.getVideoUrl(sessionId),
    ]);
    state.selectedTranscript = transcript;
    state.selectedVideoUrl = videoUrl;
  } catch {
    state.selectedTranscript = [];
    state.selectedVideoUrl = null;
  }
}

async function saveSettingsPatch(patch: Partial<AppSettings>): Promise<void> {
  if (!state.settings) return;
  const next = { ...state.settings, ...patch };
  state.settings = next;
  try {
    await api.saveSettings(next);
  } catch (err) {
    state.error = String(err);
  }
  render();
}

async function handleDownloadModel(modelId: string): Promise<void> {
  state.error = null;
  state.downloadingModel[modelId] = 0.01;
  render();
  try {
    await api.downloadWhisperModel(modelId);
    delete state.downloadingModel[modelId];
    state.models = await api.listWhisperModels();
  } catch (err) {
    delete state.downloadingModel[modelId];
    state.error = `Model download failed: ${err}`;
  }
  render();
}

function renderTopbar(): string {
  const d = state.diagnostics;
  const hw = d?.hasVaapiHwAccel ? "VAAPI HW" : "x264";
  const envLabel = d ? `${d.os} · ${d.displayServer} · ${hw}` : "Loading...";
  const isRec = state.status.phase === "recording";

  return `
    <header class="topbar">
      <div class="brand">
        <span class="brand-dot ${isRec ? "pulse" : ""}"></span>
        <span class="brand-title">MeetingVault</span>
        <span class="diag-pill">${esc(envLabel)}</span>
      </div>
      <nav class="nav-tabs">
        <button class="nav-tab ${state.tab === "record" ? "active" : ""}" data-tab="record">Record</button>
        <button class="nav-tab ${state.tab === "history" ? "active" : ""}" data-tab="history">
          History & Transcripts (${state.sessions.length})
        </button>
        <button class="nav-tab ${state.tab === "settings" ? "active" : ""}" data-tab="settings">Settings & AI</button>
      </nav>
    </header>
  `;
}

function renderRecordTab(): string {
  const s = state.settings;
  if (!s) return `<div class="empty-state">Loading recorder settings...</div>`;

  const phase = state.status.phase;
  const isIdle = phase === "idle";
  const isRecording = phase === "recording";
  const isBusy = phase === "starting" || phase === "finalizing" || phase === "transcribing";

  const modelReady = activeModelReady();
  const curModel = state.models.find((m) => m.id === s.whisperModel);
  const dlProgress = state.downloadingModel[s.whisperModel];

  const diagWarnings: string[] = [];
  if (state.diagnostics && !state.diagnostics.hasFfmpeg) {
    diagWarnings.push("ffmpeg not found on PATH (sudo apt install ffmpeg)");
  }
  if (state.diagnostics && state.diagnostics.os === "linux" && !state.diagnostics.hasParec) {
    diagWarnings.push("parec not found (sudo apt install pulseaudio-utils)");
  }

  return `
    <div class="record-layout">
      ${
        diagWarnings.length > 0
          ? `<div class="error-toast">Missing system dependency: ${esc(diagWarnings.join(" | "))}</div>`
          : ""
      }

      <div class="card hero-card">
        <div class="hero-top">
          <div class="title-input-wrap">
            <label class="label" for="interview-title">Meeting / Interview Title</label>
            <input
              id="interview-title"
              type="text"
              placeholder="e.g. Acme — Architecture Sync or Interview"
              value="${esc(state.interviewTitle)}"
              ${!isIdle ? "disabled" : ""}
            />
          </div>
          <div class="timer-box">
            <div id="live-timer" class="timer-display ${isRecording ? "recording" : ""}">
              ${fmtDuration(state.status.elapsedSecs)}
            </div>
            ${
              isRecording
                ? `<button id="btn-stop" class="btn btn-stop">Stop & Transcribe</button>`
                : `<button id="btn-start" class="btn btn-record" ${isBusy ? "disabled" : ""}>
                    ${phase === "starting" ? "Picking Screen..." : isBusy ? "Processing..." : "Start Recording"}
                  </button>`
            }
          </div>
        </div>

        <div class="status-banner">
          <span id="phase-message">${esc(state.status.message)}</span>
          ${
            s.autoTranscribe
              ? modelReady
                ? `<span class="badge badge-ok">AI Ready (${esc(s.transcriptionProvider === "local" ? s.whisperModel : s.transcriptionProvider)})</span>`
                : `<span class="badge badge-warn">Model Not Downloaded</span>`
              : `<span class="badge">Auto-transcribe Off</span>`
          }
        </div>
        ${
          phase === "finalizing" || phase === "transcribing"
            ? `<div class="progress-bar-wrap"><div id="phase-progress-fill" class="progress-bar-fill" style="width:${Math.round(state.status.progress * 100)}%"></div></div>`
            : ""
        }
      </div>

      ${
        s.autoTranscribe && s.transcriptionProvider === "local" && !modelReady && curModel
          ? `
          <div class="card" style="display:flex;align-items:center;justify-content:space-between;gap:14px;flex-wrap:wrap;">
            <div>
              <div style="font-weight:600;margin-bottom:3px;">Offline Whisper Model Required (${esc(curModel.label)})</div>
              <div style="font-size:12px;color:var(--muted);">
                Download once for 100% private, offline interview transcripts with speaker labels.
              </div>
              ${
                dlProgress !== undefined
                  ? `<div class="progress-bar-wrap" style="margin-top:8px;"><div class="progress-bar-fill" style="width:${Math.round(dlProgress * 100)}%"></div></div>`
                  : ""
              }
            </div>
            <button
              class="btn btn-primary"
              data-download-model="${esc(curModel.id)}"
              ${dlProgress !== undefined ? "disabled" : ""}
            >
              ${dlProgress !== undefined ? `Downloading ${Math.round(dlProgress * 100)}%` : `Download (${curModel.sizeMb} MB)`}
            </button>
          </div>
        `
          : ""
      }

      <div class="grid-2">
        <div class="card">
          <div class="channel-header">
            <div class="channel-title">
              <span class="badge badge-interviewer">${esc(otherSpeakerLabel())}</span>
              <span>System Audio</span>
            </div>
            <label class="toggle-switch">
              <input id="chk-sys" type="checkbox" ${s.recordSystemAudio ? "checked" : ""} ${!isIdle ? "disabled" : ""} />
              <span>Enabled</span>
            </label>
          </div>
          <select id="sel-sys-dev" ${!isIdle || !s.recordSystemAudio ? "disabled" : ""}>
            <option value="">Auto (Active Speakers / Headphones)</option>
            ${state.audioDevices.systemOutputs
              .map(
                (d) =>
                  `<option value="${esc(d.id)}" ${s.systemDeviceId === d.id ? "selected" : ""}>${esc(d.name)}${d.isDefault ? " (Default)" : ""}</option>`
              )
              .join("")}
          </select>
          <input
            id="inp-other-name"
            type="text"
            style="margin-top:8px;"
            placeholder="Other speaker name (default: Other)"
            value="${esc(s.otherName || "")}"
            ${!isIdle ? "disabled" : ""}
          />
          <div class="meter-track"><div id="sys-meter-fill" class="meter-fill sys" style="width:${Math.round(state.status.systemLevel * 100)}%"></div></div>
        </div>

        <div class="card">
          <div class="channel-header">
            <div class="channel-title">
              <span class="badge badge-you">${esc(mySpeakerLabel())}</span>
              <span>Microphone</span>
            </div>
            <label class="toggle-switch">
              <input id="chk-mic" type="checkbox" ${s.recordMic ? "checked" : ""} ${!isIdle ? "disabled" : ""} />
              <span>Enabled</span>
            </label>
          </div>
          <select id="sel-mic-dev" ${!isIdle || !s.recordMic ? "disabled" : ""}>
            <option value="">Auto (Default Microphone)</option>
            ${state.audioDevices.microphones
              .map(
                (d) =>
                  `<option value="${esc(d.id)}" ${s.micDeviceId === d.id ? "selected" : ""}>${esc(d.name)}${d.isDefault ? " (Default)" : ""}</option>`
              )
              .join("")}
          </select>
          <input
            id="inp-my-name"
            type="text"
            style="margin-top:8px;"
            placeholder="Your name (default: You)"
            value="${esc(s.myName || "")}"
            ${!isIdle ? "disabled" : ""}
          />
          <div class="meter-track"><div id="mic-meter-fill" class="meter-fill mic" style="width:${Math.round(state.status.micLevel * 100)}%"></div></div>
        </div>
      </div>

      <div class="card">
        <div class="grid-2">
          <div>
            <label class="label" for="sel-screen">Screen / Window Source</label>
            <select id="sel-screen" ${!isIdle ? "disabled" : ""}>
              ${state.screenSources
                .map(
                  (src) =>
                    `<option value="${esc(src.id)}" ${state.selectedScreenId === src.id ? "selected" : ""}>${esc(src.name)}</option>`
                )
                .join("")}
            </select>
          </div>
          <div>
            <label class="label">Quality & Footprint Preset</label>
            <div class="preset-row">
              ${(["lightweight", "balanced", "high"] as QualityPreset[])
                .map((q) => {
                  const label =
                    q === "lightweight"
                      ? "Lightweight (720p · 15fps)"
                      : q === "balanced"
                      ? "Balanced (1080p · 15fps)"
                      : "High (Native · 30fps)";
                  return `<button class="preset-chip ${s.quality === q ? "active" : ""}" data-preset="${q}" ${!isIdle ? "disabled" : ""}>${label}</button>`;
                })
                .join("")}
            </div>
          </div>
        </div>
        <div class="grid-2" style="margin-top:14px;padding-top:12px;border-top:1px solid var(--border);align-items:end;">
          <div style="display:flex;flex-direction:column;gap:8px;">
            <label class="toggle-switch">
              <input id="chk-live-tx" type="checkbox" ${s.liveTranscribe ? "checked" : ""} ${!isIdle ? "disabled" : ""} />
              <span>Live Transcript (appends lines every few seconds while recording)</span>
            </label>
            <label class="toggle-switch">
              <input id="chk-separate-av" type="checkbox" ${!s.muxAudioIntoVideo ? "checked" : ""} ${!isIdle ? "disabled" : ""} />
              <span>Keep Video & Audio Separate (video.mp4 + mic.wav + system.wav)</span>
            </label>
          </div>
          <div>
            <label class="label" for="inp-append-path">Also Append Live Transcript To File (Optional)</label>
            <input
              id="inp-append-path"
              type="text"
              placeholder="e.g. /home/dell/Documents/all-interviews-transcript.txt"
              value="${esc(s.appendTranscriptPath || "")}"
              ${!isIdle ? "disabled" : ""}
            />
          </div>
        </div>
      </div>

      ${
        isRecording || state.liveSegments.length > 0
          ? `<div class="card">
              <div class="channel-header" style="margin-bottom:8px;">
                <span class="label" style="margin:0;">Live Transcript Feed (Appending to transcript.txt)</span>
                <span class="badge badge-ok">${state.liveSegments.length} lines</span>
              </div>
              <div id="live-tx-feed" class="live-tx-feed">
                ${
                  state.liveSegments.length === 0
                    ? `<div style="color:var(--muted);font-size:12px;">Listening for speech...</div>`
                    : state.liveSegments
                        .map(
                          (seg) => `
                      <div class="segment-row">
                        <span class="seg-time">${fmtMs(seg.startMs)}</span>
                        <span class="seg-speaker ${speakerClass(seg.speaker)}">${esc(seg.speaker)}</span>
                        <span class="seg-text">${esc(seg.text)}</span>
                      </div>`
                        )
                        .join("")
                }
              </div>
            </div>`
          : ""
      }
    </div>
  `;
}

function renderHistoryTab(): string {
  const selected = state.sessions.find((x) => x.id === state.selectedSessionId) || null;
  const query = state.transcriptFilter.trim().toLowerCase();
  const filteredSegments = query
    ? state.selectedTranscript.filter(
        (seg) =>
          seg.text.toLowerCase().includes(query) ||
          seg.speaker.toLowerCase().includes(query)
      )
    : state.selectedTranscript;

  return `
    <div class="history-layout">
      <div class="session-list">
        ${
          state.sessions.length === 0
            ? `<div class="card empty-state">No interviews recorded yet.</div>`
            : state.sessions
                .map(
                  (sess) => `
                <div class="session-item ${sess.id === state.selectedSessionId ? "active" : ""}" data-session="${esc(sess.id)}">
                  <div class="session-title">${esc(sess.title)}</div>
                  <div class="session-meta">
                    <span>${new Date(sess.createdAt).toLocaleString()}</span>
                    <span>${fmtDuration(sess.durationSecs)}</span>
                  </div>
                  <div class="session-meta" style="margin-top:4px;">
                    <span>${fmtBytes(sess.fileSizeBytes)}</span>
                    <span>${sess.segmentsCount} lines · ${esc(sess.transcriptionStatus)}</span>
                  </div>
                </div>
              `
                )
                .join("")
        }
      </div>

      <div class="transcript-panel">
        ${
          !selected
            ? `<div class="empty-state">Select a recorded interview to view video and transcript.</div>`
            : `
          <div class="transcript-header">
            <div style="display:flex;justify-content:space-between;align-items:center;gap:12px;flex-wrap:wrap;">
              <div>
                <div style="font-size:16px;font-weight:700;">${esc(selected.title)}</div>
                <div style="font-size:12px;color:var(--muted);">
                  ${fmtDuration(selected.durationSecs)} · ${fmtBytes(selected.fileSizeBytes)} · ${selected.segmentsCount} transcript segments
                </div>
              </div>
              <div class="transcript-actions">
                ${
                  selected.videoPath
                    ? `<button class="btn btn-primary btn-sm" data-open-path="${esc(selected.videoPath)}">Play Video</button>`
                    : ""
                }
                <button class="btn btn-ghost btn-sm" data-open-path="${esc(selected.folderPath)}">Open Folder</button>
                ${
                  selected.transcriptTxtPath
                    ? `<button class="btn btn-ghost btn-sm" data-open-path="${esc(selected.transcriptTxtPath)}">Open .txt</button>`
                    : ""
                }
                ${
                  selected.transcriptMdPath
                    ? `<button class="btn btn-ghost btn-sm" data-open-path="${esc(selected.transcriptMdPath)}">Open .md</button>`
                    : ""
                }
                <button class="btn btn-ghost btn-sm" id="btn-copy-transcript">Copy Transcript</button>
                <button class="btn btn-ghost btn-sm" data-retranscribe="${esc(selected.id)}">Re-transcribe</button>
                <button class="btn btn-danger-ghost btn-sm" data-delete-session="${esc(selected.id)}">Delete</button>
              </div>
            </div>
            <input
              id="transcript-search"
              type="text"
              placeholder="Search questions, keywords, or answers in transcript..."
              value="${esc(state.transcriptFilter)}"
            />
          </div>
          ${
            selected.videoPath && state.selectedVideoUrl
              ? `<div class="video-preview-wrap">
                  <video id="interview-video" controls preload="metadata" src="${esc(state.selectedVideoUrl)}"></video>
                </div>`
              : ""
          }
          <div class="transcript-body">
            ${
              filteredSegments.length === 0
                ? `<div class="empty-state">${
                    state.selectedTranscript.length === 0
                      ? "No transcript segments available yet. Click Re-transcribe if needed."
                      : "No lines match your search."
                  }</div>`
                : filteredSegments
                    .map(
                      (seg) => `
                  <div class="segment-row">
                    <button class="seg-time seg-seek-btn" data-seek-ms="${seg.startMs}" title="Jump video to ${fmtMs(seg.startMs)}">${fmtMs(seg.startMs)}</button>
                    <span class="seg-speaker ${speakerClass(seg.speaker)}">${esc(seg.speaker)}</span>
                    <span class="seg-text">${esc(seg.text)}</span>
                  </div>
                `
                    )
                    .join("")
            }
          </div>
        `
        }
      </div>
    </div>
  `;
}

function renderSettingsTab(): string {
  const s = state.settings;
  if (!s) return `<div class="empty-state">Loading settings...</div>`;

  return `
    <div class="settings-grid">
      <div class="card">
        <h3 style="margin-top:0;">Recording & Storage</h3>
        <div class="grid-2">
          <div>
            <label class="label" for="set-outdir">Output Folder</label>
            <input id="set-outdir" type="text" value="${esc(s.outputDir)}" />
          </div>
          <div>
            <label class="label" for="set-fps">Frame Rate (FPS)</label>
            <select id="set-fps">
              ${[15, 24, 30]
                .map((f) => `<option value="${f}" ${s.fps === f ? "selected" : ""}>${f} fps${f === 15 ? " (Recommended for Interviews)" : ""}</option>`)
                .join("")}
            </select>
          </div>
          <div>
            <label class="label" for="set-maxh">Max Video Height</label>
            <select id="set-maxh">
              <option value="720" ${s.maxHeight === 720 ? "selected" : ""}>720p (Smallest files)</option>
              <option value="1080" ${s.maxHeight === 1080 ? "selected" : ""}>1080p (Balanced)</option>
              <option value="0" ${s.maxHeight === null ? "selected" : ""}>Native Monitor Resolution</option>
            </select>
          </div>
          <div>
            <label class="label" for="set-lang">Interview Language</label>
            <select id="set-lang">
              <option value="en" ${s.language === "en" ? "selected" : ""}>English (en)</option>
              <option value="auto" ${s.language === "auto" ? "selected" : ""}>Auto-detect</option>
              <option value="hi" ${s.language === "hi" ? "selected" : ""}>Hindi (hi)</option>
              <option value="es" ${s.language === "es" ? "selected" : ""}>Spanish (es)</option>
            </select>
          </div>
        </div>
      </div>

      <div class="card">
        <div style="display:flex;justify-content:space-between;align-items:center;margin-bottom:12px;">
          <h3 style="margin:0;">Transcription Engine</h3>
          <label class="toggle-switch">
            <input id="set-autotranscribe" type="checkbox" ${s.autoTranscribe ? "checked" : ""} />
            <span>Auto-transcribe after stopping</span>
          </label>
        </div>

        <div class="grid-2" style="margin-bottom:14px;">
          <div>
            <label class="label" for="set-provider">Provider</label>
            <select id="set-provider">
              <option value="local" ${s.transcriptionProvider === "local" ? "selected" : ""}>Local Offline Whisper (Private, Free)</option>
              <option value="groq" ${s.transcriptionProvider === "groq" ? "selected" : ""}>Groq Whisper API (Ultra-fast Cloud)</option>
              <option value="openAi" ${s.transcriptionProvider === "openAi" ? "selected" : ""}>OpenAI Whisper API (Cloud)</option>
            </select>
          </div>
          <div>
            <label class="label" for="set-apikey">API Key (Only for Cloud Providers)</label>
            <input
              id="set-apikey"
              type="password"
              placeholder="${s.transcriptionProvider === "local" ? "Not needed for Local Whisper" : "sk-... or gsk_..."}"
              value="${esc(s.apiKey || "")}"
              ${s.transcriptionProvider === "local" ? "disabled" : ""}
            />
          </div>
        </div>

        <label class="label">Local Offline Whisper Models</label>
        <div style="display:flex;flex-direction:column;gap:8px;">
          ${state.models
            .map((m) => {
              const dl = state.downloadingModel[m.id];
              const isSelected = s.whisperModel === m.id;
              return `
              <div class="model-row">
                <div style="flex:1;">
                  <div style="font-weight:600;display:flex;align-items:center;gap:8px;">
                    <span>${esc(m.label)}</span>
                    ${m.downloaded ? `<span class="badge badge-ok">Downloaded</span>` : `<span class="badge">Not Downloaded</span>`}
                    ${isSelected ? `<span class="badge badge-interviewer">Active</span>` : ""}
                  </div>
                  <div style="font-size:12px;color:var(--muted);margin-top:2px;">${esc(m.description)}</div>
                  ${
                    dl !== undefined
                      ? `<div class="progress-bar-wrap"><div class="progress-bar-fill" style="width:${Math.round(dl * 100)}%"></div></div>`
                      : ""
                  }
                </div>
                <div style="display:flex;gap:8px;">
                  ${
                    !isSelected
                      ? `<button class="btn btn-ghost btn-sm" data-select-model="${esc(m.id)}">Use Model</button>`
                      : ""
                  }
                  <button
                    class="btn ${m.downloaded ? "btn-ghost" : "btn-primary"} btn-sm"
                    data-download-model="${esc(m.id)}"
                    ${dl !== undefined ? "disabled" : ""}
                  >
                    ${dl !== undefined ? `${Math.round(dl * 100)}%` : m.downloaded ? "Re-download" : `Download (${m.sizeMb} MB)`}
                  </button>
                </div>
              </div>
            `;
            })
            .join("")}
        </div>
      </div>
    </div>
  `;
}

function render(): void {
  const root = document.getElementById("app");
  if (!root) return;

  const body =
    state.tab === "record"
      ? renderRecordTab()
      : state.tab === "history"
      ? renderHistoryTab()
      : renderSettingsTab();

  root.innerHTML = `
    ${renderTopbar()}
    <main class="main-content">
      ${
        state.error
          ? `<div class="error-toast" style="max-width:900px;margin:0 auto 14px auto;">
              <span>${esc(state.error)}</span>
              <button id="btn-dismiss-err" class="btn btn-ghost btn-sm">Dismiss</button>
            </div>`
          : ""
      }
      ${body}
    </main>
  `;

  bindEvents();
}

function bindEvents(): void {
  document.querySelectorAll<HTMLElement>("[data-tab]").forEach((el) => {
    el.addEventListener("click", () => {
      state.tab = el.dataset.tab as Tab;
      render();
    });
  });

  document.getElementById("btn-dismiss-err")?.addEventListener("click", () => {
    state.error = null;
    render();
  });

  const titleInput = document.getElementById("interview-title") as HTMLInputElement | null;
  titleInput?.addEventListener("input", () => {
    state.interviewTitle = titleInput.value;
  });

  document.getElementById("btn-start")?.addEventListener("click", async () => {
    state.error = null;
    state.liveSegments = [];
    try {
      if (state.settings) {
        const myInp = document.getElementById("inp-my-name") as HTMLInputElement | null;
        const otherInp = document.getElementById("inp-other-name") as HTMLInputElement | null;
        const nextMy = myInp ? myInp.value.trim() || null : state.settings.myName;
        const nextOther = otherInp ? otherInp.value.trim() || null : state.settings.otherName;
        if (nextMy !== state.settings.myName || nextOther !== state.settings.otherName) {
          state.settings = { ...state.settings, myName: nextMy, otherName: nextOther };
          await api.saveSettings(state.settings);
        }
      }
      await api.startRecording(state.interviewTitle.trim() || undefined, state.selectedScreenId || undefined);
    } catch (err) {
      state.error = String(err);
      render();
    }
  });

  document.getElementById("btn-stop")?.addEventListener("click", async () => {
    state.error = null;
    try {
      const meta = await api.stopRecording();
      state.sessions = await api.listSessions();
      await selectSession(meta.id);
      state.tab = "history";
      render();
    } catch (err) {
      state.error = String(err);
      render();
    }
  });

  document.getElementById("chk-sys")?.addEventListener("change", (e) => {
    const checked = (e.target as HTMLInputElement).checked;
    void saveSettingsPatch({ recordSystemAudio: checked });
  });

  document.getElementById("chk-mic")?.addEventListener("change", (e) => {
    const checked = (e.target as HTMLInputElement).checked;
    void saveSettingsPatch({ recordMic: checked });
  });

  document.getElementById("sel-sys-dev")?.addEventListener("change", (e) => {
    const val = (e.target as HTMLSelectElement).value;
    void saveSettingsPatch({ systemDeviceId: val || null });
  });

  document.getElementById("sel-mic-dev")?.addEventListener("change", (e) => {
    const val = (e.target as HTMLSelectElement).value;
    void saveSettingsPatch({ micDeviceId: val || null });
  });

  document.getElementById("inp-other-name")?.addEventListener("change", (e) => {
    const val = (e.target as HTMLInputElement).value.trim();
    void saveSettingsPatch({ otherName: val || null });
  });

  document.getElementById("inp-my-name")?.addEventListener("change", (e) => {
    const val = (e.target as HTMLInputElement).value.trim();
    void saveSettingsPatch({ myName: val || null });
  });

  document.getElementById("chk-live-tx")?.addEventListener("change", (e) => {
    const checked = (e.target as HTMLInputElement).checked;
    void saveSettingsPatch({ liveTranscribe: checked });
  });

  document.getElementById("chk-separate-av")?.addEventListener("change", (e) => {
    const separate = (e.target as HTMLInputElement).checked;
    void saveSettingsPatch({ muxAudioIntoVideo: !separate });
  });

  document.getElementById("inp-append-path")?.addEventListener("change", (e) => {
    const val = (e.target as HTMLInputElement).value.trim();
    void saveSettingsPatch({ appendTranscriptPath: val || null });
  });

  document.getElementById("sel-screen")?.addEventListener("change", (e) => {
    state.selectedScreenId = (e.target as HTMLSelectElement).value;
  });

  document.querySelectorAll<HTMLElement>("[data-preset]").forEach((btn) => {
    btn.addEventListener("click", () => {
      const quality = btn.dataset.preset as QualityPreset;
      const patch: Partial<AppSettings> =
        quality === "lightweight"
          ? { quality, fps: 15, maxHeight: 720 }
          : quality === "balanced"
          ? { quality, fps: 15, maxHeight: 1080 }
          : { quality, fps: 30, maxHeight: null };
      void saveSettingsPatch(patch);
    });
  });

  document.querySelectorAll<HTMLElement>("[data-download-model]").forEach((btn) => {
    btn.addEventListener("click", () => {
      const id = btn.dataset.downloadModel;
      if (id) void handleDownloadModel(id);
    });
  });

  document.querySelectorAll<HTMLElement>("[data-select-model]").forEach((btn) => {
    btn.addEventListener("click", () => {
      const id = btn.dataset.selectModel;
      if (id) void saveSettingsPatch({ whisperModel: id });
    });
  });

  document.querySelectorAll<HTMLElement>("[data-session]").forEach((el) => {
    el.addEventListener("click", async () => {
      const id = el.dataset.session;
      if (!id) return;
      await selectSession(id);
      render();
    });
  });

  document.querySelectorAll<HTMLElement>("[data-seek-ms]").forEach((el) => {
    el.addEventListener("click", () => {
      const ms = Number(el.dataset.seekMs || "0");
      const vid = document.getElementById("interview-video") as HTMLVideoElement | null;
      if (vid) {
        vid.currentTime = ms / 1000;
        void vid.play().catch(() => {});
      }
    });
  });

  document.querySelectorAll<HTMLElement>("[data-open-path]").forEach((el) => {
    el.addEventListener("click", async () => {
      const path = el.dataset.openPath;
      if (!path) return;
      try {
        await api.openPath(path);
      } catch (err) {
        state.error = String(err);
        render();
      }
    });
  });

  document.getElementById("btn-copy-transcript")?.addEventListener("click", async () => {
    const text = state.selectedTranscript
      .map((seg) => `[${fmtMs(seg.startMs)}] ${seg.speaker}: ${seg.text}`)
      .join("\n");
    await navigator.clipboard.writeText(text);
    const btn = document.getElementById("btn-copy-transcript");
    if (btn) btn.textContent = "Copied!";
  });

  document.querySelectorAll<HTMLElement>("[data-retranscribe]").forEach((el) => {
    el.addEventListener("click", async () => {
      const id = el.dataset.retranscribe;
      if (!id) return;
      state.error = null;
      try {
        await api.retranscribeSession(id);
        state.sessions = await api.listSessions();
        await selectSession(id);
        render();
      } catch (err) {
        state.error = String(err);
        render();
      }
    });
  });

  document.querySelectorAll<HTMLElement>("[data-delete-session]").forEach((el) => {
    el.addEventListener("click", async () => {
      const id = el.dataset.deleteSession;
      if (!id) return;
      try {
        await api.deleteSession(id);
        state.sessions = await api.listSessions();
        const nextId = state.sessions[0]?.id ?? null;
        if (nextId) {
          await selectSession(nextId);
        } else {
          state.selectedSessionId = null;
          state.selectedVideoUrl = null;
          state.selectedTranscript = [];
        }
        render();
      } catch (err) {
        state.error = String(err);
        render();
      }
    });
  });

  const searchEl = document.getElementById("transcript-search") as HTMLInputElement | null;
  searchEl?.addEventListener("input", () => {
    state.transcriptFilter = searchEl.value;
    const pos = searchEl.selectionStart ?? searchEl.value.length;
    render();
    const next = document.getElementById("transcript-search") as HTMLInputElement | null;
    if (next) {
      next.focus();
      next.setSelectionRange(pos, pos);
    }
  });

  // Settings form bindings
  document.getElementById("set-outdir")?.addEventListener("change", (e) => {
    void saveSettingsPatch({ outputDir: (e.target as HTMLInputElement).value });
  });
  document.getElementById("set-fps")?.addEventListener("change", (e) => {
    void saveSettingsPatch({ fps: Number((e.target as HTMLSelectElement).value) });
  });
  document.getElementById("set-maxh")?.addEventListener("change", (e) => {
    const v = Number((e.target as HTMLSelectElement).value);
    void saveSettingsPatch({ maxHeight: v === 0 ? null : v });
  });
  document.getElementById("set-lang")?.addEventListener("change", (e) => {
    void saveSettingsPatch({ language: (e.target as HTMLSelectElement).value });
  });
  document.getElementById("set-autotranscribe")?.addEventListener("change", (e) => {
    void saveSettingsPatch({ autoTranscribe: (e.target as HTMLInputElement).checked });
  });
  document.getElementById("set-provider")?.addEventListener("change", (e) => {
    void saveSettingsPatch({
      transcriptionProvider: (e.target as HTMLSelectElement).value as TranscriptionProvider,
    });
  });
  document.getElementById("set-apikey")?.addEventListener("change", (e) => {
    const v = (e.target as HTMLInputElement).value.trim();
    void saveSettingsPatch({ apiKey: v || null });
  });
}

async function init(): Promise<void> {
  await listen<RecorderStatusPayload>("recorder-status", (ev) => {
    const prevPhase = state.status.phase;
    state.status = ev.payload;
    if (prevPhase !== ev.payload.phase) {
      render();
    } else {
      updateLiveTelemetryDOM();
    }
  });

  let lastDlRender = 0;
  await listen<ModelDownloadProgress>("model-download-progress", (ev) => {
    state.downloadingModel[ev.payload.modelId] = ev.payload.progress;
    const now = Date.now();
    if (now - lastDlRender > 200 || ev.payload.progress >= 0.99) {
      lastDlRender = now;
      render();
    }
  });

  await listen<TranscriptSegment>("live-transcript-segment", (ev) => {
    state.liveSegments.push(ev.payload);
    if (state.tab === "record") {
      const feed = document.getElementById("live-tx-feed");
      if (feed) {
        if (state.liveSegments.length === 1) {
          feed.innerHTML = "";
        }
        const row = document.createElement("div");
        row.className = "segment-row";
        row.innerHTML = `
          <span class="seg-time">${fmtMs(ev.payload.startMs)}</span>
          <span class="seg-speaker ${speakerClass(ev.payload.speaker)}">${esc(ev.payload.speaker)}</span>
          <span class="seg-text">${esc(ev.payload.text)}</span>
        `;
        feed.appendChild(row);
        feed.scrollTop = feed.scrollHeight;
      } else {
        render();
      }
    }
  });

  await listen<RecordingSessionMeta>("session-completed", async (ev) => {
    state.sessions = await api.listSessions();
    await selectSession(ev.payload.id);
    render();
  });

  await refreshAll();
}

void init();
