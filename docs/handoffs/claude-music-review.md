# Handoff: claude/music-review

Branch `claude/music-review`, based on `main` at `7aa08fe`. Opt-in "Music review" experiment: open a saved melody/harmony analysis of a recording, hear its predicted vocal line against the clip, and apply it as editable notes.

## What changed

- `crates/core/src/music_review.rs`: immutable, versioned `MusicAnalysis` parsed from a saved `normalized.json` (absolute µs), with validation (region frames ↔ µs, bounds, pitches 0–127, lanes, size and count caps). Tick placement per endpoint: `clipStart + round((us − srcOffsetUs) · bpm · 960 / 60e6)`, clipped to the visible clip window, no snapping. `overlay_project` builds the engine-only preview track.
- Commands (host-served, core answers `engine_required`):
  - `open_music_analysis {path, clip}`: user only (agents refused). SHA-256 of the clip's recording must match the file's region digest. No doc write.
  - `preview_music_analysis {analysis, clip, mode}`: view command; the engine copy gets a synthetic GM piano track at −6 dB; `melody` silences the clip in the copy only.
  - `apply_music_analysis {track, analysis, clip, lane, range}`: lands exact, unquantized notes via the existing `land_transcription`; one undo step; 64-bar cap with the suggested range in the error.
- UI: "Music review" button in the selected-clip toolbar opens a docked row (`ui/src/MusicReview.tsx`): open saved analysis (native picker, inline path field in the browser), facts, ghost notes, Original / Melody / Both, lane + range, Apply to new track, Compare: Basic Pitch (same range, quantize off, key snap off).
- `docs/architecture.md` Deviations: preview lives in the engine copy only.

## Tests

- Rust: `cargo test -p rdaw-core --lib music_review` (parse, reject, 44.1 kHz region, 3840/2 s/120 BPM → 4800–5760, trim, repeated attacks).
- Rust: `cargo test -p rdaw-headless --lib music_review` (engine render: preview sounds, `original` leaves no stuck voices, no doc/history change, apply = one undo step with exact ticks, empty lane refused, agent refused, wrong recording refused; two-render re-attack check).
- Playwright: `ui/e2e/music-review.spec.ts` (first-time-user story, real headless).
- Private real-file check (not committed data): `MUSIC_REVIEW_AUDIO=… MUSIC_REVIEW_ANALYSIS=… cargo test -p rdaw-headless music_review_real -- --ignored --nocapture`. Observed: counts, first/last note, key, meter, BPM and the touching same-pitch count match the saved run. NOT checked: the downbeat note, the harmony sequence, section boundaries.
- Full `scripts/check.sh` not run (only before a push).

## Not done / risks

- Windows desktop app: untested by Claude (WSL has no webkit2gtk).
- MCP tools/list size budget raised from 119 to 124 KiB for the six new tools (needs an OK) (`crates/headless/src/mcp.rs`). Needs Rami's OK.
- Replay of analyses made with another decoder: the DAW decodes MP3 gapless like ffmpeg, but a few ms offset is possible; listen for early/late.

## Cards 03–04: live analysis + cache

- `set_music_worker` (user only to change; no args = status) stores the reviewed python, the two snapshot folders and trusted.json in local settings (`<settings>/music-review/worker.json`), never in the project. `simulate: true` picks a simulated provider (results labelled "simulated", not music analysis).
- `analyze_music {clip, range, run_again}`: cache hit → analysis at once; else a job (`music-<n>`) via the existing `job_status` / `cancel_job`. Before Python: the model folders are hashed and checked against the compiled-in reviewed pins, reviewed file hashes and parent weight digest AND the user's trusted.json (`crates/headless/src/music_worker.rs`). One `python -I` process per cache miss, no shell, offline env vars, a fresh private job dir (deleted after), no console window on Windows, 15 min timeout, killed on cancel and on shutdown.
- Audio: decoded once from the recording, silence and stereo-cancellation check, channels averaged, mono float32 at the native rate. The worker resamples once to 24 kHz with torchaudio (as the reference probe does) — deviation from "host resamples": the repo only has a linear resampler.
- Results: `MusicAnalysis::from_events` converts the events envelope exactly once (port of the reference normalizer; private env-gated test shows bit-identical output for the saved run). Cache key: recording SHA-256, exact frames and rate, preprocess and schema versions, provider, pins, preset. Promotion is write-tmp-then-rename.
- Timing shown separately: load, analysis, total wait.
- Tests: simulated round trip with real python3 (job → result, cache hit without a job, run again + cancel, silence refused, job dirs cleaned), model check refuses changed files and pins, cache key covers every input, Playwright story with the simulated worker.
- NOT tested: the real SheetSage2 path (no GPU / reviewed env here). Uncertain: the "float32 adapter merge" option the sprint names does not appear in the reference call; the worker calls `transcribe` exactly like the reference probe. OOM and CUDA-missing map to their own errors but were not exercised.

