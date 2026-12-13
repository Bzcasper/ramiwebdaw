//! `--mcp-stdio`: the shared tool surface as an MCP stdio server, for
//! Claude Code and other agents (`docs/architecture.md` §10).
//!
//! `tools/list` is built from the same [`tool_list`] the websocket server
//! dispatches and `tools.json` is generated from — never a second
//! hand-written list. `tools/call` dispatches with `Origin::Agent(<peer>)`;
//! a [`CoreError`] comes back as a tool result with `isError:true` (the
//! caller sees the message), never as a JSON-RPC protocol error.
//!
//! Only MCP JSON-RPC goes to stdout; anything else logs to stderr.

use std::sync::{Arc, Weak};

use futures_util::future::BoxFuture;
use rdaw_core::CoreError;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
};
use rmcp::service::{RequestContext, RoleServer};
use rmcp::transport::stdio;
use rmcp::{ErrorData as McpError, ServerHandler, ServiceExt};
use serde_json::Value;
use tokio::sync::Mutex;

use crate::dispatch::{Dispatcher, OriginKind, ToolDef};

/// The host-supplied dispatch handle both MCP transports serve
/// through: a tool name plus its args object in, the tool's JSON
/// result (or the [`CoreError`] an `isError` result reports) out.
/// Every built-in host wraps the same shared
/// `Arc<tokio::Mutex<Dispatcher>>` ([`tokio_backend`]); a host holding
/// the dispatcher differently supplies its own closure through
/// `attach_mcp_backend`. The streamable-HTTP server
/// (`set_mcp_server`) takes this exact handle, never the dispatcher
/// itself.
pub type McpBackend =
    Arc<dyn Fn(String, Value) -> BoxFuture<'static, Result<Value, CoreError>> + Send + Sync>;

/// The [`McpBackend`] over a shared `Arc<tokio::Mutex<Dispatcher>>`:
/// the lock is awaited — never a blocking lock on a tokio worker — and
/// calls go through [`Dispatcher::call`] with `Origin::Agent`, exactly
/// like the stdio handler did inline.
pub(crate) fn tokio_backend(this: Weak<Mutex<Dispatcher>>) -> McpBackend {
    Arc::new(move |name, args| {
        let this = this.clone();
        Box::pin(async move {
            let Some(d) = this.upgrade() else {
                return Err(CoreError::new(
                    "unavailable",
                    "the MCP backend's dispatcher is gone — the host dropped it",
                ));
            };
            let mut d = d.lock().await;
            match d.call_as(&name, args, OriginKind::Agent) {
                Ok(ok) => {
                    // A changed edit must reach the clients exactly
                    // like a ws frame does: `change_events` is what
                    // `ws::serve` fans out as `project_changed` and
                    // `host::forward_changes` emits in the app.
                    if ok.changed {
                        let _ = d.change_events().send(());
                    }
                    Ok(ok.value)
                }
                Err(e) => Err(e),
            }
        })
    })
}

/// Serves MCP over newline-delimited JSON-RPC on stdin/stdout until the
/// client disconnects (stdin EOF).
pub async fn serve(dispatcher: Arc<Mutex<Dispatcher>>) -> Result<(), String> {
    let (backend, tools) = {
        let mut d = dispatcher.lock().await;
        d.attach_net(&dispatcher);
        (
            tokio_backend(Arc::downgrade(&dispatcher)),
            d.tools().to_vec(),
        )
    };
    let service = RdawMcp::new(backend, &tools)
        .serve(stdio())
        .await
        .map_err(|e| format!("mcp init failed: {e}"))?;
    service
        .waiting()
        .await
        .map_err(|e| format!("mcp service task failed: {e}"))?;
    Ok(())
}

