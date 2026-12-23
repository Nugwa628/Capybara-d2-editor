//! `inspect_d2_file`: parse any Diablo II binary or data file from the profile
//! overlay, a standalone `.mpq` archive, or disk into structured JSON metadata.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

use d2_assets::GamePath;
use d2_assets::mpq::MpqArchive;
use d2_formats::animdata::AnimData;
use d2_formats::cof::Cof;
use d2_formats::dc6::Dc6;
use d2_formats::dcc::Dcc;
use d2_formats::ds1::Ds1;
use d2_formats::dt1::Dt1;
use d2_formats::palette::{Palette, Pl2};
use d2_formats::tbl::StringTable;
use d2_formats::txt::TxtTable;
use serde_json::{Map, Value, json};

use super::{Session, ToolResult, err_text, text};

const MAX_TILES: usize = 64;
const MAX_FRAMES: usize = 64;
const MAX_SAMPLES: usize = 20;
const MAX_PALETTE_SAMPLES: usize = 32;
const MAX_HEX_BYTES: usize = 32;

const FORMAT_NAMES: [&str; 10] = [
    "ds1", "dt1", "dc6", "dcc", "cof", "tbl", "animdata", "pal", "pl2", "txt",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FileFormat {
    Ds1,
    Dt1,
    Dc6,
    Dcc,
    Cof,
    Tbl,
    AnimData,
    Pal,
    Pl2,
    Txt,
    Unknown,
}

impl FileFormat {
    fn as_str(self) -> &'static str {
        match self {
            Self::Ds1 => "ds1",
            Self::Dt1 => "dt1",
            Self::Dc6 => "dc6",
            Self::Dcc => "dcc",
            Self::Cof => "cof",
            Self::Tbl => "tbl",
            Self::AnimData => "animdata",
            Self::Pal => "pal",
            Self::Pl2 => "pl2",
            Self::Txt => "txt",
            Self::Unknown => "unknown",
        }
    }

    fn from_override(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "ds1" => Ok(Self::Ds1),
            "dt1" => Ok(Self::Dt1),
            "dc6" => Ok(Self::Dc6),
            "dcc" => Ok(Self::Dcc),
            "cof" => Ok(Self::Cof),
            "tbl" => Ok(Self::Tbl),
            "animdata" => Ok(Self::AnimData),
            "pal" => Ok(Self::Pal),
            "pl2" => Ok(Self::Pl2),
            "txt" => Ok(Self::Txt),
            other => Err(format!(
                "Unknown format {other:?}. Use one of: {}.",
                FORMAT_NAMES.join(", ")
            )),
        }
    }

    fn detect(path: &str, bytes: &[u8]) -> Self {
        let filename = path
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(path)
            .to_ascii_lowercase();
        let ext = filename.rsplit_once('.').map(|(_, e)| e);
        match ext {
            Some("ds1") => Self::Ds1,
            Some("dt1") => Self::Dt1,
            Some("dc6") => Self::Dc6,
            Some("dcc") => Self::Dcc,
            Some("cof") => Self::Cof,
            Some("tbl") => Self::Tbl,
            Some("d2") => Self::AnimData,
            Some("pal") => Self::Pal,
            Some("dat") if filename == "pal.dat" || bytes.len() == 768 => Self::Pal,
            Some("pl2") => Self::Pl2,
            Some("txt") => Self::Txt,
            _ => Self::Unknown,
        }
    }
}

