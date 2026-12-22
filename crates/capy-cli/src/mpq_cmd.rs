//! `mpq info|list|stat|read|extract`, and the archive and overlay helpers the
//! `mpq_*` MCP tools share with it.
//!
//! Game data is only read. `extract` writes one file where the caller says,
//! but never over the archive it reads nor inside a folder a profile reads
//! from ([`write_extracted`]).

use std::path::{Component, Path, PathBuf};

use d2_assets::path::find_entry_ci;
use d2_assets::{
    AssetSource, GamePath, LayerId, LayerSpec, MpqSource, Overlay, Profile, SourceKind,
};

use crate::args::{MpqAction, MpqArgs, SourceArg};
use crate::{CmdResult, Ctx, Fail, names, profiles};

/// The member of an archive that names its files.
const LISTFILE: &str = "(listfile)";

// ------------------------------------------------------------------ archives

pub(crate) fn open_archive(path: &Path) -> Result<MpqSource, String> {
    MpqSource::open(path).map_err(|e| e.to_string())
}

/// What to say when an archive has no `(listfile)`.
pub(crate) fn no_listfile_note(archive: &MpqSource) -> String {
    format!(
        "{} has no {LISTFILE}, so its file names are unknown; a file can still be read, \
         extracted or checked by its exact game path",
        archive.archive().path().display()
    )
}

/// The files the archive's `(listfile)` names and that exist, sorted; `None`
/// without a listfile.
pub(crate) fn archive_names(source: &MpqSource) -> Result<Option<Vec<GamePath>>, String> {
    if !source.archive().contains(LISTFILE) {
        return Ok(None);
    }
    let mut names = source.list().map_err(|e| e.to_string())?;
    names.sort();
    Ok(Some(names))
}

pub(crate) fn describe_archive(source: &MpqSource) -> Result<String, String> {
    let archive = source.archive();
    let header = archive.header();
    let path = archive.path();
    let size = std::fs::metadata(path)
        .map_err(|e| format!("{}: {e}", path.display()))?
        .len();
    let listfile = match archive.listfile() {
        Ok(Some(entries)) => format!("present, {} entries", entries.len()),
        Ok(None) => "absent".to_owned(),
        Err(e) => format!("present but unreadable ({e})"),
    };
    Ok([
        format!("archive: {}", path.display()),
        format!(
            "header: format version {} (MPQ v{}), at offset {:#x}, {}-byte sectors",
            header.format_version,
            u32::from(header.format_version) + 1,
            header.archive_offset,
            header.sector_size
        ),
        format!("files: {}", archive.file_count()),
        format!("hash table: {} entries", header.hash_table_entries),
        format!("block table: {} entries", header.block_table_entries),
        format!("archive size: {size} bytes"),
        format!("{LISTFILE}: {listfile}"),
    ]
    .join("\n"))
}

fn mask_label(mask: u8) -> String {
    const METHODS: [(u8, &str); 6] = [
        (0x01, "huffman"),
        (0x02, "zlib"),
        (0x08, "pkware"),
        (0x10, "bzip2"),
        (0x40, "adpcm mono"),
        (0x80, "adpcm stereo"),
    ];
    let names: Vec<&str> = METHODS
        .iter()
        .filter(|(bit, _)| mask & bit != 0)
        .map(|(_, name)| *name)
        .collect();
    if names.is_empty() {
        format!("{mask:#04x}")
    } else {
        format!("{mask:#04x} ({})", names.join(" + "))
    }
}

/// The metadata of `path` in an archive; `None` when it is not there.
pub(crate) fn stat_archive(source: &MpqSource, path: &GamePath) -> Option<String> {
    let archive = source.archive();
    let (size, flags) = archive.block_info(path.as_str())?;
    let stored = archive.stored_size(path.as_str())?;
    let mask = match archive.compression_mask(path.as_str()) {
        Ok(Some(mask)) => mask_label(mask),
        Ok(None) => "none".to_owned(),
        Err(e) => format!("unreadable ({e})"),
    };
    Some(
        [
            format!("path: {path}"),
            format!("archive: {}", archive.path().display()),
            format!("size: {size} bytes"),
            format!("compressed size: {stored} bytes"),
            format!("compression mask: {mask}"),
            format!("flags: {flags:#010x}"),
        ]
        .join("\n"),
    )
}

