//! Music review (opt-in experiment): a saved melody/harmony analysis
//! of an audio recording, checked against the recording's bytes and
//! placed on an audio clip for listening. Nothing here is ever written
//! to the project doc — the host keeps analyses in memory and only the
//! engine's compiled copy carries the preview track.

pub use crate::model::MusicCorrection;
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::model::{
    Clip, Instrument, Note, Pattern, PatternOrigin, Performance, Project, Slot, Strip, Track,
    TrackKind, TrackRole, DEFAULT_VELOCITY, PATTERN_LEN_MAX, PATTERN_LEN_STEP, PPQ,
};
use crate::CoreError;

/// Version of the in-memory representation below.
pub const MUSIC_ANALYSIS_VERSION: u32 = 1;
/// Largest analysis file read (bytes).
pub const MUSIC_ANALYSIS_MAX_BYTES: u64 = 16 << 20;
/// Most notes / chords / beats / bars accepted per lane.
pub const MUSIC_ANALYSIS_MAX_EVENTS: usize = 100_000;
/// Id of the synthetic preview track in the engine's compiled copy.
pub const MUSIC_PREVIEW_TRACK_ID: &str = "music-review-preview";
/// Preview track level: a safe, fixed gain below the recording.
pub const MUSIC_PREVIEW_GAIN_DB: f64 = -6.0;

/// Which melody lane a note came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Lane {
    /// Track 0 of the analysis.
    Vocal,
    /// Track 1 of the analysis.
    Instrumental,
}

/// One predicted note, absolute source time in microseconds.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AnalysisNote {
    /// Onset, µs from the recording start.
    pub start_us: u64,
    /// End, µs from the recording start; always > `start_us`.
    pub end_us: u64,
    /// MIDI pitch 0–127.
    pub pitch: u8,
    /// Melody lane.
    pub lane: Lane,
}

/// One predicted chord interval, absolute µs.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AnalysisChord {
    /// Start µs.
    pub start_us: u64,
    /// End µs (> start).
    pub end_us: u64,
    /// The raw label as predicted (e.g. `"D#:min"`), never respelled.
    pub label: String,
}

/// An immutable, validated analysis of one region of one recording.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MusicAnalysis {
    /// [`MUSIC_ANALYSIS_VERSION`].
    pub version: u32,
    /// SHA-256 hex (lowercase) of the original recording's bytes.
    pub sha256: String,
    /// Region start frame at `rate`.
    pub start_frame: u64,
    /// Region end frame at `rate` (> start).
    pub end_frame: u64,
    /// The rate the region frames count at.
    pub rate: u32,
    /// Region start, µs.
    pub start_us: u64,
    /// Region end, µs.
    pub end_us: u64,
    /// Notes sorted by start (ties keep file order — repeated attacks
    /// stay separate notes, never joined).
    pub notes: Vec<AnalysisNote>,
    /// Chord intervals sorted by start.
    pub chords: Vec<AnalysisChord>,
    /// Beat times, µs, ascending.
    pub beats_us: Vec<u64>,
    /// Downbeat (bar) times, µs, ascending.
    pub bars_us: Vec<u64>,
    /// First key label seen (raw, e.g. `"Eb:minor"`).
    pub key: Option<String>,
    /// First meter seen (`[numerator, denominator]`).
    pub meter: Option<[u32; 2]>,
    /// Section starts (µs, raw label) in time order. A start may repeat
    /// the previous label: it is still a boundary.
    pub sections: Vec<(u64, String)>,
}

#[derive(Deserialize)]
struct RawRegion {
    sha256: String,
    start_frame: u64,
    end_frame: u64,
    rate: u32,
}

#[derive(Deserialize)]
struct RawNote {
    start: i64,
    end: i64,
    pitch: i64,
    track: i64,
}

#[derive(Deserialize)]
struct RawEvent {
    #[serde(default)]
    us: Option<i64>,
    #[serde(default)]
    structure: Option<String>,
    #[serde(default)]
    key: Option<String>,
    #[serde(default)]
    meter: Option<Vec<u32>>,
}

#[derive(Deserialize)]
struct Raw {
    notes: Vec<RawNote>,
    #[serde(default)]
    chords: Vec<(i64, i64, String)>,
    #[serde(default)]
    beats: Vec<i64>,
    #[serde(default)]
    bars: Vec<i64>,
    #[serde(default)]
    events: Vec<RawEvent>,
    start_us: i64,
    end_us: i64,
    region: RawRegion,
}

fn bad(msg: impl Into<String>) -> CoreError {
    CoreError::new("invalid_analysis", msg.into())
}

fn us_of_frame(frame: u64, rate: u32) -> u64 {
    ((frame as u128 * 1_000_000 + rate as u128 / 2) / rate as u128) as u64
}

