//! Sprite and animation inspection & rendering tools: `inspect_sprite` and
//! `render_sprite` for `.dc6`, `.dcc`, and `.cof` files.

use std::path::{Path, PathBuf};

use capy_mod::tiles_dt1::is_safe_name;
use capy_render::RgbaImage;
use capy_sprite::{CofLayerSprite, Sprite, SpriteFormat, compose_cof_frame};
use d2_assets::mpq::MpqArchive;
use d2_assets::{GamePath, Overlay};
use d2_formats::animdata::AnimData;
use d2_formats::blend::Blend;
use d2_formats::cof::{Cof, component_paths};
use d2_formats::dc6::Dc6;
use d2_formats::dcc::Dcc;
use d2_formats::palette::{Palette, Pl2, act_palette_path};
use serde_json::{Value, json};

use super::{Content, Session, ToolResult, err_text, opt_int, text};

/// Maximum number of per-frame entries returned by `inspect_sprite`.
const MAX_INSPECT_FRAMES: usize = 64;

/// Standard sprite base folders probed when a COF has no directory prefix.
const STANDARD_COF_BASES: [&str; 3] = [
    "data\\global\\objects",
    "data\\global\\monsters",
    "data\\global\\chars",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SpriteKind {
    Dc6,
    Dcc,
    Cof,
}

fn detect_kind(path: &str) -> Result<SpriteKind, String> {
    let file_name = path.rsplit(['\\', '/']).next().unwrap_or(path);
    let ext = file_name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase());
    match ext.as_deref() {
        Some("dc6") => Ok(SpriteKind::Dc6),
        Some("dcc") => Ok(SpriteKind::Dcc),
        Some("cof") => Ok(SpriteKind::Cof),
        _ => Err(format!(
            "{path}: unsupported sprite extension (expected .dc6, .dcc, or .cof)"
        )),
    }
}

fn required_path(args: &Value) -> Result<&str, String> {
    args.get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "path is required".to_owned())
}

fn open_optional_mpq(args: &Value) -> Result<Option<MpqArchive>, String> {
    match args.get("mpq").filter(|v| !v.is_null()) {
        None => Ok(None),
        Some(v) => {
            let p = v
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "mpq must be a non-empty path string".to_owned())?;
            MpqArchive::open(Path::new(p))
                .map(Some)
                .map_err(|e| format!("opening MPQ {p:?}: {e}"))
        }
    }
}

enum PrimaryOrigin {
    Overlay(GamePath),
    Mpq(GamePath),
    Disk(PathBuf),
}

impl PrimaryOrigin {
    fn display_path(&self) -> String {
        match self {
            PrimaryOrigin::Overlay(gp) | PrimaryOrigin::Mpq(gp) => gp.as_str().to_owned(),
            PrimaryOrigin::Disk(p) => p.display().to_string(),
        }
    }
}

/// Asset reader combining an optional standalone MPQ, the session's profile
/// overlay, and optional disk lookup for files opened directly from disk.
struct AssetReader<'a> {
    overlay: &'a Overlay,
    mpq: Option<&'a MpqArchive>,
}

impl<'a> AssetReader<'a> {
    fn read_primary(&self, raw_path: &str) -> Result<(Vec<u8>, PrimaryOrigin), String> {
        if let Some(archive) = self.mpq {
            let gp = GamePath::new(raw_path);
            let bytes = archive
                .read(gp.as_str())
                .map_err(err_text)?
                .ok_or_else(|| format!("{gp}: not found in MPQ {}", archive.path().display()))?;
            return Ok((bytes, PrimaryOrigin::Mpq(gp)));
        }
        let disk = Path::new(raw_path);
        if disk.is_file() {
            let bytes =
                std::fs::read(disk).map_err(|e| format!("{}: cannot read: {e}", disk.display()))?;
            return Ok((bytes, PrimaryOrigin::Disk(disk.to_path_buf())));
        }
        let gp = GamePath::new(raw_path);
        let bytes = self
            .overlay
            .read_bytes(&gp)
            .map_err(err_text)?
            .ok_or_else(|| format!("{gp}: not found in the profile or on disk"))?;
        Ok((bytes, PrimaryOrigin::Overlay(gp)))
    }

    fn contains_game(&self, gp: &GamePath) -> bool {
        if let Some(archive) = self.mpq
            && archive.contains(gp.as_str())
        {
            return true;
        }
        self.overlay.resolve(gp).is_some()
    }

