# MeetingVault — Cross-Platform Screen Recorder & Live AI Transcript

A lightweight desktop application built with **Rust**, **Tauri v2**, and **embedded `whisper.cpp` (`whisper-rs`)** for recording interviews (**screen/window + interviewer audio + your microphone**) and generating live, timestamped, speaker-attributed transcripts (`transcript.txt`, `transcript.md`, `transcript.srt`).

---

## Features

- **Dual-Channel Audio with Accurate Speaker Labels (`Other` / custom name vs `You` / custom name)**
  - Captures system/headphone output (`Other` or a custom speaker name you enter) and your microphone (`You` or your name) as separate drift-compensated 48 kHz WAV tracks (`system.wav` and `mic.wav`).
  - Produces crisp speaker-labeled transcripts without needing heavy diarization models.
- **Live Appending Transcript (In-Process Rust + `whisper-rs`)**
  - Transcribes new speech chunks every few seconds during the interview and appends them directly to `transcript.txt`, `transcript.md`, and an optional custom append file path.
  - Works 100% offline once a model is downloaded (or optionally via Groq / OpenAI Whisper API).
- **Lightweight Video Recording & Flexible Output**
  - Optimized for live video calls: `15 fps` interview presets (`Lightweight 720p`, `Balanced 1080p`, `High Native`), Intel/AMD VAAPI hardware H.264 on Linux when available, and bounded CPU threads on software `libx264`.
  - Toggle **Keep Video & Audio Separate** (`video.mp4` + `mic.wav` + `system.wav`) or combine automatically into `recording.mp4`.
- **Built-in Review Player**
  - Built-in HTTP byte-range player in **History & Transcripts** with searchable transcripts and click-to-seek timestamps, plus one-click external player launch.

---

## Installation & Setup Guide (All OS)

### Common Tooling (For Building From Source on Any OS)

- **Rust** (stable toolchain): <https://rustup.rs>
- **Node.js** (v20+ LTS): <https://nodejs.org>
- **FFmpeg** (must be on `PATH`)

---

### 1. Ubuntu / Debian Linux (22.04 / 24.04+)

#### A. Install Runtime Dependencies (Required to Run)
```bash
sudo apt update
sudo apt install -y \
  ffmpeg \
  gstreamer1.0-tools \
  gstreamer1.0-pipewire \
  gstreamer1.0-plugins-base \
  gstreamer1.0-plugins-good \
  gstreamer1.0-plugins-bad \
  pulseaudio-utils
```
*(Optional: `sudo apt install -y vlc` if you want VLC as your external video player.)*

#### B. Install Build Dependencies (Required Only When Building From Source)
```bash
sudo apt install -y \
  build-essential \
  cmake \
  pkg-config \
  libclang-dev \
  libwebkit2gtk-4.1-dev \
  libgtk-3-dev \
  libayatana-appindicator3-dev \
  librsvg2-dev \
  libssl-dev
```

#### C. Build & Run on Ubuntu
```bash
# 1. Install frontend packages
npm install

# 2. Run in development mode
npm run tauri dev

# 3. Or build release binary (fast, single executable)
npm run tauri build -- --no-bundle
./src-tauri/target/release/meeting-vault

# 4. Or build .deb / .AppImage installer packages
npm run tauri build
# Install the generated .deb package:
sudo dpkg -i src-tauri/target/release/bundle/deb/*.deb
```

#### Ubuntu Notes
- **Wayland**: Click **Start Recording** and select either your full screen or a specific browser/Zoom/Meet window in the system portal dialog.
- **X11**: You can choose either **Full X11 Display** or **System Screen / Window Picker (Portal)** from the Screen Source dropdown.
- **Bluetooth / Headphones**: PipeWire automatically exposes `<device>.monitor` for your active output headset/speakers. Leave **System Audio** on `Auto` to follow your active audio output.

---

### 2. Windows (Windows 10 / Windows 11)

#### A. Install Prerequisites
1. **Microsoft Visual Studio C++ Build Tools**:
   - Install **Visual Studio Build Tools** with the **"Desktop development with C++"** workload (includes MSVC + Windows SDK + CMake).
   - Also install **LLVM/Clang** (needed by `whisper-rs` bindgen):
     ```powershell
     winget install LLVM.LLVM
     ```
2. **Rust**:
   ```powershell
   winget install Rustlang.Rustup
   ```
   Restart your terminal after installing Rust so `cargo` and `rustc` are on `PATH`.
3. **Node.js (LTS)**:
   ```powershell
   winget install OpenJS.NodeJS.LTS
   ```
4. **FFmpeg** (required on `PATH`):
   ```powershell
   winget install Gyan.FFmpeg
   ```
   Restart your terminal and verify `ffmpeg -version` works.
5. **WebView2 Runtime**: Pre-installed on Windows 11 and modern Windows 10 (if missing, install Microsoft Edge WebView2 Evergreen Bootstrapper).

#### B. Build & Install on Windows
```powershell
# 1. Install frontend dependencies
npm install

# 2. Run in development mode
npm run tauri dev

# 3. Build Windows installer (.msi and .exe setup)
npm run tauri build
```
Installers will be generated in:
- `src-tauri\target\release\bundle\msi\*.msi`
- `src-tauri\target\release\bundle\nsis\*-setup.exe`

