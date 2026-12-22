//! String table (`.tbl`) lookup and reverse-search MCP tools (`tbl_lookup` and
//! `tbl_search`).
//!
//! Reads Diablo II `.tbl` string tables using [`d2_formats::tbl::StringTable`]
//! from either the active profile overlay, a standalone `.mpq` archive on disk,
//! or an explicit `.tbl` game/disk path. By default, loads the three standard
//! language tables in game priority order (`patchstring.tbl` >
//! `expansionstring.tbl` > `string.tbl`).

use std::collections::HashSet;
use std::path::Path;

use d2_assets::GamePath;
use d2_assets::mpq::MpqArchive;
use d2_formats::tbl::StringTable;
use serde_json::{Map, Value, json};

use super::{Session, ToolResult, err_text, opt_int, text};

/// Default language folder under `data\local\lng`.
const DEFAULT_LANG: &str = "eng";
/// Maximum number of keys accepted in a single `tbl_lookup` call.
const MAX_LOOKUP_KEYS: usize = 200;
/// Default number of matches returned by `tbl_search`.
const DEFAULT_SEARCH_LIMIT: usize = 50;
/// Maximum number of matches returned by `tbl_search`.
const MAX_SEARCH_LIMIT: usize = 500;

/// Standard Diablo II string tables in lookup priority order (highest first),
/// paired with their compiled Excel string-ID base offsets.
const DEFAULT_TABLES: [(&str, u32); 3] = [
    ("patchstring.tbl", 10_000),
    ("expansionstring.tbl", 20_000),
    ("string.tbl", 0),
];

struct LoadedTable {
    /// Short table filename (e.g. `"patchstring.tbl"`).
    name: String,
    /// Full game path or disk path that was loaded.
    path: String,
    /// Layer name in the profile overlay, MPQ filename, or disk path.
    source: String,
    /// Compiled Excel string-ID base offset when known.
    id_base: Option<u32>,
    table: StringTable,
}

#[derive(Clone, Copy)]
enum SearchField {
    Value,
    Key,
    Both,
}

impl SearchField {
    fn as_str(self) -> &'static str {
        match self {
            SearchField::Value => "value",
            SearchField::Key => "key",
            SearchField::Both => "both",
        }
    }
}

fn opt_str<'a>(args: &'a Value, name: &str) -> Result<Option<&'a str>, String> {
    match args.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.as_str())),
        Some(_) => Err(format!("{name} must be a string.")),
    }
}

fn parse_lang(args: &Value) -> Result<String, String> {
    let raw = opt_str(args, "lang")?.unwrap_or(DEFAULT_LANG).trim();
    if raw.is_empty()
        || raw == "."
        || raw == ".."
        || raw
            .chars()
            .any(|c| c == '/' || c == '\\' || c == ':' || c.is_control())
    {
        return Err(format!(
            "lang must be a language folder name like \"eng\" (got {raw:?})."
        ));
    }
    Ok(raw.to_ascii_lowercase())
}

fn parse_field(args: &Value) -> Result<SearchField, String> {
    let raw = opt_str(args, "field")?.unwrap_or("value").trim();
    if raw.eq_ignore_ascii_case("value") {
        Ok(SearchField::Value)
    } else if raw.eq_ignore_ascii_case("key") {
        Ok(SearchField::Key)
    } else if raw.eq_ignore_ascii_case("both") {
        Ok(SearchField::Both)
    } else {
        Err(format!(
            "field must be \"value\", \"key\", or \"both\" (got {raw:?})."
        ))
    }
}

fn known_id_base(file_name: &str) -> Option<u32> {
    DEFAULT_TABLES
        .iter()
        .find(|(name, _)| file_name.eq_ignore_ascii_case(name))
        .map(|(_, base)| *base)
}

fn display_file_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

fn tables_loaded_json(tables: &[LoadedTable]) -> Value {
    Value::Array(
        tables
            .iter()
            .map(|t| {
                json!({
                    "table": t.name,
                    "path": t.path,
                    "source": t.source,
                    "entries": t.table.entries().len(),
                })
            })
            .collect(),
    )
}

fn parse_lookup_keys(args: &Value) -> Result<Vec<String>, String> {
    let mut keys = Vec::new();
    if let Some(k) = opt_str(args, "key")? {
        keys.push(k.to_owned());
    }
    if let Some(v) = args.get("keys").filter(|v| !v.is_null()) {
        let arr = v.as_array().ok_or("keys must be an array of strings.")?;
        for item in arr {
            let s = item.as_str().ok_or("keys must contain only strings.")?;
            keys.push(s.to_owned());
        }
    }
    if keys.len() > MAX_LOOKUP_KEYS {
        return Err(format!(
            "Too many keys ({}); at most {MAX_LOOKUP_KEYS} per tbl_lookup call.",
            keys.len()
        ));
    }
    Ok(keys)
}

