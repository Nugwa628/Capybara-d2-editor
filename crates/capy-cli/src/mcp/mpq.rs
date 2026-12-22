//! The `mpq_*` tools: read one archive (the call's `mpq`, else the server's
//! `--mpq`), or, with a profile and neither, the profile's layers. Reading and
//! the write guard are those of the `mpq` verb ([`crate::mpq_cmd`]).

use std::cell::OnceCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::SystemTime;

use d2_assets::{GamePath, MpqSource};
use serde_json::{Value, json};

use super::Editor;
use super::session::{Content, ToolResult, base64};
use crate::mpq_cmd::{self, Found};

const NAMES: [&str; 5] = [
    "mpq_info",
    "mpq_list",
    "mpq_stat",
    "mpq_read",
    "mpq_extract",
];

/// Archives kept open at once.
const MAX_OPEN: usize = 8;
const LIST_LIMIT: u64 = 200;
const MAX_LIST_LIMIT: u64 = 10_000;
/// Bytes `mpq_read` returns as text or base64, by default and at most.
const READ_LENGTH: u64 = 256 * 1024;
const MAX_READ_LENGTH: u64 = 1 << 20;
/// The same for a hex dump.
const HEX_LENGTH: u64 = 4096;
const MAX_HEX_LENGTH: u64 = 65_536;
const MAX_LINES: u64 = 500;
const MAX_MAX_LINES: u64 = 5000;

pub(super) fn is_tool(name: &str) -> bool {
    NAMES.contains(&name)
}

struct Archive {
    source: MpqSource,
    names: OnceCell<Option<Vec<GamePath>>>,
}

impl Archive {
    fn names(&self) -> Result<Option<&[GamePath]>, String> {
        if self.names.get().is_none() {
            let names = mpq_cmd::archive_names(&self.source)?;
            let _ = self.names.set(names);
        }
        Ok(self.names.get().and_then(Option::as_deref))
    }
}

/// Size and modification time: a changed archive is opened again.
type Stamp = (u64, Option<SystemTime>);

fn stamp(path: &Path) -> Result<Stamp, String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok((meta.len(), meta.modified().ok()))
}

/// Where one call reads from.
enum Target<'a> {
    Archive(Rc<Archive>),
    Profile(&'a mut Editor),
}

pub(super) struct MpqTools {
    default: Option<PathBuf>,
    /// Open archives by canonical path, the most recently used last.
    open: Vec<(PathBuf, Stamp, Rc<Archive>)>,
    /// The profile's known files, until a map tool may have added some.
    profile_names: Option<Vec<GamePath>>,
}

fn text(t: impl Into<String>) -> ToolResult {
    Ok(vec![Content::Text(t.into())])
}

fn opt_str<'a>(args: &'a Value, name: &str) -> Result<Option<&'a str>, String> {
    match args.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if !s.is_empty() => Ok(Some(s)),
        Some(v) => Err(format!("{name} must be a non-empty string (got {v}).")),
    }
}

fn opt_uint(args: &Value, name: &str) -> Result<Option<u64>, String> {
    match args.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_u64()
            .map(Some)
            .ok_or_else(|| format!("{name} must be a whole number, 0 or more (got {v}).")),
    }
}

/// An optional count: at least 1, cut to `max`.
fn count(args: &Value, name: &str, default: u64, max: u64) -> Result<usize, String> {
    match opt_uint(args, name)? {
        Some(0) => Err(format!("{name} must be at least 1.")),
        n => Ok(n.unwrap_or(default).min(max) as usize),
    }
}

fn game_path(args: &Value) -> Result<GamePath, String> {
    let path = opt_str(args, "path")?.ok_or("path is required.")?;
    Ok(GamePath::new(path))
}

/// The `layer` argument: a name or an index.
fn layer_arg(args: &Value) -> Result<Option<String>, String> {
    match args.get("layer") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if !s.is_empty() => Ok(Some(s.clone())),
        Some(v) if v.is_u64() => Ok(Some(v.to_string())),
        Some(v) => Err(format!("layer must be a layer name or index (got {v}).")),
    }
}