impl MusicAnalysis {
    /// Parse and validate a saved `normalized.json` (absolute-µs
    /// times). Every time must sit inside the region, every pitch in
    /// 0–127, every lane 0 (vocal) or 1 (instrumental); counts are
    /// capped. Errors say what is wrong, never panic.
    pub fn parse(bytes: &[u8]) -> Result<Self, CoreError> {
        if bytes.len() as u64 > MUSIC_ANALYSIS_MAX_BYTES {
            return Err(bad(format!(
                "the analysis file is larger than {} MiB",
                MUSIC_ANALYSIS_MAX_BYTES >> 20
            )));
        }
        let raw: Raw = serde_json::from_slice(bytes).map_err(|e| {
            bad(format!(
                "not a saved analysis (normalized.json with notes, chords, beats, bars, start_us, end_us, region): {e}"
            ))
        })?;
        let r = &raw.region;
        if r.sha256.len() != 64 || !r.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(bad("region.sha256 must be 64 hex chars"));
        }
        if !(8_000..=384_000).contains(&r.rate) {
            return Err(bad(format!(
                "region.rate {} is outside 8000–384000",
                r.rate
            )));
        }
        if r.end_frame <= r.start_frame {
            return Err(bad("region.end_frame must be after start_frame"));
        }
        let (start_us, end_us) = (
            us_of_frame(r.start_frame, r.rate),
            us_of_frame(r.end_frame, r.rate),
        );
        if raw.start_us.unsigned_abs().abs_diff(start_us) > 1
            || raw.end_us.unsigned_abs().abs_diff(end_us) > 1
            || raw.start_us < 0
        {
            return Err(bad(
                "start_us/end_us do not match the region frames at its rate",
            ));
        }
        for (name, n) in [
            ("notes", raw.notes.len()),
            ("chords", raw.chords.len()),
            ("beats", raw.beats.len()),
            ("bars", raw.bars.len()),
            ("events", raw.events.len()),
        ] {
            if n > MUSIC_ANALYSIS_MAX_EVENTS {
                return Err(bad(format!(
                    "{name}: {n} entries, more than {MUSIC_ANALYSIS_MAX_EVENTS}"
                )));
            }
        }
        let inside = |t: i64| t >= start_us as i64 && t <= end_us as i64;
        let mut notes = Vec::with_capacity(raw.notes.len());
        for (i, n) in raw.notes.iter().enumerate() {
            if !inside(n.start) || !inside(n.end) || n.end <= n.start {
                return Err(bad(format!(
                    "notes[{i}]: times must be inside the region and end after start"
                )));
            }
            let pitch = u8::try_from(n.pitch).ok().filter(|p| *p <= 127);
            let lane = match n.track {
                0 => Lane::Vocal,
                1 => Lane::Instrumental,
                t => {
                    return Err(bad(format!(
                        "notes[{i}]: track {t} is not 0 (vocal) or 1 (instrumental)"
                    )))
                }
            };
            let Some(pitch) = pitch else {
                return Err(bad(format!(
                    "notes[{i}]: pitch {} is outside 0–127",
                    n.pitch
                )));
            };
            notes.push(AnalysisNote {
                start_us: n.start as u64,
                end_us: n.end as u64,
                pitch,
                lane,
            });
        }
        notes.sort_by_key(|n| n.start_us); // stable: file order kept on ties
        let mut chords = Vec::with_capacity(raw.chords.len());
        for (i, (s, e, label)) in raw.chords.iter().enumerate() {
            if !inside(*s) || !inside(*e) || e <= s || label.is_empty() || label.len() > 32 {
                return Err(bad(format!(
                    "chords[{i}]: needs start < end inside the region and a 1–32 char label"
                )));
            }
            chords.push(AnalysisChord {
                start_us: *s as u64,
                end_us: *e as u64,
                label: label.clone(),
            });
        }
        chords.sort_by_key(|c| c.start_us);
        let times = |name: &str, v: &[i64]| -> Result<Vec<u64>, CoreError> {
            if v.iter().any(|t| !inside(*t)) || v.windows(2).any(|w| w[1] < w[0]) {
                return Err(bad(format!(
                    "{name}: times must be ascending and inside the region"
                )));
            }
            Ok(v.iter().map(|t| *t as u64).collect())
        };
        let key = raw
            .events
            .iter()
            .find_map(|e| e.key.clone())
            .filter(|k| k.len() <= 32);
        let meter = raw
            .events
            .iter()
            .find_map(|e| {
                e.meter
                    .as_deref()
                    .and_then(|m| <[u32; 2]>::try_from(m).ok())
            })
            .filter(|[n, d]| (1..=32).contains(n) && [1, 2, 4, 8, 16, 32].contains(d));
        let mut sections = Vec::new();
        for e in &raw.events {
            if let (Some(us), Some(label)) = (e.us, &e.structure) {
                if inside(us) && !label.trim().is_empty() && label.len() <= 32 {
                    sections.push((us as u64, label.clone()));
                }
            }
        }
        sections.sort_by_key(|s| s.0);
        Ok(Self {
            sections,
            version: MUSIC_ANALYSIS_VERSION,
            sha256: r.sha256.to_ascii_lowercase(),
            start_frame: r.start_frame,
            end_frame: r.end_frame,
            rate: r.rate,
            start_us,
            end_us,
            notes,
            chords,
            beats_us: times("beats", &raw.beats)?,
            bars_us: times("bars", &raw.bars)?,
            key,
            meter,
        })
    }

    /// Notes in one lane.
    pub fn lane_count(&self, lane: Lane) -> usize {
        self.notes.iter().filter(|n| n.lane == lane).count()
    }

    /// Median bar length → BPM in the analysis meter (quarter-note
    /// beats per bar scaled by the meter); `None` with < 2 bars.
    pub fn bar_bpm(&self) -> Option<f64> {
        let mut gaps: Vec<u64> = self
            .bars_us
            .windows(2)
            .map(|w| w[1] - w[0])
            .filter(|g| *g > 0)
            .collect();
        if gaps.is_empty() {
            return None;
        }
        gaps.sort_unstable();
        let bar_us = gaps[gaps.len() / 2] as f64;
        let [num, den] = self.meter.unwrap_or([4, 4]);
        let quarters = f64::from(num) * 4.0 / f64::from(den);
        Some(quarters * 60_000_000.0 / bar_us)
    }
}