## Card 06: harmony and form

- Analyses carry section starts (a repeated label is still a boundary). Chords display with the key's spelling (E♭ minor → "E♭m", "D♭6"); raw labels are kept; "N" → "no chord", "X" → "unknown", no chords → absent.
- Dock strip on the notes' time axis: sections, chords, bars; clicking a bar loops two bars from it and moves the playhead (`set_loop`, `set_playhead`). Project tempo is never changed.
- `apply_music_analysis` lanes `chords` (generated block chords on a new track named "Chords (generated)") and `sections` (ruler sections, one undo step; inside the caller's group if one is open). `track` is now optional (note lanes need it).
- A private env-gated check against the real recording also covers downbeats, chords and sections (expected values live outside the repo).

## Card 07: correct once and keep it

- `correct_music {analysis, op, item, …}`: view, relabel, split, merge, move, lock, unlock, revert, keep. Saved in the project (new `music_corrections` doc root, see architecture Deviations), keyed by the recording's SHA-256, so they survive reopen, a cleared cache and reruns. One undo step per edit; locked items refuse edits until unlocked.
- Read side: corrections override the predictions they cover; the original prediction stays on every item (`predicted`), and a rerun that now predicts something else shows `proposal` ("Run again predicts …" → Use prediction / Keep mine). Apply chords / Apply sections use the corrected labels.
- Dock: chords and sections are buttons (keyboard: Tab + Enter); the correction row is inline in the dock (no popover).
- Tests: overlay unit test (rerun re-flows, proposal, conflict), host tests for relabel/lock/rename, rerun, apply with corrections, undo/redo, save → reopen in a fresh host, per-branch corrections, two peers editing the same chord (conflict, then drop), split/merge/move/revert/keep; Playwright story for the sprint's Try-it.
- Limit: ruler sections made by Apply sections are plain sections afterwards; renaming them on the ruler does not change the review (rename in the dock, then apply again).

## Cards 08–09: agents read the same music

- Queries `get_musical_context {clip, range?, lane?, cursor?}` and `compare_music {clip, range?}`, host-served (opened analyses are host state; the core answers `engine_required`). Read only: no model run, no edit, no undo step. They use the newest opened analysis of the clip's recording; none → `no_analysis` with the next step. Output: summary sentence first, then source (analysis id, provider, version, short recording digest; never paths), units, range and missing coverage, key/meter/BPM, accepted chords and sections with their predictions and lock status, the downbeats in the range, one page of 100 notes (sorted by onset, pitch; `next_cursor`) with project ticks, warnings (empty lane, range outside the analysis or the clip).
- Dock: **Inspect context** shows both answers for the from/to range as sentences, with the JSON the agent receives (copyable).
- In-app agent and MCP see the same tools (tools.json); agents are refused `open_music_analysis` and setting up the worker.
- Tests: the four sprint scenarios over MCP on the app dispatcher with a synthetic fixture (key/tempo with source, exact note range with ticks counted once, predicted vs accepted with lock, empty instrumental lane explained and no blank track), reads leave history alone, permission refusals, malformed and stale clip ids, no paths in replies; in-app agent routing (vitest); Playwright Inspect step. The private env-gated test checks the real recording against expected values given in `MUSIC_REVIEW_EXPECT` (kept out of the repo).
- MCP tools/list budget: now 128 KiB for the eight music-review tools. **Needs Rami's OK** (or a dynamic tool list later).

## Launch recipe (desktop)

```sh
git fetch && git checkout claude/music-review
npm run tauri dev
```
Then: put the recording on an audio track → select the clip → **Music review** → **Open saved analysis**. For a live run: **Set up** (Python, model folders, trusted.json) → set from/to → **Analyze selection**.

## Not done (by design)

Phases 4–5 (reactive rewriting, vector index, similarity search, training) are not started.

