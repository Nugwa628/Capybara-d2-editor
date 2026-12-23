//! Diagnostic MCP tools: `analyze_crash_log` (parse and explain Diablo II
//! `D2YYMMDD.txt` crash logs) and `check_compat` (run the `capy_mod::compat`
//! compatibility checker on the open map or a named game path).

use std::collections::{BTreeMap, HashSet};
use std::io::Read;
use std::path::Path;

use capy_mod::compat::{
    Area, Dt1Candidate, Env, Finding, FixAction, LoadedDt1, MapInput, Severity, Tables,
    check_map as run_compat_check, placed_tiles, render_checks::RenderEnv, summarize,
};
use capy_mod::crash_log::{Cause, CrashKind, explain_crash, parse_crash_log};
use capy_render::TileSet;
use d2_assets::{GamePath, GameVersion, MapInfo, Overlay};
use d2_formats::ds1::{Ds1, Object};
use d2_formats::dt1::{Dt1, TileKey};
use d2_formats::txt::TxtDoc;
use serde_json::{Value, json};

use super::{Session, ToolResult, err_text, opt_int, text};

/// Maximum crash log size accepted from disk or inline text (8 MiB).
const MAX_CRASH_LOG_BYTES: u64 = 8 << 20;
const DEFAULT_COMPAT_LIMIT: i64 = 100;
const MAX_COMPAT_LIMIT: i64 = 1000;
const MAX_FINDING_CELLS: usize = 200;
const TILES_PREFIX: &str = "data/global/tiles/";

// ------------------------------------------------------------------ paths & tables

fn tiles_rel(path: &str) -> String {
    let p = path.replace('\\', "/");
    match p.get(..TILES_PREFIX.len()) {
        Some(head) if head.eq_ignore_ascii_case(TILES_PREFIX) => p[TILES_PREFIX.len()..].to_owned(),
        _ => p,
    }
}

fn tiles_game(rel: &str) -> GamePath {
    GamePath::new(&format!("data\\global\\tiles\\{}", rel.replace('/', "\\")))
}

fn excel_path(name: &str) -> GamePath {
    GamePath::new(&format!("data\\global\\excel\\{name}"))
}

fn read_txt_opt(overlay: &Overlay, name: &str) -> Result<Option<TxtDoc>, String> {
    Ok(overlay
        .read_bytes(&excel_path(name))
        .map_err(err_text)?
        .map(|b| TxtDoc::parse(&b)))
}

fn json_text(value: &Value) -> ToolResult {
    serde_json::to_string_pretty(value)
        .map_err(err_text)
        .and_then(text)
}

fn dt1_provides(tiles: &HashSet<TileKey>, key: TileKey) -> bool {
    if tiles.contains(&key) {
        return true;
    }
    match key.orientation {
        3 => tiles.contains(&TileKey {
            orientation: 4,
            ..key
        }),
        4 => tiles.contains(&TileKey {
            orientation: 3,
            ..key
        }),
        _ => false,
    }
}

/// Names every level in `Levels.txt` whose `EntryFile` matches `entry_name`
/// (case-insensitive), formatted as `"<id> <name>"`.
fn levels_for_entry(levels: &TxtDoc, entry_name: &str) -> Vec<String> {
    let Some(entry_col) = levels.column("EntryFile") else {
        return Vec::new();
    };
    let id_col = levels.column("Id");
    let level_name_col = levels.column("LevelName");
    let name_col = levels.column("Name");
    let mut out = Vec::new();
    for r in 0..levels.row_count() {
        let Some(cells) = levels.row_cells(r) else {
            continue;
        };
        if !cells.iter().any(|c| !c.iter().all(u8::is_ascii_whitespace)) {
            continue;
        }
        if cells.first().is_some_and(|c| {
            String::from_utf8_lossy(c)
                .trim()
                .eq_ignore_ascii_case("expansion")
        }) {
            continue;
        }
        let Some(entry) = levels.cell(r, entry_col) else {
            continue;
        };
        if !entry.trim().eq_ignore_ascii_case(entry_name) {
            continue;
        }
        let id = id_col
            .and_then(|c| levels.cell(r, c))
            .map(|s| s.trim().to_owned())
            .unwrap_or_default();
        let name = level_name_col
            .and_then(|c| levels.cell(r, c))
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                name_col
                    .and_then(|c| levels.cell(r, c))
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or_default();
        let label = match (id.is_empty(), name.is_empty()) {
            (false, false) => format!("{id} {name}"),
            (false, true) => id,
            (true, false) => name,
            (true, true) => format!("row {r}"),
        };
        out.push(label);
    }
    out
}

