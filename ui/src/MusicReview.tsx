/**
 * Music review (opt-in experiment): open a saved melody/harmony analysis
 * for one audio clip, see what it predicts, and hear it against the
 * recording. A docked row under the playlist toolbar — never a window.
 * Nothing here writes the project: the preview track lives only in the
 * engine's copy (`preview_music_analysis`), so there is no undo step.
 */
import { createEffect, createSignal, For, on, onCleanup, Show } from "solid-js";
import type { Transport } from "./transport";
import { pickPaths } from "./pickPath";
import { uiError, type UiError } from "./uiError";

type MusicContext = {
  summary: string;
  warnings: string[];
  chords: { start: number; end: number; label: string; predicted: string; corrected: boolean; locked: boolean }[];
  sections: { start: number; label: string }[];
  notes: { total: number; page: { start: number; name: string; pitch: number }[] };
};
type MusicCompare = { summary: string };

/** One reviewed chord or section (`correct_music` op "view"). */
export type ReviewItem = {
  id: string;
  start: number;
  end: number;
  label: string;
  display: string;
  predicted: string;
  predicted_display: string;
  corrected: boolean;
  locked: boolean;
  proposal: string | null;
};
type Review = { chords: ReviewItem[]; sections: ReviewItem[]; conflicts: string[]; ids?: string[] };

export type MusicAnalysisView = {
  analysis_id: string;
  provider: string;
  range_sec: [number, number];
  vocal_notes: number;
  instrumental_notes: number;
  chords: number;
  beats: number;
  bars: number;
  key: string | null;
  meter: [number, number] | null;
  bpm: number | null;
  /** [start_sec, end_sec, pitch, lane] — lane 0 vocal, 1 instrumental. */
  notes: [number, number, number, number][];
  harmony?: {
    key: string | null;
    /** [start_sec, end_sec, raw label, display] */
    chords: [number, number, string, string][];
    bars: number[];
    /** [start_sec, raw label] */
    sections: [number, string][];
  };
};

type Mode = "original" | "melody" | "both";

type SetupKey = "python" | "sheet" | "mert" | "manifest";
const SETUP: { key: SetupKey; label: string; title: string }[] = [
  { key: "python", label: "Python…", title: "The reviewed environment's python executable." },
  { key: "sheet", label: "SheetSage2 folder…", title: "The verified SheetSage2 snapshot folder." },
  { key: "mert", label: "MERT folder…", title: "The verified MERT snapshot folder." },
  { key: "manifest", label: "trusted.json…", title: "The independently verified manifest (trusted.json)." },
];

/** What produced the analysis, in plain words. */
const PROVIDER_LABEL: Record<string, string> = {
  saved: "saved replay",
  live: "live analysis",
  simulated: "simulated (not a real model)",
};

const MODES: { id: Mode; label: string; title: string }[] = [
  { id: "original", label: "Original", title: "Hear the recording only." },
  { id: "melody", label: "Melody", title: "Hear only the predicted vocal line (synthetic piano)." },
  { id: "both", label: "Both", title: "Hear the predicted vocal line over the recording." },
];

/** 12.5 → "0:12.500" */
export const clockOf = (sec: number): string => {
  const m = Math.floor(sec / 60);
  const s = sec - m * 60;
  return `${m}:${s.toFixed(3).padStart(6, "0")}`;
};

/** One pattern's cap: 64 bars of 4 beats. */
const MAX_BARS = 64;