/// The MCP view of a tool, kept small (every fresh agent loads all of
/// them): the description's first paragraph plus its example — the
/// rest is one `describe_tool` call away — and only the `$defs` this
/// schema actually reaches.
fn mcp_tool(def: &ToolDef) -> Tool {
    let mut schema = match &def.input_schema {
        Value::Object(map) => map.clone(),
        // The schema generator guarantees objects; keep a safe fallback.
        _ => serde_json::Map::new(),
    };
    if let Some(Value::Object(defs)) = schema.remove("$defs") {
        let mut used = std::collections::BTreeSet::new();
        let mut todo = vec![Value::Object(schema.clone())];
        while let Some(v) = todo.pop() {
            refs(&v, &mut |name| {
                if used.insert(name.to_owned()) {
                    if let Some(d) = defs.get(name) {
                        todo.push(d.clone());
                    }
                }
            });
        }
        let kept: serde_json::Map<_, _> =
            defs.into_iter().filter(|(k, _)| used.contains(k)).collect();
        if !kept.is_empty() {
            schema.insert("$defs".into(), Value::Object(kept));
        }
    }
    let summary = def.description.split("\n\n").next().unwrap_or_default();
    let description = if def.example.is_empty() {
        summary.to_owned()
    } else {
        format!("{summary}\n\nExample: `{}`", def.example)
    };
    Tool::new(def.name.clone(), description, schema)
}

/// Calls `f` with the def name of every `"$ref":"#/$defs/<name>"` in `v`.
fn refs(v: &Value, f: &mut impl FnMut(&str)) {
    match v {
        Value::Object(m) => {
            if let Some(name) = m.get("$ref").and_then(Value::as_str) {
                f(name.trim_start_matches("#/$defs/"));
            }
            m.values().for_each(|x| refs(x, f));
        }
        Value::Array(a) => a.iter().for_each(|x| refs(x, f)),
        _ => {}
    }
}

/// `view_spectrogram` answers `{mime, png_base64, ...}` — for MCP the
/// PNG becomes real image content (a vision-capable client sees the
/// spectrogram itself) with the rest of the JSON as a text block.
/// `None` for any other tool or a result without `png_base64`.
pub fn image_tool_result(name: &str, value: &Value) -> Option<CallToolResult> {
    if name != "view_spectrogram" {
        return None;
    }
    let png = value.get("png_base64")?.as_str()?;
    let mime = value
        .get("mime")
        .and_then(Value::as_str)
        .unwrap_or("image/png");
    let mut rest = value.clone();
    rest.as_object_mut()?.remove("png_base64");
    Some(CallToolResult::success(vec![
        ContentBlock::image(png.to_owned(), mime.to_owned()),
        ContentBlock::text(rest.to_string()),
    ]))
}

/// `listen` answers `{mime, wav_base64, ...}` — for MCP the WAV becomes
/// real audio content (an audio-capable client hears the snippet itself)
/// with the rest of the JSON metadata as a text block. `None` for any
/// other tool or a result without `wav_base64`.
pub fn audio_tool_result(name: &str, value: &Value) -> Option<CallToolResult> {
    if name != "listen" {
        return None;
    }
    let wav = value.get("wav_base64")?.as_str()?;
    let mime = value
        .get("mime")
        .and_then(Value::as_str)
        .unwrap_or("audio/wav");
    let mut rest = value.clone();
    rest.as_object_mut()?.remove("wav_base64");
    Some(CallToolResult::success(vec![
        ContentBlock::audio(wav.to_owned(), mime.to_owned()),
        ContentBlock::text(rest.to_string()),
    ]))
}

/// The `ServerHandler` — stateless except for the dispatch handle and
/// the cached tool list, and identical across transports: stdio serves
/// it over stdin/stdout, `set_mcp_server`'s streamable-HTTP server
/// hands one to every request.
pub(crate) struct RdawMcp {
    backend: McpBackend,
    tools: Vec<Tool>,
}

impl RdawMcp {
    /// One handler for the shared tool surface — `tools` is the
    /// dispatcher's [`ToolDef`] list (`tools.json`'s twin).
    pub(crate) fn new(backend: McpBackend, tools: &[ToolDef]) -> Self {
        RdawMcp {
            backend,
            tools: tools.iter().map(mcp_tool).collect(),
        }
    }
}