// ------------------------------------------------------------------ overlays

fn kind_label(kind: SourceKind) -> &'static str {
    match kind {
        SourceKind::Mpq => "mpq",
        SourceKind::Folder => "folder",
        SourceKind::Casc => "casc",
    }
}

/// `layer 1 (patch_d2.mpq)`.
fn layer_label(overlay: &Overlay, id: LayerId) -> String {
    let name = overlay.layers().get(id.0).map_or("?", |l| l.name());
    format!("layer {} ({name})", id.0)
}

/// One line per layer, highest priority first: index, name, kind, path and
/// contents, tab-separated.
pub(crate) fn describe_layers(overlay: &Overlay) -> String {
    let lines: Vec<String> = overlay
        .layers()
        .iter()
        .enumerate()
        .map(|(i, layer)| {
            let info = match layer.fingerprint() {
                Ok(f) => format!(
                    "{}\t{} files, {} bytes",
                    f.path.display(),
                    f.entries,
                    f.size
                ),
                Err(e) => format!("?\t{e}"),
            };
            format!(
                "{i}\t{}\t{}\t{info}",
                layer.name(),
                kind_label(layer.kind())
            )
        })
        .collect();
    lines.join("\n")
}

/// The layer named by `selector`: a layer name (exact first, then ignoring
/// case) or a 0-based index.
fn find_layer(overlay: &Overlay, selector: &str) -> Result<LayerId, String> {
    let layers = overlay.layers();
    let folded = |s: &str| s.replace('/', "\\").to_lowercase();
    layers
        .iter()
        .position(|l| l.name() == selector)
        .or_else(|| {
            layers
                .iter()
                .position(|l| folded(l.name()) == folded(selector))
        })
        .or_else(|| {
            selector
                .trim()
                .parse::<usize>()
                .ok()
                .filter(|i| *i < layers.len())
        })
        .map(LayerId)
        .ok_or_else(|| {
            let known: Vec<String> = layers
                .iter()
                .enumerate()
                .map(|(i, l)| format!("{i} {}", l.name()))
                .collect();
            format!(
                "no layer {selector:?} in the profile (layers: {})",
                known.join(", ")
            )
        })
}

/// The winning layer, every layer holding `path` and the size; `None` when no
/// layer has it.
pub(crate) fn stat_overlay(overlay: &Overlay, path: &GamePath) -> Result<Option<String>, String> {
    let holders = overlay.resolve_all(path);
    let Some(&winner) = holders.first() else {
        return Ok(None);
    };
    let Some(bytes) = overlay.read_from(winner, path).map_err(|e| e.to_string())? else {
        return Ok(None);
    };
    let all: Vec<String> = holders.iter().map(|id| layer_label(overlay, *id)).collect();
    Ok(Some(
        [
            format!("path: {path}"),
            format!("winning: {}", layer_label(overlay, winner)),
            format!("found in: {}", all.join(", ")),
            format!("size: {} bytes", bytes.len()),
        ]
        .join("\n"),
    ))
}

// ------------------------------------------------------------------ reading

/// A file's contents and where they came from.
pub(crate) struct Found {
    pub bytes: Vec<u8>,
    pub source: String,
}

pub(crate) fn read_archive(source: &MpqSource, path: &GamePath) -> Result<Found, String> {
    let archive = source.archive();
    let bytes = archive
        .read(path.as_str())
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("{path}: not found in {}", archive.path().display()))?;
    Ok(Found {
        bytes,
        source: archive.path().display().to_string(),
    })
}

/// `path` from the winning layer, or from the layer `selector` names.
pub(crate) fn read_overlay(
    overlay: &Overlay,
    path: &GamePath,
    selector: Option<&str>,
) -> Result<Found, String> {
    let found = match selector {
        Some(selector) => {
            let id = find_layer(overlay, selector)?;
            let bytes = overlay.read_from(id, path).map_err(|e| e.to_string())?;
            let bytes = bytes
                .ok_or_else(|| format!("{path}: not found in {}", layer_label(overlay, id)))?;
            (id, bytes)
        }
        None => overlay
            .read(path)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("{path}: not found in the profile"))?,
    };
    Ok(Found {
        source: layer_label(overlay, found.0),
        bytes: found.1,
    })
}