fn read(target: &mut Target<'_>, path: &GamePath, layer: Option<&str>) -> Result<Found, String> {
    match target {
        Target::Archive(_) if layer.is_some() => {
            Err("layer applies to a profile's layers, not to one archive.".into())
        }
        Target::Archive(a) => mpq_cmd::read_archive(&a.source, path),
        Target::Profile(editor) => mpq_cmd::read_overlay(editor.session()?.overlay(), path, layer),
    }
}

impl MpqTools {
    pub(super) fn new(default: Option<PathBuf>) -> MpqTools {
        MpqTools {
            default,
            open: Vec::new(),
            profile_names: None,
        }
    }

    pub(super) fn forget_names(&mut self) {
        self.profile_names = None;
    }

    pub(super) fn open_default(&mut self) -> Result<(), String> {
        match self.default.clone() {
            Some(path) => self.archive(&path).map(|_| ()),
            None => Ok(()),
        }
    }

    fn archive(&mut self, path: &Path) -> Result<Rc<Archive>, String> {
        let key = std::fs::canonicalize(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let now = stamp(&key)?;
        if let Some(i) = self.open.iter().position(|(p, _, _)| *p == key) {
            let entry = self.open.remove(i);
            if entry.1 == now {
                let archive = Rc::clone(&entry.2);
                self.open.push(entry);
                return Ok(archive);
            }
        }
        let archive = Rc::new(Archive {
            source: mpq_cmd::open_archive(path)?,
            names: OnceCell::new(),
        });
        if self.open.len() >= MAX_OPEN {
            self.open.remove(0);
        }
        self.open.push((key, now, Rc::clone(&archive)));
        Ok(archive)
    }

    fn target<'a>(
        &mut self,
        args: &Value,
        editor: Option<&'a mut Editor>,
    ) -> Result<Target<'a>, String> {
        let named = opt_str(args, "mpq")?.map(PathBuf::from);
        match (named.or_else(|| self.default.clone()), editor) {
            (Some(path), _) => Ok(Target::Archive(self.archive(&path)?)),
            (None, Some(editor)) => Ok(Target::Profile(editor)),
            (None, None) => Err("mpq is required: the path of an .mpq file.".into()),
        }
    }

    pub(super) fn call(
        &mut self,
        name: &str,
        args: &Value,
        editor: Option<&mut Editor>,
    ) -> ToolResult {
        // What a write must stay out of, known without opening the profile.
        let protected = match &editor {
            Some(e) if name == "mpq_extract" => {
                mpq_cmd::protected_dirs(&e.profile, &e.root.join("saves"))
            }
            _ => Vec::new(),
        };
        let target = self.target(args, editor)?;
        match name {
            "mpq_info" => info(target),
            "mpq_list" => self.list(target, args),
            "mpq_stat" => stat(target, args),
            "mpq_read" => read_tool(target, args),
            "mpq_extract" => extract(target, args, &protected),
            other => Err(format!("Unknown tool {other:?}.")),
        }
    }

    fn list(&mut self, target: Target<'_>, args: &Value) -> ToolResult {
        let filter = opt_str(args, "filter")?;
        let offset = opt_uint(args, "offset")?.unwrap_or(0);
        let limit = count(args, "limit", LIST_LIMIT, MAX_LIST_LIMIT)?;
        let archive;
        let names: &[GamePath] = match target {
            Target::Archive(a) => {
                archive = a;
                match archive.names()? {
                    Some(names) => names,
                    None => {
                        return text(format!(
                            "0 matching files\nnote: {}.",
                            mpq_cmd::no_listfile_note(&archive.source)
                        ));
                    }
                }
            }
            Target::Profile(editor) => {
                if self.profile_names.is_none() {
                    self.profile_names = Some(editor.session()?.known_paths()?);
                }
                self.profile_names.as_deref().unwrap_or_default()
            }
        };
        let hits = mpq_cmd::filter_names(names, filter);
        let from = usize::try_from(offset).map_or(hits.len(), |o| o.min(hits.len()));
        let page: Vec<&str> = hits
            .iter()
            .skip(from)
            .take(limit)
            .map(|p| p.as_str())
            .collect();
        let to = from + page.len();
        let mut out = format!("{} matching files", hits.len());
        if page.len() < hits.len() {
            out.push_str(&format!(" (showing {} from offset {from}", page.len()));
            if to < hits.len() {
                out.push_str(&format!("; continue with offset={to}"));
            }
            out.push(')');
        }
        for name in page {
            out.push('\n');
            out.push_str(name);
        }
        text(out)
    }
}