impl ServerHandler for RdawMcp {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("rdaw", env!("CARGO_PKG_VERSION")))
            .with_instructions(
                "RamiWebDAW headless project. Every tool is a command or query on the \
                 project document; each description is a short summary ending with an \
                 Example call. Call describe_tool {\"name\":\"<tool>\"} for a tool's full \
                 rules and return shape. Call get_context for a compact state snapshot.",
            )
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        self.tools.iter().find(|t| t.name == name).cloned()
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        Ok(ListToolsResult::with_all_items(self.tools.clone()))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let args = Value::Object(request.arguments.unwrap_or_default());
        let result = (self.backend)(request.name.to_string(), args).await;
        let result = match result {
            Ok(value) => image_tool_result(&request.name, &value)
                .or_else(|| audio_tool_result(&request.name, &value))
                .unwrap_or_else(|| {
                    CallToolResult::success(vec![ContentBlock::text(value.to_string())])
                }),
            // A rejected call is a tool result, not a protocol error: the
            // message tells the caller how to fix the arguments.
            Err(e) => CallToolResult::error(vec![ContentBlock::text(e.message)]),
        };
        Ok(CallToolResponse::Complete(result))
    }
}

#[cfg(test)]
mod tests {
    use rdaw_core::Core;
    use serde_json::json;

    use super::*;

    /// The app's dispatcher defaults to `user:` (the UI's transport);
    /// an MCP edit through it must still be credited to the agent, and
    /// plain `undo` must still revert it.
    #[tokio::test]
    async fn mcp_edits_are_agent_origin_on_a_user_dispatcher() {
        let d = Arc::new(Mutex::new(Dispatcher::new(
            Core::new(),
            None,
            OriginKind::User,
        )));
        let mcp = tokio_backend(Arc::downgrade(&d));
        let added = mcp("add_track".into(), json!({"kind": "audio"}))
            .await
            .unwrap();
        let track = added["track_id"].as_str().unwrap().to_owned();

        let history = mcp("list_history".into(), json!({})).await.unwrap();
        let last = &history["entries"][0];
        assert_eq!(last["message"], json!("Add track \"Audio\""), "{history}");
        assert!(
            last["origin"].as_str().unwrap().starts_with("agent:"),
            "{history}"
        );

        d.lock().await.call("undo", json!({})).unwrap();
        let ctx = d.lock().await.call("get_context", json!({})).unwrap().value;
        assert!(
            !ctx.to_string().contains(&track),
            "undo kept the agent's track: {ctx}"
        );
    }

    /// Card 09: the four music-review questions an agent asks, through
    /// the MCP tool surface (agent origin) on the app's dispatcher. Reads
    /// never edit; the empty lane is explained, never filled; no paths.
    #[tokio::test]
    async fn music_review_agent_scenarios_over_mcp() {
        use sha2::{Digest, Sha256};
        let dir = tempfile::TempDir::new().unwrap();
        // 4 s of 48 kHz mono 16-bit silence.
        let frames = 48_000u32 * 4;
        let mut wav = Vec::new();
        for (tag, v) in [(b"RIFF", 36 + frames * 2), (b"WAVE", 0)] {
            wav.extend_from_slice(tag);
            if &tag[..] == b"RIFF" {
                wav.extend_from_slice(&v.to_le_bytes());
            }
        }
        wav.extend_from_slice(b"fmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        for v in [1u16, 1] {
            wav.extend_from_slice(&v.to_le_bytes());
        }
        for v in [48_000u32, 96_000] {
            wav.extend_from_slice(&v.to_le_bytes());
        }
        for v in [2u16, 16] {
            wav.extend_from_slice(&v.to_le_bytes());
        }
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&(frames * 2).to_le_bytes());
        wav.resize(wav.len() + frames as usize * 2, 0);
        let song = dir.path().join("song.wav");
        std::fs::write(&song, &wav).unwrap();
        let sha: String = Sha256::digest(&wav)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let saved = dir.path().join("normalized.json");
        std::fs::write(
            &saved,
            json!({
                "notes": [
                    {"start": 1_100_000, "end": 1_400_000, "pitch": 65, "track": 0},
                    {"start": 1_400_000, "end": 1_800_000, "pitch": 65, "track": 0},
                    {"start": 2_600_000, "end": 2_900_000, "pitch": 72, "track": 0}
                ],
                "chords": [[0, 1_000_000, "D#:min"], [1_000_000, 2_000_000, "C#:maj6"], [2_000_000, 3_000_000, "B:maj6"]],
                "bars": [0, 2_000_000],
                "events": [{"us": 0, "key": "F:minor", "meter": [4, 4], "structure": "verse"}],
                "start_us": 0, "end_us": 3_000_000,
                "region": {"sha256": sha, "start_frame": 0, "end_frame": 144_000, "rate": 48_000}
            })
            .to_string(),
        )
        .unwrap();
        let d = Arc::new(Mutex::new(Dispatcher::new(
            Core::new(),
            None,
            OriginKind::User,
        )));
        let user = |cmd: &str, args: Value| {
            let d = Arc::clone(&d);
            let cmd = cmd.to_string();
            async move { d.lock().await.call(&cmd, args).unwrap().value }
        };
        let audio =
            user("import_audio", json!({"path": song.to_string_lossy()})).await["audio_id"].clone();
        let track = user("add_track", json!({"kind": "audio"})).await["track_id"].clone();
        let clip = user(
            "add_audio_clip",
            json!({"track": track, "audio": audio, "start": 3840}),
        )
        .await["clip_id"]
            .clone();
        let opened = user(
            "open_music_analysis",
            json!({"path": saved.to_string_lossy(), "clip": clip}),
        )
        .await;
        let mcp = tokio_backend(Arc::downgrade(&d));
        let history = |d: Arc<Mutex<Dispatcher>>| async move {
            d.lock()
                .await
                .call("list_history", json!({"limit": 50}))
                .unwrap()
                .value
                .to_string()
        };
        let before = history(Arc::clone(&d)).await;
        let mut said = String::new();

