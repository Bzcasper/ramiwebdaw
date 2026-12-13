//! Music review live analysis (experiment): one local Python process
//! per cache miss, in a private job directory, with the model files
//! checked against the user's independently verified manifest AND the
//! reviewed pins compiled in here before Python starts. No shell, no
//! agent-chosen executable, no downloads, no CPU fallback.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rdaw_core::CoreError;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// The reviewed model revisions.
pub const PINS: [(&str, &str); 2] = [
    ("sheet", "fc5537d158e6045d5f45b3410c831fce638ca4c1"),
    ("mert", "ef3b0e441d17b9f6ecd3b031d8d6d2d8f25fc683"),
];
/// SHA-256 of the parent encoder weights (`mert/model.safetensors`).
pub const PARENT: &str = "e6dd2ab187d6dd62b6521cd7d8f932e237acf0c5757745a7232082e28391350d";
/// Reviewed code and license files of the SheetSage2 snapshot.
const REVIEW_SHEET: &[(&str, &str)] = &[
    (
        "LICENSE",
        "73593d6cad4ca80f3ab1448a4908f92ab802dfffe029561e3b12fa7d07c8b87c",
    ),
    (
        "THIRD_PARTY_NOTICES.md",
        "ab8b195c2c1475f254a04181a9841db2f2581c579b95858c78ee0040eb495a29",
    ),
    (
        "__init__.py",
        "19539a965cabf22d08231688efc15547d005e6345745f48684c2f02d010f82fd",
    ),
    (
        "audio_sheetsage2.py",
        "ecce56e7bb8a08cbca9eb27a74d9aeff17f55e80efcc7c48f7436440f610ccc1",
    ),
    (
        "chord_spelling_sheetsage2.py",
        "5a673e3c8caa6d0a4cda19227ce5587c611a2bf85343f6bc623e3d66d99ed8b1",
    ),
    (
        "configuration_mert2.py",
        "77b53ec9d7ee31a599d744fb006e812c7eeaf7390deb46e2f460cf8c17b00bd6",
    ),
    (
        "configuration_sheetsage2.py",
        "730e8f54cfafd24eb56ec04c279637b4d6c96bcb819d5b6ec4e03eeb748fb4fc",
    ),
    (
        "durations_sheetsage2.py",
        "abbc297b70b63a86f8509b1db74d0e85d7b46dcb83867cf33741c43f9d49db83",
    ),
    (
        "exports_sheetsage2.py",
        "11782cff50f96dac1bf1eedefed86b3cd60222e31b8456bee366eeb373b6a7e5",
    ),
    (
        "generation_sheetsage2.py",
        "b58dbbfaebfba2a441a79b8c36183f0e4956acdd3aaf7c655c559933b4c20afd",
    ),
    (
        "infer.py",
        "20e6b23c910bfdecf012a8ee8d45efcb31cb6cb21351da5921d95fb877e70de6",
    ),
    (
        "io_sheetsage2.py",
        "afb5b4d4a52b513b11cfdad40e7b9d2286dd4ff6585b89688dbb31b3d5376da6",
    ),
    (
        "labels_sheetsage2.py",
        "4a80870695dd91da6070e7d8d0ce6b50f3bf71c3f629417a86cf12f4ef4f97e0",
    ),
    (
        "midi_sheetsage2.py",
        "32f80d13592c669e56683ebb4c415f13bf8278c8ad1fe43afa500347bed35099",
    ),
    (
        "modeling_mert2.py",
        "69590e5e38d77df5a6bab2310e9d90bada874a2577ee9e7af24a5e96f44d8826",
    ),
    (
        "modeling_sheetsage2.py",
        "46bb685331330012158d72769fc87b24c7825e973d9e7c2c828a1bc3ac6f8e81",
    ),
    (
        "notation_sheetsage2.py",
        "f75f0e8b268cd9e9c622d791d3fd77d2e68ad355a4e67018c7e15aeb2bc05af7",
    ),
    (
        "pipeline_sheetsage2.py",
        "0ae572554ca375323e2aa4ea1fb25ba27e7f4d520c0ba5b101d74930c0a66c33",
    ),
    (
        "processing_sheetsage2.py",
        "6572ef0667da4f6e5bce2f61f21f668e688fdde41d2bde32047760b484721869",
    ),
    (
        "render.py",
        "446b18e0ba7250c8584c14bda241f8d063083cd10b1432de82c3cf56736af9de",
    ),
    (
        "rendering_sheetsage2.py",
        "ddbcaf314139d67727cb5df6840d7d60d671d5c67f6b185a26b840df1e2d9288",
    ),
    (
        "schema_sheetsage2.py",
        "3ee069f0d4dcfb8080f730c43676318d471ab6b3cfef86c6c225aa63a9db182f",
    ),
    (
        "setup_render.py",
        "8ee1004067f8e50443005a761d86435337f6ee71eeabf447d543eb5f3ad5561d",
    ),
    (
        "tensors_sheetsage2.py",
        "51f72b51ed5a22c751d5adf915198490b1a95ec8959fcf9a38ee71b4444fc8b3",
    ),
    (
        "tokenization_sheetsage2.py",
        "2ad9f7734e3d9f750fe575f22fd9ec03a9a4ab52497a6314e76f53ed9024fa75",
    ),
];
/// Reviewed code and license files of the MERT snapshot.
const REVIEW_MERT: &[(&str, &str)] = &[
    (
        "LICENSE",
        "73593d6cad4ca80f3ab1448a4908f92ab802dfffe029561e3b12fa7d07c8b87c",
    ),
    (
        "THIRD_PARTY_NOTICES.md",
        "ce8fd578969f1bdad9a0be5e20cab0251dc4253bd4dbfaa9abeb1c11d68bafdc",
    ),
    (
        "configuration_mert2.py",
        "77b53ec9d7ee31a599d744fb006e812c7eeaf7390deb46e2f460cf8c17b00bd6",
    ),
    (
        "modeling_mert2.py",
        "69590e5e38d77df5a6bab2310e9d90bada874a2577ee9e7af24a5e96f44d8826",
    ),
];
/// Bumped when decoding/mixing/framing of the input changes (cache key).
pub const PREPROCESS_VERSION: u32 = 1;
/// Longest region analysed at once: the model's default encoder window.
pub const MAX_REGION_SEC: f64 = 300.0;
/// A worker that runs longer is stopped.
pub const JOB_TIMEOUT: Duration = Duration::from_secs(15 * 60);
/// The worker script, written into each job dir (never into a model dir).
const WORKER_PY: &str = include_str!("music_worker.py");