/// Exact `round((start/rate + decimal(t)) * 1e6)`, half to even, the
/// way the reference normalizer does it: `t` goes through its shortest
/// decimal form so 0.27 is 0.27, not 0.27000000000000001776.
fn clock_us(start: u64, rate: u32, t: f64) -> Option<u64> {
    let s = format!("{t}");
    let (int, frac) = s.split_once('.').unwrap_or((&s, ""));
    if !t.is_finite() || t < 0.0 || frac.len() > 18 || int.len() > 18 {
        return None;
    }
    let scale = 10i128.pow(frac.len() as u32);
    let digits: i128 = format!("{int}{frac}").parse().ok()?;
    // (start/rate + digits/scale) * 1e6 = num / den
    let num = (i128::from(start) * scale + digits * i128::from(rate)) * 1_000_000;
    let den = i128::from(rate) * scale;
    let (q, r) = (num / den, num % den);
    let q = match (2 * r).cmp(&den) {
        std::cmp::Ordering::Greater => q + 1,
        std::cmp::Ordering::Equal if q % 2 == 1 => q + 1,
        _ => q,
    };
    u64::try_from(q).ok()
}

#[derive(Deserialize)]
struct EnvEvent {
    time: f64,
    global_subbeat: u64,
    values: EnvValues,
}

#[derive(Deserialize, Default)]
struct EnvValues {
    key: Option<String>,
    chord: Option<String>,
    structure: Option<String>,
    rhythm: Option<EnvRhythm>,
    #[serde(default)]
    melody: Vec<EnvNote>,
}

#[derive(Deserialize)]
struct EnvRhythm {
    meter: Option<Vec<u32>>,
    eighth_position: Option<u32>,
}

#[derive(Deserialize)]
struct EnvNote {
    pitch: i64,
    track: i64,
    end_time: f64,
}

#[derive(Deserialize)]
struct Envelope {
    events: Vec<EnvEvent>,
}

impl MusicAnalysis {
    /// Convert a provider's `events.json` envelope (times in seconds
    /// from the crop start) into the absolute-µs analysis, converting
    /// each time exactly once. `sha256`/frames/`rate` name the
    /// analysed region of the original recording. Notes past the crop
    /// end are clipped; everything else invalid is refused.
    pub fn from_events(
        bytes: &[u8],
        sha256: &str,
        start_frame: u64,
        end_frame: u64,
        rate: u32,
    ) -> Result<Self, CoreError> {
        if bytes.len() as u64 > MUSIC_ANALYSIS_MAX_BYTES {
            return Err(bad("the events file is too large"));
        }
        let env: Envelope = serde_json::from_slice(bytes)
            .map_err(|e| bad(format!("not an events envelope: {e}")))?;
        if env.events.is_empty() || env.events.len() > MUSIC_ANALYSIS_MAX_EVENTS {
            return Err(bad("the events list is empty or too long"));
        }
        if rate == 0 || end_frame <= start_frame {
            return Err(bad("bad region"));
        }
        let duration = (end_frame - start_frame) as f64 / f64::from(rate);
        let clock = |t: f64| {
            clock_us(start_frame, rate, t)
                .ok_or_else(|| bad("a time is not a finite, non-negative number"))
        };
        let end_us = clock(duration)?;
        let (mut notes, mut chords, mut beats, mut bars, mut rows) = (
            Vec::new(),
            Vec::<(i64, i64, String)>::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
        );
        let mut meter: Option<Vec<u32>> = None;
        let (mut prev_t, mut prev_s) = (-1.0f64, None::<u64>);
        for (i, e) in env.events.iter().enumerate() {
            let (t, s, v) = (e.time, e.global_subbeat, &e.values);
            if !(t.is_finite() && (0.0..=duration).contains(&t))
                || t < prev_t
                || prev_s.is_some_and(|p| s < p)
            {
                return Err(bad(format!(
                    "events[{i}]: time out of range or out of order"
                )));
            }
            (prev_t, prev_s) = (t, Some(s));
            let us = clock(t)?;
            let mut row = serde_json::Map::new();
            row.insert("us".into(), us.into());
            for (k, val) in [
                ("key", &v.key),
                ("chord", &v.chord),
                ("structure", &v.structure),
            ] {
                if let Some(val) = val {
                    if val.trim().is_empty() {
                        return Err(bad(format!("events[{i}]: empty {k}")));
                    }
                    row.insert(k.into(), val.clone().into());
                }
            }
            if let Some(r) = &v.rhythm {
                if let Some(m) = &r.meter {
                    if m.len() != 2 || m[0] == 0 || ![1, 2, 4, 8, 16].contains(&m[1]) {
                        return Err(bad(format!("events[{i}]: bad meter")));
                    }
                    meter = Some(m.clone());
                }
                if let Some(m) = &meter {
                    row.insert("meter".into(), serde_json::json!(m));
                }
                if let Some(p) = r.eighth_position {
                    if beats.last().is_some_and(|b| us <= *b) {
                        return Err(bad(format!("events[{i}]: repeated beat")));
                    }
                    beats.push(us);
                    if p == 0 {
                        bars.push(us);
                    }
                }
            }
            if let Some(c) = &v.chord {
                if let Some(last) = chords.last_mut() {
                    if us as i64 <= last.0 {
                        return Err(bad(format!("events[{i}]: duplicate chord")));
                    }
                    last.1 = us as i64;
                }
                if us < end_us {
                    chords.push((us as i64, end_us as i64, c.clone()));
                }
            }
            for n in &v.melody {
                if !(0..=127).contains(&n.pitch) || !(0..=1).contains(&n.track) {
                    return Err(bad(format!("events[{i}]: pitch or track out of range")));
                }
                let end = clock(n.end_time.min(duration))?;
                if end <= us {
                    return Err(bad(format!("events[{i}]: note ends before it starts")));
                }
                notes.push(serde_json::json!({"start": us, "end": end, "pitch": n.pitch, "track": n.track}));
            }
            rows.push(serde_json::Value::Object(row));
        }
        let start_us = clock(0.0)?;
        let normalized = serde_json::json!({
            "notes": notes, "chords": chords, "beats": beats, "bars": bars, "events": rows,
            "start_us": start_us, "end_us": end_us,
            "region": {"sha256": sha256, "start_frame": start_frame, "end_frame": end_frame, "rate": rate},
        });
        Self::parse(normalized.to_string().as_bytes())
    }
}

