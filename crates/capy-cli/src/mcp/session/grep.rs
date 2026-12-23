//! `mpq_grep`: substring text search across files inside a standalone `.mpq`
//! archive or the active profile's asset overlay.

use std::collections::BTreeMap;
use std::path::Path;

use d2_assets::GamePath;
use d2_assets::mpq::MpqArchive;
use serde::Serialize;
use serde_json::{Value, json};

use crate::names;

use super::{Session, ToolResult, fail_text, opt_int, text};

const DEFAULT_EXTENSIONS: &[&str] = &[
    ".txt", ".ini", ".cfg", ".csv", ".tsv", ".log", ".json", ".toml",
];
const MAX_FILE_BYTES: usize = 16 * 1024 * 1024;
const BINARY_SNIFF_BYTES: usize = 4096;
const DEFAULT_MAX_MATCHES: usize = 100;
const MAX_MAX_MATCHES: i64 = 1000;
const DEFAULT_MAX_FILES: usize = 500;
const MAX_MAX_FILES: i64 = 5000;
const DEFAULT_CONTEXT_CHARS: usize = 160;
const MAX_CONTEXT_CHARS: i64 = 1000;
const MAX_ROW_LABEL_CHARS: usize = 120;
const MAX_UNREADABLE_SAMPLES: usize = 10;

#[derive(Serialize)]
struct GrepMatch {
    file: String,
    line: usize,
    column: usize,
    snippet: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    row_label: Option<String>,
}

#[derive(Serialize)]
struct GrepOutput {
    pattern: String,
    files_scanned: usize,
    files_matched: usize,
    files_unreadable: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    unreadable_files: Vec<String>,
    total_matches: usize,
    truncated: bool,
    matches: Vec<GrepMatch>,
}

struct GrepOptions {
    pattern: String,
    mpq: Option<String>,
    path_filter: Option<String>,
    extensions: Option<Vec<String>>,
    case_sensitive: bool,
    max_matches: usize,
    max_files: usize,
    context_chars: usize,
}

impl Session {
    pub(super) fn mpq_grep(&mut self, args: &Value) -> ToolResult {
        let opts = parse_options(args)?;
        let output = match &opts.mpq {
            Some(mpq_path) => grep_mpq(mpq_path, &opts)?,
            None => self.grep_overlay(&opts)?,
        };
        let body = serde_json::to_string_pretty(&output)
            .map_err(|e| format!("formatting grep result: {e}"))?;
        text(body)
    }

    fn grep_overlay(&self, opts: &GrepOptions) -> Result<GrepOutput, String> {
        let known = self
            .with_ctx(|ctx| names::known_names(ctx, &self.profile, &self.overlay))
            .map_err(|e| format!("listing profile files: {}", fail_text(e)))?;

        let mut state = SearchState::new(opts);
        for path in known.iter() {
            if !matches_filters(path.as_str(), opts) {
                continue;
            }
            if state.files_attempted >= opts.max_files {
                state.truncated = true;
                break;
            }
            state.files_attempted += 1;

            match self.overlay.read_bytes(path) {
                Ok(Some(bytes)) => {
                    if state.scan_file(path.as_str(), &bytes, opts) {
                        break;
                    }
                }
                Ok(None) => continue,
                Err(e) => state.record_unreadable(path.as_str(), &e.to_string()),
            }
        }

        Ok(state.into_output(opts.pattern.clone()))
    }
}

fn grep_mpq(mpq_path: &str, opts: &GrepOptions) -> Result<GrepOutput, String> {
    let archive = MpqArchive::open(Path::new(mpq_path))
        .map_err(|e| format!("opening MPQ {mpq_path:?}: {e}"))?;
    let list = archive
        .listfile()
        .map_err(|e| format!("reading (listfile) from {mpq_path:?}: {e}"))?
        .ok_or_else(|| {
            format!("{mpq_path}: archive has no (listfile), so its files cannot be enumerated")
        })?;

    // Deduplicate case- and slash-insensitively in deterministic sorted order.
    let mut entries: BTreeMap<String, String> = BTreeMap::new();
    for raw in list {
        let key = GamePath::new(&raw).as_str().to_owned();
        if key.is_empty() {
            continue;
        }
        entries.entry(key).or_insert(raw);
    }

    let mut state = SearchState::new(opts);
    for (norm_path, raw_name) in entries {
        if !matches_filters(&norm_path, opts) {
            continue;
        }
        if state.files_attempted >= opts.max_files {
            state.truncated = true;
            break;
        }
        state.files_attempted += 1;

        if let Some((file_size, _)) = archive.block_info(&raw_name)
            && file_size as usize > MAX_FILE_BYTES
        {
            continue;
        }
        match archive.read(&raw_name) {
            Ok(Some(bytes)) => {
                if state.scan_file(&raw_name, &bytes, opts) {
                    break;
                }
            }
            Ok(None) => continue,
            Err(e) => state.record_unreadable(&raw_name, &e.to_string()),
        }
    }

    Ok(state.into_output(opts.pattern.clone()))
}