fn info(target: Target<'_>) -> ToolResult {
    match target {
        Target::Archive(a) => text(mpq_cmd::describe_archive(&a.source)?),
        Target::Profile(editor) => {
            let title = format!(
                "profile {} ({}), layers in priority order (index, name, kind, path, contents):",
                editor.profile.id, editor.profile.name
            );
            let layers = mpq_cmd::describe_layers(editor.session()?.overlay());
            text(format!("{title}\n{layers}"))
        }
    }
}

fn stat(target: Target<'_>, args: &Value) -> ToolResult {
    let path = game_path(args)?;
    let found = match target {
        Target::Archive(a) => mpq_cmd::stat_archive(&a.source, &path),
        Target::Profile(editor) => mpq_cmd::stat_overlay(editor.session()?.overlay(), &path)?,
    };
    match found {
        Some(details) => text(format!("exists: yes\n{details}")),
        None => text(format!("exists: no\npath: {path}")),
    }
}

fn extract(mut target: Target<'_>, args: &Value, protected: &[PathBuf]) -> ToolResult {
    let path = game_path(args)?;
    let out = PathBuf::from(opt_str(args, "out")?.ok_or("out is required: the file to write.")?);
    let layer = layer_arg(args)?;
    let found = read(&mut target, &path, layer.as_deref())?;
    let archive = match &target {
        Target::Archive(a) => Some(a.source.archive().path()),
        Target::Profile(_) => None,
    };
    mpq_cmd::write_extracted(&out, &found.bytes, archive, protected)?;
    text(mpq_cmd::extracted_line(&path, &found, &out))
}

// ------------------------------------------------------------------ mpq_read

#[derive(Clone, Copy, PartialEq, Eq)]
enum Encoding {
    Text,
    Base64,
    Hex,
}

/// The bytes of the UTF-8 character that position `at` is in the middle of.
/// `None` between characters and in bytes that are not UTF-8, so no byte of
/// those is ever skipped.
fn split_char(bytes: &[u8], at: usize) -> Option<(usize, usize)> {
    if bytes.get(at)? & 0xC0 != 0x80 {
        return None;
    }
    (1..=3)
        .filter_map(|back| at.checked_sub(back))
        .find_map(|start| {
            let width = match bytes.get(start)? {
                0xC2..=0xDF => 2,
                0xE0..=0xEF => 3,
                0xF0..=0xF4 => 4,
                _ => return None,
            };
            let end = start + width;
            let whole = end > at && std::str::from_utf8(bytes.get(start..end)?).is_ok();
            whole.then_some((start, end))
        })
}

/// The part of a text file one call returns.
struct Lines {
    from: usize,
    to: usize,
    count: usize,
    /// `length` ended it, not a line end or `max_lines`.
    cut: bool,
}