/// Harte-style quality → (DAW suffix, intervals).
const HARTE: &[(&str, &str, &[u8])] = &[
    ("maj", "", &[0, 4, 7]),
    ("min", "m", &[0, 3, 7]),
    ("dim", "dim", &[0, 3, 6]),
    ("aug", "aug", &[0, 4, 8]),
    ("sus2", "sus2", &[0, 2, 7]),
    ("sus4", "sus4", &[0, 5, 7]),
    ("maj6", "6", &[0, 4, 7, 9]),
    ("min6", "m6", &[0, 3, 7, 9]),
    ("7", "7", &[0, 4, 7, 10]),
    ("maj7", "maj7", &[0, 4, 7, 11]),
    ("min7", "m7", &[0, 3, 7, 10]),
    ("dim7", "dim7", &[0, 3, 6, 9]),
    ("hdim7", "m7b5", &[0, 3, 6, 10]),
];
const SHARP_NAMES: [&str; 12] = [
    "C", "C♯", "D", "D♯", "E", "F", "F♯", "G", "G♯", "A", "A♯", "B",
];
const FLAT_NAMES: [&str; 12] = [
    "C", "D♭", "D", "E♭", "E", "F", "G♭", "G", "A♭", "A", "B♭", "B",
];

/// A chord label read for people and for playback. The raw label is
/// never changed; `display` respells the root for the key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ChordView {
    /// e.g. `"E♭m"`, `"no chord"`, `"unknown"`, or the raw label when
    /// the quality is not one the DAW plays.
    pub display: String,
    /// Root pitch class and intervals when playable.
    #[serde(skip)]
    pub tones: Option<(u8, &'static [u8])>,
}

/// Whether `key` (e.g. `"Eb:minor"`) is spelled with flats.
pub fn key_uses_flats(key: Option<&str>) -> bool {
    let Some((root, mode)) = key.and_then(|k| k.split_once(':')) else {
        return false;
    };
    let scale = if mode.starts_with("min") {
        "minor"
    } else {
        "major"
    };
    match (
        crate::theory::parse_root_spelling(root),
        crate::theory::parse_scale(scale),
    ) {
        (Some((_, sp)), Some((_, iv))) => sp.acc < 0 || crate::theory::scale_uses_flats(sp, iv),
        _ => false,
    }
}

/// `"Eb:minor"` → `"E♭ minor"`.
pub fn key_display(key: &str) -> String {
    match key.split_once(':') {
        Some((root, mode)) => format!("{} {mode}", root.replace('b', "♭").replace('#', "♯")),
        None => key.to_string(),
    }
}

/// Read a raw chord label (`"D#:min"`, `"N"`, `"X"`).
pub fn chord_view(label: &str, flats: bool) -> ChordView {
    match label {
        "N" => {
            return ChordView {
                display: "no chord".into(),
                tones: None,
            }
        }
        "X" => {
            return ChordView {
                display: "unknown".into(),
                tones: None,
            }
        }
        _ => {}
    }
    if !label.contains(':') {
        if let Some(c) = crate::theory::parse_chord(label) {
            let names = if flats { &FLAT_NAMES } else { &SHARP_NAMES };
            return ChordView {
                display: format!("{}{}", names[usize::from(c.root_pc)], c.quality),
                tones: Some((c.root_pc, c.intervals)),
            };
        }
    }
    let (root, qual) = label.split_once(':').unwrap_or((label, "maj"));
    let qual = qual.split('/').next().unwrap_or(qual);
    let parsed = crate::theory::parse_root_spelling(root).map(|(pc, _)| pc);
    match (parsed, HARTE.iter().find(|(h, _, _)| *h == qual)) {
        (Some(pc), Some((_, suffix, iv))) => {
            let names = if flats { &FLAT_NAMES } else { &SHARP_NAMES };
            ChordView {
                display: format!("{}{suffix}", names[usize::from(pc)]),
                tones: Some((pc, iv)),
            }
        }
        _ => ChordView {
            display: label.to_string(),
            tones: None,
        },
    }
}

/// One reviewed item: a prediction (id `pc<i>`/`ps<i>`, a piece of
/// one keeps its id plus `.n`) or a person's correction (its doc id).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ReviewItem {
    pub id: String,
    pub start_us: u64,
    pub end_us: u64,
    pub label: String,
    /// The prediction this item stands for (for a correction: what was
    /// predicted when it was made).
    pub predicted: String,
    pub corrected: bool,
    pub locked: bool,
    /// A rerun now predicts something else under a correction: the new
    /// prediction, shown as a proposal, never applied by itself.
    pub proposal: Option<String>,
}