        // 1. "What key and tempo does this clip suggest?"
        let r = mcp("get_musical_context".into(), json!({"clip": clip}))
            .await
            .unwrap();
        assert_eq!(
            (r["key"].as_str(), r["bpm"].as_f64()),
            (Some("F minor"), Some(120.0)),
            "{r}"
        );
        assert_eq!(r["source"]["provider"], "saved replay");
        assert!(r["summary"].as_str().unwrap().contains("120 BPM"), "{r}");
        said += &r.to_string();

        // 2. "Show the vocal notes from 1 to 2 seconds."
        let r = mcp(
            "get_musical_context".into(),
            json!({"clip": clip, "range": {"start_sec": 1.0, "end_sec": 2.0}}),
        )
        .await
        .unwrap();
        let page = r["notes"]["page"].as_array().unwrap();
        assert_eq!(page.len(), 2, "{r}");
        assert_eq!(
            (page[0]["pitch"].as_u64(), page[0]["start"].as_f64()),
            (Some(65), Some(1.1))
        );
        // Clip at bar 2, 90 BPM: 3840 + 1.1 s × 1440 ticks/s — the offset counted once.
        assert_eq!(page[0]["tick"], 3840 + 1584);
        assert_eq!(page[1]["start"], 1.4, "a repeated pitch stays two notes");
        said += &r.to_string();

        // 3. "What did I change in the first two bars?"
        let id = opened["analysis_id"].clone();
        let v = user(
            "correct_music",
            json!({"analysis": id, "op": "relabel", "item": "pc1", "label": "Db"}),
        )
        .await;
        let cid = v["ids"][0].clone();
        user(
            "correct_music",
            json!({"analysis": id, "op": "lock", "item": cid}),
        )
        .await;
        let mid = history(Arc::clone(&d)).await;
        // The agent turns "the first two bars" into seconds from the bars
        // the context lists (the third downbeat, or the analysis end).
        let ctx = mcp("get_musical_context".into(), json!({"clip": clip}))
            .await
            .unwrap();
        let bars: Vec<f64> = ctx["bars"]
            .as_array()
            .unwrap()
            .iter()
            .map(|b| b["start"].as_f64().unwrap())
            .collect();
        let end = bars
            .get(2)
            .copied()
            .unwrap_or(ctx["coverage"]["analysis"][1].as_f64().unwrap());
        let r = mcp(
            "compare_music".into(),
            json!({"clip": clip, "range": {"start_sec": bars[0], "end_sec": end}}),
        )
        .await
        .unwrap();
        let c = &r["changes"][0];
        assert_eq!(
            (
                c["predicted"].as_str(),
                c["accepted"].as_str(),
                c["locked"].as_bool()
            ),
            (Some("D♭6"), Some("D♭"), Some(true)),
            "{r}"
        );
        assert_eq!(r["changes"].as_array().unwrap().len(), 1);
        said += &r.to_string();