fn lookup_by_id(tables: &[LoadedTable], explicit_tbl: bool, id: u16) -> Value {
    let found = if explicit_tbl {
        tables.first().and_then(|loaded| {
            loaded
                .table
                .entry_by_id(id)
                .or_else(|| {
                    let base = loaded.id_base?;
                    if base > 0 && u32::from(id) >= base {
                        let local = u16::try_from(u32::from(id) - base).ok()?;
                        loaded.table.entry_by_id(local)
                    } else {
                        None
                    }
                })
                .map(|(key, value)| (loaded, key, value))
        })
    } else {
        let id_u32 = u32::from(id);
        let target_base = if id_u32 >= 20_000 {
            20_000
        } else if id_u32 >= 10_000 {
            10_000
        } else {
            0
        };
        let local = u16::try_from(id_u32 - target_base).ok();
        local.and_then(|local_id| {
            tables
                .iter()
                .find(|t| t.id_base == Some(target_base))
                .and_then(|loaded| {
                    loaded
                        .table
                        .entry_by_id(local_id)
                        .map(|(key, value)| (loaded, key, value))
                })
        })
    };

    match found {
        Some((loaded, key, value)) => json!({
            "id": id,
            "found": true,
            "key": key,
            "value": value,
            "table": loaded.name,
            "source": loaded.source,
        }),
        None => json!({
            "id": id,
            "found": false,
        }),
    }
}

impl Session {
    fn load_tbl_stack(&self, args: &Value) -> Result<(Vec<LoadedTable>, bool), String> {
        let explicit_tbl = match opt_str(args, "tbl")? {
            Some(s) => {
                let trimmed = s.trim();
                if trimmed.is_empty() {
                    return Err("tbl must not be empty.".into());
                }
                Some(trimmed.to_owned())
            }
            None => None,
        };
        let mpq_path = match opt_str(args, "mpq")? {
            Some(s) => {
                let trimmed = s.trim();
                if trimmed.is_empty() {
                    return Err("mpq must not be empty.".into());
                }
                Some(trimmed.to_owned())
            }
            None => None,
        };

        if let Some(mpq_str) = mpq_path {
            let path = Path::new(&mpq_str);
            let archive = MpqArchive::open(path)
                .map_err(|e| format!("opening MPQ {}: {e}", path.display()))?;
            let source = display_file_name(path);
            if let Some(tbl_str) = explicit_tbl {
                let gp = GamePath::new(&tbl_str);
                let bytes = archive
                    .read(gp.as_str())
                    .map_err(|e| format!("reading {gp} from {source}: {e}"))?
                    .ok_or_else(|| format!("{gp}: not found in {source}"))?;
                let table = StringTable::parse(&bytes)
                    .map_err(|e| format!("parsing {gp} from {source}: {e}"))?;
                let name = gp.file_name().to_owned();
                let id_base = known_id_base(&name);
                return Ok((
                    vec![LoadedTable {
                        name,
                        path: gp.to_string(),
                        source,
                        id_base,
                        table,
                    }],
                    true,
                ));
            }
            let lang = parse_lang(args)?;
            let mut loaded = Vec::new();
            for (name, base) in DEFAULT_TABLES {
                let gp = GamePath::new(&format!("data\\local\\lng\\{lang}\\{name}"));
                if let Some(bytes) = archive
                    .read(gp.as_str())
                    .map_err(|e| format!("reading {gp} from {source}: {e}"))?
                {
                    let table = StringTable::parse(&bytes)
                        .map_err(|e| format!("parsing {gp} from {source}: {e}"))?;
                    loaded.push(LoadedTable {
                        name: name.to_owned(),
                        path: gp.to_string(),
                        source: source.clone(),
                        id_base: Some(base),
                        table,
                    });
                }
            }
            if loaded.is_empty() {
                return Err(format!(
                    "No string tables found for language {lang:?} in {source}."
                ));
            }
            return Ok((loaded, false));
        }

        if let Some(tbl_str) = explicit_tbl {
            let disk_path = Path::new(&tbl_str);
            let loaded = if disk_path.is_absolute() {
                let bytes = std::fs::read(disk_path)
                    .map_err(|e| format!("reading {}: {e}", disk_path.display()))?;
                let table = StringTable::parse(&bytes)
                    .map_err(|e| format!("parsing {}: {e}", disk_path.display()))?;
                let name = display_file_name(disk_path);
                let id_base = known_id_base(&name);
                LoadedTable {
                    name,
                    path: disk_path.display().to_string(),
                    source: disk_path.display().to_string(),
                    id_base,
                    table,
                }
            } else {
                let gp = GamePath::new(&tbl_str);
                if let Some((layer_id, bytes)) = self.overlay.read(&gp).map_err(err_text)? {
                    let source = self
                        .overlay
                        .layers()
                        .get(layer_id.0)
                        .map_or_else(|| format!("layer {}", layer_id.0), |l| l.name().to_owned());
                    let table =
                        StringTable::parse(&bytes).map_err(|e| format!("parsing {gp}: {e}"))?;
                    let name = gp.file_name().to_owned();
                    let id_base = known_id_base(&name);
                    LoadedTable {
                        name,
                        path: gp.to_string(),
                        source,
                        id_base,
                        table,
                    }
                } else if disk_path.is_file() {
                    let bytes = std::fs::read(disk_path)
                        .map_err(|e| format!("reading {}: {e}", disk_path.display()))?;
                    let table = StringTable::parse(&bytes)
                        .map_err(|e| format!("parsing {}: {e}", disk_path.display()))?;
                    let name = display_file_name(disk_path);
                    let id_base = known_id_base(&name);
                    LoadedTable {
                        name,
                        path: disk_path.display().to_string(),
                        source: disk_path.display().to_string(),
                        id_base,
                        table,
                    }
                } else {
                    return Err(format!("{tbl_str}: not found in the profile or on disk."));
                }
            };
            return Ok((vec![loaded], true));
        }

        let lang = parse_lang(args)?;
        let mut loaded = Vec::new();
        for (name, base) in DEFAULT_TABLES {
            let gp = GamePath::new(&format!("data\\local\\lng\\{lang}\\{name}"));
            if let Some((layer_id, bytes)) = self.overlay.read(&gp).map_err(err_text)? {
                let source = self
                    .overlay
                    .layers()
                    .get(layer_id.0)
                    .map_or_else(|| format!("layer {}", layer_id.0), |l| l.name().to_owned());
                let table = StringTable::parse(&bytes)
                    .map_err(|e| format!("parsing {gp} from {source}: {e}"))?;
                loaded.push(LoadedTable {
                    name: name.to_owned(),
                    path: gp.to_string(),
                    source,
                    id_base: Some(base),
                    table,
                });
            }
        }
        if loaded.is_empty() {
            return Err(format!(
                "No string tables found for language {lang:?} in the profile."
            ));
        }
        Ok((loaded, false))
    }