    fn read_game(&self, gp: &GamePath) -> Result<Option<Vec<u8>>, String> {
        if let Some(archive) = self.mpq
            && let Some(bytes) = archive.read(gp.as_str()).map_err(err_text)?
        {
            return Ok(Some(bytes));
        }
        self.overlay.read_bytes(gp).map_err(err_text)
    }

    fn read_animdata(&self, origin: &PrimaryOrigin) -> Option<AnimData> {
        let gp = GamePath::new("data\\global\\animdata.d2");
        if let PrimaryOrigin::Disk(disk_path) = origin {
            for ancestor in disk_path.ancestors().skip(1) {
                if let Some(found) = gp.find_native(ancestor)
                    && let Ok(bytes) = std::fs::read(found)
                    && let Ok(anim) = AnimData::parse(&bytes)
                {
                    return Some(anim);
                }
            }
        }
        let bytes = self.read_game(&gp).ok().flatten()?;
        AnimData::parse(&bytes).ok()
    }
}

struct CofHeaderInfo {
    version: u8,
    x_min: i32,
    x_max: i32,
    y_min: i32,
    y_max: i32,
    speed: i16,
}

fn cof_header_info(cof: &Cof) -> CofHeaderInfo {
    let h = &cof.header;
    let i32_at = |o: usize| i32::from_le_bytes([h[o], h[o + 1], h[o + 2], h[o + 3]]);
    CofHeaderInfo {
        version: h[0],
        x_min: i32_at(5),
        x_max: i32_at(9),
        y_min: i32_at(13),
        y_max: i32_at(17),
        speed: i16::from_le_bytes([h[21], h[22]]),
    }
}

fn blend_name(blend: Blend) -> &'static str {
    match blend {
        Blend::Normal => "normal",
        Blend::Alpha25 => "alpha25",
        Blend::Alpha50 => "alpha50",
        Blend::Alpha75 => "alpha75",
        Blend::Additive => "additive",
        Blend::Multiply => "multiply",
        Blend::Screen => "screen",
        Blend::Darken(_) => "darken",
    }
}

struct CofPathContext {
    /// Filename stem without `.cof` (lowercase), used for `AnimData.d2` lookup.
    stem: String,
    /// Unit token (e.g. `"sk"`, `"t1"`), if parsed.
    token: Option<String>,
    /// Animation mode (e.g. `"nu"`, `"a1"`), if parsed.
    mode: Option<String>,
    /// Base game directory (e.g. `"data\\global\\monsters"`), if known.
    game_base: Option<String>,
    /// Local `<token>` directory on disk, when the COF came from disk inside `.../<token>/cof/`.
    disk_token_dir: Option<PathBuf>,
}

fn parse_cof_context(raw_path: &str, origin: &PrimaryOrigin) -> CofPathContext {
    let normalized = raw_path.replace('/', "\\");
    let parts: Vec<&str> = normalized.split('\\').filter(|s| !s.is_empty()).collect();
    let file = parts.last().copied().unwrap_or("");
    let lower_file = file.to_ascii_lowercase();
    let stem = lower_file
        .strip_suffix(".cof")
        .unwrap_or(&lower_file)
        .to_owned();

    let n = parts.len();
    let mut token = None;
    let mut game_base = None;
    let mut disk_token_dir = None;

    if n >= 3 && parts[n - 2].eq_ignore_ascii_case("cof") {
        let tok = parts[n - 3].to_ascii_lowercase();
        token = Some(tok);
        match origin {
            PrimaryOrigin::Overlay(_) | PrimaryOrigin::Mpq(_) => {
                if n > 3 {
                    game_base = Some(
                        parts[..n - 3]
                            .iter()
                            .map(|p| p.to_ascii_lowercase())
                            .collect::<Vec<_>>()
                            .join("\\"),
                    );
                }
            }
            PrimaryOrigin::Disk(p) => {
                disk_token_dir = p.parent().and_then(Path::parent).map(Path::to_path_buf);
                if let Some(data_idx) = parts[..n - 3]
                    .iter()
                    .rposition(|s| s.eq_ignore_ascii_case("data"))
                {
                    game_base = Some(
                        parts[data_idx..n - 3]
                            .iter()
                            .map(|s| s.to_ascii_lowercase())
                            .collect::<Vec<_>>()
                            .join("\\"),
                    );
                }
            }
        }
    } else if stem.len() >= 5 && stem.is_ascii() {
        token = Some(stem[..2].to_owned());
    }

    let mode = token.as_deref().and_then(|tok| {
        let rest = stem.strip_prefix(tok)?;
        if rest.len() >= 2 && rest.is_ascii() {
            Some(rest[..2].to_owned())
        } else {
            None
        }
    });

    CofPathContext {
        stem,
        token,
        mode,
        game_base,
        disk_token_dir,
    }
}