fn read_crash_file(path_str: &str) -> Result<String, String> {
    let path = Path::new(path_str);
    let meta =
        std::fs::metadata(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    if !meta.is_file() {
        return Err(format!("{} is not a regular file", path.display()));
    }
    if meta.len() > MAX_CRASH_LOG_BYTES {
        return Err(format!(
            "{} is too large ({} bytes; maximum is {} bytes)",
            path.display(),
            meta.len(),
            MAX_CRASH_LOG_BYTES
        ));
    }
    let file =
        std::fs::File::open(path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    let mut buf = Vec::with_capacity(meta.len().min(MAX_CRASH_LOG_BYTES) as usize);
    file.take(MAX_CRASH_LOG_BYTES + 1)
        .read_to_end(&mut buf)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    if buf.len() as u64 > MAX_CRASH_LOG_BYTES {
        return Err(format!(
            "{} exceeds the {} byte size limit",
            path.display(),
            MAX_CRASH_LOG_BYTES
        ));
    }
    // Preserve valid UTF-8; fall back to Latin-1 for legacy Windows logs.
    Ok(String::from_utf8(buf)
        .unwrap_or_else(|e| e.into_bytes().into_iter().map(char::from).collect()))
}

fn cause_name(c: Cause) -> &'static str {
    match c {
        Cause::EntryImage => "entry_image",
        Cause::AutomapRange => "automap_range",
        Cause::AutomapCel => "automap_cel",
        Cause::PresetSize => "preset_size",
        Cause::AutomapReveal => "automap_reveal",
        Cause::StringTable => "string_table",
        Cause::MissingFile => "missing_file",
        Cause::Unknown => "unknown",
    }
}

fn severity_name(s: Severity) -> &'static str {
    match s {
        Severity::Error => "error",
        Severity::Warning => "warning",
        Severity::Info => "info",
        Severity::Ok => "ok",
    }
}

fn area_name(a: Area) -> &'static str {
    match a {
        Area::Tiles => "tiles",
        Area::Tables => "tables",
        Area::Level => "level",
        Area::Objects => "objects",
        Area::Map => "map",
    }
}

fn fix_kind(action: &FixAction) -> (&'static str, bool) {
    match action {
        FixAction::Edits(_) => ("edits", true),
        FixAction::OpenTable { .. } => ("open_table", false),
        FixAction::OpenAutomapEditor => ("open_automap_editor", false),
        FixAction::Register => ("register", false),
        FixAction::ShortenPaths { .. } => ("shorten_paths", false),
        FixAction::Keep { .. } => ("keep", false),
    }
}

fn finding_to_json(f: &Finding) -> Value {
    let cells_truncated = f.cells.len() > MAX_FINDING_CELLS;
    let cells: Vec<Value> = f
        .cells
        .iter()
        .take(MAX_FINDING_CELLS)
        .map(|(x, y)| json!([x, y]))
        .collect();
    let columns: Vec<Value> = f
        .columns
        .iter()
        .map(|(table, col)| json!({"table": table.file(), "column": col}))
        .collect();
    let fixes: Vec<Value> = f
        .fixes
        .iter()
        .map(|fix| {
            let (kind, auto_fixable) = fix_kind(&fix.action);
            json!({
                "description": fix.label,
                "kind": kind,
                "auto_fixable": auto_fixable,
            })
        })
        .collect();
    let mut obj = json!({
        "severity": severity_name(f.severity),
        "area": area_name(f.area),
        "key": f.key(),
        "message": f.title,
        "detail": f.detail,
        "cells": cells,
        "columns": columns,
        "fixes": fixes,
    });
    if cells_truncated && let Some(map) = obj.as_object_mut() {
        map.insert("cells_truncated".into(), json!(true));
        map.insert("total_cells".into(), json!(f.cells.len()));
    }
    obj
}