    pub(super) fn tbl_lookup(&self, args: &Value) -> ToolResult {
        let keys = parse_lookup_keys(args)?;
        let id = opt_int(args.get("id"), "id", 0, i64::from(u16::MAX))?.map(|n| n as u16);
        if keys.is_empty() && id.is_none() {
            return Err("Provide key, keys, or id.".into());
        }

        let (tables, explicit_tbl) = self.load_tbl_stack(args)?;

        let mut results = Map::new();
        for key in &keys {
            let entry = match tables
                .iter()
                .find_map(|loaded| loaded.table.get(key).map(|value| (loaded, value)))
            {
                Some((loaded, value)) => json!({
                    "found": true,
                    "value": value,
                    "table": loaded.name,
                    "source": loaded.source,
                }),
                None => json!({
                    "found": false,
                }),
            };
            results.insert(key.clone(), entry);
        }

        let mut out = Map::new();
        out.insert("results".into(), Value::Object(results));
        if let Some(id) = id {
            out.insert("id_result".into(), lookup_by_id(&tables, explicit_tbl, id));
        }
        out.insert("tables_loaded".into(), tables_loaded_json(&tables));

        let rendered = serde_json::to_string_pretty(&Value::Object(out)).map_err(err_text)?;
        text(rendered)
    }