        // 4. "Give me the instrumental lead."
        let r = mcp(
            "get_musical_context".into(),
            json!({"clip": clip, "lane": "instrumental"}),
        )
        .await
        .unwrap();
        assert_eq!(r["notes"]["total"], 0);
        assert!(
            r["warnings"].to_string().contains("no instrumental notes"),
            "{r}"
        );
        let tracks = d.lock().await.core().project().tracks.len();
        let e = mcp(
            "apply_music_analysis".into(),
            json!({"analysis": id, "clip": clip, "lane": "instrumental", "track": track}),
        )
        .await
        .unwrap_err();
        assert!(
            e.message.contains("no notes in that lane") || e.message.contains("predicted no notes"),
            "{}",
            e.message
        );
        assert_eq!(
            d.lock().await.core().project().tracks.len(),
            tracks,
            "no blank track"
        );
        said += &r.to_string();

        // Reads made no edits: history moved only for the user's own two.
        assert_ne!(before, mid);
        assert_eq!(history(Arc::clone(&d)).await, mid);
        // Permission: agents cannot open files or change the worker setup.
        let e = mcp(
            "open_music_analysis".into(),
            json!({"path": saved.to_string_lossy(), "clip": clip}),
        )
        .await
        .unwrap_err();
        assert!(e.message.contains("agents cannot"), "{}", e.message);
        assert!(mcp("set_music_worker".into(), json!({"simulate": true}))
            .await
            .is_err());
        // Malformed and stale ids say what is valid.
        let e = mcp("get_musical_context".into(), json!({"clip": "nope"}))
            .await
            .unwrap_err();
        assert!(e.message.contains(clip.as_str().unwrap()), "{}", e.message);
        user("delete_clips", json!({"clips": [clip]})).await;
        assert!(mcp("compare_music".into(), json!({"clip": clip}))
            .await
            .is_err());
        // Nothing private leaks: no paths or file names in what the agent read.
        let dirs = dir.path().to_string_lossy().to_string();
        assert!(
            !said.contains(&dirs)
                && !said.contains("normalized.json")
                && !said.contains("song.wav")
        );
    }

    /// `tools/list` stays small for a fresh agent, every `$ref` still
    /// resolves, and the full text stays reachable via `describe_tool`.
    #[test]
    fn mcp_tool_list_is_small_and_self_contained() {
        let tools = crate::dispatch::tool_list();
        let mcp: Vec<Tool> = tools.iter().map(mcp_tool).collect();
        let bytes = serde_json::to_string(&mcp).unwrap().len();
        // 119 KiB since set_performance (Rami, 2026-12-01; a dynamic tool list
        // is the later fix); 117 after preview_param, 114 after listen;
        // 128 for the eight music-review tools (Rami, 2026-12-13).
        assert!(bytes < 128 * 1024, "MCP tools/list grew to {bytes} bytes");
        for t in &mcp {
            let schema = Value::Object((*t.input_schema).clone());
            refs(&schema, &mut |name| {
                assert!(
                    schema["$defs"].get(name).is_some(),
                    "{}: dangling $ref {name}",
                    t.name
                )
            });
            assert!(
                t.description.as_deref().unwrap_or("").contains("Example:"),
                "{}",
                t.name
            );
        }
        assert!(mcp.iter().any(|t| t.name == "describe_tool"));
    }

    #[tokio::test]
    async fn describe_tool_returns_the_full_description() {
        let d = Arc::new(Mutex::new(Dispatcher::new(
            Core::new(),
            None,
            OriginKind::Agent,
        )));
        let mcp = tokio_backend(Arc::downgrade(&d));
        let v = mcp("describe_tool".into(), json!({"name": "begin_tx"}))
            .await
            .unwrap();
        assert!(
            v["description"].as_str().unwrap().contains("tx_open"),
            "{v}"
        );
        let e = mcp("describe_tool".into(), json!({"name": "nope"}))
            .await
            .unwrap_err();
        assert!(e.message.contains("add_notes"), "{}", e.message);
    }
}