enum ResolvedAsset {
    Game(GamePath, SpriteFormat),
    Disk(PathBuf, SpriteFormat),
}

struct LayerResolution {
    candidates: Vec<(String, bool)>,
    resolved: Option<ResolvedAsset>,
    resolved_display: Option<String>,
}

fn format_for_path(path: &str) -> SpriteFormat {
    if path.to_ascii_lowercase().ends_with(".dc6") {
        SpriteFormat::Dc6
    } else {
        SpriteFormat::Dcc
    }
}

/// Resolves component sprite candidate paths for a single COF layer.
/// Tries armor `"lit"` first, then `""` (empty skin) if neither `.dcc` nor `.dc6`
/// exists for `"lit"`. Prefers `.dcc` over `.dc6` as the game does.
fn resolve_cof_layer(
    reader: &AssetReader<'_>,
    ctx: &CofPathContext,
    code: &str,
    weapon_class: &str,
) -> LayerResolution {
    let (Some(token), Some(mode)) = (ctx.token.as_deref(), ctx.mode.as_deref()) else {
        return LayerResolution {
            candidates: Vec::new(),
            resolved: None,
            resolved_display: None,
        };
    };

    let cc_lower = code.to_ascii_lowercase();
    let bases: Vec<&str> = match ctx.game_base.as_deref() {
        Some(b) => vec![b],
        None if ctx.disk_token_dir.is_none() => STANDARD_COF_BASES.to_vec(),
        None => Vec::new(),
    };

    let mut fallback_candidates: Option<Vec<(String, bool)>> = None;

    for armor in ["lit", ""] {
        // 1. Check sibling component folder on disk when the COF was loaded from disk.
        if let Some(token_dir) = &ctx.disk_token_dir {
            let stem = format!("{token}{cc_lower}{armor}{mode}{weapon_class}");
            let rels = [
                format!("{cc_lower}\\{stem}.dcc"),
                format!("{cc_lower}\\{stem}.dc6"),
            ];
            let mut entries = Vec::with_capacity(2);
            let mut found = None;
            for rel in &rels {
                let gp = GamePath::new(rel);
                if let Some(native) = gp.find_native(token_dir).filter(|p| p.is_file()) {
                    let disp = native.display().to_string();
                    if found.is_none() {
                        found = Some((
                            ResolvedAsset::Disk(native, format_for_path(&disp)),
                            disp.clone(),
                        ));
                    }
                    entries.push((disp, true));
                } else {
                    entries.push((gp.to_native(token_dir).display().to_string(), false));
                }
            }
            if let Some((asset, disp)) = found {
                return LayerResolution {
                    candidates: entries,
                    resolved: Some(asset),
                    resolved_display: Some(disp),
                };
            }
            if fallback_candidates.is_none() {
                fallback_candidates = Some(entries);
            }
        }

        // 2. Check game paths in MPQ / overlay.
        for base in &bases {
            let paths = component_paths(base, token, mode, weapon_class, code, armor);
            let mut entries = Vec::with_capacity(2);
            let mut found = None;
            for p in &paths {
                let gp = GamePath::new(p);
                let exists = reader.contains_game(&gp);
                if exists && found.is_none() {
                    let disp = gp.as_str().to_owned();
                    found = Some((ResolvedAsset::Game(gp, format_for_path(&disp)), disp));
                }
                entries.push((p.clone(), exists));
            }
            if let Some((asset, disp)) = found {
                return LayerResolution {
                    candidates: entries,
                    resolved: Some(asset),
                    resolved_display: Some(disp),
                };
            }
            if fallback_candidates.is_none() {
                fallback_candidates = Some(entries);
            }
        }
    }

    LayerResolution {
        candidates: fallback_candidates.unwrap_or_default(),
        resolved: None,
        resolved_display: None,
    }
}

