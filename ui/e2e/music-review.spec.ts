import { expect, test, type Page } from "@playwright/test";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { createHash } from "node:crypto";
import { tmpdir } from "node:os";
import { join } from "node:path";

declare module "node:crypto" {
  export function createHash(alg: string): {
    update(data: Uint8Array): { digest(enc: "hex"): string };
  };
}

declare module "node:fs" {
  export function mkdtempSync(prefix: string): string;
  export function rmSync(
    path: string,
    options?: { force?: boolean; recursive?: boolean },
  ): void;
}

const WS_URL = process.env.RDAW_E2E_WS_URL ?? "ws://127.0.0.1:8766";
const BAR = 3840;

interface EngineFrame {
  id?: number;
  ok?: boolean;
  value?: unknown;
  error?: { message?: string };
}

/** One request → one reply over a fresh WebSocket inside the page. */
function engine(
  page: Page,
  req: { cmd?: string; query?: string; args: Record<string, unknown> },
): Promise<unknown> {
  return page.evaluate(
    ({ url, req }) =>
      new Promise<unknown>((resolve, reject) => {
        const ws = new WebSocket(url);
        const timer = setTimeout(() => {
          ws.close();
          reject(new Error("engine reply timeout"));
        }, 10_000);
        ws.onopen = () => ws.send(JSON.stringify({ id: 1, ...req }));
        ws.onerror = () => {
          clearTimeout(timer);
          reject(new Error(`websocket to ${url} failed`));
        };
        ws.onmessage = (ev) => {
          let msg: EngineFrame;
          try {
            msg = JSON.parse(String(ev.data)) as EngineFrame;
          } catch {
            return;
          }
          if (msg.id !== 1) return;
          clearTimeout(timer);
          ws.close();
          if (msg.ok === true) resolve(msg.value);
          else reject(new Error(msg.error?.message ?? "engine error"));
        };
      }),
    { url: WS_URL, req },
  );
}

interface Ctx {
  project: {
    tracks: {
      id: string;
      kind?: { type?: string };
      clips: { type: string; id: string; start: number; slot?: string }[];
    }[];
  };
}
const getContext = (page: Page) =>
  engine(page, { query: "get_context", args: { full: true } }) as Promise<Ctx>;


// First-time-user story: a recording sits on the playlist and a saved
// melody analysis of it exists on disk. The user selects the clip,
// clicks Music review → Open saved analysis, sees the predicted notes
// and switches Original / Melody / Both — the project never changes
// (no track, no undo step). A file made from another recording is
// refused with a plain sentence. Synthetic fixture, real headless.

/** 3 s of 44.1 kHz mono 16-bit silence. */
function silenceWav(): Uint8Array {
  const sr = 44_100;
  const data = sr * 3 * 2;
  const buf = new Uint8Array(44 + data);
  const v = new DataView(buf.buffer);
  const w = (o: number, s: string) => {
    for (let i = 0; i < s.length; i++) buf[o + i] = s.charCodeAt(i);
  };
  w(0, "RIFF");
  v.setUint32(4, 36 + data, true);
  w(8, "WAVE");
  w(12, "fmt ");
  v.setUint32(16, 16, true);
  v.setUint16(20, 1, true);
  v.setUint16(22, 1, true);
  v.setUint32(24, sr, true);
  v.setUint32(28, sr * 2, true);
  v.setUint16(32, 2, true);
  v.setUint16(34, 16, true);
  w(36, "data");
  v.setUint32(40, data, true);
  return buf;
}

const analysisJson = (sha256: string) =>
  JSON.stringify({
    notes: [
      { start: 250_000, end: 500_000, pitch: 63, track: 0 },
      { start: 500_000, end: 750_000, pitch: 63, track: 0 },
      { start: 750_000, end: 1_500_000, pitch: 67, track: 0 },
    ],
    chords: [
      [0, 1_000_000, "D#:min"],
      [1_000_000, 2_000_000, "C#:maj6"],
    ],
    beats: [0, 625_000, 1_250_000],
    bars: [0, 2_500_000],
    events: [
      { us: 0, key: "Eb:minor", meter: [4, 4], structure: "verse" },
      { us: 1_250_000, structure: "chorus" },
    ],
    start_us: 0,
    end_us: 2_500_000,
    region: { sha256, start_frame: 0, end_frame: 120_000, rate: 48_000 },
  });