// ------------------------------------------------------------------ session methods

impl Session {
    pub(super) fn analyze_crash_log(&mut self, args: &Value) -> ToolResult {
        let path_val = args.get("path").filter(|v| !v.is_null());
        let text_val = args.get("text").filter(|v| !v.is_null());
        let (source, source_path, log_text) = match (path_val, text_val) {
            (None, None) => return Err("Provide either path or text.".into()),
            (Some(_), Some(_)) => return Err("Provide either path or text, not both.".into()),
            (Some(p), None) => {
                let raw = p
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or("path must be a non-empty string")?;
                let content = read_crash_file(raw)?;
                ("path", Some(raw.to_owned()), content)
            }
            (None, Some(t)) => {
                let s = t.as_str().ok_or("text must be a string")?;
                if s.len() as u64 > MAX_CRASH_LOG_BYTES {
                    return Err(format!(
                        "text is too large ({} bytes; maximum is {} bytes)",
                        s.len(),
                        MAX_CRASH_LOG_BYTES
                    ));
                }
                ("text", None, s.to_owned())
            }
        };

        let crashes = parse_crash_log(&log_text);
        let levels = read_txt_opt(&self.overlay, "levels.txt").ok().flatten();

        let mut items = Vec::with_capacity(crashes.len());
        for c in &crashes {
            let explanation = match &levels {
                Some(doc) => {
                    let lookup = |entry: &str| levels_for_entry(doc, entry);
                    explain_crash(c, Some(&lookup))
                }
                None => explain_crash(c, None),
            };
            items.push(json!({
                "time": (!c.time.is_empty()).then_some(c.time.as_str()),
                "kind": match c.kind {
                    CrashKind::Exception => "exception",
                    CrashKind::Halt => "halt",
                },
                "what": c.what,
                "module": c.module,
                "offset": c.offset.map(|o| format!("0x{o:x}")),
                "line": c.line,
                "address": c.address.map(|a| format!("0x{a:x}")),
                "failed_files": c.failed_files,
                "explanation": {
                    "summary": explanation.title,
                    "cause": cause_name(explanation.cause),
                    "detail": explanation.detail,
                    "known": explanation.known,
                    "check_compat_recommended": explanation.check,
                }
            }));
        }

        let mut payload = json!({
            "source": source,
            "levels_loaded": levels.is_some(),
            "crash_count": items.len(),
            "crashes": items,
        });
        if let (Some(p), Some(map)) = (source_path, payload.as_object_mut()) {
            map.insert("path".into(), json!(p));
        }
        json_text(&payload)
    }

    fn resolve_compat_map_path(&self, arg: &Value) -> Result<GamePath, String> {
        let raw = arg
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or("map must be a non-empty .ds1 game path")?;
        let direct = GamePath::new(raw);
        if !direct.as_str().ends_with(".ds1") {
            return Err(format!("{direct}: a map path ends in .ds1"));
        }
        if self.overlay.resolve(&direct).is_some() {
            return Ok(direct);
        }
        if !direct.as_str().starts_with("data\\") {
            let under_tiles = tiles_game(raw);
            if self.overlay.resolve(&under_tiles).is_some() {
                return Ok(under_tiles);
            }
        }
        Err(format!(
            "{direct}: not found in the profile (list_maps finds maps)"
        ))
    }