fn inspect_dc6(display_path: &str, bytes: &[u8]) -> Result<Value, String> {
    let dc6 = Dc6::parse(bytes).map_err(|e| format!("{display_path}: invalid DC6: {e}"))?;
    let total_frames = dc6.frames.len();
    let fpd = dc6.frames_per_direction.max(1);

    let mut min_w = u32::MAX;
    let mut max_w = 0u32;
    let mut min_h = u32::MAX;
    let mut max_h = 0u32;
    for f in &dc6.frames {
        min_w = min_w.min(f.width);
        max_w = max_w.max(f.width);
        min_h = min_h.min(f.height);
        max_h = max_h.max(f.height);
    }
    let summary = if dc6.frames.is_empty() {
        json!({ "min_width": 0, "max_width": 0, "min_height": 0, "max_height": 0 })
    } else {
        json!({
            "min_width": min_w,
            "max_width": max_w,
            "min_height": min_h,
            "max_height": max_h,
        })
    };

    let frames: Vec<Value> = dc6
        .frames
        .iter()
        .enumerate()
        .take(MAX_INSPECT_FRAMES)
        .map(|(idx, f)| {
            let dir = (idx as u32) / fpd;
            let frame = (idx as u32) % fpd;
            json!({
                "index": idx,
                "direction": dir,
                "frame": frame,
                "width": f.width,
                "height": f.height,
                "offset_x": f.offset_x,
                "offset_y": f.offset_y,
                "flipped": f.flipped,
                "data_bytes": f.data.len(),
            })
        })
        .collect();

    Ok(json!({
        "format": "dc6",
        "path": display_path,
        "version": dc6.version,
        "flags": dc6.flags,
        "encoding": dc6.encoding,
        "directions": dc6.directions,
        "frames_per_direction": dc6.frames_per_direction,
        "total_frames": total_frames,
        "frames_shown": frames.len(),
        "frames_truncated": total_frames > frames.len(),
        "summary": summary,
        "frames": frames,
    }))
}

fn inspect_dcc(display_path: &str, bytes: &[u8]) -> Result<Value, String> {
    let dcc = Dcc::parse(bytes).map_err(|e| format!("{display_path}: invalid DCC: {e}"))?;
    let total_frames: usize = dcc.directions.iter().map(|d| d.frames.len()).sum();
    let mut remaining = MAX_INSPECT_FRAMES;
    let mut frames_shown = 0usize;

    let direction_details: Vec<Value> = dcc
        .directions
        .iter()
        .enumerate()
        .map(|(dir_idx, dir)| {
            let take = dir.frames.len().min(remaining);
            remaining = remaining.saturating_sub(take);
            frames_shown += take;
            let frames: Vec<Value> = dir
                .frames
                .iter()
                .enumerate()
                .take(take)
                .map(|(frame_idx, img)| {
                    json!({
                        "frame": frame_idx,
                        "width": img.width,
                        "height": img.height,
                        "offset_x": img.offset_x,
                        "offset_y": img.offset_y,
                    })
                })
                .collect();
            json!({
                "direction": dir_idx,
                "bbox": {
                    "x": dir.bbox.x,
                    "y": dir.bbox.y,
                    "width": dir.bbox.width,
                    "height": dir.bbox.height,
                },
                "frame_count": dir.frames.len(),
                "frames_shown": frames.len(),
                "frames": frames,
            })
        })
        .collect();

    Ok(json!({
        "format": "dcc",
        "path": display_path,
        "version": dcc.version,
        "directions": dcc.directions.len(),
        "frames_per_direction": dcc.frames_per_direction,
        "total_frames": total_frames,
        "frames_shown": frames_shown,
        "frames_truncated": total_frames > frames_shown,
        "direction_details": direction_details,
    }))
}