let tmpDir: string | undefined;

test.afterEach(async ({ page }) => {
  await engine(page, { cmd: "preview_music_analysis", args: { analysis: null } }).catch(() => {});
  await engine(page, { cmd: "new_project", args: {} }).catch(() => {});
  if (tmpDir !== undefined) {
    rmSync(tmpDir, { force: true, recursive: true });
    tmpDir = undefined;
  }
});

test("open a saved analysis on a clip and switch what you hear (live headless)", async ({
  page,
}) => {
  tmpDir = mkdtempSync(join(tmpdir(), "rdaw-e2e-music-review-"));
  await page.goto("/");
  await engine(page, { cmd: "end_tx", args: {} }).catch(() => {});
  await engine(page, { cmd: "new_project", args: {} });
  await page.goto("/");
  await expect(page.getByTestId("playlist")).toBeVisible();

  const wavBytes = silenceWav();
  const song = join(tmpDir, "song.wav");
  writeFileSync(song, wavBytes);
  const sha = createHash("sha256").update(wavBytes).digest("hex");
  const good = join(tmpDir, "normalized.json");
  writeFileSync(good, new TextEncoder().encode(analysisJson(sha)));
  const other = join(tmpDir, "other.json");
  writeFileSync(other, new TextEncoder().encode(analysisJson("0".repeat(64))));

  await engine(page, { cmd: "begin_tx", args: { label: "Drop audio" } });
  const audioId = (
    (await engine(page, { cmd: "import_audio", args: { path: song } })) as { audio_id: string }
  ).audio_id;
  const trackId = (
    (await engine(page, { cmd: "add_track", args: { kind: "audio" } })) as { track_id: string }
  ).track_id;
  const clipId = (
    (await engine(page, {
      cmd: "add_audio_clip",
      args: { track: trackId, audio: audioId, start: BAR },
    })) as { clip_id: string }
  ).clip_id;
  await engine(page, { cmd: "end_tx", args: {} });
  const tracksBefore = (await getContext(page)).project.tracks.length;
  const historyBefore = JSON.stringify(
    await engine(page, { cmd: "list_history", args: { limit: 5 } }),
  );

  await page.getByTestId(`playlist-clip-${clipId}`).click();
  await page.getByTestId("clip-music-review").click();
  const dock = page.getByTestId("music-review");
  await expect(dock).toBeVisible();

  // No native dialog in the browser: the inline path field appears.
  await dock.getByTestId("music-review-open").click();
  const field = dock.getByTestId("music-review-path");
  await field.fill(other);
  await field.press("Enter");
  const error = dock.getByTestId("music-review-error");
  await expect(error).toContainText("different recording");
  await expect(error).not.toContainText("{");

  await field.fill(good);
  await field.press("Enter");
  await expect(dock.getByTestId("music-review-vocal")).toHaveText("3 vocal notes");
  await expect(dock.getByTestId("music-review-first")).toHaveText("first at 0.250 s");
  await expect(dock.getByTestId("music-review-provider")).toHaveText("saved replay");
  await expect(dock.getByTestId("music-review-ghost").locator("rect")).toHaveCount(3);
  await expect(error).toHaveCount(0);

  for (const mode of ["both", "melody", "original"]) {
    await dock.getByTestId(`music-review-${mode}`).click();
    await expect(dock.getByTestId(`music-review-${mode}`)).toHaveAttribute("aria-pressed", "true");
  }

  // Nothing landed: same tracks, same history.
  expect((await getContext(page)).project.tracks.length).toBe(tracksBefore);
  expect(
    JSON.stringify(await engine(page, { cmd: "list_history", args: { limit: 5 } })),
  ).toBe(historyBefore);

  // Harmony: flat spelling for E♭ minor; a bar click loops two bars.
  await expect(dock.getByTestId("music-review-key")).toHaveText("key E♭ minor");
  await expect(dock.getByTestId("music-review-harmony")).toContainText("E♭m");
  await dock.getByTestId("music-review-bar-0").click();
  await expect
    .poll(async () => ((await getContext(page)) as unknown as { project: { loop_region?: { start: number; end: number } } }).project.loop_region)
    .toEqual({ start: BAR, end: BAR + 3600 });
  await dock.getByTestId("music-review-apply-sections").click();
  await expect(dock.getByTestId("music-review-apply-note")).toContainText("Added 2 sections");
  await engine(page, { cmd: "undo", args: {} });

  // Apply: a new editable track in ONE undo step; the empty lane is off.
  await expect(dock.getByTestId("music-review-lane-instrumental")).toBeDisabled();
  await dock.getByTestId("music-review-apply").click();
  await expect(dock.getByTestId("music-review-apply-note")).toContainText("Added 3 notes");
  const after = (await getContext(page)).project.tracks;
  expect(after.length).toBe(tracksBefore + 1);
  await engine(page, { cmd: "undo", args: {} });
  expect((await getContext(page)).project.tracks.length).toBe(tracksBefore);

  await dock.getByTestId("music-review-close").click();
  await expect(dock).toHaveCount(0);
});