/// Where the reviewed environment lives — local settings only, never in
/// the project and never from an agent.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct WorkerConfig {
    /// The reviewed environment's python executable.
    pub python: Option<PathBuf>,
    /// The SheetSage2 snapshot directory.
    pub sheet: Option<PathBuf>,
    /// The MERT snapshot directory.
    pub mert: Option<PathBuf>,
    /// The independently verified manifest (trusted.json).
    pub manifest: Option<PathBuf>,
    /// Run the simulated provider (no model; marked "simulated").
    #[serde(default)]
    pub simulate: bool,
}

impl WorkerConfig {
    /// Which settings are still missing for the chosen provider.
    pub fn missing(&self) -> Vec<&'static str> {
        let mut m = Vec::new();
        if !self.python.as_ref().is_some_and(|p| p.is_file()) {
            m.push("python");
        }
        if !self.simulate {
            for (name, p) in [("sheet", &self.sheet), ("mert", &self.mert)] {
                if !p.as_ref().is_some_and(|p| p.is_dir()) {
                    m.push(name);
                }
            }
            if !self.manifest.as_ref().is_some_and(|p| p.is_file()) {
                m.push("manifest");
            }
        }
        m
    }

    /// The provider tag a result carries.
    pub fn provider(&self) -> &'static str {
        if self.simulate {
            "simulated"
        } else {
            "live"
        }
    }

    /// Setup status for the dock — booleans and names only, no paths.
    pub fn status(&self) -> Value {
        let missing = self.missing();
        json!({
            "ready": missing.is_empty(),
            "missing": missing,
            "provider": self.provider(),
            "simulate": self.simulate,
        })
    }
}