    pub(super) fn check_compat(&mut self, args: &Value) -> ToolResult {
        let limit = opt_int(args.get("limit"), "limit", 1, MAX_COMPAT_LIMIT)?
            .unwrap_or(DEFAULT_COMPAT_LIMIT) as usize;
        self.load_object_catalog();

        if let Some(map_arg) = args.get("map").filter(|v| !v.is_null()) {
            let path = self.resolve_compat_map_path(map_arg)?;
            let bytes = self
                .overlay
                .read_bytes(&path)
                .map_err(err_text)?
                .ok_or_else(|| format!("{path}: not found in the profile"))?;
            let ds1 = Ds1::parse(&bytes).map_err(|e| format!("{path}: not a readable DS1: {e}"))?;
            let info = self
                .catalog(std::slice::from_ref(&path))
                .ok()
                .and_then(|c| c.best(&path));
            let tileset = info
                .as_ref()
                .and_then(|i| TileSet::load(&self.overlay, &i.dt1_files).ok())
                .map(|(t, _)| t);
            return self.run_compat_on(&path, &ds1, info.as_ref(), tileset.as_ref(), limit);
        }

        if self.open.is_none() {
            return Err(
                "No map is open: use open_map or new_map first, or pass map to check_compat."
                    .into(),
            );
        }
        let _ = self.ensure_tiles();
        let open = self
            .open
            .as_ref()
            .ok_or("No map is open: use open_map or new_map first, or pass map.")?;
        self.run_compat_on(
            &open.path,
            open.doc.ds1(),
            open.info.as_ref(),
            open.tiles.as_ref(),
            limit,
        )
    }

    fn run_compat_on(
        &self,
        path: &GamePath,
        ds1: &Ds1,
        info: Option<&MapInfo>,
        tileset: Option<&TileSet>,
        limit: usize,
    ) -> ToolResult {
        let tables = Tables {
            prest: read_txt_opt(&self.overlay, "lvlprest.txt")?,
            levels: read_txt_opt(&self.overlay, "levels.txt")?,
            types: read_txt_opt(&self.overlay, "lvltypes.txt")?,
            automap: read_txt_opt(&self.overlay, "automap.txt")?,
        };
        let rel = tiles_rel(path.as_str());

        let mut loaded: Vec<LoadedDt1> = Vec::new();
        let mut seen_dt1: HashSet<String> = HashSet::new();
        if let Some(info) = info {
            for p in &info.dt1_files {
                let rel_dt1 = tiles_rel(p.as_str());
                if !seen_dt1.insert(rel_dt1.to_ascii_lowercase()) {
                    continue;
                }
                let found = self.overlay.resolve(p).is_some();
                let tiles = if found {
                    self.overlay
                        .read_bytes(p)
                        .map_err(err_text)?
                        .and_then(|b| Dt1::parse(&b).ok())
                        .map(|d| d.tiles.iter().filter_map(|t| t.key()).collect())
                        .unwrap_or_default()
                } else {
                    HashSet::new()
                };
                loaded.push(LoadedDt1 {
                    path: rel_dt1,
                    found,
                    tiles,
                });
            }
            for p in &info.missing_dt1 {
                let rel_dt1 = tiles_rel(p.as_str());
                if !seen_dt1.insert(rel_dt1.to_ascii_lowercase()) {
                    continue;
                }
                loaded.push(LoadedDt1 {
                    path: rel_dt1,
                    found: false,
                    tiles: HashSet::new(),
                });
            }
        }

        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        for (_, key) in placed_tiles(ds1) {
            if let Some(l) = loaded.iter().find(|l| dt1_provides(&l.tiles, key)) {
                *counts.entry(l.path.clone()).or_insert(0) += 1;
            }
        }
        let used: Vec<(String, usize)> = counts.into_iter().collect();
        let candidates: Vec<Dt1Candidate> = Vec::new();
        let input = MapInput {
            path: &rel,
            ds1,
            loaded: &loaded,
            candidates: &candidates,
            used_dt1s: &used,
        };

        let dt1_exists = |p: &str| self.overlay.resolve(&tiles_game(&tiles_rel(p))).is_some();
        let entry_exists = |n: &str| {
            self.overlay
                .resolve(&GamePath::new(&format!(
                    "data/local/ui/eng/expansion/{n}.dc6"
                )))
                .is_some()
        };
        let mut compiled_bins = Vec::new();
        if self.profile.game_version == GameVersion::V113c {
            for t in ["levels", "lvlprest", "lvltypes", "automap"] {
                if self
                    .overlay
                    .resolve(&excel_path(&format!("{t}.bin")))
                    .is_some()
                {
                    compiled_bins.push(format!("{t}.txt"));
                }
            }
        }

        let objects_txt = read_txt_opt(&self.overlay, "objects.txt").ok().flatten();
        let object_catalog = self.objects.as_ref().and_then(Option::as_ref);
        let act = ds1.act.clamp(0, 4) as u8;
        let ds1_version = ds1.version;
        let is_wp = |kind: i32, id: i32| -> bool {
            let (Some(c), Some(o)) = (object_catalog, &objects_txt) else {
                return false;
            };
            if kind != 2 {
                return false;
            }
            let probe = Object {
                kind,
                id,
                x: 0,
                y: 0,
                flags: 0,
            };
            c.resolve(act, ds1_version, &probe)
                .row
                .and_then(|row| {
                    capy_mod::custom_object::game_rows(o)
                        .get(row as usize)
                        .copied()
                })
                .and_then(|line| o.column("Name").and_then(|col| o.cell(line, col)))
                .is_some_and(|n| n.trim().eq_ignore_ascii_case("waypoint"))
        };

        // Collision grid as the game builds it (FillBlanks adds the hidden blank floor).
        let grid = tileset.map(|tiles| {
            let fill = tables.prest.as_ref().is_some_and(|p| {
                (0..p.row_count()).any(|r| {
                    (1..=6).any(|n| {
                        p.column(&format!("File{n}"))
                            .and_then(|c| p.cell(r, c))
                            .is_some_and(|v| v.replace('\\', "/").eq_ignore_ascii_case(&rel))
                    }) && p
                        .column("FillBlanks")
                        .and_then(|c| p.cell(r, c))
                        .is_some_and(|v| v.trim() == "1")
                })
            });
            let blank = fill.then(|| capy_render::walk::blank_fill_flags(tiles, 0));
            capy_render::walk::sub_tile_flags(
                ds1,
                tiles,
                capy_render::walk::Collision::Game { blank },
            )
        });

        let env = Env {
            dt1_exists: Some(&dt1_exists),
            entry_image_exists: Some(&entry_exists),
            is_waypoint: Some(&is_wp),
            compiled_bins,
            render: grid.as_ref().map(|grid| RenderEnv {
                grid,
                is_waypoint: &is_wp,
            }),
            ..Env::default()
        };

        let findings = run_compat_check(&input, &tables, &env);
        let counts_by_sev = summarize(&findings);
        let total_findings = findings.len();
        let truncated = total_findings > limit;
        let listed: Vec<Value> = findings.iter().take(limit).map(finding_to_json).collect();

        let payload = json!({
            "map": path.as_str(),
            "summary": {
                "error": counts_by_sev.get(&Severity::Error).copied().unwrap_or(0),
                "warning": counts_by_sev.get(&Severity::Warning).copied().unwrap_or(0),
                "info": counts_by_sev.get(&Severity::Info).copied().unwrap_or(0),
                "ok": counts_by_sev.get(&Severity::Ok).copied().unwrap_or(0),
            },
            "total_findings": total_findings,
            "truncated": truncated,
            "findings": listed,
        });
        json_text(&payload)
    }
}