test("analyze a selection with the simulated worker, then repeat from the cache (live headless)", async ({
  page,
}) => {
  tmpDir = mkdtempSync(join(tmpdir(), "rdaw-e2e-music-live-"));
  await page.goto("/");
  await engine(page, { cmd: "end_tx", args: {} }).catch(() => {});
  await engine(page, { cmd: "new_project", args: {} });
  await page.goto("/");
  await expect(page.getByTestId("playlist")).toBeVisible();
  // A tone so the worker has something to hear (silence is refused).
  const wav = silenceWav();
  const v = new DataView(wav.buffer);
  for (let i = 0; i < (wav.length - 44) / 2; i++) {
    v.setInt16(44 + i * 2, Math.round(Math.sin(i * 0.0627) * 12000), true);
  }
  const song = join(tmpDir, "tone.wav");
  writeFileSync(song, wav);
  const audioId = (
    (await engine(page, { cmd: "import_audio", args: { path: song } })) as { audio_id: string }
  ).audio_id;
  const trackId = (
    (await engine(page, { cmd: "add_track", args: { kind: "audio" } })) as { track_id: string }
  ).track_id;
  const clipId = (
    (await engine(page, {
      cmd: "add_audio_clip",
      args: { track: trackId, audio: audioId, start: 0 },
    })) as { clip_id: string }
  ).clip_id;

  await page.getByTestId(`playlist-clip-${clipId}`).click();
  await page.getByTestId("clip-music-review").click();
  const dock = page.getByTestId("music-review");
  // Not set up yet: Analyze is off and Set up names what is missing.
  await expect(dock.getByTestId("music-review-analyze")).toBeDisabled();
  await dock.getByTestId("music-review-setup").click();
  await expect(dock.getByTestId("music-review-setup-row")).toContainText("python");
  // The browser has no native picker: type the python path inline.
  await dock.getByTestId("music-review-setup-python").click();
  const field = dock.getByTestId("music-review-setup-path");
  await field.fill("/usr/bin/python3");
  await field.press("Enter");
  await dock.getByTestId("music-review-simulate").click();
  await expect(dock.getByTestId("music-review-analyze")).toBeEnabled();

  await dock.getByTestId("music-review-analyze").click();
  await expect(dock.getByTestId("music-review-provider")).toContainText("simulated", {
    timeout: 20_000,
  });
  await expect(dock.getByTestId("music-review-timing")).toContainText("total wait");
  // Repeat: answered by the cache, no worker.
  await dock.getByTestId("music-review-analyze").click();
  await expect(dock.getByTestId("music-review-timing")).toContainText("local cache");
});