fn inspect_cof(
    reader: &AssetReader<'_>,
    raw_path: &str,
    origin: &PrimaryOrigin,
    bytes: &[u8],
) -> Result<Value, String> {
    let display_path = origin.display_path();
    let cof = Cof::parse(bytes).map_err(|e| format!("{display_path}: invalid COF: {e}"))?;
    let hdr = cof_header_info(&cof);
    let ctx = parse_cof_context(raw_path, origin);

    let layers: Vec<Value> = cof
        .layers
        .iter()
        .enumerate()
        .map(|(idx, layer)| {
            let code = layer.component_code();
            let wclass = layer.weapon_class_token();
            let blend = Blend::for_cof_layer(layer.transparent != 0, layer.draw_effect);
            let res = code.map(|c| resolve_cof_layer(reader, &ctx, c, &wclass));
            let (sprite_path, exists, candidates) = match res {
                Some(r) => {
                    let exists = r.resolved.is_some();
                    let cands: Vec<Value> = r
                        .candidates
                        .into_iter()
                        .map(|(p, ex)| json!({ "path": p, "exists": ex }))
                        .collect();
                    (r.resolved_display, exists, cands)
                }
                None => (None, false, Vec::new()),
            };
            json!({
                "index": idx,
                "component": layer.component,
                "component_code": code,
                "weapon_class": wclass,
                "shadow": layer.shadow != 0,
                "shadow_raw": layer.shadow,
                "selectable": layer.selectable != 0,
                "transparent": layer.transparent != 0,
                "draw_effect": layer.draw_effect,
                "blend": blend_name(blend),
                "sprite_path": sprite_path,
                "exists": exists,
                "candidates": candidates,
            })
        })
        .collect();

    let animdata = reader
        .read_animdata(origin)
        .and_then(|ad| ad.get(&ctx.stem).cloned())
        .map(|rec| {
            let triggers: Vec<Value> = rec
                .flags
                .iter()
                .enumerate()
                .filter(|&(_, &flag)| flag != 0)
                .map(|(frame, &flag)| json!({ "frame": frame, "flag": flag }))
                .collect();
            json!({
                "cof_name": rec.cof_name,
                "frames_per_dir": rec.frames_per_direction,
                "speed": rec.speed,
                "triggers": triggers,
            })
        });

    Ok(json!({
        "format": "cof",
        "path": display_path,
        "version": hdr.version,
        "layers_count": cof.layers.len(),
        "directions": cof.directions,
        "frames_per_direction": cof.frames_per_direction,
        "speed": hdr.speed,
        "bbox": {
            "x_min": hdr.x_min,
            "x_max": hdr.x_max,
            "y_min": hdr.y_min,
            "y_max": hdr.y_max,
        },
        "keyframes": cof.keyframes,
        "missing_bytes": cof.missing_bytes,
        "layers": layers,
        "animdata": animdata,
    }))
}

fn default_render_name(raw_path: &str, direction: u32, frame: u32) -> String {
    let file = raw_path.rsplit(['\\', '/']).next().unwrap_or(raw_path);
    let stem = file.rsplit_once('.').map_or(file, |(s, _)| s);
    let safe_stem: String = stem
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let safe_stem = if safe_stem.is_empty() {
        "sprite".to_owned()
    } else {
        safe_stem
    };
    format!("sprite_{safe_stem}_d{direction}_f{frame}")
}

fn parse_palette_bytes(path_label: &str, bytes: &[u8]) -> Result<Palette, String> {
    if path_label.to_ascii_lowercase().ends_with(".pl2") {
        Pl2::parse(bytes)
            .map(|p| p.base)
            .map_err(|e| format!("{path_label}: invalid PL2 palette: {e}"))
    } else {
        Palette::parse_dat(bytes).map_err(|e| format!("{path_label}: invalid DAT palette: {e}"))
    }
}

struct RenderedSprite {
    format: &'static str,
    image: RgbaImage,
    offset_x: i32,
    offset_y: i32,
    layers_drawn: Option<Vec<String>>,
    layers_missing: Option<Vec<String>>,
}

fn render_dc6_frame(
    display_path: &str,
    bytes: &[u8],
    direction: u32,
    frame: u32,
    palette: &Palette,
) -> Result<RenderedSprite, String> {
    let dc6 = Dc6::parse(bytes).map_err(|e| format!("{display_path}: invalid DC6: {e}"))?;
    if direction >= dc6.directions {
        return Err(format!(
            "direction {direction} out of range ({display_path} has {} direction(s))",
            dc6.directions
        ));
    }
    if frame >= dc6.frames_per_direction {
        return Err(format!(
            "frame {frame} out of range ({display_path} has {} frame(s) per direction)",
            dc6.frames_per_direction
        ));
    }
    let dc6_frame = dc6
        .frame(direction, frame)
        .ok_or_else(|| format!("frame ({direction}, {frame}) missing in {display_path}"))?;
    let indexed = dc6_frame.render().map_err(err_text)?;
    if indexed.width == 0 || indexed.height == 0 {
        return Err(format!(
            "{display_path} direction {direction} frame {frame} is empty (0x0)"
        ));
    }
    let image = RgbaImage {
        width: indexed.width,
        height: indexed.height,
        pixels: indexed.to_rgba(palette),
    };
    Ok(RenderedSprite {
        format: "dc6",
        image,
        offset_x: indexed.offset_x,
        offset_y: indexed.offset_y,
        layers_drawn: None,
        layers_missing: None,
    })
}