// ------------------------------------------------------------------ schemas

pub(super) fn tools_json() -> Value {
    let t = |name: &str, description: &str, props: Value, required: &[&str]| json!({"name":name,"description":description,"inputSchema":{"type":"object","properties":props,"required":required}});
    json!([
        t(
            "analyze_crash_log",
            "Parse a Diablo II crash log (D2YYMMDD.txt) from a file path or inline text and explain each crash in plain language, cross-referencing Levels.txt EntryFile names from the profile when available. Address and source-line rules come from 1.13c (treat as a lead to check on other patches). Provide either path or text (not both).",
            json!({
                "path":{"type":"string","description":"Path on disk to a Diablo II crash log file (up to 8 MiB)."},
                "text":{"type":"string","description":"Inline crash log text (up to 8 MiB)."}
            }),
            &[]
        ),
        t(
            "check_compat",
            "Run the full in-game compatibility check (tiles, LvlPrest/Levels/LvlTypes/AutoMap tables, entry markers, objects, collision/walkability/warp/roof/spawn checks) on the open map or a specified map game path without replacing the open map. Returns structured JSON with severity counts and findings.",
            json!({
                "map":{"type":"string","description":"Optional DS1 game path to inspect without changing the currently open map (default: the open map)."},
                "limit":{"type":"integer","description":"Maximum findings to return (1-1000, default 100)."}
            }),
            &[]
        ),
    ])
}