// ------------------------------------------------------------------ writing

/// Where a write to `path` really lands: absolute, with links and `..`
/// followed as the file system would.
fn resolve_target(path: &Path) -> Result<PathBuf, String> {
    let absolute = std::path::absolute(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut real = PathBuf::new();
    for part in absolute.components() {
        match part {
            Component::Prefix(_) | Component::RootDir => real.push(part.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                real.pop();
            }
            Component::Normal(name) => {
                real.push(name);
                match std::fs::canonicalize(&real) {
                    Ok(found) => real = found,
                    Err(_) => {
                        if std::fs::symlink_metadata(&real).is_ok_and(|m| m.is_symlink()) {
                            return Err(format!("{}: a link that leads nowhere", real.display()));
                        }
                    }
                }
            }
        }
    }
    Ok(real)
}

/// Whether `target` is `dir` or below it (both from [`resolve_target`]).
fn inside(target: &Path, dir: &Path) -> bool {
    if cfg!(windows) {
        let fold = |p: &Path| PathBuf::from(p.to_string_lossy().to_lowercase());
        fold(target).starts_with(fold(dir))
    } else {
        target.starts_with(dir)
    }
}

/// The folders `profile` reads from: the game and mod folders its layers name
/// and its saves folder.
pub(crate) fn protected_dirs(profile: &Profile, saves_root: &Path) -> Vec<PathBuf> {
    let parent = |p: &Path| match p.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir.to_path_buf(),
        _ => PathBuf::from("."),
    };
    let mut dirs = Vec::new();
    for layer in &profile.layers {
        match layer {
            LayerSpec::Saves => dirs.push(profile.saves_dir(saves_root)),
            LayerSpec::Folder { path } | LayerSpec::Casc { path } => dirs.push(path.clone()),
            LayerSpec::MpqGlob { dir, .. } => dirs.push(dir.clone()),
            LayerSpec::Mpq { path, .. } => {
                dirs.push(parent(path));
                // An archive that is a link: its real folder is the game's too.
                let found = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .and_then(|n| find_entry_ci(&parent(path), n));
                if let Some(Ok(real)) = found.map(std::fs::canonicalize) {
                    dirs.push(parent(&real));
                }
            }
        }
    }
    dirs
}

/// Writes an extracted file to `out`, creating its parent folders. Refuses to
/// write over `archive` or inside one of `protected`; nothing is created then.
pub(crate) fn write_extracted(
    out: &Path,
    bytes: &[u8],
    archive: Option<&Path>,
    protected: &[PathBuf],
) -> Result<(), String> {
    let target = resolve_target(out)?;
    if let Some(archive) = archive {
        let archive = resolve_target(archive)?;
        if inside(&target, &archive) {
            return Err(format!(
                "refusing to write over the archive being read, {}",
                archive.display()
            ));
        }
    }
    for dir in protected {
        let dir = resolve_target(dir)?;
        if inside(&target, &dir) {
            return Err(format!(
                "refusing to write {}: it is inside {}, which the profile reads from \
                 (game folders are never written)",
                out.display(),
                dir.display()
            ));
        }
    }
    let cannot = |e: std::io::Error| format!("cannot write {}: {e}", out.display());
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).map_err(cannot)?;
    }
    std::fs::write(&target, bytes).map_err(cannot)
}

pub(crate) fn extracted_line(path: &GamePath, found: &Found, out: &Path) -> String {
    format!(
        "extracted {path} ({} bytes) from {} to {}",
        found.bytes.len(),
        found.source,
        out.display()
    )
}

// ------------------------------------------------------------------ the verb

enum Opened {
    Archive(MpqSource),
    Profile(Box<Profile>, Overlay),
}

fn open(ctx: &Ctx<'_>, from: &SourceArg) -> Result<Opened, Fail> {
    Ok(match from {
        SourceArg::Mpq(path) => Opened::Archive(open_archive(path).map_err(Fail::Runtime)?),
        SourceArg::Profile(arg) => {
            let profile = profiles::load(ctx, arg)?;
            let overlay = profiles::open(ctx, &profile)?;
            Opened::Profile(Box::new(profile), overlay)
        }
    })
}