fn render_dcc_frame(
    display_path: &str,
    bytes: &[u8],
    direction: u32,
    frame: u32,
    palette: &Palette,
) -> Result<RenderedSprite, String> {
    let dcc = Dcc::parse(bytes).map_err(|e| format!("{display_path}: invalid DCC: {e}"))?;
    let dir_count = dcc.directions.len() as u32;
    if direction >= dir_count {
        return Err(format!(
            "direction {direction} out of range ({display_path} has {dir_count} direction(s))"
        ));
    }
    if frame >= dcc.frames_per_direction {
        return Err(format!(
            "frame {frame} out of range ({display_path} has {} frame(s) per direction)",
            dcc.frames_per_direction
        ));
    }
    let indexed = dcc
        .directions
        .get(direction as usize)
        .and_then(|d| d.frames.get(frame as usize))
        .ok_or_else(|| format!("frame ({direction}, {frame}) missing in {display_path}"))?;
    if indexed.width == 0 || indexed.height == 0 {
        return Err(format!(
            "{display_path} direction {direction} frame {frame} is empty (0x0)"
        ));
    }
    let image = RgbaImage {
        width: indexed.width,
        height: indexed.height,
        pixels: indexed.to_rgba(palette),
    };
    Ok(RenderedSprite {
        format: "dcc",
        image,
        offset_x: indexed.offset_x,
        offset_y: indexed.offset_y,
        layers_drawn: None,
        layers_missing: None,
    })
}

fn render_cof_frame(
    reader: &AssetReader<'_>,
    raw_path: &str,
    origin: &PrimaryOrigin,
    bytes: &[u8],
    direction: u32,
    frame: u32,
    palette: &Palette,
) -> Result<RenderedSprite, String> {
    let display_path = origin.display_path();
    let cof = Cof::parse(bytes).map_err(|e| format!("{display_path}: invalid COF: {e}"))?;
    if direction >= u32::from(cof.directions) {
        return Err(format!(
            "direction {direction} out of range ({display_path} has {} direction(s))",
            cof.directions
        ));
    }
    if frame >= u32::from(cof.frames_per_direction) {
        return Err(format!(
            "frame {frame} out of range ({display_path} has {} frame(s) per direction)",
            cof.frames_per_direction
        ));
    }

    let ctx = parse_cof_context(raw_path, origin);
    let mut layer_sprites = Vec::new();
    let mut layers_drawn = Vec::new();
    let mut layers_missing = Vec::new();

    for comp in 0u8..16 {
        let Some(record) = cof.component_layer(comp) else {
            continue;
        };
        let Some(code) = record.component_code() else {
            continue;
        };
        let wclass = record.weapon_class_token();
        let res = resolve_cof_layer(reader, &ctx, code, &wclass);
        let Some(asset) = res.resolved else {
            layers_missing.push(code.to_owned());
            continue;
        };
        let (sprite_bytes, fmt) = match asset {
            ResolvedAsset::Game(gp, fmt) => match reader.read_game(&gp)? {
                Some(b) => (b, fmt),
                None => {
                    layers_missing.push(code.to_owned());
                    continue;
                }
            },
            ResolvedAsset::Disk(p, fmt) => match std::fs::read(&p) {
                Ok(b) => (b, fmt),
                Err(_) => {
                    layers_missing.push(code.to_owned());
                    continue;
                }
            },
        };
        let sprite = Sprite::decode(&sprite_bytes, fmt).map_err(|e| {
            format!(
                "decoding COF layer {code} ({}): {e}",
                res.resolved_display.as_deref().unwrap_or(code)
            )
        })?;
        layers_drawn.push(code.to_owned());
        layer_sprites.push(CofLayerSprite {
            component: record.component,
            sprite,
            draw_effect: record.draw_effect,
            transparent: record.transparent != 0,
        });
    }

    let composed = compose_cof_frame(&cof, &layer_sprites, direction as u8, frame as u8, palette)
        .map_err(err_text)?;

    if composed.width == 0 || composed.height == 0 {
        return Err(format!(
            "{display_path} direction {direction} frame {frame} produced no visible pixels (drawn: {}, missing: {})",
            if layers_drawn.is_empty() {
                "none".to_owned()
            } else {
                layers_drawn.join(", ")
            },
            if layers_missing.is_empty() {
                "none".to_owned()
            } else {
                layers_missing.join(", ")
            }
        ));
    }

    Ok(RenderedSprite {
        format: "cof",
        image: RgbaImage {
            width: composed.width,
            height: composed.height,
            pixels: composed.pixels,
        },
        offset_x: composed.offset_x,
        offset_y: composed.offset_y,
        layers_drawn: Some(layers_drawn),
        layers_missing: Some(layers_missing),
    })
}