struct SearchState {
    files_attempted: usize,
    files_scanned: usize,
    files_matched: usize,
    files_unreadable: usize,
    unreadable_files: Vec<String>,
    truncated: bool,
    matches: Vec<GrepMatch>,
}

impl SearchState {
    fn new(opts: &GrepOptions) -> Self {
        Self {
            files_attempted: 0,
            files_scanned: 0,
            files_matched: 0,
            files_unreadable: 0,
            unreadable_files: Vec::new(),
            truncated: false,
            matches: Vec::with_capacity(opts.max_matches.min(64)),
        }
    }

    fn record_unreadable(&mut self, display_path: &str, err: &str) {
        self.files_unreadable += 1;
        if self.unreadable_files.len() < MAX_UNREADABLE_SAMPLES {
            self.unreadable_files.push(format!("{display_path}: {err}"));
        }
    }

    /// Scans one file's bytes. Returns `true` when `max_matches` was exceeded
    /// and the overall search should stop.
    fn scan_file(&mut self, display_path: &str, bytes: &[u8], opts: &GrepOptions) -> bool {
        if bytes.len() > MAX_FILE_BYTES || is_binary(bytes) {
            return false;
        }
        self.files_scanned += 1;

        let text = String::from_utf8_lossy(bytes);
        let mut file_had_match = false;
        let mut stop = false;

        'lines: for (line_idx, line) in text.lines().enumerate() {
            let hits = find_matches(line, &opts.pattern, opts.case_sensitive);
            if hits.is_empty() {
                continue;
            }
            let row_label = extract_row_label(line);
            for (byte_start, byte_end) in hits {
                if self.matches.len() >= opts.max_matches {
                    self.truncated = true;
                    stop = true;
                    break 'lines;
                }
                let column = line
                    .get(..byte_start)
                    .map_or(1, |prefix| prefix.chars().count() + 1);
                let snippet = build_snippet(line, byte_start, byte_end, opts.context_chars);
                self.matches.push(GrepMatch {
                    file: display_path.to_owned(),
                    line: line_idx + 1,
                    column,
                    snippet,
                    row_label: row_label.clone(),
                });
                file_had_match = true;
            }
        }

        if file_had_match {
            self.files_matched += 1;
        }
        stop
    }

    fn into_output(self, pattern: String) -> GrepOutput {
        let total_matches = self.matches.len();
        GrepOutput {
            pattern,
            files_scanned: self.files_scanned,
            files_matched: self.files_matched,
            files_unreadable: self.files_unreadable,
            unreadable_files: self.unreadable_files,
            total_matches,
            truncated: self.truncated,
            matches: self.matches,
        }
    }
}

fn parse_options(args: &Value) -> Result<GrepOptions, String> {
    let pattern = args
        .get("pattern")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or("pattern is required and must be a non-empty string.")?
        .to_owned();

    let mpq = match args.get("mpq") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let s = v
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or("mpq must be a non-empty file path string.")?;
            Some(s.to_owned())
        }
    };

    let path_filter = match args.get("path_filter") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let s = v.as_str().ok_or("path_filter must be a string.")?;
            if s.is_empty() {
                None
            } else {
                Some(normalize_path_str(s))
            }
        }
    };

    let extensions = match args.get("extensions") {
        None | Some(Value::Null) => {
            let mut exts: Vec<String> =
                DEFAULT_EXTENSIONS.iter().map(|s| (*s).to_owned()).collect();
            if let Some(filter) = &path_filter
                && let Some(ext) = explicit_filter_extension(filter)
                && !exts.iter().any(|e| e == &ext)
            {
                exts.push(ext);
            }
            Some(exts)
        }
        Some(v) => {
            let arr = v
                .as_array()
                .ok_or("extensions must be an array of strings.")?;
            if arr.is_empty() {
                None
            } else {
                let mut exts = Vec::with_capacity(arr.len());
                for item in arr {
                    let s = item
                        .as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or("each entry in extensions must be a non-empty string.")?;
                    let lower = s.to_ascii_lowercase();
                    if lower.starts_with('.') {
                        exts.push(lower);
                    } else {
                        exts.push(format!(".{lower}"));
                    }
                }
                Some(exts)
            }
        }
    };

    let case_sensitive = match args.get("case_sensitive") {
        None | Some(Value::Null) => false,
        Some(v) => v.as_bool().ok_or("case_sensitive must be a boolean.")?,
    };

    let max_matches = opt_int(args.get("max_matches"), "max_matches", 1, MAX_MAX_MATCHES)?
        .unwrap_or(DEFAULT_MAX_MATCHES as i64) as usize;
    let max_files = opt_int(args.get("max_files"), "max_files", 1, MAX_MAX_FILES)?
        .unwrap_or(DEFAULT_MAX_FILES as i64) as usize;
    let context_chars = opt_int(
        args.get("context_chars"),
        "context_chars",
        1,
        MAX_CONTEXT_CHARS,
    )?
    .unwrap_or(DEFAULT_CONTEXT_CHARS as i64) as usize;

    Ok(GrepOptions {
        pattern,
        mpq,
        path_filter,
        extensions,
        case_sensitive,
        max_matches,
        max_files,
        context_chars,
    })
}