/// Predictions with the person's corrections laid over them, in time
/// order. A correction overlapping an earlier one (two peers edited at
/// once) is left out and its id returned in `conflicts`.
pub fn review_items(
    kind: &str,
    predictions: &[(u64, u64, String)],
    corrections: &[&MusicCorrection],
) -> (Vec<ReviewItem>, Vec<String>) {
    let prefix = if kind == "chord" { "pc" } else { "ps" };
    let mut kept: Vec<&MusicCorrection> = Vec::new();
    let mut conflicts = Vec::new();
    let mut sorted: Vec<&MusicCorrection> = corrections.to_vec();
    sorted.sort_by(|a, b| (a.start_us, a.end_us, &a.id).cmp(&(b.start_us, b.end_us, &b.id)));
    for c in sorted {
        if kept.last().is_some_and(|k| k.end_us > c.start_us) {
            conflicts.push(c.id.clone());
        } else {
            kept.push(c);
        }
    }
    let mut items: Vec<ReviewItem> = kept
        .iter()
        .map(|c| {
            let mut now: Vec<&str> = Vec::new();
            for (s, e, l) in predictions {
                if *s < c.end_us && *e > c.start_us && now.last() != Some(&l.as_str()) {
                    now.push(l);
                }
            }
            let now = now.join(" + ");
            ReviewItem {
                id: c.id.clone(),
                start_us: c.start_us,
                end_us: c.end_us,
                label: c.label.clone(),
                predicted: c.predicted.clone(),
                corrected: true,
                locked: c.locked,
                proposal: (!now.is_empty() && now != c.predicted).then_some(now),
            }
        })
        .collect();
    for (i, (s, e, l)) in predictions.iter().enumerate() {
        // The prediction minus every kept correction, in pieces.
        let mut pieces = vec![(*s, *e)];
        for c in &kept {
            pieces = pieces
                .into_iter()
                .flat_map(|(a, b)| {
                    let mut out = Vec::new();
                    if c.start_us > a {
                        out.push((a, b.min(c.start_us)));
                    }
                    if c.end_us < b {
                        out.push((a.max(c.end_us), b));
                    }
                    if c.end_us <= a || c.start_us >= b {
                        out = vec![(a, b)];
                    }
                    out
                })
                .filter(|(a, b)| b > a)
                .collect();
        }
        for (n, (a, b)) in pieces.into_iter().enumerate() {
            items.push(ReviewItem {
                id: if n == 0 {
                    format!("{prefix}{i}")
                } else {
                    format!("{prefix}{i}.{n}")
                },
                start_us: a,
                end_us: b,
                label: l.clone(),
                predicted: l.clone(),
                corrected: false,
                locked: false,
                proposal: None,
            });
        }
    }
    items.sort_by_key(|it| (it.start_us, it.end_us));
    (items, conflicts)
}

impl MusicAnalysis {
    /// Chord or section predictions as spans (sections end where the
    /// next starts, the last at the analysis end).
    pub fn predictions(&self, kind: &str) -> Vec<(u64, u64, String)> {
        if kind == "chord" {
            return self
                .chords
                .iter()
                .map(|c| (c.start_us, c.end_us, c.label.clone()))
                .collect();
        }
        self.sections
            .iter()
            .enumerate()
            .map(|(i, (s, l))| {
                (
                    *s,
                    self.sections.get(i + 1).map_or(self.end_us, |n| n.0),
                    l.clone(),
                )
            })
            .filter(|(s, e, _)| e > s)
            .collect()
    }
}

/// Is `label` a chord the review accepts (Harte `"C#:maj6"`, a DAW
/// symbol `"Db"`, `"N"` or `"X"`)?
pub fn chord_label_ok(label: &str) -> bool {
    matches!(label, "N" | "X") || chord_view(label, false).tones.is_some()
}

/// Where an audio clip sits: what the placement math needs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClipPlacement {
    /// Clip start, project ticks.
    pub start_tick: u64,
    /// Clip length, ticks.
    pub len_ticks: u64,
    /// Seconds into the source where the clip begins.
    pub src_offset_sec: f64,
    /// Fixed project tempo.
    pub bpm: f64,
}

impl ClipPlacement {
    fn src_offset_us(&self) -> f64 {
        self.src_offset_sec * 1_000_000.0
    }
    /// Source µs the clip window covers: `[offset, offset + len)`.
    pub fn window_us(&self) -> (f64, f64) {
        let off = self.src_offset_us();
        (
            off,
            off + self.len_ticks as f64 * 60_000_000.0 / (self.bpm * f64::from(PPQ)),
        )
    }
    /// `clipStartTick + round((sourceUs - clipSourceOffsetUs) * bpm * PPQ / 60e6)`.
    pub fn tick_of(&self, source_us: f64) -> i64 {
        self.start_tick as i64
            + ((source_us - self.src_offset_us()) * self.bpm * f64::from(PPQ) / 60_000_000.0)
                .round() as i64
    }
}

/// A note placed on the project timeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct PlacedNote {
    /// Onset tick.
    pub start: u64,
    /// End tick (> start).
    pub end: u64,
    /// MIDI pitch.
    pub pitch: u8,
}

/// Notes of `lane` intersected with the visible clip window, each
/// endpoint mapped on its own (no snapping); a note shorter than a
/// tick keeps 1 tick.
pub fn place_notes(a: &MusicAnalysis, lane: Lane, p: &ClipPlacement) -> Vec<PlacedNote> {
    let (w0, w1) = p.window_us();
    let clip_end = p.start_tick + p.len_ticks;
    a.notes
        .iter()
        .filter(|n| n.lane == lane)
        .filter_map(|n| {
            let s = (n.start_us as f64).max(w0);
            let e = (n.end_us as f64).min(w1);
            if e <= s {
                return None;
            }
            let start = p.tick_of(s).max(p.start_tick as i64) as u64;
            if start >= clip_end {
                return None;
            }
            let end = (p.tick_of(e).max(start as i64 + 1) as u64).min(clip_end.max(start + 1));
            Some(PlacedNote {
                start,
                end,
                pitch: n.pitch,
            })
        })
        .collect()
}