/// From byte `offset`: skip `line_offset` lines, take up to `max_lines`, keep
/// at most `length` bytes. Ends are moved off the middle of a UTF-8 character;
/// one longer than `length` is returned whole.
fn slice_lines(
    bytes: &[u8],
    offset: usize,
    line_offset: u64,
    max_lines: usize,
    length: usize,
) -> Lines {
    let offset = offset.min(bytes.len());
    let start = split_char(bytes, offset).map_or(offset, |(_, end)| end);
    let mut lines = bytes
        .get(start..)
        .unwrap_or_default()
        .split_inclusive(|b| *b == b'\n');
    let mut from = start;
    for _ in 0..line_offset {
        match lines.next() {
            Some(line) => from += line.len(),
            None => break,
        }
    }
    let mut to = from;
    let mut count = 0;
    let mut cut = false;
    for line in lines.take(max_lines) {
        count += 1;
        if to - from + line.len() > length {
            let limit = from + length;
            to = match split_char(bytes, limit) {
                Some((start, end)) if start <= from => end,
                Some((start, _)) => start,
                None => limit,
            };
            cut = true;
            break;
        }
        to += line.len();
    }
    Lines {
        from,
        to,
        count,
        cut,
    }
}

fn hex_dump(bytes: &[u8], start: usize) -> String {
    let mut out = String::new();
    for (row, chunk) in bytes.chunks(16).enumerate() {
        out.push_str(&format!("{:08x} ", start + row * 16));
        for i in 0..16 {
            match chunk.get(i) {
                Some(b) => out.push_str(&format!(" {b:02x}")),
                None => out.push_str("   "),
            }
        }
        out.push_str("  |");
        out.extend(chunk.iter().map(|&b| {
            if (0x20..0x7F).contains(&b) {
                b as char
            } else {
                '.'
            }
        }));
        out.push_str("|\n");
    }
    out
}

fn read_tool(mut target: Target<'_>, args: &Value) -> ToolResult {
    let path = game_path(args)?;
    let layer = layer_arg(args)?;
    let asked = opt_str(args, "encoding")?.unwrap_or("auto");
    let offset = opt_uint(args, "offset")?.unwrap_or(0);
    let line_offset = opt_uint(args, "line_offset")?;
    let max_lines = count(args, "max_lines", MAX_LINES, MAX_MAX_LINES)?;
    let by_lines = line_offset.is_some() || opt_uint(args, "max_lines")?.is_some();
    let forced = match asked {
        "auto" => None,
        "text" | "utf8" => Some(Encoding::Text),
        "base64" => Some(Encoding::Base64),
        "hex" => Some(Encoding::Hex),
        other => {
            return Err(format!(
                "encoding {other:?}: use auto, text, utf8, base64 or hex."
            ));
        }
    };
    let found = read(&mut target, &path, layer.as_deref())?;
    let bytes = &found.bytes;
    let size = bytes.len();
    let has_nul = bytes.contains(&0);
    let encoding = forced.unwrap_or_else(|| {
        if !has_nul && std::str::from_utf8(bytes).is_ok() {
            Encoding::Text
        } else {
            Encoding::Base64
        }
    });
    let length = if encoding == Encoding::Hex {
        count(args, "length", HEX_LENGTH, MAX_HEX_LENGTH)?
    } else {
        count(args, "length", READ_LENGTH, MAX_READ_LENGTH)?
    };
    if by_lines && encoding != Encoding::Text {
        return Err(format!(
            "line_offset and max_lines apply to text, and {path} is not read as text here{}.",
            if forced.is_none() && !has_nul {
                " (it is not valid UTF-8: pass encoding=text)"
            } else {
                ""
            }
        ));
    }
    let offset = usize::try_from(offset).map_or(size, |o| o.min(size));
    let mut header = format!(
        "path: {path} | source: {} | size: {size} bytes",
        found.source
    );
    let (body, next) = if encoding == Encoding::Text {
        let line_offset = line_offset.unwrap_or(0);
        let part = slice_lines(bytes, offset, line_offset, max_lines, length);
        let slice = bytes.get(part.from..part.to).unwrap_or_default();
        let total = bytes.split_inclusive(|b| *b == b'\n').count();
        header.push_str(&format!(
            " | encoding: text | bytes {}..{} | {} lines from line_offset {line_offset} of {total}",
            part.from, part.to, part.count
        ));
        let next = (part.to < size).then(|| {
            if part.cut || part.count == 0 {
                format!("offset={}", part.to)
            } else {
                format!("line_offset={}", line_offset + part.count as u64)
            }
        });
        (String::from_utf8_lossy(slice).into_owned(), next)
    } else {
        let to = offset.saturating_add(length).min(size);
        let slice = bytes.get(offset..to).unwrap_or_default();
        let (label, body) = if encoding == Encoding::Hex {
            ("hex", hex_dump(slice, offset))
        } else {
            ("base64", base64(slice))
        };
        header.push_str(&format!(" | encoding: {label} | bytes {offset}..{to}"));
        if forced.is_none() && !has_nul {
            header.push_str(" | not valid UTF-8 (encoding=text reads it anyway)");
        }
        (body, (to < size).then(|| format!("offset={to}")))
    };
    match next {
        Some(next) => header.push_str(&format!(" | truncated: yes, continue with {next}")),
        None => header.push_str(" | truncated: no"),
    }
    text(format!("{header}\n{body}"))
}