fn read(opened: &Opened, path: &GamePath, layer: Option<&str>) -> Result<Found, Fail> {
    match opened {
        Opened::Archive(source) => read_archive(source, path),
        Opened::Profile(_, overlay) => read_overlay(overlay, path, layer),
    }
    .map_err(Fail::Runtime)
}

pub(crate) fn run(ctx: &mut Ctx<'_>, args: &MpqArgs) -> CmdResult {
    let opened = open(ctx, &args.from)?;
    match &args.action {
        MpqAction::Info => info(ctx, &opened),
        MpqAction::List { filter, limit } => list(ctx, &opened, filter.as_deref(), *limit),
        MpqAction::Stat { path } => stat(ctx, &opened, &GamePath::new(path)),
        MpqAction::Read { path, layer } => {
            let found = read(&opened, &GamePath::new(path), layer.as_deref())?;
            stream(ctx, &found.bytes)
        }
        MpqAction::Extract { path, layer, out } => {
            let path = GamePath::new(path);
            let found = read(&opened, &path, layer.as_deref())?;
            let (archive, protected) = match &opened {
                Opened::Archive(source) => (Some(source.archive().path()), Vec::new()),
                Opened::Profile(profile, _) => (None, protected_dirs(profile, &ctx.saves_dir())),
            };
            write_extracted(out, &found.bytes, archive, &protected).map_err(Fail::Runtime)?;
            ctx.say(extracted_line(&path, &found, out));
            Ok(())
        }
    }
}

fn info(ctx: &mut Ctx<'_>, opened: &Opened) -> CmdResult {
    let text = match opened {
        Opened::Archive(source) => describe_archive(source).map_err(Fail::Runtime)?,
        Opened::Profile(_, overlay) => describe_layers(overlay),
    };
    ctx.say(text);
    Ok(())
}

fn list(
    ctx: &mut Ctx<'_>,
    opened: &Opened,
    filter: Option<&str>,
    limit: Option<usize>,
) -> CmdResult {
    let names: Vec<GamePath> = match opened {
        Opened::Archive(source) => match archive_names(source).map_err(Fail::Runtime)? {
            Some(names) => names,
            None => {
                ctx.note(no_listfile_note(source));
                return Ok(());
            }
        },
        Opened::Profile(profile, overlay) => names::known_names(ctx, profile, overlay)?
            .iter()
            .cloned()
            .collect(),
    };
    let hits = filter_names(&names, filter);
    let shown = limit.unwrap_or(hits.len()).min(hits.len());
    for name in hits.iter().take(shown) {
        ctx.say(name.as_str());
    }
    if shown < hits.len() {
        ctx.note(format!("showing {shown} of {} files", hits.len()));
    }
    Ok(())
}

/// The names containing `filter`, ignoring case and the kind of slash.
pub(crate) fn filter_names<'a>(names: &'a [GamePath], filter: Option<&str>) -> Vec<&'a GamePath> {
    let needle = filter.map(|f| f.to_lowercase().replace('/', "\\"));
    names
        .iter()
        .filter(|p| {
            needle
                .as_ref()
                .is_none_or(|n| p.as_str().contains(n.as_str()))
        })
        .collect()
}

fn stat(ctx: &mut Ctx<'_>, opened: &Opened, path: &GamePath) -> CmdResult {
    let (found, place) = match opened {
        Opened::Archive(source) => (
            stat_archive(source, path),
            source.archive().path().display().to_string(),
        ),
        Opened::Profile(_, overlay) => (
            stat_overlay(overlay, path).map_err(Fail::Runtime)?,
            "the profile".to_owned(),
        ),
    };
    let text = found.ok_or_else(|| Fail::Runtime(format!("{path}: not found in {place}")))?;
    ctx.say(text);
    Ok(())
}

/// Raw bytes to stdout. A reader that stops early (`| head`) is not an error.
fn stream(ctx: &mut Ctx<'_>, bytes: &[u8]) -> CmdResult {
    match ctx.out.write_all(bytes).and_then(|()| ctx.out.flush()) {
        Err(e) if e.kind() != std::io::ErrorKind::BrokenPipe => Err(Fail::Runtime(format!(
            "cannot write to stdout: {e} (redirect it, or use `mpq extract --out`)"
        ))),
        _ => Ok(()),
    }
}