/// What the listener hears.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PreviewMode {
    /// The recording only (no preview track).
    Original,
    /// The predicted melody only (the source clip muted in the copy).
    Melody,
    /// Both.
    Both,
}

/// The engine copy of `project` with the analysis' vocal melody as a
/// synthetic GM piano track placed under `clip_id`. The source clip is
/// muted in the copy for [`PreviewMode::Melody`]. `Err` explains why
/// the clip cannot be previewed (gone, not audio, not the analysed
/// recording); the caller then plays the project unchanged.
pub fn overlay_project(
    project: &Project,
    a: &MusicAnalysis,
    audio_hash: &str,
    clip_id: &str,
    mode: PreviewMode,
) -> Result<Project, CoreError> {
    let mut out = project.clone();
    if mode == PreviewMode::Original {
        return Ok(out);
    }
    let placement = clip_placement(project, audio_hash, clip_id)?;
    let notes = place_notes(a, Lane::Vocal, &placement);
    if mode == PreviewMode::Melody {
        for t in &mut out.tracks {
            for c in &mut t.clips {
                if let Clip::AudioClip { id, muted, .. } = c {
                    if id == clip_id {
                        *muted = true;
                    }
                }
            }
        }
    }
    let mut clips = Vec::new();
    // One pattern per PATTERN_LEN_MAX chunk of the clip.
    let mut chunk_start = placement.start_tick;
    let clip_end = placement.start_tick + placement.len_ticks;
    let mut k = 0;
    while chunk_start < clip_end {
        let chunk_end = (chunk_start + PATTERN_LEN_MAX).min(clip_end);
        let len = chunk_end - chunk_start;
        let pattern_len = len.div_ceil(PATTERN_LEN_STEP).max(1) * PATTERN_LEN_STEP;
        let pid = format!("{MUSIC_PREVIEW_TRACK_ID}-p{k}");
        let sid = format!("{MUSIC_PREVIEW_TRACK_ID}-s{k}");
        let pnotes = notes
            .iter()
            .filter(|n| n.start >= chunk_start && n.start < chunk_end)
            .enumerate()
            .map(|(i, n)| Note {
                id: format!("n{i}"),
                key: n.pitch,
                start: n.start - chunk_start,
                len: (n.end.min(chunk_end) - n.start).max(1),
                vel: DEFAULT_VELOCITY,
                detune: 0.0,
            })
            .collect();
        out.patterns.insert(
            pid.clone(),
            Pattern {
                id: pid.clone(),
                name: "Music review preview".into(),
                length_ticks: pattern_len,
                swing: 0.0,
                row_lengths: BTreeMap::new(),
                notes: pnotes,
                origin: PatternOrigin::Manual,
                performance: Performance::default(),
            },
        );
        out.slots.insert(
            sid.clone(),
            Slot {
                id: sid.clone(),
                track: MUSIC_PREVIEW_TRACK_ID.into(),
                variants: vec![pid],
                active: 0,
                keeper: None,
            },
        );
        clips.push(Clip::PatternClip {
            id: format!("{MUSIC_PREVIEW_TRACK_ID}-c{k}"),
            slot: sid,
            start: chunk_start,
            len,
            offset: 0,
            muted: false,
        });
        chunk_start = chunk_end;
        k += 1;
    }
    let solo_elsewhere = out.tracks.iter().any(|t| t.solo);
    out.tracks.push(Track {
        id: MUSIC_PREVIEW_TRACK_ID.into(),
        name: "Music review preview (synthetic)".into(),
        color: 0,
        role: TrackRole::Lead,
        kind: TrackKind::Instrument {
            instrument: Instrument::Gm {
                program: 0,
                percussion: false,
            },
        },
        clips,
        strip: Strip {
            volume_db: MUSIC_PREVIEW_GAIN_DB,
            ..Strip::default()
        },
        automation: Vec::new(),
        mute: false,
        // Audible even while another track is soloed: it previews that clip.
        solo: solo_elsewhere,
    });
    Ok(out)
}