// Try it (card 07): change D♭6 to D♭, lock it, rename the verse, open the
// analysis again — the edits stay and the original prediction is still
// shown; undo/redo step through them. Keyboard only for the chord.
test("correct a chord and a section once, and they survive a rerun (live headless)", async ({
  page,
}) => {
  tmpDir = mkdtempSync(join(tmpdir(), "rdaw-e2e-music-fix-"));
  await page.goto("/");
  await engine(page, { cmd: "end_tx", args: {} }).catch(() => {});
  await engine(page, { cmd: "new_project", args: {} });
  await page.goto("/");
  await expect(page.getByTestId("playlist")).toBeVisible();
  const wavBytes = silenceWav();
  const song = join(tmpDir, "song.wav");
  writeFileSync(song, wavBytes);
  const sha = createHash("sha256").update(wavBytes).digest("hex");
  const good = join(tmpDir, "normalized.json");
  writeFileSync(good, new TextEncoder().encode(analysisJson(sha)));
  const audioId = ((await engine(page, { cmd: "import_audio", args: { path: song } })) as { audio_id: string }).audio_id;
  const trackId = ((await engine(page, { cmd: "add_track", args: { kind: "audio" } })) as { track_id: string }).track_id;
  const clipId = (
    (await engine(page, { cmd: "add_audio_clip", args: { track: trackId, audio: audioId, start: 0 } })) as { clip_id: string }
  ).clip_id;

  await page.getByTestId(`playlist-clip-${clipId}`).click();
  await page.getByTestId("clip-music-review").click();
  const dock = page.getByTestId("music-review");
  const open = async () => {
    await dock.getByTestId("music-review-open").click();
    const field = dock.getByTestId("music-review-path");
    await field.fill(good);
    await field.press("Enter");
    await expect(dock.getByTestId("music-review-provider")).toHaveText("saved replay");
  };
  await open();

  // Keyboard: focus the D♭6 chord, Enter opens the correction row.
  const chord = dock.getByTestId("music-review-item-pc1");
  await expect(chord).toHaveText("D♭6");
  await chord.focus();
  await page.keyboard.press("Enter");
  const edit = dock.getByTestId("music-review-edit");
  await expect(edit).toContainText("predicted D♭6");
  await edit.getByTestId("music-review-label").fill("Db");
  await edit.getByTestId("music-review-label").press("Enter");
  await expect(edit).toContainText("yours D♭");
  await edit.getByTestId("music-review-lock").click();
  await expect(edit).toContainText("locked");
  await expect(edit.getByTestId("music-review-label")).toBeDisabled();

  await dock.getByTestId("music-review-item-ps0").click();
  await edit.getByTestId("music-review-label").fill("Verse 1");
  await edit.getByTestId("music-review-relabel").click();
  await expect(dock.getByTestId("music-review-harmony")).toContainText("Verse 1");

  // Run again: the edits stay, the prediction is still inspectable.
  await open();
  const harmony = dock.getByTestId("music-review-harmony");
  await expect(harmony).toContainText("🔒 D♭");
  await expect(harmony).toContainText("Verse 1");
  await harmony.getByRole("button", { name: "🔒 D♭" }).click();
  await expect(edit).toContainText("predicted D♭6");
  await expect(edit).toContainText("yours D♭");

  // One undo step per edit; the dock follows undo and redo.
  await engine(page, { cmd: "undo", args: {} });
  await expect(harmony).not.toContainText("Verse 1");
  await engine(page, { cmd: "redo", args: {} });
  await expect(harmony).toContainText("Verse 1");
  // Inspect context: the agent's read-only view of the first bar, in words.
  // "Select the first two full bars": click the first bar marker.
  await dock.getByTestId("music-review-bar-0").click();
  await expect(dock.getByTestId("music-review-from")).toHaveValue("0");
  await expect(dock.getByTestId("music-review-to")).toHaveValue("2.5");
  await dock.getByTestId("music-review-inspect").click();
  const ctx = dock.getByTestId("music-review-context");
  await expect(ctx).toContainText("E♭ minor");
  await expect(ctx).toContainText("saved replay");
  await expect(dock.getByTestId("music-review-compare-summary")).toContainText("predicted D♭6 → yours D♭ (locked)");
  await expect(ctx).not.toContainText(tmpDir);

  // The correction row sits inside the dock: nothing clipped.
  const box = await edit.boundingBox();
  const dockBox = await dock.boundingBox();
  expect(box !== null && dockBox !== null && box.y + box.height <= dockBox.y + dockBox.height + 1).toBe(true);
});