// ------------------------------------------------------------------ schemas

pub(super) fn tools_json() -> Value {
    let mpq = json!({"type":"string","description":"Path of an .mpq file to read. Without it: the server's --mpq archive, else the profile's layers."});
    let path = json!({"type":"string","description":"Game path, e.g. data\\global\\excel\\skills.txt (case and slash direction do not matter)."});
    let layer = json!({"type":["string","integer"],"description":"Profile layers only: read this layer (name, or index as mpq_info lists it) instead of the winning one."});
    let t = |name: &str, description: &str, props: Value, required: &[&str]| json!({"name":name,"description":description,"inputSchema":{"type":"object","properties":props,"required":required}});
    json!([
        t(
            "mpq_info",
            "Header, file counts and (listfile) of an MPQ archive, or the profile's layers in priority order.",
            json!({"mpq":mpq}),
            &[]
        ),
        t(
            "mpq_list",
            "Find files by name, sorted, a page at a time. An archive is listed from its (listfile).",
            json!({"mpq":mpq,"filter":{"type":"string","description":"Keep paths containing this (case-insensitive)."},"offset":{"type":"integer"},"limit":{"type":"integer","description":"Default 200, at most 10000."}}),
            &[]
        ),
        t(
            "mpq_stat",
            "Whether a file exists, its size, and its compression (archive) or the layers holding it (profile).",
            json!({"path":path,"mpq":mpq}),
            &["path"]
        ),
        t(
            "mpq_read",
            "Read a file. Text is returned by lines, so big tables can be paged with line_offset and max_lines; binary files as base64 or a hex dump. The first line says what was returned and how to continue.",
            json!({"path":path,"mpq":mpq,"layer":layer,
                "encoding":{"type":"string","enum":["auto","text","utf8","base64","hex"],"description":"auto (default): text when valid UTF-8 without NUL bytes, else base64. text/utf8 read anything, replacing invalid bytes."},
                "offset":{"type":"integer","description":"First byte, default 0."},
                "length":{"type":"integer","description":"Most bytes to return: default 262144, at most 1048576; hex default 4096, at most 65536."},
                "line_offset":{"type":"integer","description":"Text: lines to skip (0-based), counted from offset."},
                "max_lines":{"type":"integer","description":"Text: default 500, at most 5000."}}),
            &["path"]
        ),
        t(
            "mpq_extract",
            "Write a file of an archive or the profile to disk, creating folders. Refused over the archive being read and inside folders the profile reads from (game folders are never written).",
            json!({"path":path,"out":{"type":"string","description":"File to write; a relative path starts at the server's working directory."},"mpq":mpq,"layer":layer}),
            &["path", "out"]
        ),
    ])
}