#### Windows Notes
- **System / Interviewer Audio**: Uses native **WASAPI Loopback** via `cpal` — no extra virtual audio driver is required. Leave **System Audio** on `Auto` (or choose your headphones/speakers).
- **Screen Capture**: Uses `ffmpeg` `gdigrab` (`Primary Desktop`).

---

### 3. macOS (Apple Silicon M1–M4 & Intel)

#### A. Install Prerequisites
1. **Xcode Command Line Tools**:
   ```bash
   xcode-select --install
   ```
2. **Homebrew** (if not installed): <https://brew.sh>
3. **CMake, LLVM, Node.js, FFmpeg, and BlackHole** (for capturing interviewer/system audio):
   ```bash
   brew install cmake llvm node ffmpeg blackhole-2ch
   ```
4. **Rust**:
   ```bash
   curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
   ```
   Restart your terminal (or run `source "$HOME/.cargo/env"`).

#### B. One-Time macOS Audio Setup (For Interviewer Audio)
macOS does not expose system speaker output directly to apps without a loopback driver. Using **BlackHole 2ch** takes 1 minute:
1. Open **Audio MIDI Setup** (`Cmd + Space` → `Audio MIDI Setup`).
2. Click **`+`** (bottom-left) → **Create Multi-Output Device**.
3. Check **both** your **Headphones / MacBook Speakers** AND **BlackHole 2ch** (enable Drift Correction on BlackHole).
4. Set this **Multi-Output Device** as your macOS Sound Output in **System Settings → Sound** before your interview.
5. Inside **MeetingVault**, select **BlackHole 2ch (Loopback)** under **System Audio** and your microphone under **Microphone**.

#### C. Grant macOS Permissions
When you first launch MeetingVault (or run from Terminal during `dev`):
- Allow **Screen & System Audio Recording** in **System Settings → Privacy & Security → Screen Recording**.
- Allow **Microphone** in **System Settings → Privacy & Security → Microphone**.

#### D. Build & Install on macOS
```bash
# 1. Install frontend dependencies
npm install

# 2. Run in development mode
npm run tauri dev

# 3. Build macOS .app & .dmg installer
npm run tauri build
```
The `.dmg` installer and `.app` bundle will be created under:
- `src-tauri/target/release/bundle/dmg/*.dmg`
- `src-tauri/target/release/bundle/macos/MeetingVault.app`

---

## First-Time App Setup (Before Your Interview)

1. Launch **MeetingVault**.
2. On the **Record** tab, click **Download (142 MB)** to download the offline `base.en` Whisper model (stored locally; works offline afterward).
3. Test your devices:
   - **System Audio (Interviewer)**: `Auto` (Ubuntu/Windows) or `BlackHole 2ch` (macOS).
   - **Microphone (You)**: `Auto` or your preferred mic.
4. Recommended preset for interviews: **Balanced (`1080p · 15fps`)** or **Lightweight (`720p · 15fps`)**.
5. Optional toggles on the Record tab:
   - **Live Transcript**: Appends spoken lines every few seconds into `transcript.txt` and displays them live.
   - **Keep Video & Audio Separate**: Saves `video.mp4`, `mic.wav`, and `system.wav` separately instead of muxing into `recording.mp4`.
   - **Also Append Live Transcript To File**: Provide any `.txt` path (e.g. `~/Documents/interview-log.txt`) to append every session's live transcript into a single running file.

---

## Output Directory Structure

Recordings are saved under `~/Videos/MeetingVault/<YYYY-MM-DD_HH-MM-SS_Title>/` (configurable in **Settings & AI**):

- `recording.mp4` (or `video.mp4` when separate mode is enabled) — Screen recording
- `mic.wav` — Your microphone track (48 kHz mono PCM)
- `system.wav` — Interviewer / system audio track (48 kHz mono PCM)
- `transcript.txt` — Timestamped plain-text transcript (`[MM:SS] Speaker: ...`)
- `transcript.md` — Markdown transcript for interview notes
- `transcript.srt` — Subtitles synced to the recording
- `transcript.json` & `session.json` — Structured metadata for the in-app viewer

---

## Troubleshooting

- **`ffmpeg not found` / `parec not found` / `gst-launch-1.0` missing**: Install the OS prerequisites listed above and verify `ffmpeg -version` works in your terminal.
- **Model download fails offline**: Download `ggml-base.en.bin` from <https://huggingface.co/ggerganov/whisper.cpp> and place it in:
  - Linux: `~/.local/share/meeting-vault/models/ggml-base.en.bin`
  - Windows: `%LOCALAPPDATA%\meeting-vault\models\ggml-base.en.bin`
  - macOS: `~/Library/Application Support/meeting-vault/models/ggml-base.en.bin`
- **No interviewer audio recorded on Ubuntu**: Check that your active headphones/speakers are selected in Ubuntu Sound Settings and `System Audio` is set to `Auto` (or `<your-sink>.monitor`).
