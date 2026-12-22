//! MCP tools for structured querying of Diablo II Excel `.txt` tables
//! (`txt_columns` and `txt_query`).

use std::path::Path;

use d2_assets::GamePath;
use d2_assets::mpq::MpqArchive;
use d2_formats::txt::TxtTable;
use serde_json::{Map, Value, json};

use super::{Session, ToolResult, err_text, opt_int, text};

const EXCEL_PREFIX: &str = "data\\global\\excel\\";
const DEFAULT_LIMIT: usize = 50;
const MAX_LIMIT: i64 = 500;

struct LoadedTable {
    path: String,
    source: String,
    table: TxtTable,
}

/// Resolves a short table name (`"skills"`, `"skills.txt"`) to
/// `data\global\excel\<name>.txt`, or normalizes a full game path.
fn resolve_game_path(raw: &str) -> GamePath {
    let trimmed = raw.trim();
    if trimmed.contains('/') || trimmed.contains('\\') {
        GamePath::new(trimmed)
    } else if trimmed
        .rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("txt"))
    {
        GamePath::new(&format!("{EXCEL_PREFIX}{trimmed}"))
    } else {
        GamePath::new(&format!("{EXCEL_PREFIX}{trimmed}.txt"))
    }
}

fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    if a.is_empty() {
        return b.len();
    }
    if b.is_empty() {
        return a.len();
    }
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut curr = vec![0usize; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        curr[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            curr[j + 1] = (prev[j + 1] + 1).min(curr[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[b.len()]
}

fn resolve_column<'a>(
    table: &'a TxtTable,
    table_path: &str,
    requested: &str,
) -> Result<(usize, &'a str), String> {
    if let Some(idx) = table.column(requested)
        && let Some(header) = table.headers().get(idx)
    {
        return Ok((idx, header.as_str()));
    }

    let req_lower = requested.to_ascii_lowercase();
    let max_dist = (req_lower.len() / 2).clamp(2, 4);
    let mut close: Vec<(usize, &str)> = table
        .headers()
        .iter()
        .filter(|h| !h.is_empty())
        .filter_map(|h| {
            let hl = h.to_ascii_lowercase();
            if hl.contains(&req_lower) || req_lower.contains(&hl) {
                Some((0, h.as_str()))
            } else {
                let d = edit_distance(&req_lower, &hl);
                (d <= max_dist).then_some((d, h.as_str()))
            }
        })
        .collect();
    close.sort_by_key(|&(rank, name)| (rank, name.len(), name));
    close.dedup_by_key(|(_, name)| *name);
    close.truncate(8);

    if !close.is_empty() {
        let names: Vec<&str> = close.into_iter().map(|(_, n)| n).collect();
        return Err(format!(
            "Unknown column {requested:?} in {table_path}. Close matches: {}. (Use txt_columns to list all {} columns.)",
            names.join(", "),
            table.headers().len()
        ));
    }

    let non_empty: Vec<&str> = table
        .headers()
        .iter()
        .filter(|h| !h.is_empty())
        .map(String::as_str)
        .collect();
    let shown: Vec<&str> = non_empty.iter().take(20).copied().collect();
    let more = non_empty.len().saturating_sub(shown.len());
    let list = if shown.is_empty() {
        "(none)".to_owned()
    } else if more > 0 {
        format!("{}, ... (+{more} more)", shown.join(", "))
    } else {
        shown.join(", ")
    };
    Err(format!(
        "Unknown column {requested:?} in {table_path}. Available columns ({} total): {list}.",
        table.headers().len()
    ))
}

impl Session {
    fn load_txt(&self, args: &Value) -> Result<LoadedTable, String> {
        let raw_table = args
            .get("table")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                "table is required (e.g. \"skills\", \"skills.txt\", or \"data/global/excel/skills.txt\")."
                    .to_owned()
            })?;

        let mpq = match args.get("mpq") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => {
                let s = s.trim();
                if s.is_empty() {
                    return Err("mpq must be a non-empty file path.".into());
                }
                Some(s)
            }
            Some(other) => return Err(format!("mpq must be a string path (got {other}).")),
        };

        let game_path = resolve_game_path(raw_table);

        if let Some(mpq_path) = mpq {
            let archive = MpqArchive::open(Path::new(mpq_path))
                .map_err(|e| format!("opening MPQ {mpq_path:?}: {e}"))?;
            let bytes = archive
                .read(game_path.as_str())
                .map_err(|e| format!("reading {game_path} from {mpq_path:?}: {e}"))?
                .ok_or_else(|| format!("{game_path}: not found in MPQ {mpq_path:?}."))?;
            let table = TxtTable::parse(&bytes)
                .map_err(|e| format!("{game_path}: failed to parse txt table: {e}"))?;
            return Ok(LoadedTable {
                path: game_path.to_string(),
                source: mpq_path.to_owned(),
                table,
            });
        }

        if let Some((layer_id, bytes)) = self.overlay.read(&game_path).map_err(err_text)? {
            let source = self
                .overlay
                .layers()
                .get(layer_id.0)
                .map_or_else(|| format!("layer {}", layer_id.0), |l| l.name().to_owned());
            let table = TxtTable::parse(&bytes)
                .map_err(|e| format!("{game_path}: failed to parse txt table: {e}"))?;
            return Ok(LoadedTable {
                path: game_path.to_string(),
                source,
                table,
            });
        }

        let disk_path = Path::new(raw_table);
        if disk_path.is_file()
            && disk_path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("txt"))
        {
            let bytes = std::fs::read(disk_path)
                .map_err(|e| format!("reading {}: {e}", disk_path.display()))?;
            let table = TxtTable::parse(&bytes)
                .map_err(|e| format!("{}: failed to parse txt table: {e}", disk_path.display()))?;
            let display = disk_path.display().to_string();
            return Ok(LoadedTable {
                path: display.clone(),
                source: display,
                table,
            });
        }

        Err(format!("{game_path}: table not found in the profile."))
    }

    pub(super) fn txt_columns(&self, args: &Value) -> ToolResult {
        let loaded = self.load_txt(args)?;
        let payload = json!({
            "table": loaded.path,
            "source": loaded.source,
            "rows": loaded.table.len(),
            "columns": loaded.table.headers(),
        });
        text(payload.to_string())
    }

    pub(super) fn txt_query(&self, args: &Value) -> ToolResult {
        let loaded = self.load_txt(args)?;

        let filter = match args.get("filter") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => (!s.is_empty()).then(|| s.to_lowercase()),
            Some(other) => return Err(format!("filter must be a string (got {other}).")),
        };

        let exact = match args.get("exact") {
            None | Some(Value::Null) => false,
            Some(Value::Bool(b)) => *b,
            Some(other) => return Err(format!("exact must be a boolean (got {other}).")),
        };

        let include_empty = match args.get("include_empty") {
            None | Some(Value::Null) => false,
            Some(Value::Bool(b)) => *b,
            Some(other) => return Err(format!("include_empty must be a boolean (got {other}).")),
        };

        let mut col_filters: Vec<(usize, String)> = Vec::new();
        match args.get("column_filters") {
            None | Some(Value::Null) => {}
            Some(Value::Object(map)) => {
                for (col_name, val) in map {
                    let (idx, _) = resolve_column(&loaded.table, &loaded.path, col_name)?;
                    let needle = match val {
                        Value::String(s) => s.to_lowercase(),
                        Value::Number(n) => n.to_string().to_lowercase(),
                        Value::Bool(b) => b.to_string(),
                        other => {
                            return Err(format!(
                                "column_filters[{col_name:?}] must be a string (got {other})."
                            ));
                        }
                    };
                    col_filters.push((idx, needle));
                }
            }
            Some(other) => {
                return Err(format!(
                    "column_filters must be an object mapping column names to filter strings (got {other})."
                ));
            }
        }

        let selected_cols: Option<Vec<(usize, &str)>> = match args.get("columns") {
            None | Some(Value::Null) => None,
            Some(Value::Array(arr)) => {
                let mut cols = Vec::with_capacity(arr.len());
                for item in arr {
                    let name = item
                        .as_str()
                        .ok_or_else(|| format!("columns entries must be strings (got {item})."))?;
                    let resolved = resolve_column(&loaded.table, &loaded.path, name)?;
                    if !cols.iter().any(|&(i, _)| i == resolved.0) {
                        cols.push(resolved);
                    }
                }
                Some(cols)
            }
            Some(other) => {
                return Err(format!(
                    "columns must be an array of column names (got {other})."
                ));
            }
        };

        let offset = opt_int(args.get("offset"), "offset", 0, i64::MAX)?.unwrap_or(0) as usize;
        let limit = opt_int(args.get("limit"), "limit", 1, MAX_LIMIT)?
            .map_or(DEFAULT_LIMIT, |n| n as usize);

        let total_rows = loaded.table.len();
        let mut matched_rows = 0usize;
        let mut out_rows: Vec<Value> = Vec::new();

        for row in loaded.table.rows() {
            let cells = row.cells();
            if let Some(ref needle) = filter
                && !cells.iter().any(|c| c.to_lowercase().contains(needle))
            {
                continue;
            }
            let cols_ok = col_filters.iter().all(|(idx, needle)| {
                let cell = cells.get(*idx).map(String::as_str).unwrap_or("");
                let cell_lower = cell.to_lowercase();
                if exact {
                    cell_lower == *needle
                } else {
                    cell_lower.contains(needle)
                }
            });
            if !cols_ok {
                continue;
            }

            if matched_rows >= offset && out_rows.len() < limit {
                let mut obj = Map::new();
                match &selected_cols {
                    Some(cols) => {
                        for &(idx, header) in cols {
                            let val = cells.get(idx).map(String::as_str).unwrap_or("");
                            if include_empty || !val.is_empty() {
                                obj.insert(header.to_owned(), Value::String(val.to_owned()));
                            }
                        }
                    }
                    None => {
                        for (idx, header) in loaded.table.headers().iter().enumerate() {
                            let val = cells.get(idx).map(String::as_str).unwrap_or("");
                            if !include_empty && val.is_empty() {
                                continue;
                            }
                            obj.entry(header.clone())
                                .or_insert_with(|| Value::String(val.to_owned()));
                        }
                    }
                }
                obj.insert("_row".to_owned(), json!(row.index()));
                out_rows.push(Value::Object(obj));
            }
            matched_rows += 1;
        }

        let truncated = offset.saturating_add(out_rows.len()) < matched_rows;
        let payload = json!({
            "table": loaded.path,
            "source": loaded.source,
            "total_rows": total_rows,
            "matched_rows": matched_rows,
            "offset": offset,
            "limit": limit,
            "truncated": truncated,
            "rows": out_rows,
        });
        text(payload.to_string())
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
                "required": required
            }
        })
    };
    let table = json!({
        "type": "string",
        "description": "Table name or path: short name like \"skills\" or \"skills.txt\" (resolved to data\\global\\excel\\<name>.txt), a full game path like \"data/global/excel/skills.txt\", or an existing .txt file on disk."
    });
    let mpq = json!({
        "type": "string",
        "description": "Optional path to a standalone .mpq archive on disk to read the table from instead of the session profile overlay."
    });
    json!([
        t(
            "txt_columns",
            "List the column headers and row count of a Diablo II Excel .txt table (e.g. skills.txt, monstats.txt, weapons.txt, levels.txt). Returns JSON with table, source, rows, and columns.",
            json!({
                "table": table,
                "mpq": mpq
            }),
            &["table"]
        ),
        t(
            "txt_query",
            "Query rows from a Diablo II Excel .txt table with optional full-row text filtering, per-column filters, column projection, and pagination. Empty cells are omitted by default so wide tables stay compact. Returns JSON with table, source, total_rows, matched_rows, offset, limit, truncated, and rows (each with 0-based _row index).",
            json!({
                "table": table,
                "mpq": mpq,
                "filter": {
                    "type": "string",
                    "description": "Case-insensitive substring matched against any cell in the row."
                },
                "column_filters": {
                    "type": "object",
                    "additionalProperties": {"type": "string"},
                    "description": "Map of column name to filter value. Every listed column must match case-insensitively (substring match by default; exact match when exact is true). Column names are matched case-insensitively."
                },
                "exact": {
                    "type": "boolean",
                    "description": "When true, column_filters require a case-insensitive exact cell match instead of substring match (default false)."
                },
                "columns": {
                    "type": "array",
                    "items": {"type": "string"},
                    "description": "Column names to include in each returned row (default: all columns)."
                },
                "include_empty": {
                    "type": "boolean",
                    "description": "Include cells whose value is empty \"\" (default false)."
                },
                "offset": {
                    "type": "integer",
                    "minimum": 0,
                    "description": "Number of matched rows to skip (default 0)."
                },
                "limit": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": 500,
                    "description": "Maximum number of rows to return (default 50, max 500)."
                }
            }),
            &["table"]
        ),
    ])
}
