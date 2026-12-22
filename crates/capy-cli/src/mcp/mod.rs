//! `capy mcp`: a minimal Model Context Protocol server over stdio (JSON-RPC
//! 2.0, one message per line): `initialize`, `ping`, `tools/list`,
//! `tools/call`. Nothing else is advertised. With a profile it serves the map
//! tools and the MPQ tools; without one only the MPQ tools. Map edits go
//! through `capy-edit`; saves go to `capybara\saves\<profile>` only.

mod mpq;
mod session;

use std::io::{BufRead, Write};
use std::path::PathBuf;

use mpq::MpqTools;
use serde_json::{Value, json};
use session::{Content, Session};

const SUPPORTED: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];

const INSTRUCTIONS: &str = "Capybara's D2 Editor edits Diablo II map presets (.ds1). Open a map with open_map (list_maps finds one) or new_map, look with get_cells / render_map, change it with paint, set_cell, copy_area, find_replace, reroll, resize_map, set_cell_flags, add_object, edit_objects, check it with check_map, and write it with save_map (into capybara\\saves\\<profile>; the game folder is never written). Edits can be undone with undo until the map is replaced. Cells are numbered from 0 at the map's top corner; x runs down-right, y down-left. Objects use sub-tiles: 5 per cell. New DT1 tiles: tile_template shows a shape's drawable area, create_tile (palette-indexed pixels) or import_tile_image (a picture) builds one into the open map's own DT1 (registered so the map loads it) or an own DT1 from new_dt1; list_own_tiles, inspect_tile and reshape_tile look at and change them. Game files can be read directly: mpq_info, mpq_list, mpq_stat, mpq_read, mpq_extract and mpq_grep inspect archives or profile layers; txt_columns/txt_query query Excel .txt tables; tbl_lookup/tbl_search resolve .tbl strings; inspect_sprite/render_sprite inspect and render DC6/DCC/COF sprites; inspect_d2_file parses D2 binary headers; analyze_crash_log and check_compat diagnose crash logs and map compatibility.";

const MPQ_INSTRUCTIONS: &str = "Capybara's D2 Editor, reading Diablo II MPQ archives. mpq_info summarises an archive, mpq_list finds files by name, mpq_stat checks one, mpq_read returns its contents (text by lines, or base64 or hex) and mpq_extract writes it to disk. Every tool takes mpq, the path of an .mpq file, unless the server was started with --mpq. Archives are never changed. Map editing needs a server started with `mcp --profile <id>`.";

/// The profile of an editing server and its session, opened on first use.
struct Editor {
    root: PathBuf,
    profile: d2_assets::Profile,
    session: Option<Result<Session, String>>,
}

impl Editor {
    /// The game data loads on the first call, so the handshake is instant.
    fn session(&mut self) -> Result<&mut Session, String> {
        let (root, profile) = (&self.root, &self.profile);
        self.session
            .get_or_insert_with(|| Session::new(root.clone(), profile.clone()))
            .as_mut()
            .map_err(|e| e.clone())
    }
}

struct Server {
    /// `None` without a profile: only the MPQ tools work then.
    editor: Option<Editor>,
    mpq: MpqTools,
}

impl Server {
    fn tools(&self) -> Value {
        let mut all = if self.editor.is_some() {
            session::tools_json()
        } else {
            json!([])
        };
        if let (Some(all), Value::Array(more)) = (all.as_array_mut(), mpq::tools_json()) {
            all.extend(more);
        }
        all
    }
}

/// Handles one line; the reply line, or `None` for notifications.
fn handle_line(server: &mut Server, line: &str) -> Option<String> {
    let msg: Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(_) => {
            return Some(
                json!({"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"Parse error"}})
                    .to_string(),
            );
        }
    };
    let id = msg.get("id").cloned();
    let notification = id.is_none();
    let id = id.unwrap_or(Value::Null);
    let reply = |result: Value| Some(json!({"jsonrpc":"2.0","id":id,"result":result}).to_string());
    let error = |code: i32, message: String| {
        if notification {
            None
        } else {
            Some(
                json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
                    .to_string(),
            )
        }
    };
    let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
    let params = msg.get("params").cloned().unwrap_or(Value::Null);
    match method {
        "initialize" => {
            let asked = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or("");
            let version = if SUPPORTED.contains(&asked) {
                asked
            } else {
                SUPPORTED[0]
            };
            reply(json!({
                "protocolVersion": version,
                "capabilities": {"tools": {"listChanged": false}},
                "serverInfo": {"name": "capybara", "title": "Capybara's D2 Editor", "version": env!("CARGO_PKG_VERSION")},
                "instructions": if server.editor.is_some() { INSTRUCTIONS } else { MPQ_INSTRUCTIONS },
            }))
        }
        "ping" => reply(json!({})),
        "tools/list" => reply(json!({"tools": server.tools()})),
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            let called = if mpq::is_tool(name) {
                server.mpq.call(name, &args, server.editor.as_mut())
            } else if let Some(editor) = server.editor.as_mut() {
                let session = match editor.session() {
                    Ok(session) => session,
                    Err(e) => return error(-32603, e),
                };
                // A map tool may save new files.
                server.mpq.forget_names();
                session.call(name, &args)
            } else if session::tools_json()
                .as_array()
                .is_some_and(|tools| tools.iter().any(|t| t["name"] == name))
            {
                Err(format!(
                    "{name} needs a game profile: start the server with `mcp --profile <id>` \
                     (this one only reads MPQ archives)."
                ))
            } else {
                Err(format!("Unknown tool {name:?}."))
            };
            let result = match called {
                Ok(parts) => {
                    let content: Vec<Value> = parts
                        .into_iter()
                        .map(|c| match c {
                            Content::Text(t) => json!({"type":"text","text":t}),
                            Content::Image(png) => json!({"type":"image","data":session::base64(&png),"mimeType":"image/png"}),
                        })
                        .collect();
                    json!({"content": content})
                }
                Err(e) => json!({"content":[{"type":"text","text":e}],"isError":true}),
            };
            reply(result)
        }
        _ if notification => None,
        other => error(-32601, format!("Method not found: {other}")),
    }
}

/// Serves the map and MPQ tools on `input`/`output` until `input` ends.
/// `profile` is already loaded by the caller.
pub fn serve(
    root: PathBuf,
    profile: d2_assets::Profile,
    input: &mut dyn BufRead,
    output: &mut dyn Write,
) -> std::io::Result<()> {
    let server = Server {
        editor: Some(Editor {
            root,
            profile,
            session: None,
        }),
        mpq: MpqTools::new(None),
    };
    run(server, input, output)
}

/// Serves only the MPQ tools, with no profile and no `capybara\\` folder.
/// `mpq` is the archive they read when a call names none; it must open.
pub fn serve_mpq(
    mpq: Option<PathBuf>,
    input: &mut dyn BufRead,
    output: &mut dyn Write,
) -> std::io::Result<()> {
    let mut tools = MpqTools::new(mpq);
    tools.open_default().map_err(std::io::Error::other)?;
    let server = Server {
        editor: None,
        mpq: tools,
    };
    run(server, input, output)
}

fn run(mut server: Server, input: &mut dyn BufRead, output: &mut dyn Write) -> std::io::Result<()> {
    let mut line = String::new();
    loop {
        line.clear();
        if input.read_line(&mut line)? == 0 {
            return Ok(());
        }
        let l = line.trim();
        if l.is_empty() {
            continue;
        }
        if let Some(reply) = handle_line(&mut server, l) {
            writeln!(output, "{reply}")?;
            output.flush()?;
        }
    }
}