export default function MusicReview(props: {
  transport: Transport;
  clipId: string;
  /** The clip's source offset, seconds (Basic Pitch ranges are clip-relative). */
  srcOffsetSec: () => number;
  /** The project's music corrections (mirror), so the dock refreshes
   * after undo/redo, a branch switch or a peer's edit. */
  corrections: () => unknown;
  /** The clip's start on the timeline, ticks. */
  clipStartTick: () => number;
  /** The clip's visible part, recording seconds — the default analysis range. */
  clipWindowSec: () => [number, number];
  tempo: () => number;
  readOnly: () => boolean;
  onClose: () => void;
}) {
  const [analysis, setAnalysis] = createSignal<MusicAnalysisView | null>(null);
  const [mode, setMode] = createSignal<Mode | null>(null);
  const [error, setError] = createSignal<UiError | null>(null);
  const [pathField, setPathField] = createSignal<string | null>(null);
  const [busy, setBusy] = createSignal(false);
  const [lane, setLane] = createSignal<"vocal" | "instrumental">("vocal");
  const [from, setFrom] = createSignal(0);
  const [to, setTo] = createSignal(0);
  const [applying, setApplying] = createSignal(false);
  const [applyNote, setApplyNote] = createSignal<string | null>(null);
  const maxSec = () => (MAX_BARS * 4 * 60) / props.tempo();
  // Live analysis (local worker).
  type Setup = { ready: boolean; missing: string[]; provider: string };
  const [setup, setSetup] = createSignal<Setup | null>(null);
  const [setupOpen, setSetupOpen] = createSignal(false);
  const [setupField, setSetupField] = createSignal<{ key: SetupKey; value: string } | null>(null);
  const [aFrom, setAFrom] = createSignal(props.clipWindowSec()[0]);
  const [aTo, setATo] = createSignal(props.clipWindowSec()[1]);
  const [job, setJob] = createSignal<{ id: string; stage: string; elapsed: number } | null>(null);
  const [timing, setTiming] = createSignal<string | null>(null);
  const [review, setReview] = createSignal<Review | null>(null);
  const [inspect, setInspect] = createSignal<{ ctx: MusicContext; cmp: MusicCompare } | null>(null);

  /** The same read-only queries an agent gets (`get_musical_context`,
   * `compare_music`) for the from/to range, shown as plain facts. */
  const inspectContext = async () => {
    setError(null);
    const range = { start_sec: from(), end_sec: to() };
    try {
      const [ctx, cmp] = await Promise.all([
        props.transport.query({ query: "get_musical_context", args: { clip: props.clipId, range, lane: lane() } }),
        props.transport.query({ query: "compare_music", args: { clip: props.clipId, range } }),
      ]);
      setInspect({ ctx: ctx as MusicContext, cmp: cmp as MusicCompare });
    } catch (e) {
      setError(uiError("read the musical context", e));
    }
  };
  const [picked, setPicked] = createSignal<string | null>(null);
  const [editLabel, setEditLabel] = createSignal("");
  const [splitAt, setSplitAt] = createSignal(0);
  const [moveFrom, setMoveFrom] = createSignal(0);
  const [moveTo, setMoveTo] = createSignal(0);

  const refreshReview = async () => {
    const a = analysis();
    if (a === null) return setReview(null);
    const r = await props.transport
      .dispatch({ cmd: "correct_music", args: { analysis: a.analysis_id, op: "view" } })
      .catch(() => null);
    if (r?.ok) setReview(r.value as Review);
  };
  createEffect(on([analysis, () => JSON.stringify(props.corrections() ?? null)], () => void refreshReview()));

  const pickedItem = () => {
    const r = review();
    const id = picked();
    if (r === null || id === null) return null;
    const c = r.chords.find((i) => i.id === id);
    if (c !== undefined) return { kind: "chord" as const, item: c };
    const s = r.sections.find((i) => i.id === id);
    return s === undefined ? null : { kind: "section" as const, item: s };
  };
  const pick = (it: ReviewItem) => {
    setPicked(it.id);
    setEditLabel(it.label.includes(":") ? it.display.replace(/♭/g, "b").replace(/♯/g, "#") : it.label);
    setSplitAt(Number(((it.start + it.end) / 2).toFixed(3)));
    setMoveFrom(it.start);
    setMoveTo(it.end);
  };
  const correct = async (op: string, extra: Record<string, unknown> = {}, item = picked()) => {
    const a = analysis();
    if (a === null || item === null || props.readOnly()) return;
    setError(null);
    try {
      const r = await props.transport.dispatch({
        cmd: "correct_music",
        args: { analysis: a.analysis_id, op, item, ...extra },
      });
      if (!r.ok) return setError(uiError("change that", r.error));
      const v = r.value as Review;
      setReview(v);
      const next = v.ids?.[0];
      const all = [...v.chords, ...v.sections];
      const keep = all.find((i) => i.id === (next ?? item)) ?? all.find((i) => i.id === item);
      if (keep !== undefined) pick(keep);
      else setPicked(null);
    } catch (e) {
      setError(uiError("change that", e));
    }
  };
  let pollTimer: ReturnType<typeof setTimeout> | undefined;
  let disposed = false;
  onCleanup(() => {
    disposed = true;
    if (pollTimer !== undefined) clearTimeout(pollTimer);
  });

  const refreshSetup = async (args: Record<string, unknown> = {}) => {
    const r = await props.transport
      .dispatch({ cmd: "set_music_worker", args })
      .catch((e: unknown) => ({ ok: false as const, error: e }));
    if (!r.ok) return setError(uiError("set up the analysis worker", r.error));
    setSetup(r.value as Setup);
  };
  void refreshSetup();

  const pickSetup = async (key: SetupKey) => {
    const kind = key === "sheet" || key === "mert" ? "folder" : key === "manifest" ? "analysis" : "file";
    const picked = await pickPaths(kind).catch(() => "no-dialog" as const);
    if (picked === "no-dialog") return setSetupField({ key, value: "" });
    if (picked.length > 0) await refreshSetup({ [key]: picked[0] });
  };

  const showDone = (v: { analysis?: MusicAnalysisView; timing?: Record<string, number | null>; cached?: boolean }) => {
    const a = v.analysis;
    if (a === undefined) return;
    void stopPreview();
    adopt(a);
    const t = v.timing;
    const s = (x: number | null | undefined) => (typeof x === "number" ? `${x.toFixed(1)} s` : "—");
    setTiming(
      v.cached === true
        ? "From the local cache — no worker started."
        : `Load ${s(t?.load_s)} · analysis ${s(t?.analysis_s)} · total wait ${s(t?.total_s)}`,
    );
  };

  const poll = (id: string) => {
    props.transport
      .query({ query: "job_status", args: { job_id: id } })
      .then(
        (raw) => {
          if (disposed) return;
          const v = raw as {
            state?: string;
            stage?: string;
            elapsed_s?: number;
            analysis?: MusicAnalysisView;
            timing?: Record<string, number | null>;
            error?: { code?: string; message?: string };
          };
          if (v.state === "running") {
            setJob({ id, stage: v.stage ?? "working", elapsed: v.elapsed_s ?? 0 });
            pollTimer = setTimeout(() => poll(id), 500);
            return;
          }
          setJob(null);
          if (v.state === "done") showDone(v);
          else if (v.state === "failed") setError(uiError("analyze the selection", v.error));
        },
        (e: unknown) => {
          setJob(null);
          setError(uiError("check on the analysis", e));
        },
      );
  };

  const analyze = async (runAgain: boolean) => {
    setError(null);
    setTiming(null);
    const r = await props.transport
      .dispatch({
        cmd: "analyze_music",
        args: {
          clip: props.clipId,
          range: { start_sec: aFrom(), end_sec: aTo() },
          ...(runAgain ? { run_again: true } : {}),
        },
      })
      .catch((e: unknown) => ({ ok: false as const, error: e }));
    if (!r.ok) return setError(uiError("analyze the selection", r.error));
    const v = r.value as { job_id?: string; analysis_id?: string };
    if (typeof v.job_id === "string") {
      setJob({ id: v.job_id, stage: "starting", elapsed: 0 });
      poll(v.job_id);
    } else if (typeof v.analysis_id === "string") {
      showDone({ analysis: r.value as MusicAnalysisView, cached: true });
    }
  };

  const cancelJob = async () => {
    const j = job();
    if (j === null) return;
    if (pollTimer !== undefined) clearTimeout(pollTimer);
    setJob(null);
    await props.transport.dispatch({ cmd: "cancel_job", args: { job_id: j.id } }).catch(() => {});
  };

  const stopPreview = async () => {
    if (mode() === null) return;
    setMode(null);
    await props.transport
      .dispatch({ cmd: "preview_music_analysis", args: { analysis: null } })
      .catch(() => {});
  };
  // Closing the dock or switching clips releases the preview voices.
  onCleanup(() => void stopPreview());

  const open = async (path: string) => {
    if (path.trim() === "") return;
    setBusy(true);
    setError(null);
    try {
      await stopPreview();
      const r = await props.transport.dispatch({
        cmd: "open_music_analysis",
        args: { path: path.trim(), clip: props.clipId },
      });
      if (!r.ok) return setError(uiError("open the saved analysis", r.error));
      adopt(r.value as MusicAnalysisView);
      setPathField(null);
    } catch (e) {
      setError(uiError("open the saved analysis", e));
    } finally {
      setBusy(false);
    }
  };

  /** Show an analysis (opened, analysed or cached) and reset the apply range. */
  const adopt = (a: MusicAnalysisView) => {
    {
      setAnalysis(a);
      setLane(a.vocal_notes > 0 ? "vocal" : "instrumental");
      setFrom(a.range_sec[0]);
      // One pattern holds 64 bars: start with the first 64, said aloud.
      setTo(Math.min(a.range_sec[1], a.range_sec[0] + maxSec()));
      setApplyNote(
        a.range_sec[1] - a.range_sec[0] > maxSec()
          ? `One pattern holds ${MAX_BARS} bars (${maxSec().toFixed(1)} s at this tempo), so the range starts with the first ${MAX_BARS}. Move it to apply the rest.`
          : null,
      );
    }
  };

  const onOpenClick = async () => {
    const picked = await pickPaths("analysis").catch(() => "no-dialog" as const);
    if (picked === "no-dialog") return setPathField(pathField() ?? "");
    if (picked.length > 0) await open(picked[0]);
  };

  const preview = async (m: Mode) => {
    const a = analysis();
    if (a === null) return;
    setError(null);
    const r = await props.transport
      .dispatch({
        cmd: "preview_music_analysis",
        args: { analysis: a.analysis_id, clip: props.clipId, mode: m },
      })
      .catch((e: unknown) => ({ ok: false as const, error: e }));
    if (!r.ok) return setError(uiError("start the preview", r.error));
    const first = mode() === null;
    setMode(m);
    // The first pick also plays, from just before the first sung note
    // (songs often start with a long intro): a click must make sound.
    const playing = await props.transport
      .query({ query: "get_transport", args: {} })
      .then((v) => (v as { playing?: boolean }).playing === true, () => false);
    if (first && !playing) {
      const note = a.notes.find((n) => n[3] === 0) ?? a.notes[0];
      const sec = Math.max(a.range_sec[0], (note?.[0] ?? a.range_sec[0]) - 1);
      await props.transport.dispatch({ cmd: "set_playhead", args: { ticks: tickOf(sec) } }).catch(() => {});
      await props.transport.dispatch({ cmd: "play", args: {} }).catch(() => {});
    }
  };

  /** A new GM piano track + one landing command, ONE undo step; the
   * track goes away again if the landing fails. */
  const landOnNewTrack = async (
    label: string,
    name: string,
    land: (track: string) => { cmd: string; args: Record<string, unknown> },
  ) => {
    if (props.readOnly() || applying()) return;
    setApplying(true);
    setError(null);
    const t = props.transport;
    try {
      const begun = await t.dispatch({ cmd: "begin_tx", args: { label } });
      if (!begun.ok) return setError(uiError("add the notes", begun.error));
      try {
        const added = await t.dispatch({
          cmd: "add_track",
          args: { kind: "instrument", instrument_preset: "gm_000", name },
        });
        if (!added.ok) return setError(uiError("add the notes", added.error));
        const track = (added.value as { track_id?: unknown } | null)?.track_id;
        if (typeof track !== "string") return setError(uiError("add the notes", "no track_id"));
        const r = await t.dispatch(land(track) as Parameters<Transport["dispatch"]>[0]);
        if (!r.ok) {
          await t.dispatch({ cmd: "remove_track", args: { track } });
          return setError(uiError("add the notes", r.error));
        }
        const n = (r.value as { notes?: unknown } | null)?.notes;
        setApplyNote(
          `Added ${typeof n === "number" ? n : "the"} notes on "${name}" — velocity is synthetic. Ctrl+Z takes it back in one step.`,
        );
      } finally {
        await t.dispatch({ cmd: "end_tx", args: {} }).catch(() => {});
      }
    } catch (e) {
      setError(uiError("add the notes", e));
    } finally {
      setApplying(false);
    }
  };

  const applyAnalysis = () => {
    const a = analysis();
    if (a === null) return;
    void landOnNewTrack(
      "Apply predicted notes",
      lane() === "vocal" ? "Vocal line (predicted)" : "Instrumental line (predicted)",
      (track) => ({
        cmd: "apply_music_analysis",
        args: {
          track,
          analysis: a.analysis_id,
          clip: props.clipId,
          lane: lane(),
          range: { start_sec: from(), end_sec: to() },
        },
      }),
    );
  };

  // The fair comparison: Basic Pitch on exactly this range, unquantized.
  const compareBasicPitch = () =>
    void landOnNewTrack("Basic Pitch on the same range", "Basic Pitch (same range)", (track) => ({
      cmd: "transcribe_audio",
      args: {
        track,
        source: props.clipId,
        range: {
          start_sec: Math.max(0, from() - props.srcOffsetSec()),
          end_sec: Math.max(0, to() - props.srcOffsetSec()),
        },
        quantize: "off",
        key_snap: false,
      },
    }));

  /** Recording seconds → project tick at the fixed tempo (no snapping). */
  const tickOf = (sec: number) =>
    Math.max(0, props.clipStartTick() + Math.round(((sec - props.srcOffsetSec()) * props.tempo() * 960) / 60));

  /** Click a predicted downbeat: loop two bars from it and jump there. */
  const loopFromBar = async (i: number) => {
    const bars = analysis()?.harmony?.bars ?? [];
    const a = analysis();
    if (a === undefined || a === null || bars[i] === undefined) return;
    const end = bars[i + 2] ?? a.range_sec[1];
    const start = tickOf(bars[i]);
    const stop = Math.max(start + 1, tickOf(end));
    // The same two bars become the from/to range (Inspect, Apply).
    setFrom(Number(bars[i].toFixed(3)));
    setTo(Number(end.toFixed(3)));
    const r = await props.transport.dispatch({ cmd: "set_loop", args: { start, end: stop } });
    if (!r.ok) return setError(uiError("loop those bars", r.error));
    await props.transport.dispatch({ cmd: "set_playhead", args: { ticks: start } }).catch(() => {});
  };

  const applySections = async () => {
    const a = analysis();
    if (a === null || props.readOnly() || applying()) return;
    setApplying(true);
    setError(null);
    try {
      const r = await props.transport.dispatch({
        cmd: "apply_music_analysis",
        args: {
          analysis: a.analysis_id,
          clip: props.clipId,
          lane: "sections",
          range: { start_sec: from(), end_sec: to() },
        },
      });
      if (!r.ok) return setError(uiError("add the sections", r.error));
      const n = (r.value as { sections?: unknown } | null)?.sections;
      setApplyNote(`Added ${typeof n === "number" ? n : "the"} sections to the ruler. Ctrl+Z takes them back in one step.`);
    } catch (e) {
      setError(uiError("add the sections", e));
    } finally {
      setApplying(false);
    }
  };

  const applyChords = () => {
    const a = analysis();
    if (a === null) return;
    void landOnNewTrack("Apply predicted chords", "Chords (generated)", (track) => ({
      cmd: "apply_music_analysis",
      args: {
        track,
        analysis: a.analysis_id,
        clip: props.clipId,
        lane: "chords",
        range: { start_sec: from(), end_sec: to() },
      },
    }));
  };

  const ghost = () => {
    const a = analysis();
    if (a === null || a.notes.length === 0) return null;
    const [t0, t1] = a.range_sec;
    let lo = 127;
    let hi = 0;
    for (const n of a.notes) {
      lo = Math.min(lo, n[2]);
      hi = Math.max(hi, n[2]);
    }
    return { t0, span: Math.max(t1 - t0, 0.001), lo, rows: hi - lo + 1, hi };
  };

  return (
    <div class="mr-row" data-testid="music-review" role="region" aria-label="Music review">
      <div class="mr-head">
        <strong>Music review</strong>
        <span class="mr-tag" title="An opt-in experiment: predictions, not ground truth.">experiment</span>
        <button
          type="button"
          data-testid="music-review-open"
          disabled={busy()}
          title="Open a saved analysis (normalized.json) made from this clip's recording."
          onClick={() => void onOpenClick()}
        >
          {busy() ? "Opening…" : "Open saved analysis"}
        </button>
        <Show when={pathField() !== null}>
          <span class="pl-field">
            <input
              type="text"
              data-testid="music-review-path"
              placeholder="/path/to/normalized.json"
              title="Full path to the saved normalized.json."
              value={pathField() ?? ""}
              onInput={(e) => setPathField(e.currentTarget.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter") void open(pathField() ?? "");
                if (e.key === "Escape") setPathField(null);
              }}
            />
            <button
              type="button"
              data-testid="music-review-path-open"
              onClick={() => void open(pathField() ?? "")}
            >
              Open
            </button>
          </span>
        </Show>
        <Show when={analysis()}>
          <span class="mr-modes" role="group" aria-label="What to hear">
            <For each={MODES}>
              {(m) => (
                <button
                  type="button"
                  data-testid={`music-review-${m.id}`}
                  aria-pressed={mode() === m.id}
                  title={`${m.title} The first click plays from the first sung note; switch any time.`}
                  onClick={() => void preview(m.id)}
                >
                  {m.label}
                </button>
              )}
            </For>
          </span>
        </Show>
        <button
          type="button"
          class="mr-close"
          data-testid="music-review-close"
          title="Close Music review and stop the preview."
          onClick={() => {
            void stopPreview();
            props.onClose();
          }}
        >
          Close
        </button>
      </div>
      <span class="mr-facts" role="group" aria-label="Analyze a selection">
        <label class="pl-field">
          analyze
          <input
            type="number"
            data-testid="music-review-a-from"
            step="0.001"
            min={0}
            value={aFrom()}
            title="Start, seconds into the recording."
            onChange={(e) => setAFrom(Number(e.currentTarget.value))}
          />
          to
          <input
            type="number"
            data-testid="music-review-a-to"
            step="0.001"
            min={0}
            value={aTo()}
            title="End, seconds into the recording (at most 300 s after the start)."
            onChange={(e) => setATo(Number(e.currentTarget.value))}
          />
          s
        </label>
        <button
          type="button"
          data-testid="music-review-analyze"
          disabled={setup()?.ready !== true || job() !== null}
          title={
            setup()?.ready === true
              ? "Analyze this range on this computer. A repeat answers from the local cache."
              : "Set up the local analysis worker first."
          }
          onClick={() => void analyze(false)}
        >
          Analyze selection
        </button>
        <button
          type="button"
          data-testid="music-review-run-again"
          disabled={setup()?.ready !== true || job() !== null}
          title="Analyze again, ignoring the cache."
          onClick={() => void analyze(true)}
        >
          Run again
        </button>
        <Show when={setup()?.ready !== true}>
          <button
            type="button"
            data-testid="music-review-setup"
            aria-expanded={setupOpen()}
            title="Point Music review at the reviewed local environment and model folders."
            onClick={() => setSetupOpen(!setupOpen())}
          >
            Set up
          </button>
        </Show>
        <Show when={job()}>
          {(j) => (
            <>
              <span role="status" data-testid="music-review-job">
                {j().stage}… {j().elapsed.toFixed(0)} s
              </span>
              <button type="button" data-testid="music-review-cancel" title="Stop the analysis." onClick={() => void cancelJob()}>
                Cancel
              </button>
            </>
          )}
        </Show>
        <Show when={timing()}>
          {(t) => (
            <span class="mr-hint" data-testid="music-review-timing">
              {t()}
            </span>
          )}
        </Show>
      </span>
      <Show when={setupOpen() && setup()?.ready !== true}>
        <span class="mr-facts" role="group" aria-label="Set up the analysis worker" data-testid="music-review-setup-row">
          <span class="mr-hint">Missing: {setup()?.missing.join(", ")}.</span>
          <For each={SETUP.filter((s) => setup()?.missing.includes(s.key))}>
            {(s) => (
              <button type="button" data-testid={`music-review-setup-${s.key}`} title={s.title} onClick={() => void pickSetup(s.key)}>
                {s.label}
              </button>
            )}
          </For>
          <Show when={setupField()}>
            {(f) => (
              <span class="pl-field">
                <input
                  type="text"
                  data-testid="music-review-setup-path"
                  placeholder={`Full path for ${f().key}`}
                  value={f().value}
                  onInput={(e) => setSetupField({ key: f().key, value: e.currentTarget.value })}
                  onKeyDown={(e) => {
                    if (e.key === "Enter") {
                      void refreshSetup({ [f().key]: f().value });
                      setSetupField(null);
                    }
                    if (e.key === "Escape") setSetupField(null);
                  }}
                />
              </span>
            )}
          </Show>
          <button
            type="button"
            data-testid="music-review-simulate"
            title="Try the whole flow without a model: results are clearly marked simulated and are not music analysis."
            onClick={() => void refreshSetup({ simulate: true })}
          >
            Use simulated worker
          </button>
        </span>
      </Show>
      <Show when={error()}>
        {(e) => (
          <span class="field-error" role="alert" data-testid="music-review-error" title={e().detail}>
            {e().text}
          </span>
        )}
      </Show>
      <Show
        when={analysis()}
        fallback={
          <span class="mr-hint">
            Open a saved analysis of this recording to see and hear its predicted vocal line.
          </span>
        }
      >
        {(a) => (
          <>
            <span class="mr-facts" data-testid="music-review-facts">
              <span>
                {clockOf(a().range_sec[0])}–{clockOf(a().range_sec[1])}
              </span>
              <span data-testid="music-review-vocal">{a().vocal_notes} vocal notes</span>
              <span>
                {a().instrumental_notes === 0
                  ? "no instrumental notes predicted"
                  : `${a().instrumental_notes} instrumental notes`}
              </span>
              <Show when={a().notes.length > 0}>
                <span data-testid="music-review-first">first at {a().notes[0][0].toFixed(3)} s</span>
              </Show>
              <span>{a().chords} chord changes</span>
              <Show when={a().harmony?.key ?? a().key}>{(k) => <span data-testid="music-review-key">key {k()}</span>}</Show>
              <Show when={a().bpm}>
                {(b) => (
                  <span title="From the predicted bar lines; the project tempo is not changed.">
                    {a().meter ? `${a().meter![0]}/${a().meter![1]} ` : ""}≈{b()} BPM
                  </span>
                )}
              </Show>
              <span class="mr-tag" data-testid="music-review-provider" title="Where these predictions came from.">
                {PROVIDER_LABEL[a().provider] ?? a().provider}
              </span>
              <span class="mr-hint">Preview is synthetic piano at −6 dB.</span>
            </span>
            <span class="mr-facts" role="group" aria-label="Apply predicted notes">
              <span class="mr-modes" role="group" aria-label="Lane">
                <button
                  type="button"
                  data-testid="music-review-lane-vocal"
                  aria-pressed={lane() === "vocal"}
                  disabled={a().vocal_notes === 0}
                  title="Apply the predicted vocal line."
                  onClick={() => setLane("vocal")}
                >
                  Vocal
                </button>
                <button
                  type="button"
                  data-testid="music-review-lane-instrumental"
                  aria-pressed={lane() === "instrumental"}
                  disabled={a().instrumental_notes === 0}
                  title={
                    a().instrumental_notes === 0
                      ? "The analysis predicted no instrumental notes."
                      : "Apply the predicted instrumental line."
                  }
                  onClick={() => setLane("instrumental")}
                >
                  Instrumental
                </button>
              </span>
              <label class="pl-field">
                from
                <input
                  type="number"
                  data-testid="music-review-from"
                  step="0.001"
                  min={a().range_sec[0]}
                  max={a().range_sec[1]}
                  value={from()}
                  title="Range start, seconds into the recording."
                  onChange={(e) => setFrom(Number(e.currentTarget.value))}
                />
                to
                <input
                  type="number"
                  data-testid="music-review-to"
                  step="0.001"
                  min={a().range_sec[0]}
                  max={a().range_sec[1]}
                  value={to()}
                  title={`Range end, seconds into the recording (at most ${MAX_BARS} bars after the start).`}
                  onChange={(e) => setTo(Number(e.currentTarget.value))}
                />
                s
              </label>
              <button
                type="button"
                data-testid="music-review-apply"
                disabled={props.readOnly() || applying()}
                aria-busy={applying()}
                title="Add these predicted notes as editable notes on a new piano track. The recording and tempo stay as they are; one undo step."
                onClick={applyAnalysis}
              >
                Apply to new track
              </button>
              <button
                type="button"
                data-testid="music-review-compare"
                disabled={props.readOnly() || applying()}
                title="Transcribe the same range with Basic Pitch (no quantize, no key snap) onto its own track, to compare."
                onClick={compareBasicPitch}
              >
                Compare: Basic Pitch
              </button>
              <button
                type="button"
                data-testid="music-review-apply-chords"
                disabled={props.readOnly() || applying() || (a().harmony?.chords.length ?? 0) === 0}
                title="Add simple block chords generated from the predicted chord labels on a new track (accompaniment, not the song's instruments). One undo step."
                onClick={applyChords}
              >
                Apply chords
              </button>
              <button
                type="button"
                data-testid="music-review-apply-sections"
                disabled={props.readOnly() || applying() || (a().harmony?.sections.length ?? 0) === 0}
                title="Add the predicted sections to the ruler. The tempo stays as it is. One undo step."
                onClick={() => void applySections()}
              >
                Apply sections
              </button>
              <button
                type="button"
                data-testid="music-review-inspect"
                title="Show what an agent reads for the from/to range: key, tempo, chords, sections, notes and your corrections. Read only."
                onClick={() => void inspectContext()}
              >
                Inspect context
              </button>
              <Show when={applyNote()}>
                {(n) => (
                  <span class="mr-hint" role="status" data-testid="music-review-apply-note">
                    {n()}
                  </span>
                )}
              </Show>
            </span>
            <Show when={ghost()}>
              {(g) => (
                <svg
                  class="mr-ghost"
                  data-testid="music-review-ghost"
                  viewBox={`0 0 1000 ${g().rows}`}
                  preserveAspectRatio="none"
                  role="img"
                  aria-label={`Predicted notes, MIDI ${g().lo} to ${g().hi}`}
                >
                  <For each={a().notes}>
                    {(n) => (
                      <rect
                        class={n[3] === 0 ? "mr-note" : "mr-note mr-note-inst"}
                        x={((n[0] - g().t0) / g().span) * 1000}
                        y={g().hi - n[2]}
                        width={Math.max(((n[1] - n[0]) / g().span) * 1000 - 0.6, 0.6)}
                        height={1}
                      />
                    )}
                  </For>
                </svg>
              )}
            </Show>
            <Show when={a().harmony}>
              {(h) => {
                const t0 = () => a().range_sec[0];
                const span = () => Math.max(a().range_sec[1] - a().range_sec[0], 0.001);
                const pct = (s: number) => `${(((s - t0()) / span()) * 100).toFixed(3)}%`;
                return (
                  <div class="mr-strip" data-testid="music-review-harmony">
                    <For each={[["sections", "Sections"], ["chords", "Chords"]] as const}>
                      {([key, name]) => (
                        <div class="mr-lane" aria-label={`${name} — click one to correct it`}>
                          <For each={review()?.[key] ?? []}>
                            {(it) => (
                              <button
                                type="button"
                                class={key === "chords" ? "mr-chord" : "mr-section"}
                                classList={{ "mr-corrected": it.corrected, "mr-picked": picked() === it.id }}
                                data-testid={`music-review-item-${it.id}`}
                                style={{ left: pct(it.start), width: pct(it.end - it.start + t0()) }}
                                title={`${it.display}${it.corrected ? ` (yours; predicted ${it.predicted_display})` : " (predicted)"}${it.locked ? ", locked" : ""}, ${it.start.toFixed(3)}–${it.end.toFixed(3)} s`}
                                aria-pressed={picked() === it.id}
                                onClick={() => pick(it)}
                              >
                                {it.locked ? "🔒 " : ""}
                                {it.display}
                                {it.proposal !== null ? " •" : ""}
                              </button>
                            )}
                          </For>
                        </div>
                      )}
                    </For>
                    <div class="mr-lane mr-bars" aria-label="Predicted bars — click one to loop two bars">
                      <For each={h().bars}>
                        {(b, i) => (
                          <button
                            type="button"
                            class="mr-bar"
                            data-testid={`music-review-bar-${i()}`}
                            style={{ left: pct(b) }}
                            title={`Bar ${i() + 1} at ${b.toFixed(3)} s — click to loop two bars from here`}
                            aria-label={`Loop two bars from bar ${i() + 1} at ${b.toFixed(3)} seconds`}
                            onClick={() => void loopFromBar(i())}
                          />
                        )}
                      </For>
                    </div>
                  </div>
                );
              }}
            </Show>
            <Show when={(review()?.conflicts.length ?? 0) > 0}>
              <div class="mr-row" data-testid="music-review-conflicts">
                <span>Some corrections were made at the same time elsewhere and clash; one is shown.</span>
                <For each={review()?.conflicts ?? []}>
                  {(id) => (
                    <button type="button" disabled={props.readOnly()} onClick={() => void correct("revert", {}, id)}>
                      Drop the clashing edit
                    </button>
                  )}
                </For>
              </div>
            </Show>
            <Show when={inspect()}>
              {(i) => (
                <div class="mr-inspect" data-testid="music-review-context" role="region" aria-label="Musical context">
                  <p>{i().ctx.summary}</p>
                  <p data-testid="music-review-compare-summary">{i().cmp.summary}</p>
                  <Show when={i().ctx.notes.page.length > 0}>
                    <p>
                      Notes: {i().ctx.notes.page.slice(0, 12).map((n) => `${n.name} at ${n.start.toFixed(3)} s`).join(", ")}
                      {i().ctx.notes.total > 12 ? ` … (${i().ctx.notes.total} in range)` : ""}
                    </p>
                  </Show>
                  <For each={i().ctx.warnings}>{(w) => <p class="mr-warn">{w}</p>}</For>
                  <details>
                    <summary>JSON (what the agent receives)</summary>
                    <button type="button" onClick={() => void navigator.clipboard?.writeText(JSON.stringify(i(), null, 2))}>
                      Copy JSON
                    </button>
                    <pre>{JSON.stringify(i(), null, 2)}</pre>
                  </details>
                  <button type="button" onClick={() => setInspect(null)}>
                    Hide
                  </button>
                </div>
              )}
            </Show>
            <Show when={pickedItem()}>
              {(p) => (
                <div class="mr-edit" data-testid="music-review-edit">
                  <span class="mr-edit-facts">
                    {p().kind === "chord" ? "Chord" : "Section"} {p().item.start.toFixed(3)}–{p().item.end.toFixed(3)} s ·
                    predicted <b>{p().item.predicted_display}</b>
                    <Show when={p().item.corrected}> · yours <b>{p().item.display}</b></Show>
                    <Show when={p().item.locked}> · locked</Show>
                  </span>
                  <Show when={p().item.proposal}>
                    {(np) => (
                      <span class="mr-proposal" data-testid="music-review-proposal">
                        Run again predicts <b>{np()}</b> here.
                        <button type="button" disabled={props.readOnly() || p().item.locked} onClick={() => void correct("revert")}>
                          Use prediction
                        </button>
                        <button type="button" disabled={props.readOnly() || p().item.locked} onClick={() => void correct("keep")}>
                          Keep mine
                        </button>
                      </span>
                    )}
                  </Show>
                  <form
                    class="mr-edit-row"
                    onSubmit={(e) => {
                      e.preventDefault();
                      void correct("relabel", { label: editLabel() });
                    }}
                  >
                    <label>
                      {p().kind === "chord" ? "Chord" : "Name"}
                      <input
                        data-testid="music-review-label"
                        value={editLabel()}
                        disabled={props.readOnly() || p().item.locked}
                        onInput={(e) => setEditLabel(e.currentTarget.value)}
                      />
                    </label>
                    <button type="submit" data-testid="music-review-relabel" disabled={props.readOnly() || p().item.locked}>
                      Rename
                    </button>
                  </form>
                  <span class="mr-edit-row">
                    <label>
                      at
                      <input
                        type="number"
                        step="0.001"
                        value={splitAt()}
                        disabled={props.readOnly() || p().item.locked}
                        onInput={(e) => setSplitAt(e.currentTarget.valueAsNumber)}
                      />
                      s
                    </label>
                    <button type="button" disabled={props.readOnly() || p().item.locked} onClick={() => void correct("split", { at_sec: splitAt() })}>
                      Split
                    </button>
                    <button type="button" disabled={props.readOnly() || p().item.locked} onClick={() => void correct("merge")}>
                      Merge with next
                    </button>
                  </span>
                  <span class="mr-edit-row">
                    <label>
                      from
                      <input type="number" step="0.001" value={moveFrom()} disabled={props.readOnly() || p().item.locked} onInput={(e) => setMoveFrom(e.currentTarget.valueAsNumber)} />
                    </label>
                    <label>
                      to
                      <input type="number" step="0.001" value={moveTo()} disabled={props.readOnly() || p().item.locked} onInput={(e) => setMoveTo(e.currentTarget.valueAsNumber)} />
                    </label>
                    <button
                      type="button"
                      disabled={props.readOnly() || p().item.locked}
                      onClick={() => void correct("move", { start_sec: moveFrom(), end_sec: moveTo() })}
                    >
                      Move
                    </button>
                  </span>
                  <button
                    type="button"
                    data-testid="music-review-lock"
                    aria-pressed={p().item.locked}
                    disabled={props.readOnly()}
                    title="Locked items stay exactly as they are, also when you run the analysis again."
                    onClick={() => void correct(p().item.locked ? "unlock" : "lock")}
                  >
                    {p().item.locked ? "Unlock" : "Lock"}
                  </button>
                  <Show when={p().item.corrected && p().item.proposal === null}>
                    <button type="button" disabled={props.readOnly() || p().item.locked} onClick={() => void correct("revert")}>
                      Use prediction
                    </button>
                  </Show>
                  <button type="button" class="mr-close" aria-label="Close the correction row" onClick={() => setPicked(null)}>
                    Done
                  </button>
                </div>
              )}
            </Show>
          </>
        )}
      </Show>
    </div>
  );
}