impl Session {
    fn default_sprite_palette_act(&self) -> u8 {
        self.open.as_ref().map_or(0, |o| {
            o.info
                .as_ref()
                .map_or(o.doc.ds1().effective_act(), |i| i.palette_act)
        })
    }

    fn resolve_sprite_palette(
        &self,
        args: &Value,
        reader: &AssetReader<'_>,
    ) -> Result<(Palette, String), String> {
        let act_arg = opt_int(args.get("act"), "act", 1, 5)?;
        if let Some(pal_val) = args.get("palette").filter(|v| !v.is_null()) {
            let pal_str = pal_val
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "palette must be a non-empty path string".to_owned())?;

            if reader.mpq.is_none() {
                let disk = Path::new(pal_str);
                if disk.is_file() {
                    let bytes = std::fs::read(disk)
                        .map_err(|e| format!("{}: cannot read palette: {e}", disk.display()))?;
                    return Ok((
                        parse_palette_bytes(pal_str, &bytes)?,
                        disk.display().to_string(),
                    ));
                }
            }

            let gp = GamePath::new(pal_str);
            if let Some(bytes) = reader.read_game(&gp)? {
                return Ok((
                    parse_palette_bytes(gp.as_str(), &bytes)?,
                    gp.as_str().to_owned(),
                ));
            }
            if !gp.as_str().starts_with("data\\") {
                let prefixed = GamePath::new(&format!("data\\global\\palette\\{pal_str}"));
                if let Some(bytes) = reader.read_game(&prefixed)? {
                    return Ok((
                        parse_palette_bytes(prefixed.as_str(), &bytes)?,
                        prefixed.as_str().to_owned(),
                    ));
                }
            }
            if reader.mpq.is_some() {
                let disk = Path::new(pal_str);
                if disk.is_file() {
                    let bytes = std::fs::read(disk)
                        .map_err(|e| format!("{}: cannot read palette: {e}", disk.display()))?;
                    return Ok((
                        parse_palette_bytes(pal_str, &bytes)?,
                        disk.display().to_string(),
                    ));
                }
            }
            return Err(format!("palette {pal_str:?}: not found"));
        }