fn normalize_path_str(s: &str) -> String {
    s.replace('/', "\\").to_lowercase()
}

/// If a `path_filter` ends with an explicit extension like `.xml` or `foo.cfg`,
/// extract that lowercase `.ext` so callers targeting a specific non-default
/// file type don't need to also override `extensions`.
fn explicit_filter_extension(norm_filter: &str) -> Option<String> {
    let tail = norm_filter.rsplit('\\').next()?;
    let (_, ext) = tail.rsplit_once('.')?;
    if !ext.is_empty() && ext.len() <= 8 && ext.bytes().all(|b| b.is_ascii_alphanumeric()) {
        Some(format!(".{ext}"))
    } else {
        None
    }
}

fn matches_filters(norm_path: &str, opts: &GrepOptions) -> bool {
    if let Some(filter) = &opts.path_filter
        && !norm_path.contains(filter.as_str())
    {
        return false;
    }
    if let Some(exts) = &opts.extensions {
        return exts.iter().any(|ext| norm_path.ends_with(ext.as_str()));
    }
    true
}

fn is_binary(bytes: &[u8]) -> bool {
    let end = bytes.len().min(BINARY_SNIFF_BYTES);
    bytes.get(..end).is_some_and(|head| head.contains(&0))
}

fn find_matches(line: &str, pattern: &str, case_sensitive: bool) -> Vec<(usize, usize)> {
    if pattern.is_empty() {
        return Vec::new();
    }
    if case_sensitive {
        return line
            .match_indices(pattern)
            .map(|(start, s)| (start, start + s.len()))
            .collect();
    }
    if pattern.is_ascii() {
        let hay = line.as_bytes();
        let pat = pattern.as_bytes();
        let plen = pat.len();
        if hay.len() < plen {
            return Vec::new();
        }
        let mut out = Vec::new();
        let mut i = 0;
        while i + plen <= hay.len() {
            if hay
                .get(i..i + plen)
                .is_some_and(|w| w.eq_ignore_ascii_case(pat))
            {
                // Every matched byte is ASCII (< 0x80), so both `i` and
                // `i + plen` are guaranteed UTF-8 char boundaries in `line`.
                out.push((i, i + plen));
                i += plen;
            } else {
                i += 1;
            }
        }
        return out;
    }

    let pat_lower: Vec<char> = pattern.chars().flat_map(char::to_lowercase).collect();
    if pat_lower.is_empty() {
        return Vec::new();
    }
    let char_starts: Vec<(usize, char)> = line.char_indices().collect();
    let mut out = Vec::new();
    let mut ci = 0;
    while ci < char_starts.len() {
        let start_byte = char_starts[ci].0;
        let mut pi = 0;
        let mut j = ci;
        let mut matched_end = None;
        while j < char_starts.len() && pi < pat_lower.len() {
            let mut ok = true;
            for lc in char_starts[j].1.to_lowercase() {
                if pat_lower.get(pi) == Some(&lc) {
                    pi += 1;
                } else {
                    ok = false;
                    break;
                }
            }
            if !ok {
                break;
            }
            j += 1;
            if pi == pat_lower.len() {
                let end_byte = char_starts.get(j).map_or(line.len(), |(b, _)| *b);
                matched_end = Some((end_byte, j));
                break;
            }
        }
        if let Some((end_byte, next_ci)) = matched_end {
            out.push((start_byte, end_byte));
            ci = next_ci;
        } else {
            ci += 1;
        }
    }
    out
}