/// Load the config from `dir/worker.json`; missing or bad → default.
pub fn load_config(dir: &Path) -> WorkerConfig {
    std::fs::read(dir.join("worker.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// Save the config to `dir/worker.json`.
pub fn save_config(dir: &Path, cfg: &WorkerConfig) -> Result<(), CoreError> {
    std::fs::create_dir_all(dir).map_err(io)?;
    std::fs::write(
        dir.join("worker.json"),
        serde_json::to_vec_pretty(cfg).map_err(|e| io(e.into()))?,
    )
    .map_err(io)
}

fn io(e: std::io::Error) -> CoreError {
    CoreError::new("io", e.to_string())
}

/// SHA-256 hex of a file, streamed.
pub fn sha256_file(path: &Path) -> Result<String, CoreError> {
    use sha2::{Digest, Sha256};
    let mut f = std::fs::File::open(path).map_err(io)?;
    let mut h = Sha256::new();
    std::io::copy(&mut f, &mut h).map_err(io)?;
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Every file of a snapshot dir by relative path → SHA-256, skipping
/// top-level `.git`, `.cache`, `__pycache__`.
fn inventory(dir: &Path) -> Result<BTreeMap<String, String>, CoreError> {
    let mut out = BTreeMap::new();
    let mut todo = vec![dir.to_path_buf()];
    while let Some(d) = todo.pop() {
        for e in std::fs::read_dir(&d).map_err(io)? {
            let p = e.map_err(io)?.path();
            let rel = p.strip_prefix(dir).expect("under dir");
            let first = rel
                .components()
                .next()
                .map(|c| c.as_os_str().to_string_lossy().into_owned());
            if matches!(first.as_deref(), Some(".git" | ".cache" | "__pycache__")) {
                continue;
            }
            if p.is_dir() {
                todo.push(p);
            } else if p.is_file() {
                let key = rel
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy())
                    .collect::<Vec<_>>()
                    .join("/");
                out.insert(key, sha256_file(&p)?);
            }
        }
    }
    Ok(out)
}

fn refuse(msg: impl Into<String>) -> CoreError {
    CoreError::new("model_unverified", msg.into())
}

/// The reference verification: manifest pins = reviewed pins; reviewed
/// files match; no unreviewed top-level Python; every file matches the
/// manifest; config, code and weights present; parent digest matches.
pub fn verify_models(cfg: &WorkerConfig) -> Result<(), CoreError> {
    let (Some(sheet), Some(mert), Some(manifest)) = (&cfg.sheet, &cfg.mert, &cfg.manifest) else {
        return Err(refuse("set the model folders and trusted.json first"));
    };
    let trusted: Value = serde_json::from_slice(&std::fs::read(manifest).map_err(io)?)
        .map_err(|_| refuse("trusted.json is not valid JSON"))?;
    for (k, pin) in PINS {
        if trusted["pins"][k] != pin {
            return Err(refuse(format!("trusted.json pins another {k} revision than the reviewed one; review the new snapshot first")));
        }
    }
    for (k, dir, review) in [("sheet", sheet, REVIEW_SHEET), ("mert", mert, REVIEW_MERT)] {
        let files = inventory(dir)?;
        for (name, want) in review {
            if files.get(*name).map(String::as_str) != Some(*want) {
                return Err(refuse(format!(
                    "{k}/{name} differs from the reviewed file; review it again"
                )));
            }
        }
        if let Some(f) = files
            .keys()
            .find(|f| !f.contains('/') && f.ends_with(".py") && !review.iter().any(|(n, _)| n == f))
        {
            return Err(refuse(format!("{k}/{f} is unreviewed code")));
        }
        let want: BTreeMap<String, String> = trusted["files"][k]
            .as_object()
            .map(|m| {
                m.iter()
                    .filter_map(|(n, v)| Some((n.clone(), v.as_str()?.to_string())))
                    .collect()
            })
            .unwrap_or_default();
        if files != want
            || !files.contains_key("config.json")
            || !files.keys().any(|f| f.ends_with(".safetensors"))
        {
            return Err(refuse(format!(
                "the {k} folder does not match trusted.json"
            )));
        }
        if k == "mert" && files.get("model.safetensors").map(String::as_str) != Some(PARENT) {
            return Err(refuse(
                "the encoder weights differ from the reviewed parent",
            ));
        }
    }
    Ok(())
}

/// The region of a recording a job analyses, in its native frames.
#[derive(Debug, Clone, PartialEq)]
pub struct Region {
    /// SHA-256 of the original recording bytes.
    pub sha256: String,
    /// Start frame at `rate`.
    pub start_frame: u64,
    /// End frame at `rate`.
    pub end_frame: u64,
    /// The recording's native rate.
    pub rate: u32,
}

/// The cache key: everything that changes a result.
pub fn cache_key(r: &Region, cfg: &WorkerConfig, preset: &str) -> String {
    use sha2::{Digest, Sha256};
    let text = format!(
        "{}|{}|{}|{}|pre{}|schema{}|{}|{}|{}|{}|cuda|auto",
        r.sha256,
        r.start_frame,
        r.end_frame,
        r.rate,
        PREPROCESS_VERSION,
        rdaw_core::music_review::MUSIC_ANALYSIS_VERSION,
        cfg.provider(),
        PINS[0].1,
        PINS[1].1,
        preset
    );
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Decode `[start_frame, end_frame)` of a recording once: refuse
/// silence and severe stereo cancellation, then average channels.
pub fn decode_region(path: &Path, r: &Region) -> Result<Vec<f32>, CoreError> {
    let (rate, channels, samples) =
        rdaw_core::media::decode(path).map_err(|e| CoreError::new("audio_decode", e))?;
    if rate != r.rate {
        return Err(CoreError::new(
            "audio_decode",
            "the recording's rate changed",
        ));
    }
    let ch = usize::from(channels.max(1));
    let (a, b) = (
        r.start_frame as usize * ch,
        (r.end_frame as usize * ch).min(samples.len()),
    );
    if b <= a {
        return Err(CoreError::new(
            "invalid_args",
            "the range is past the end of the recording",
        ));
    }
    let (mut total, mut mixed) = (0f64, 0f64);
    let mono: Vec<f32> = samples[a..b]
        .chunks(ch)
        .map(|f| {
            let x = f.iter().sum::<f32>() / ch as f32;
            total += f.iter().map(|v| f64::from(*v) * f64::from(*v)).sum::<f64>() / ch as f64;
            mixed += f64::from(x) * f64::from(x);
            x
        })
        .collect();
    if total <= 0.0 || mixed <= total * 0.01 {
        return Err(CoreError::new(
            "invalid_args",
            "that range is silent, or its left and right channels cancel out when mixed; pick another range",
        ));
    }
    Ok(mono)
}

/// What a running job reports.
#[derive(Debug, Default)]
pub struct JobState {
    /// Last stage the worker reported.
    pub stage: String,
    /// Model load seconds, when known.
    pub load_s: Option<f64>,
    /// Analysis seconds, when known.
    pub analysis_s: Option<f64>,
    /// The finished events envelope, or the failure.
    pub result: Option<Result<Vec<u8>, CoreError>>,
}

/// One running analysis.
pub struct MusicJob {
    /// The clip it was started for.
    pub clip: String,
    /// What it analyses.
    pub region: Region,
    /// The recording's BLAKE3 (binds the result to the clip's audio).
    pub audio_hash: String,
    /// Cache key of the result.
    pub key: String,
    /// "live" or "simulated".
    pub provider: &'static str,
    /// Shared with the job thread.
    pub state: Arc<Mutex<JobState>>,
    /// The worker process, for cancel.
    pub child: Arc<Mutex<Option<Child>>>,
    /// When it started.
    pub started: Instant,
    /// Set once cancelled: late output is dropped.
    pub cancelled: bool,
}

impl MusicJob {
    /// Stop the worker; its output will be ignored.
    pub fn cancel(&mut self) {
        self.cancelled = true;
        if let Some(c) = self.child.lock().expect("child lock").as_mut() {
            let _ = c.kill();
        }
    }
}

/// Start a job: decode + model check + one Python process, all on a
/// background thread. `job_dir` must be fresh and private.
pub fn start(
    cfg: WorkerConfig,
    blob: PathBuf,
    region: Region,
    job_dir: PathBuf,
    preset: &str,
) -> (Arc<Mutex<JobState>>, Arc<Mutex<Option<Child>>>) {
    let state = Arc::new(Mutex::new(JobState {
        stage: "decoding".into(),
        ..JobState::default()
    }));
    let child: Arc<Mutex<Option<Child>>> = Arc::new(Mutex::new(None));
    let (st, ch, preset) = (Arc::clone(&state), Arc::clone(&child), preset.to_string());
    std::thread::spawn(move || {
        let r = run(&cfg, &blob, &region, &job_dir, &preset, &st, &ch);
        let _ = std::fs::remove_dir_all(&job_dir);
        st.lock().expect("state lock").result = Some(r);
    });
    (state, child)
}

fn run(
    cfg: &WorkerConfig,
    blob: &Path,
    region: &Region,
    dir: &Path,
    preset: &str,
    state: &Arc<Mutex<JobState>>,
    child: &Arc<Mutex<Option<Child>>>,
) -> Result<Vec<u8>, CoreError> {
    let set_stage = |s: &str| state.lock().expect("state lock").stage = s.to_string();
    let mono = decode_region(blob, region)?;
    if !cfg.simulate {
        set_stage("verifying models");
        verify_models(cfg)?;
    }
    std::fs::create_dir_all(dir).map_err(io)?;
    // Absolute: the worker runs with the job dir as its cwd.
    let dir = &std::fs::canonicalize(dir).map_err(io)?;
    let mut pcm = Vec::with_capacity(mono.len() * 4);
    for s in &mono {
        pcm.extend_from_slice(&s.to_le_bytes());
    }
    std::fs::write(dir.join("input.f32"), pcm).map_err(io)?;
    std::fs::write(
        dir.join("job.json"),
        json!({
            "provider": if cfg.simulate { "synthetic" } else { "sheetsage2" },
            "rate": region.rate,
            "frames": mono.len(),
            "preset": preset,
            "sheet": cfg.sheet, "mert": cfg.mert,
        })
        .to_string(),
    )
    .map_err(io)?;
    let script = dir.join("worker.py");
    std::fs::File::create(&script)
        .and_then(|mut f| f.write_all(WORKER_PY.as_bytes()))
        .map_err(io)?;
    let python = cfg
        .python
        .as_ref()
        .ok_or_else(|| CoreError::new("invalid_args", "set the python executable first"))?;
    set_stage("starting");
    let mut cmd = Command::new(python);
    cmd.arg("-I")
        .arg(&script)
        .arg("--job")
        .arg(dir)
        .current_dir(dir);
    cmd.env("HF_HUB_OFFLINE", "1")
        .env("TRANSFORMERS_OFFLINE", "1")
        .env("HF_HUB_DISABLE_TELEMETRY", "1")
        .env("HF_MODULES_CACHE", dir.join("modules"))
        .env("PYTHONDONTWRITEBYTECODE", "1");
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW: no console pops up
    }
    let mut c = cmd
        .spawn()
        .map_err(|e| CoreError::new("worker_failed", format!("cannot start python: {e}")))?;
    let out = c.stdout.take().expect("piped");
    // The last lines of stderr explain a crash; read on a side thread so
    // a chatty worker never blocks on a full pipe.
    let err_pipe = c.stderr.take().expect("piped");
    let err_tail = std::thread::spawn(move || {
        let mut tail = String::new();
        for line in BufReader::new(err_pipe).lines().map_while(Result::ok) {
            tail.push_str(&line);
            tail.push('\n');
            if tail.len() > 4000 {
                tail.drain(..tail.len() - 2000);
            }
        }
        tail
    });
    *child.lock().expect("child lock") = Some(c);
    let started = Instant::now();
    let mut error: Option<(String, String)> = None;
    let mut done = false;
    for line in BufReader::new(out).lines() {
        let Ok(line) = line else { break };
        let Ok(v) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if let Some(e) = v["error"].as_str() {
            error = Some((
                e.to_string(),
                v["detail"]
                    .as_str()
                    .unwrap_or("")
                    .chars()
                    .take(200)
                    .collect(),
            ));
        }
        let mut s = state.lock().expect("state lock");
        if let Some(stage) = v["stage"].as_str() {
            s.stage = stage.to_string();
            match stage {
                "loaded" => s.load_s = v["seconds"].as_f64(),
                "done" => {
                    s.analysis_s = v["seconds"].as_f64();
                    done = true;
                }
                _ => {}
            }
        }
        drop(s);
        if started.elapsed() > JOB_TIMEOUT {
            error = Some(("timeout".into(), String::new()));
            break;
        }
    }
    let status = {
        let mut g = child.lock().expect("child lock");
        let c = g.as_mut().expect("set above");
        if error.as_ref().is_some_and(|(e, _)| e == "timeout") {
            let _ = c.kill();
        }
        c.wait().ok()
    };
    if let Some((code, detail)) = error {
        return Err(match code.as_str() {
            "oom" => CoreError::new(
                "worker_oom",
                "the GPU ran out of memory; analyse a shorter range or close other GPU apps",
            ),
            "no_cuda" => CoreError::new(
                "worker_failed",
                "CUDA is not available in the reviewed environment; no CPU fallback runs",
            ),
            "timeout" => CoreError::new(
                "worker_failed",
                "the analysis took longer than 15 minutes and was stopped",
            ),
            _ => CoreError::new(
                "worker_failed",
                format!("the analysis failed ({code}) {detail}"),
            ),
        });
    }
    let tail = err_tail.join().unwrap_or_default();
    if !done || !status.is_some_and(|s| s.success()) {
        let last: Vec<&str> = tail.lines().rev().take(3).collect();
        let last: String = last.into_iter().rev().collect::<Vec<_>>().join(" | ");
        return Err(CoreError::new(
            "worker_failed",
            format!(
                "the analysis stopped before finishing: {}",
                last.chars().take(300).collect::<String>()
            ),
        ));
    }
    std::fs::read(dir.join("out").join("events.json"))
        .map_err(|_| CoreError::new("worker_failed", "the analysis wrote no events"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unverified_models_are_refused_before_python() {
        let dir = tempfile::TempDir::new().unwrap();
        let (sheet, mert) = (dir.path().join("sheet"), dir.path().join("mert"));
        std::fs::create_dir_all(&sheet).unwrap();
        std::fs::create_dir_all(&mert).unwrap();
        std::fs::write(sheet.join("infer.py"), "print('changed')").unwrap();
        let manifest = dir.path().join("trusted.json");
        let cfg = WorkerConfig {
            python: None,
            sheet: Some(sheet),
            mert: Some(mert),
            manifest: Some(manifest.clone()),
            simulate: false,
        };
        std::fs::write(
            &manifest,
            json!({"pins": {"sheet": "other", "mert": PINS[1].1}}).to_string(),
        )
        .unwrap();
        let e = verify_models(&cfg).unwrap_err();
        assert!(
            e.message.contains("review the new snapshot"),
            "{}",
            e.message
        );
        std::fs::write(
            &manifest,
            json!({"pins": {"sheet": PINS[0].1, "mert": PINS[1].1}}).to_string(),
        )
        .unwrap();
        let e = verify_models(&cfg).unwrap_err();
        assert_eq!(e.code, "model_unverified");
        assert!(cfg.missing().contains(&"python"));
    }

    #[test]
    fn cache_key_changes_with_every_input() {
        let r = Region {
            sha256: "a".repeat(64),
            start_frame: 0,
            end_frame: 10,
            rate: 48_000,
        };
        let cfg = WorkerConfig::default();
        let k = cache_key(&r, &cfg, "default");
        assert_ne!(
            k,
            cache_key(
                &Region {
                    end_frame: 11,
                    ..r.clone()
                },
                &cfg,
                "default"
            )
        );
        assert_ne!(
            k,
            cache_key(
                &r,
                &WorkerConfig {
                    simulate: true,
                    ..cfg.clone()
                },
                "default"
            )
        );
        assert_ne!(k, cache_key(&r, &cfg, "other"));
    }
}