/// The clip's placement, after checking it still plays the analysed
/// recording.
pub fn clip_placement(
    project: &Project,
    audio_hash: &str,
    clip_id: &str,
) -> Result<ClipPlacement, CoreError> {
    let clip = project
        .tracks
        .iter()
        .flat_map(|t| t.clips.iter())
        .find_map(|c| match c {
            Clip::AudioClip {
                id,
                takes,
                active,
                start,
                len,
                ..
            } if id == clip_id => Some((takes, *active, *start, *len)),
            _ => None,
        })
        .ok_or_else(|| {
            let ids: Vec<&str> = project
                .tracks
                .iter()
                .flat_map(|t| t.clips.iter())
                .filter_map(|c| match c {
                    Clip::AudioClip { id, .. } => Some(id.as_str()),
                    _ => None,
                })
                .take(30)
                .collect();
            CoreError::new(
                "invalid_args",
                format!(
                    "no audio clip \"{clip_id}\" in the project; audio clips: {}",
                    if ids.is_empty() {
                        "none".to_string()
                    } else {
                        ids.join(", ")
                    }
                ),
            )
        })?;
    let (takes, active, start, len) = clip;
    let take = takes
        .get(active)
        .ok_or_else(|| CoreError::new("invalid_args", "the clip has no active take"))?;
    let file = project.audio.get(&take.audio);
    if file.map(|f| f.hash.as_str()) != Some(audio_hash) {
        return Err(CoreError::new(
            "recording_mismatch",
            "this clip now plays a different recording than the analysis was opened for; open the analysis again",
        ));
    }
    Ok(ClipPlacement {
        start_tick: start,
        len_ticks: len,
        src_offset_sec: take.src_offset_sec,
        bpm: project.tempo_bpm,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Vec<u8> {
        // Synthetic: 48 kHz region 2–6 s, two touching same-pitch notes.
        serde_json::json!({
            "notes": [
                {"start": 2_500_000, "end": 3_000_000, "pitch": 60, "track": 0},
                {"start": 3_000_000, "end": 3_500_000, "pitch": 60, "track": 0},
                {"start": 5_000_000, "end": 6_000_000, "pitch": 64, "track": 0}
            ],
            "chords": [[2_000_000, 4_000_000, "C:maj"], [4_000_000, 6_000_000, "A:min"]],
            "beats": [2_000_000, 2_500_000, 3_000_000],
            "bars": [2_000_000, 4_000_000, 6_000_000],
            "events": [{"key": "C:major", "meter": [4, 4]}],
            "flags": [],
            "start_us": 2_000_000,
            "end_us": 6_000_000,
            "region": {"sha256": "ab".repeat(32), "start_frame": 96_000, "end_frame": 288_000, "rate": 48_000}
        })
        .to_string()
        .into_bytes()
    }

    #[test]
    fn parses_and_keeps_repeated_attacks() {
        let a = MusicAnalysis::parse(&fixture()).unwrap();
        assert_eq!(a.notes.len(), 3);
        assert_eq!(a.notes[0].end_us, a.notes[1].start_us);
        assert_eq!(a.lane_count(Lane::Instrumental), 0);
        assert_eq!(a.key.as_deref(), Some("C:major"));
        assert_eq!(a.bar_bpm().map(|b| b.round()), Some(120.0));
    }

    #[test]
    fn rejects_bad_input() {
        let mut v: serde_json::Value = serde_json::from_slice(&fixture()).unwrap();
        v["notes"][0]["pitch"] = 200.into();
        assert!(MusicAnalysis::parse(v.to_string().as_bytes()).is_err());
        let mut v: serde_json::Value = serde_json::from_slice(&fixture()).unwrap();
        v["notes"][0]["end"] = 9_000_000.into();
        assert!(MusicAnalysis::parse(v.to_string().as_bytes()).is_err());
        let mut v: serde_json::Value = serde_json::from_slice(&fixture()).unwrap();
        v["start_us"] = 1_000_000.into();
        assert!(MusicAnalysis::parse(v.to_string().as_bytes()).is_err());
        assert!(MusicAnalysis::parse(b"{}").is_err());
        assert!(MusicAnalysis::parse(b"not json").is_err());
    }

    #[test]
    fn accepts_44k1_region() {
        let mut v: serde_json::Value = serde_json::from_slice(&fixture()).unwrap();
        v["region"]["rate"] = 44_100.into();
        v["region"]["start_frame"] = 88_200.into();
        v["region"]["end_frame"] = 264_600.into();
        assert!(MusicAnalysis::parse(v.to_string().as_bytes()).is_ok());
    }

    #[test]
    fn clock_is_exact_decimal_half_even() {
        // 12 s crop start at 48 kHz + 0.33 s = 12.33 s exactly.
        assert_eq!(clock_us(576_000, 48_000, 0.33), Some(12_330_000));
        // Half a microsecond rounds to even: 0.5 µs → 0, 1.5 µs → 2.
        assert_eq!(clock_us(0, 1_000_000, 0.0000005), Some(0));
        assert_eq!(clock_us(0, 1_000_000, 0.0000015), Some(2));
        assert_eq!(clock_us(0, 48_000, f64::NAN), None);
    }

    #[test]
    fn converts_an_events_envelope_once() {
        let env = serde_json::json!({"events": [
            {"time": 0.0, "global_subbeat": 0, "values": {"key": "C:major", "chord": "C:maj",
                "rhythm": {"meter": [4, 4], "eighth_position": 0}}},
            {"time": 0.5, "global_subbeat": 2, "values": {"rhythm": {"eighth_position": 2},
                "melody": [{"pitch": 60, "track": 0, "end_time": 1.0}]}},
            {"time": 1.0, "global_subbeat": 4, "values": {"chord": "A:min",
                "melody": [{"pitch": 60, "track": 0, "end_time": 9.0}]}}
        ]});
        let a = MusicAnalysis::from_events(
            env.to_string().as_bytes(),
            &"ab".repeat(32),
            96_000,
            192_000,
            48_000,
        )
        .unwrap();
        // Crop starts at 2 s: crop-relative 0.5 s is absolute 2.5 s.
        assert_eq!(
            (a.notes[0].start_us, a.notes[0].end_us),
            (2_500_000, 3_000_000)
        );
        // A note past the crop end is clipped to it, and stays separate.
        assert_eq!(
            (a.notes[1].start_us, a.notes[1].end_us),
            (3_000_000, 4_000_000)
        );
        assert_eq!(a.chords.len(), 2);
        assert_eq!(a.chords[0].end_us, 3_000_000);
        assert_eq!(a.beats_us, vec![2_000_000, 2_500_000]);
        assert_eq!(a.bars_us, vec![2_000_000]);
        let bad =
            serde_json::json!({"events": [{"time": -1.0, "global_subbeat": 0, "values": {}}]});
        assert!(MusicAnalysis::from_events(
            bad.to_string().as_bytes(),
            &"ab".repeat(32),
            0,
            48_000,
            48_000
        )
        .is_err());
    }

    /// The saved run's events.json converts to its saved normalized.json
    /// (private files named by env; nothing committed).
    #[test]
    #[ignore = "needs private files named by env"]
    fn real_events_match_saved_normalized() {
        let (Ok(events), Ok(norm)) = (
            std::env::var("MUSIC_REVIEW_EVENTS"),
            std::env::var("MUSIC_REVIEW_ANALYSIS"),
        ) else {
            return;
        };
        let saved = MusicAnalysis::parse(&std::fs::read(norm).unwrap()).unwrap();
        let ours = MusicAnalysis::from_events(
            &std::fs::read(events).unwrap(),
            &saved.sha256,
            saved.start_frame,
            saved.end_frame,
            saved.rate,
        )
        .unwrap();
        assert_eq!(ours, saved);
        println!(
            "REAL events → normalized: identical ({} notes)",
            ours.notes.len()
        );
    }

    #[test]
    fn chords_spell_for_the_key_and_keep_no_chord_distinct() {
        let flats = key_uses_flats(Some("Eb:minor"));
        assert!(flats);
        assert!(!key_uses_flats(Some("E:major")));
        assert_eq!(chord_view("D#:min", flats).display, "E♭m");
        assert_eq!(chord_view("C#:maj6", flats).display, "D♭6");
        assert_eq!(chord_view("D#:min", false).display, "D♯m");
        assert_eq!(chord_view("N", flats).display, "no chord");
        assert_eq!(chord_view("X", flats).display, "unknown");
        assert!(chord_view("N", flats).tones.is_none());
        assert_eq!(chord_view("C:weird", flats).display, "C:weird");
        assert_eq!(key_display("Eb:minor"), "E♭ minor");
        assert_eq!(chord_view("Db", flats).display, "D♭");
        assert!(chord_label_ok("Db") && chord_label_ok("N") && !chord_label_ok("H7"));
    }

    fn corr(id: &str, s: u64, e: u64, label: &str, predicted: &str) -> MusicCorrection {
        MusicCorrection {
            id: id.into(),
            recording: "0".repeat(64),
            kind: "chord".into(),
            start_us: s,
            end_us: e,
            label: label.into(),
            predicted: predicted.into(),
            locked: true,
        }
    }

    #[test]
    fn corrections_override_predictions_and_reruns_only_propose() {
        let preds = vec![
            (0, 10, "D#:min".to_string()),
            (10, 20, "C#:maj6".to_string()),
            (20, 30, "B:maj6".to_string()),
        ];
        let c = corr("u1", 10, 20, "Db", "C#:maj6");
        let (items, conflicts) = review_items("chord", &preds, &[&c]);
        assert!(conflicts.is_empty());
        let labels: Vec<&str> = items.iter().map(|i| i.label.as_str()).collect();
        assert_eq!(labels, ["D#:min", "Db", "B:maj6"]);
        assert_eq!(items[1].predicted, "C#:maj6");
        assert_eq!(items[1].proposal, None);
        // A rerun moves the boundary and changes its mind: the correction
        // stays, the new prediction is a proposal, the rest re-flows.
        let rerun = vec![(0, 12, "D#:min".to_string()), (12, 30, "E:maj".to_string())];
        let (items, _) = review_items("chord", &rerun, &[&c]);
        let spans: Vec<(u64, u64, &str)> = items
            .iter()
            .map(|i| (i.start_us, i.end_us, i.label.as_str()))
            .collect();
        assert_eq!(
            spans,
            [(0, 10, "D#:min"), (10, 20, "Db"), (20, 30, "E:maj")]
        );
        assert_eq!(items[1].proposal.as_deref(), Some("D#:min + E:maj"));
        assert_eq!(items[2].id, "pc1");
        // Two peers corrected the same chord at once: one wins, one is a conflict.
        let c2 = corr("u2", 15, 25, "E", "");
        let (items, conflicts) = review_items("chord", &preds, &[&c, &c2]);
        assert_eq!(conflicts, ["u2"]);
        assert!(items.iter().all(|i| i.id != "u2"));
    }

    #[test]
    fn sections_keep_repeated_labels_as_boundaries() {
        let mut v: serde_json::Value = serde_json::from_slice(&fixture()).unwrap();
        v["events"] = serde_json::json!([
            {"us": 2_000_000, "structure": "verse"},
            {"us": 3_000_000, "structure": "verse"},
            {"us": 5_000_000, "structure": "chorus"}
        ]);
        let a = MusicAnalysis::parse(v.to_string().as_bytes()).unwrap();
        assert_eq!(a.sections.len(), 3);
        assert_eq!(a.sections[1], (3_000_000, "verse".to_string()));
    }

    #[test]
    fn maps_endpoints_onto_the_clip() {
        let a = MusicAnalysis::parse(&fixture()).unwrap();
        // Clip at 3840 ticks, 2 s into the source, 120 BPM, 8 s long.
        let p = ClipPlacement {
            start_tick: 3840,
            len_ticks: 8 * 1920,
            src_offset_sec: 2.0,
            bpm: 120.0,
        };
        let placed = place_notes(&a, Lane::Vocal, &p);
        assert_eq!(
            placed[0],
            PlacedNote {
                start: 4800,
                end: 5760,
                pitch: 60
            }
        );
        // The repeated attack stays a separate note starting where the first ends.
        assert_eq!(
            placed[1],
            PlacedNote {
                start: 5760,
                end: 6720,
                pitch: 60
            }
        );
        // Trim: a clip starting 3.2 s in shows only the tail of note 2.
        let p = ClipPlacement {
            start_tick: 0,
            len_ticks: 1920,
            src_offset_sec: 3.2,
            bpm: 120.0,
        };
        let placed = place_notes(&a, Lane::Vocal, &p);
        assert_eq!(
            placed,
            vec![PlacedNote {
                start: 0,
                end: 576,
                pitch: 60
            }]
        );
        // The window ends at 4.2 s: the 5 s note is outside.
        assert!(place_notes(&a, Lane::Instrumental, &p).is_empty());
    }
}