fn build_snippet(
    line: &str,
    match_byte_start: usize,
    match_byte_end: usize,
    context_chars: usize,
) -> String {
    let mut char_offsets: Vec<usize> = line.char_indices().map(|(b, _)| b).collect();
    let line_chars = char_offsets.len();
    if line_chars <= context_chars {
        return line.to_owned();
    }
    char_offsets.push(line.len());

    let match_start_char = char_offsets.binary_search(&match_byte_start).unwrap_or(0);
    let match_end_char = char_offsets
        .binary_search(&match_byte_end)
        .unwrap_or(line_chars);
    let match_len = match_end_char.saturating_sub(match_start_char);

    let (start_char, end_char) = if match_len >= context_chars {
        (
            match_start_char,
            (match_start_char + context_chars).min(line_chars),
        )
    } else {
        let remaining = context_chars - match_len;
        let before = remaining / 2;
        let mut start = match_start_char.saturating_sub(before);
        let end = (start + context_chars).min(line_chars);
        if end == line_chars {
            start = end.saturating_sub(context_chars);
        }
        (start, end)
    };

    let start_byte = char_offsets.get(start_char).copied().unwrap_or(0);
    let end_byte = char_offsets.get(end_char).copied().unwrap_or(line.len());
    let slice = line.get(start_byte..end_byte).unwrap_or(line);

    let mut out = String::with_capacity(slice.len() + 6);
    if start_char > 0 {
        out.push_str("...");
    }
    out.push_str(slice);
    if end_char < line_chars {
        out.push_str("...");
    }
    out
}

fn extract_row_label(line: &str) -> Option<String> {
    let (first, _) = line.split_once('\t')?;
    let trimmed = first.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.chars().count() > MAX_ROW_LABEL_CHARS {
        let end = trimmed
            .char_indices()
            .nth(MAX_ROW_LABEL_CHARS)
            .map_or(trimmed.len(), |(i, _)| i);
        Some(format!("{}...", &trimmed[..end]))
    } else {
        Some(trimmed.to_owned())
    }
}

pub(super) fn tools_json() -> Value {
    json!([{
        "name": "mpq_grep",
        "description": "Search text across files inside a standalone .mpq archive (via its (listfile)) or the active profile's asset overlay. Returns JSON with 1-based line/column positions, clipped snippets for wide lines, and row_label (first cell) for tab-separated rows. Skips binary files and files over 16 MB.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "pattern": {
                    "type": "string",
                    "description": "Substring to search for (required, non-empty)."
                },
                "mpq": {
                    "type": "string",
                    "description": "Optional path to a standalone .mpq file on disk. If omitted, searches the active profile's asset overlay."
                },
                "path_filter": {
                    "type": "string",
                    "description": "Case-insensitive substring filter on file paths (both '/' and '\\\\' are normalized)."
                },
                "extensions": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "File extensions to include (default: [\".txt\", \".ini\", \".cfg\", \".csv\", \".tsv\", \".log\", \".json\", \".toml\"]). Pass [] to search all non-binary files."
                },
                "case_sensitive": {
                    "type": "boolean",
                    "description": "Exact-case matching when true (default: false)."
                },
                "max_matches": {
                    "type": "integer",
                    "description": "Maximum matches to return (default: 100, max: 1000)."
                },
                "max_files": {
                    "type": "integer",
                    "description": "Maximum candidate files to inspect (default: 500, max: 5000)."
                },
                "context_chars": {
                    "type": "integer",
                    "description": "Maximum characters kept in each line snippet around the match (default: 160, max: 1000)."
                }
            },
            "required": ["pattern"]
        }
    }])
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn find_matches_ascii_and_unicode() {
        assert_eq!(
            find_matches("Foo bar FOO", "foo", false),
            vec![(0, 3), (8, 11)]
        );
        assert_eq!(find_matches("Foo bar FOO", "FOO", true), vec![(8, 11)]);
        assert_eq!(
            find_matches("Ümlaut ümlaut", "ümlaut", false),
            vec![(0, 7), (8, 15)]
        );
        assert_eq!(find_matches("café Foo café", "foo", false), vec![(6, 9)]);
    }

    #[test]
    fn snippet_clips_with_ellipsis() {
        let wide = format!("{}TARGET{}", "a".repeat(80), "b".repeat(80));
        let start = 80;
        let end = 86;
        let s = build_snippet(&wide, start, end, 20);
        assert!(s.starts_with("..."));
        assert!(s.ends_with("..."));
        assert!(s.contains("TARGET"));
        assert_eq!(s.chars().count(), 26);

        let short = build_snippet("short TARGET line", 6, 12, 160);
        assert_eq!(short, "short TARGET line");
    }

    #[test]
    fn row_label_only_for_tsv() {
        assert_eq!(
            extract_row_label("Fireball\t10\t20"),
            Some("Fireball".into())
        );
        assert_eq!(extract_row_label("plain text without tabs"), None);
        assert_eq!(extract_row_label("\tsecond"), None);
    }
}
