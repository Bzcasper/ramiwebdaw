"""RamiWebDAW music-review worker: runs ONE job, then exits.

Reads job.json and input.f32 (mono float32, native rate) from the job
directory given by --job, writes out/events.json, and prints one JSON
object per line: {"stage": ...} progress or {"error": ...}. Runs fully
offline. Model code is loaded from the reviewed snapshot folders the
host already verified; nothing is downloaded or installed.
"""
import json
import math
import struct
import sys
import time
from pathlib import Path


def say(**fields):
    print(json.dumps(fields), flush=True)


def synthetic(spec, raw, out):
    """Simulated provider: a deterministic sketch that follows the audio's
    loudness, so different passages give different notes. Not music
    analysis; results are labelled simulated."""
    rate = spec["rate"]
    n = len(raw) // 4
    samples = struct.unpack("<%df" % n, raw)
    dur = n / rate
    beat = 0.5
    events = []
    i = 0
    t = 0.0
    while t < dur - 1e-9:
        a, b = int(t * rate), min(n, int((t + beat) * rate))
        rms = math.sqrt(sum(x * x for x in samples[a:b]) / max(1, b - a))
        pos = (i % 4) * 2
        values = {"rhythm": {"eighth_position": pos}}
        if i == 0:
            values["rhythm"]["meter"] = [4, 4]
            values["key"] = "C:major"
        if pos == 0:
            values["chord"] = "C:maj" if (i // 4) % 2 == 0 else "A:min"
        if rms > 1e-4:
            pitch = 60 + int(rms * 240) % 12
            values["melody"] = [{"pitch": pitch, "track": 0, "end_time": round(min(dur, t + beat), 6)}]
        events.append({"time": round(t, 6), "global_subbeat": i * 4, "values": values})
        i += 1
        t = i * beat
    (out / "events.json").write_text(json.dumps({"schema_version": "v1", "events": events}))


def sheetsage(spec, raw, out, job):
    import torch
    import torchaudio
    from transformers import AutoModel

    if not torch.cuda.is_available():
        say(error="no_cuda")
        return 3
    wave = torch.frombuffer(bytearray(raw), dtype=torch.float32)
    if not torch.isfinite(wave).all():
        say(error="bad_input", detail="non-finite samples")
        return 2
    if spec["rate"] != 24000:
        # The only resample, matching the reference probe.
        wave = torchaudio.functional.resample(wave, spec["rate"], 24000)
    say(stage="loading")
    t = time.monotonic()
    model = AutoModel.from_pretrained(
        spec["sheet"], trust_remote_code=True, local_files_only=True, base_model_path=spec["mert"]
    ).eval().to("cuda")
    torch.cuda.synchronize()
    say(stage="loaded", seconds=time.monotonic() - t)
    precision = "bf16" if torch.cuda.is_bf16_supported() else "fp32"
    torch.manual_seed(0)
    torch.cuda.reset_peak_memory_stats()

    def progress(event):
        say(stage="analyzing", window=event.get("window"), windows=event.get("windows"))

    t = time.monotonic()
    with torch.inference_mode():
        model.transcribe(
            wave, sampling_rate=24000, output_dir=str(out), preset=spec["preset"],
            melody_only=False, dtype=precision, progress=progress, render_audio=False,
            render_score=False, export_logits=False, export_scores=False,
            export_embeddings=False, output_hidden_states=False,
        )
    torch.cuda.synchronize()
    say(stage="done", seconds=time.monotonic() - t, precision=precision,
        peak_mib=torch.cuda.max_memory_allocated() / 2**20)
    return 0


def main():
    sys.dont_write_bytecode = True
    job = Path(sys.argv[sys.argv.index("--job") + 1])
    spec = json.loads((job / "job.json").read_text(encoding="utf-8"))
    raw = (job / "input.f32").read_bytes()
    if len(raw) != spec["frames"] * 4:
        say(error="bad_input", detail="input size")
        return 2
    out = job / "out"
    out.mkdir()
    try:
        if spec["provider"] == "synthetic":
            t = time.monotonic()
            say(stage="loaded", seconds=0.0)
            synthetic(spec, raw, out)
            say(stage="done", seconds=time.monotonic() - t)
            return 0
        return sheetsage(spec, raw, out, job)
    except Exception as exc:  # report, never hang
        text = str(exc)
        say(error="oom" if "out of memory" in text.lower() else type(exc).__name__, detail=text[:200])
        return 2


if __name__ == "__main__":
    sys.exit(main())