fn palette_colors_hex(pal: &Palette, limit: usize) -> Vec<String> {
    pal.colors
        .iter()
        .take(limit)
        .map(|&[r, g, b]| format!("#{r:02X}{g:02X}{b:02X}"))
        .collect()
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn inspect_ds1(bytes: &[u8]) -> Result<Value, String> {
    let ds1 = Ds1::parse(bytes).map_err(|e| format!("parsing DS1: {e}"))?;
    let dt1_files: Vec<String> = ds1
        .tileset_refs()
        .map(|f| String::from_utf8_lossy(f).into_owned())
        .collect();
    let mut by_type_id: BTreeMap<(i32, i32), usize> = BTreeMap::new();
    for obj in &ds1.objects {
        *by_type_id.entry((obj.kind, obj.id)).or_insert(0) += 1;
    }
    let objects_summary: Vec<Value> = by_type_id
        .into_iter()
        .map(|((kind, id), count)| json!({"type": kind, "id": id, "count": count}))
        .collect();
    Ok(json!({
        "version": ds1.version,
        "width": ds1.width,
        "height": ds1.height,
        "act": ds1.act,
        "tag_type": ds1.tag_type,
        "floor_layers": ds1.floors.len(),
        "wall_layers": ds1.walls.len(),
        "shadow_layers": 1,
        "tag_layers": usize::from(ds1.tag.is_some()),
        "dt1_files": dt1_files,
        "object_count": ds1.objects.len(),
        "objects_summary": objects_summary,
        "group_count": ds1.groups.len(),
    }))
}

fn inspect_dt1(bytes: &[u8]) -> Result<Value, String> {
    let dt1 = Dt1::parse(bytes).map_err(|e| format!("parsing DT1: {e}"))?;
    let mut orientation_counts: BTreeMap<i32, usize> = BTreeMap::new();
    for tile in &dt1.tiles {
        *orientation_counts.entry(tile.orientation).or_insert(0) += 1;
    }
    let mut orientation_breakdown = Map::new();
    for (orient, count) in orientation_counts {
        orientation_breakdown.insert(orient.to_string(), json!(count));
    }
    let tiles: Vec<Value> = dt1
        .tiles
        .iter()
        .enumerate()
        .take(MAX_TILES)
        .map(|(index, t)| {
            json!({
                "index": index,
                "orientation": t.orientation,
                "main": t.main_index,
                "sub": t.sub_index,
                "width": t.width,
                "height": t.height,
                "rarity": t.rarity,
                "block_count": t.blocks.len(),
            })
        })
        .collect();
    Ok(json!({
        "version": {"major": dt1.version.0, "flags": dt1.version.1},
        "tile_count": dt1.tiles.len(),
        "orientation_breakdown": Value::Object(orientation_breakdown),
        "tiles": tiles,
        "tiles_truncated": dt1.tiles.len() > MAX_TILES,
    }))
}

fn inspect_dc6(bytes: &[u8]) -> Result<Value, String> {
    let dc6 = Dc6::parse(bytes).map_err(|e| format!("parsing DC6: {e}"))?;
    let frames: Vec<Value> = dc6
        .frames
        .iter()
        .enumerate()
        .take(MAX_FRAMES)
        .map(|(index, f)| {
            json!({
                "index": index,
                "width": f.width,
                "height": f.height,
                "offset_x": f.offset_x,
                "offset_y": f.offset_y,
                "flipped": f.flipped,
            })
        })
        .collect();
    Ok(json!({
        "version": dc6.version,
        "directions": dc6.directions,
        "frames_per_direction": dc6.frames_per_direction,
        "total_frames": dc6.frames.len(),
        "frames": frames,
        "frames_truncated": dc6.frames.len() > MAX_FRAMES,
    }))
}

fn inspect_dcc(bytes: &[u8]) -> Result<Value, String> {
    let dcc = Dcc::parse(bytes).map_err(|e| format!("parsing DCC: {e}"))?;
    let direction_bboxes: Vec<Value> = dcc
        .directions
        .iter()
        .enumerate()
        .map(|(direction, d)| {
            json!({
                "direction": direction,
                "x": d.bbox.x,
                "y": d.bbox.y,
                "width": d.bbox.width,
                "height": d.bbox.height,
                "frame_count": d.frames.len(),
            })
        })
        .collect();
    Ok(json!({
        "version": dcc.version,
        "directions": dcc.directions.len(),
        "frames_per_direction": dcc.frames_per_direction,
        "direction_bboxes": direction_bboxes,
    }))
}

fn inspect_cof(bytes: &[u8]) -> Result<Value, String> {
    let cof = Cof::parse(bytes).map_err(|e| format!("parsing COF: {e}"))?;
    let h = &cof.header;
    let i32_at = |off: usize| i32::from_le_bytes([h[off], h[off + 1], h[off + 2], h[off + 3]]);
    let x_min = i32_at(5);
    let x_max = i32_at(9);
    let y_min = i32_at(13);
    let y_max = i32_at(17);
    let speed = i16::from_le_bytes([h[21], h[22]]);
    let layers: Vec<Value> = cof
        .layers
        .iter()
        .map(|l| {
            json!({
                "component": l.component,
                "component_code": l.component_code(),
                "weapon_class": l.weapon_class_token(),
                "shadow": l.shadow != 0,
                "selectable": l.selectable != 0,
                "transparent": l.transparent != 0,
                "draw_effect": l.draw_effect,
            })
        })
        .collect();
    Ok(json!({
        "layer_count": cof.layers.len(),
        "frames_per_direction": cof.frames_per_direction,
        "directions": cof.directions,
        "speed": speed,
        "bounding_box": {
            "x_min": x_min,
            "x_max": x_max,
            "y_min": y_min,
            "y_max": y_max,
        },
        "layers": layers,
    }))
}

fn inspect_tbl(bytes: &[u8]) -> Result<Value, String> {
    let tbl = StringTable::parse(bytes).map_err(|e| format!("parsing TBL: {e}"))?;
    let sample: Vec<Value> = tbl
        .entries()
        .iter()
        .zip(tbl.entry_ids().iter())
        .take(MAX_SAMPLES)
        .map(|((key, value), &id)| {
            json!({
                "id": id,
                "key": key,
                "value": value,
            })
        })
        .collect();
    Ok(json!({
        "entry_count": tbl.entries().len(),
        "sample": sample,
        "truncated": tbl.entries().len() > MAX_SAMPLES,
    }))
}

fn inspect_animdata(bytes: &[u8]) -> Result<Value, String> {
    let anim = AnimData::parse(bytes).map_err(|e| format!("parsing AnimData: {e}"))?;
    let sample: Vec<Value> = anim
        .records()
        .iter()
        .take(MAX_SAMPLES)
        .map(|r| {
            json!({
                "cof_name": r.cof_name,
                "frames_per_dir": r.frames_per_direction,
                "speed": r.speed,
            })
        })
        .collect();
    Ok(json!({
        "record_count": anim.records().len(),
        "sample": sample,
        "truncated": anim.records().len() > MAX_SAMPLES,
    }))
}

fn inspect_pal(bytes: &[u8]) -> Result<Value, String> {
    let pal = Palette::parse_dat(bytes).map_err(|e| format!("parsing palette: {e}"))?;
    Ok(json!({
        "entry_count": pal.colors.len(),
        "sample_colors": palette_colors_hex(&pal, MAX_PALETTE_SAMPLES),
    }))
}

fn inspect_pl2(bytes: &[u8]) -> Result<Value, String> {
    let pl2 = Pl2::parse(bytes).map_err(|e| format!("parsing PL2: {e}"))?;
    Ok(json!({
        "base_palette": {
            "entry_count": pl2.base.colors.len(),
            "sample_colors": palette_colors_hex(&pl2.base, MAX_PALETTE_SAMPLES),
        },
        "colormaps": {
            "light_levels": pl2.light_levels.len(),
            "highlight": pl2.highlight.len(),
            "saturation": usize::from(!pl2.saturation.is_empty()),
            "alpha_blend": pl2.alpha_blend.len(),
            "alpha_blend_rows": pl2.alpha_blend.iter().map(Vec::len).collect::<Vec<_>>(),
            "additive_rows": pl2.additive.len(),
            "multiply_rows": pl2.multiply.len(),
            "hue_shift": pl2.hue_shift.len(),
            "screen_rows": pl2.screen.len(),
            "screen_ramp": usize::from(!pl2.screen_ramp.is_empty()),
            "tint_colors_bytes": pl2.tint_colors.len(),
            "tints": pl2.tints.len(),
        },
    }))
}

fn inspect_txt(bytes: &[u8]) -> Result<Value, String> {
    let table = TxtTable::parse(bytes).map_err(|e| format!("parsing TXT: {e}"))?;
    Ok(json!({
        "row_count": table.len(),
        "column_count": table.headers().len(),
        "headers": table.headers(),
    }))
}

fn inspect_unknown(bytes: &[u8]) -> Value {
    let head = bytes.get(..bytes.len().min(MAX_HEX_BYTES)).unwrap_or(bytes);
    let is_utf8 = std::str::from_utf8(bytes).is_ok()
        && !bytes
            .iter()
            .any(|&b| b < 0x20 && !matches!(b, b'\t' | b'\n' | b'\r'));
    json!({
        "size_bytes": bytes.len(),
        "first_32_bytes_hex": hex_encode(head),
        "classification": if is_utf8 { "utf8" } else { "binary" },
    })
}

impl Session {
    fn load_inspect_bytes(
        &self,
        raw_path: &str,
        mpq: Option<&str>,
    ) -> Result<(Vec<u8>, String), String> {
        if let Some(mpq_path) = mpq {
            let archive = MpqArchive::open(Path::new(mpq_path))
                .map_err(|e| format!("opening MPQ {mpq_path:?}: {e}"))?;
            let game_path = GamePath::new(raw_path);
            let bytes = archive
                .read(game_path.as_str())
                .map_err(|e| format!("reading {raw_path:?} from MPQ {mpq_path:?}: {e}"))?
                .ok_or_else(|| format!("{raw_path}: not found in MPQ {mpq_path:?}"))?;
            return Ok((bytes, mpq_path.to_owned()));
        }

        let fs_path = Path::new(raw_path);
        if !fs_path.is_absolute() {
            let game_path = GamePath::new(raw_path);
            if let Some((layer_id, bytes)) = self.overlay.read(&game_path).map_err(err_text)? {
                let source = self
                    .overlay
                    .layers()
                    .get(layer_id.0)
                    .map(|l| l.name().to_owned())
                    .unwrap_or_else(|| format!("layer {}", layer_id.0));
                return Ok((bytes, source));
            }
        }

        if fs_path.is_file() {
            let bytes = std::fs::read(fs_path).map_err(|e| format!("reading {raw_path:?}: {e}"))?;
            return Ok((bytes, "disk".to_owned()));
        }

        Err(format!(
            "{raw_path}: not found in profile overlay or on disk"
        ))
    }

    pub(super) fn inspect_d2_file(&self, args: &Value) -> ToolResult {
        let raw_path = args
            .get("path")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or("path is required")?;

        let mpq = match args.get("mpq") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => {
                let s = s.trim();
                if s.is_empty() {
                    return Err("mpq must be a non-empty file path".into());
                }
                Some(s)
            }
            Some(_) => return Err("mpq must be a string".into()),
        };

        let format_override = match args.get("format") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => Some(FileFormat::from_override(s)?),
            Some(_) => return Err("format must be a string".into()),
        };

        let (bytes, source) = self.load_inspect_bytes(raw_path, mpq)?;
        let format = format_override.unwrap_or_else(|| FileFormat::detect(raw_path, &bytes));

        let details = match format {
            FileFormat::Ds1 => inspect_ds1(&bytes)?,
            FileFormat::Dt1 => inspect_dt1(&bytes)?,
            FileFormat::Dc6 => inspect_dc6(&bytes)?,
            FileFormat::Dcc => inspect_dcc(&bytes)?,
            FileFormat::Cof => inspect_cof(&bytes)?,
            FileFormat::Tbl => inspect_tbl(&bytes)?,
            FileFormat::AnimData => inspect_animdata(&bytes)?,
            FileFormat::Pal => inspect_pal(&bytes)?,
            FileFormat::Pl2 => inspect_pl2(&bytes)?,
            FileFormat::Txt => inspect_txt(&bytes)?,
            FileFormat::Unknown => inspect_unknown(&bytes),
        };

        let payload = json!({
            "path": raw_path,
            "source": source,
            "size_bytes": bytes.len(),
            "format": format.as_str(),
            "details": details,
        });
        let out = serde_json::to_string_pretty(&payload).map_err(err_text)?;
        text(out)
    }
}

// ------------------------------------------------------------------ schemas

pub(super) fn tools_json() -> Value {
    json!([{
        "name": "inspect_d2_file",
        "description": "Parse a Diablo II binary or data file from the profile overlay, a standalone .mpq archive, or disk into structured JSON metadata (supports ds1, dt1 v7 [the six older v4.1 files are unsupported], dc6, dcc, cof, tbl, animdata, pal, pl2, txt, and raw unknown files).",
        "inputSchema": {
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "description": "Game path (resolved via the profile overlay or mpq), or an existing filesystem path on disk."
                },
                "mpq": {
                    "type": "string",
                    "description": "Optional standalone .mpq file path on disk to read path from."
                },
                "format": {
                    "type": "string",
                    "enum": FORMAT_NAMES,
                    "description": "Override auto-detection from filename/extension."
                }
            },
            "required": ["path"]
        }
    }])
}