    pub(super) fn tbl_search(&self, args: &Value) -> ToolResult {
        let query = args
            .get("query")
            .and_then(Value::as_str)
            .ok_or("query is required and must be a string.")?;
        let field = parse_field(args)?;
        let offset = opt_int(args.get("offset"), "offset", 0, 10_000_000)?.unwrap_or(0) as usize;
        let limit = opt_int(args.get("limit"), "limit", 1, MAX_SEARCH_LIMIT as i64)?
            .unwrap_or(DEFAULT_SEARCH_LIMIT as i64) as usize;

        let (tables, _) = self.load_tbl_stack(args)?;

        let needle = query.to_lowercase();
        let mut seen_keys: HashSet<&str> = HashSet::new();
        let mut hits: Vec<(&str, &str, &str)> = Vec::new();

        for loaded in &tables {
            for (key, fallback_value) in loaded.table.entries() {
                if !seen_keys.insert(key.as_str()) {
                    continue;
                }
                // Use the table's winning lookup value when duplicate keys
                // exist inside a single `.tbl`.
                let value = loaded.table.get(key).unwrap_or(fallback_value.as_str());
                let matched = match field {
                    SearchField::Value => value.to_lowercase().contains(&needle),
                    SearchField::Key => key.to_lowercase().contains(&needle),
                    SearchField::Both => {
                        key.to_lowercase().contains(&needle)
                            || value.to_lowercase().contains(&needle)
                    }
                };
                if matched {
                    hits.push((key.as_str(), value, loaded.name.as_str()));
                }
            }
        }

        hits.sort_by(|a, b| a.0.cmp(b.0));

        let total_matches = hits.len();
        let page: Vec<Value> = hits
            .into_iter()
            .skip(offset)
            .take(limit)
            .map(|(key, value, table)| {
                json!({
                    "key": key,
                    "value": value,
                    "table": table,
                })
            })
            .collect();
        let truncated = offset.saturating_add(page.len()) < total_matches;

        let out = json!({
            "query": query,
            "field": field.as_str(),
            "tables_loaded": tables_loaded_json(&tables),
            "total_matches": total_matches,
            "offset": offset,
            "limit": limit,
            "truncated": truncated,
            "matches": page,
        });

        let rendered = serde_json::to_string_pretty(&out).map_err(err_text)?;
        text(rendered)
    }
}

pub(super) fn tools_json() -> Value {
    let t = |name: &str, description: &str, props: Value, required: &[&str]| {
        json!({
            "name": name,
            "description": description,
            "inputSchema": {
                "type": "object",
                "properties": props,
                "required": required,
            }
        })
    };
    json!([
        t(
            "tbl_lookup",
            "Look up one or more Diablo II string table (.tbl) keys (or a numeric string ID) across the language table stack in game priority order (patchstring.tbl > expansionstring.tbl > string.tbl), an explicit .tbl path, or a standalone .mpq archive.",
            json!({
                "key": {
                    "type": "string",
                    "description": "Single string key to look up."
                },
                "keys": {
                    "type": "array",
                    "items": { "type": "string" },
                    "maxItems": MAX_LOOKUP_KEYS,
                    "description": "Batch of string keys to look up (at most 200)."
                },
                "id": {
                    "type": "integer",
                    "minimum": 0,
                    "maximum": 65535,
                    "description": "Optional numeric string ID (0..9999 string.tbl, 10000..19999 patchstring.tbl, 20000+ expansionstring.tbl, or local ID when tbl is set)."
                },
                "lang": {
                    "type": "string",
                    "description": "Language directory under data\\local\\lng (default \"eng\")."
                },
                "tbl": {
                    "type": "string",
                    "description": "Explicit single .tbl game path or disk path instead of the 3-table stack."
                },
                "mpq": {
                    "type": "string",
                    "description": "Standalone .mpq archive path on disk instead of the profile overlay."
                }
            }),
            &[]
        ),
        t(
            "tbl_search",
            "Case-insensitive substring search across Diablo II string tables (.tbl), deduplicating overridden keys by game priority (patchstring.tbl > expansionstring.tbl > string.tbl).",
            json!({
                "query": {
                    "type": "string",
                    "description": "Case-insensitive substring to search for."
                },
                "field": {
                    "type": "string",
                    "enum": ["value", "key", "both"],
                    "description": "Which field to search: \"value\" (default), \"key\", or \"both\"."
                },
                "lang": {
                    "type": "string",
                    "description": "Language directory under data\\local\\lng (default \"eng\")."
                },
                "tbl": {
                    "type": "string",
                    "description": "Explicit single .tbl game path or disk path instead of the 3-table stack."
                },
                "mpq": {
                    "type": "string",
                    "description": "Standalone .mpq archive path on disk instead of the profile overlay."
                },
                "offset": {
                    "type": "integer",
                    "minimum": 0,
                    "description": "Pagination offset (default 0)."
                },
                "limit": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": MAX_SEARCH_LIMIT,
                    "description": "Maximum matches to return (default 50, max 500)."
                }
            }),
            &["query"]
        ),
    ])
}