        let act = match act_arg {
            Some(a) => (a - 1) as u8,
            None => self.default_sprite_palette_act(),
        };
        let gp = GamePath::new(act_palette_path(act));
        let bytes = reader
            .read_game(&gp)?
            .ok_or_else(|| format!("{gp}: not found in the profile"))?;
        Ok((
            parse_palette_bytes(gp.as_str(), &bytes)?,
            gp.as_str().to_owned(),
        ))
    }

    pub(super) fn inspect_sprite(&mut self, args: &Value) -> ToolResult {
        let raw_path = required_path(args)?;
        let kind = detect_kind(raw_path)?;
        let mpq = open_optional_mpq(args)?;
        let reader = AssetReader {
            overlay: &self.overlay,
            mpq: mpq.as_ref(),
        };
        let (bytes, origin) = reader.read_primary(raw_path)?;
        let display_path = origin.display_path();
        let value = match kind {
            SpriteKind::Dc6 => inspect_dc6(&display_path, &bytes)?,
            SpriteKind::Dcc => inspect_dcc(&display_path, &bytes)?,
            SpriteKind::Cof => inspect_cof(&reader, raw_path, &origin, &bytes)?,
        };
        let json_text = serde_json::to_string_pretty(&value).map_err(err_text)?;
        text(json_text)
    }

    pub(super) fn render_sprite(&mut self, args: &Value) -> ToolResult {
        let raw_path = required_path(args)?;
        let kind = detect_kind(raw_path)?;
        let direction = opt_int(args.get("direction"), "direction", 0, 10_000)?.unwrap_or(0) as u32;
        let frame = opt_int(args.get("frame"), "frame", 0, 100_000)?.unwrap_or(0) as u32;

        let mode = args
            .get("render")
            .and_then(Value::as_str)
            .unwrap_or("image");
        if !matches!(mode, "image" | "file") {
            return Err(format!("render {mode:?}: use \"image\" or \"file\"."));
        }

        let file_name = if mode == "file" {
            let name = match args.get("name").filter(|v| !v.is_null()) {
                Some(v) => v.as_str().map(str::trim).unwrap_or("").to_owned(),
                None => default_render_name(raw_path, direction, frame),
            };
            if !is_safe_name(&name) {
                return Err(format!(
                    "name {name:?}: use only letters, digits and _ (the file goes to capybara\\renders\\<name>.png)."
                ));
            }
            Some(name)
        } else {
            None
        };

        let mpq = open_optional_mpq(args)?;
        let reader = AssetReader {
            overlay: &self.overlay,
            mpq: mpq.as_ref(),
        };
        let (bytes, origin) = reader.read_primary(raw_path)?;
        let display_path = origin.display_path();
        let (palette, palette_path) = self.resolve_sprite_palette(args, &reader)?;

        let rendered = match kind {
            SpriteKind::Dc6 => render_dc6_frame(&display_path, &bytes, direction, frame, &palette)?,
            SpriteKind::Dcc => render_dcc_frame(&display_path, &bytes, direction, frame, &palette)?,
            SpriteKind::Cof => render_cof_frame(
                &reader, raw_path, &origin, &bytes, direction, frame, &palette,
            )?,
        };

        let png = rendered.image.to_png().map_err(err_text)?;
        let mut summary = json!({
            "format": rendered.format,
            "path": display_path,
            "direction": direction,
            "frame": frame,
            "width": rendered.image.width,
            "height": rendered.image.height,
            "offset_x": rendered.offset_x,
            "offset_y": rendered.offset_y,
            "palette": palette_path,
            "png_bytes": png.len(),
        });
        if let Some(drawn) = rendered.layers_drawn {
            summary["layers_drawn"] = json!(drawn);
        }
        if let Some(missing) = rendered.layers_missing {
            summary["layers_missing"] = json!(missing);
        }

        if let Some(name) = file_name {
            let dir = self.root.join("renders");
            std::fs::create_dir_all(&dir)
                .map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
            let file = dir.join(format!("{name}.png"));
            capy_history::atomic_write(&file, &png)
                .map_err(|e| format!("cannot write {}: {e}", file.display()))?;
            summary["file"] = json!(file.display().to_string());
            let json_text = serde_json::to_string_pretty(&summary).map_err(err_text)?;
            return text(json_text);
        }

        let json_text = serde_json::to_string_pretty(&summary).map_err(err_text)?;
        Ok(vec![Content::Text(json_text), Content::Image(png)])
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
            "inspect_sprite",
            "Inspect a Diablo II sprite or animation (.dc6, .dcc, .cof) from the active profile overlay, an explicit standalone MPQ archive, or a file path on disk. Returns structured JSON metadata: frame counts/dimensions/offsets for DC6/DCC, and layers, draw effects, bounding box, resolved component sprite paths, and AnimData.d2 entry for COF.",
            json!({
                "path": {"type": "string", "description": "Game path (e.g. data\\global\\monsters\\sk\\cof\\sknuhth.cof) or filesystem path to a .dc6, .dcc, or .cof file."},
                "mpq": {"type": "string", "description": "Optional path to a standalone MPQ archive to read the sprite from."}
            }),
            &["path"]
        ),
        t(
            "render_sprite",
            "Render a single frame of a Diablo II sprite (.dc6, .dcc) or composite animation (.cof) to RGBA PNG with transparent background. Returns an inline PNG image (render \"image\", default) or writes capybara\\renders\\<name>.png (render \"file\").",
            json!({
                "path": {"type": "string", "description": "Game path or filesystem path to a .dc6, .dcc, or .cof file."},
                "mpq": {"type": "string", "description": "Optional path to a standalone MPQ archive to read from."},
                "direction": {"type": "integer", "description": "0-based direction index (default 0)."},
                "frame": {"type": "integer", "description": "0-based frame index (default 0)."},
                "act": {"type": "integer", "description": "Act palette 1-5 (default: open map's act, else 1)."},
                "palette": {"type": "string", "description": "Explicit palette game path (e.g. data\\global\\palette\\act1\\pal.dat or units\\pal.dat) or file path (.dat or .pl2). Overrides act."},
                "render": {"type": "string", "enum": ["image", "file"], "description": "\"image\" (default) returns inline PNG; \"file\" writes capybara\\renders\\<name>.png."},
                "name": {"type": "string", "description": "Output file name without extension for render=\"file\" (letters, digits and _ only)."}
            }),
            &["path"]
        ),
    ])
}
