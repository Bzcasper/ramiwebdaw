#!/usr/bin/env bash
# Hacker mode: run the app for Rami to try by hand, no rebuild per UI change.
# Engine: rdaw-headless --ws on 8765. UI: Vite on 5173 with hot reload.
# Open http://localhost:5173 in a Windows browser (WSL forwards localhost).
# Rust changes need a restart (Ctrl+C, run again). Ports differ from Playwright's.
set -euo pipefail
cd "$(dirname "$0")/.."
# Sound in WSL goes ALSA -> WSLg PulseAudio -> Windows speakers. Needs once:
#   sudo apt install -y libasound2-plugins   and ~/.asoundrc with
#   pcm.!default { type pulse }  ctl.!default { type pulse }
# Without them the engine falls back to silent output (it still runs).
# WSLg needs buffer 1024 (Settings > Audio; saved in ~/.local/share/ramiwebdaw):
# at 256 the log floods with "cpal output stream error: backend error".
cargo build -q -p rdaw-headless --features audio-out
target/debug/rdaw-headless --ws 127.0.0.1:8765 &
ENGINE=$!
trap 'kill $ENGINE 2>/dev/null' EXIT
cd ui && npx vite --host 127.0.0.1 --port 5173 --strictPort
